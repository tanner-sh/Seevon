use super::*;
use reqwest::header::{CONTENT_RANGE, ETAG};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
};

pub(super) fn filename(name: &str) -> String {
    let safe = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .replace(['\0', ':'], "_");
    match safe.trim() {
        "" | "." | ".." => "attachment".into(),
        s => s.into(),
    }
}
fn directory(app: &AppHandle) -> Result<PathBuf> {
    app.path()
        .download_dir()
        .map_err(|e| Error::Io(std::io::Error::other(e)))
}
fn partial(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!(".seevon-{id}.part"))
}
fn cache(app: &AppHandle) -> PathBuf {
    app.state::<AppState>()
        .ctx
        .paths
        .cache_dir
        .join("transfers")
}
pub(super) async fn cleanup(app: &AppHandle, id: &str) {
    if let Ok(dir) = directory(app) {
        let _ = fs::remove_file(partial(&dir, id)).await;
    }
    let _ = fs::remove_file(cache(app).join(id)).await;
    let _ = fs::remove_file(cache(app).join(format!("{id}.tmp"))).await;
}
pub(super) fn recover(app: &AppHandle) -> Vec<Spec> {
    let Ok(entries) = std::fs::read_dir(cache(app)) else {
        return vec![];
    };
    let Ok(dir) = directory(app) else {
        return vec![];
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().into_string().ok()?;
            Uuid::parse_str(&id).ok()?;
            let mut s: Spec = serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
            if s.row.id != id || s.row.upload {
                return None;
            }
            let part = partial(&dir, &id);
            if s.input.is_empty() {
                let _ = std::fs::remove_file(part);
                let _ = std::fs::remove_file(entry.path());
                return None;
            }
            s.row.phase = Paused;
            s.row.name = filename(&s.row.name);
            if s.original.is_empty() {
                s.original = s.row.name.clone();
            }
            s.original = filename(&s.original);
            s.row.sent = std::fs::symlink_metadata(part)
                .ok()
                .filter(|m| m.is_file())
                .map_or(0, |m| m.len());
            s.row.speed = 0;
            Some(s)
        })
        .collect()
}
fn record(s: &Spec) -> Result<Vec<u8>> {
    let mut saved = s.clone();
    // Never persist a signed URL. Only the cleanup marker survives for transient links.
    let stable = reqwest::Url::parse(&saved.input).is_ok_and(|url| {
        url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.query_pairs().all(|(key, value)| match key.as_ref() {
                "version" | "modificationDate" => value.bytes().all(|b| b.is_ascii_digit()),
                "api" => value == "v2",
                _ => false,
            })
    });
    if !stable {
        saved.input.clear();
    }
    Ok(serde_json::to_vec(&saved)?)
}
pub(super) fn save_pending(app: &AppHandle, s: &Spec) -> Result<()> {
    let dir = cache(app);
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("{}.tmp", s.row.id));
    std::fs::write(&tmp, record(s)?)?;
    std::fs::rename(tmp, dir.join(&s.row.id))?;
    Ok(())
}
async fn checkpoint(app: &AppHandle, s: &Spec) -> Result<()> {
    let dir = cache(app);
    fs::create_dir_all(&dir).await?;
    let tmp = dir.join(format!("{}.tmp", s.row.id));
    fs::write(&tmp, record(s)?).await?;
    fs::rename(tmp, dir.join(&s.row.id)).await?;
    Ok(())
}
fn range_total(header: &str, offset: u64) -> Option<u64> {
    let (range, total) = header.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let total = total.parse::<u64>().ok()?;
    (start.parse::<u64>().ok()? == offset
        && end.parse::<u64>().ok()?.checked_add(1)? == total
        && total > offset)
        .then_some(total)
}
// On volumes without hard links, claim an unused name before streaming the copy.
async fn copy_exclusive(part: &Path, path: &Path) -> std::io::Result<()> {
    let mut input = fs::File::open(part).await?;
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .await?;
    let result = async {
        tokio::io::copy(&mut input, &mut output).await?;
        output.flush().await?;
        output.sync_all().await
    }
    .await;
    if result.is_err() {
        drop(output);
        let _ = fs::remove_file(path).await;
    }
    result
}
async fn publish(dir: &Path, part: &Path, name: &str) -> Result<PathBuf> {
    publish_using(dir, part, name, true).await
}
async fn publish_using(dir: &Path, part: &Path, name: &str, mut can_link: bool) -> Result<PathBuf> {
    let (stem, ext) = name
        .rfind('.')
        .filter(|i| *i > 0)
        .map_or((name, ""), |i| name.split_at(i));
    for n in 0u64.. {
        let path = if n == 0 {
            dir.join(name)
        } else {
            dir.join(format!("{stem} ({n}){ext}"))
        };
        if can_link {
            match fs::hard_link(part, &path).await {
                Ok(()) => return Ok(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => can_link = false,
            }
        }
        match copy_exclusive(part, &path).await {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    unreachable!()
}
const CHECKPOINT_BYTES: u64 = 8 * 1024 * 1024;
fn digest(hash: &Sha256) -> String {
    format!("{:x}", hash.clone().finalize())
}

// Only append to the same handle whose prefix we read. Never trust file length alone.
async fn verified_prefix(part: &Path, s: &Spec) -> Result<Option<(fs::File, Sha256, u64)>> {
    let Some((len, expected)) = &s.prefix else {
        return Ok(None);
    };
    if s.etag.is_none() || *len == 0 || (s.row.total != 0 && *len >= s.row.total) {
        return Ok(None);
    }
    let Ok(meta) = fs::symlink_metadata(part).await else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() < *len {
        return Ok(None);
    }
    let mut file = fs::OpenOptions::new()
        .read(true)
        .append(true)
        .open(part)
        .await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata().await?;
        if opened.dev() != meta.dev() || opened.ino() != meta.ino() || opened.nlink() != 1 {
            return Ok(None);
        }
    }
    let mut hash = Sha256::new();
    let mut left = *len;
    let mut buf = vec![0u8; 128 * 1024];
    while left > 0 {
        let size = left.min(buf.len() as u64) as usize;
        let n = file.read(&mut buf[..size]).await?;
        if n == 0 {
            return Ok(None);
        }
        hash.update(&buf[..n]);
        left -= n as u64;
    }
    if digest(&hash) != *expected {
        return Ok(None);
    }
    // A process exit may leave bytes beyond the last committed checkpoint.
    if meta.len() > *len {
        file.set_len(*len).await?;
    }
    Ok(Some((file, hash, *len)))
}
impl Work {
    async fn save_prefix(
        &self,
        s: &mut Spec,
        file: &mut fs::File,
        hash: &Sha256,
        sent: u64,
    ) -> Result<()> {
        file.flush().await?;
        s.prefix = Some((sent, digest(hash)));
        checkpoint(&self.app, s).await?;
        self.update((), |j| {
            j.spec.prefix = s.prefix.clone();
            ((), false)
        });
        Ok(())
    }

    pub(super) async fn download(&self, stop: &mut watch::Receiver<bool>) -> Result<PathBuf> {
        let mut s = self.spec.clone();
        let service = s.row.service;
        let dir = directory(&self.app)?;
        fs::create_dir_all(&dir).await?;
        let part = partial(&dir, &s.row.id);
        let c = connection(&self.ctx, &s)?;
        if !s.input.starts_with(&format!("{}/", c.base_url)) {
            return Err(Error::InvalidUrl(String::new()));
        }
        let mut verified = tokio::select! {
            _=stop.changed()=>return Err(Error::Other("已中断".into())),
            result=verified_prefix(&part,&s)=>result?,
        };
        let offset = verified.as_ref().map_or(0, |(_, _, n)| *n);
        if s.owner.is_none() {
            s.owner = tokio::select! {
                _=stop.changed()=>return Err(Error::Other("已中断".into())),
                result=tokio::time::timeout(std::time::Duration::from_secs(3),owner(service,&c))=>result.ok().flatten(),
            };
            self.update((), |j| {
                j.spec.owner = s.owner.clone();
                ((), false)
            });
        }
        let c = connection(&self.ctx, &s)?;
        let resume = s
            .etag
            .as_deref()
            .filter(|_| offset > 0 && (s.row.total == 0 || offset < s.row.total))
            .map(|tag| (offset, tag));
        checkpoint(&self.app, &s).await?;
        let response = tokio::select! {
            _=stop.changed()=>return Err(Error::Other("已中断".into())),
            response=self.ctx.attachment_response(c,service,&s.input,resume)=>response,
        };
        let mut response = match response {
            Err(Error::Http { status: 416, .. }) if resume.is_some() => {
                tokio::select! {
                    _=stop.changed()=>return Err(Error::Other("已中断".into())),
                    response=self.ctx.attachment_response(connection(&self.ctx, &s)?, service, &s.input, None)=>response?,
                }
            }
            other => other?,
        };
        let tag = response
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .filter(|t| t.starts_with('"') && t.ends_with('"'))
            .map(String::from);
        let (mut sent, total) = if response.status() == reqwest::StatusCode::PARTIAL_CONTENT {
            let len = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| range_total(v, offset));
            let Some(len) = len else {
                return Err(Error::Other("服务器返回的续传范围不符，请重新下载".into()));
            };
            if resume.is_none()
                || (s.row.total > 0 && s.row.total != len)
                || tag.as_ref().is_some_and(|t| Some(t) != s.etag.as_ref())
            {
                return Err(Error::Other(
                    "服务器返回的续传范围或版本不符，请重新下载".into(),
                ));
            }
            (offset, len)
        } else {
            (0, response.content_length().unwrap_or_default())
        };
        let (mut file, mut hash) = if sent == 0 {
            drop(verified.take());
            if fs::symlink_metadata(&part).await.is_ok() {
                fs::remove_file(&part).await?;
            }
            s.etag = tag;
            s.prefix = None;
            (
                fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&part)
                    .await?,
                Sha256::new(),
            )
        } else {
            let (file, hash, _) = verified
                .take()
                .ok_or_else(|| Error::Other("临时文件未通过校验".into()))?;
            (file, hash)
        };
        s.row.total = total;
        checkpoint(&self.app, &s).await?;
        self.update((), |j| {
            j.spec.etag = s.etag.clone();
            j.spec.prefix = s.prefix.clone();
            j.sample = (Instant::now(), sent);
            ((), false)
        });
        self.progress(sent, total);
        loop {
            // Abort network waits promptly, but never abandon a partially written disk operation.
            let chunk = tokio::select! {
                biased;
                _=stop.changed()=>{
                    self.save_prefix(&mut s,&mut file,&hash,sent).await?;
                    return Err(Error::Other("已中断".into()))
                },
                chunk=response.chunk()=>chunk?,
            };
            let Some(chunk) = chunk else { break };
            file.write_all(&chunk).await?;
            hash.update(&chunk);
            sent += chunk.len() as u64;
            if s.etag.is_some()
                && sent.saturating_sub(s.prefix.as_ref().map_or(0, |p| p.0)) >= CHECKPOINT_BYTES
            {
                self.save_prefix(&mut s, &mut file, &hash, sent).await?;
            }
            self.progress(sent, total);
        }
        if total > 0 && sent != total {
            return Err(Error::Other("接收的文件长度不完整".into()));
        }
        let saving = self.update(false, |j| {
            if j.spec.row.phase != Running {
                return (false, false);
            }
            j.spec.row.phase = Saving;
            j.spec.row.total = sent;
            (true, true)
        });
        if !saving {
            return Err(Error::Other("已中断".into()));
        }
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        if offset > 0 && fingerprint(&part).await? != digest(&hash) {
            return Err(Error::Other(
                "续传文件在下载期间发生变化，请重新下载".into(),
            ));
        }
        publish(&dir, &part, &s.original).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checkpoint_drops_signed_urls_but_preserves_stable_downloads() {
        let mut spec = Spec::new(
            Service::Jira,
            "APP-1",
            "file".into(),
            "https://example.org/file?key=private".into(),
            "hash".into(),
            false,
        );
        let data = String::from_utf8(record(&spec).unwrap()).unwrap();
        assert!(!data.contains("private"));
        spec.input = "https://example.org/file".into();
        let restored: Spec = serde_json::from_slice(&record(&spec).unwrap()).unwrap();
        assert_eq!(restored.input, spec.input);
    }
    #[test]
    fn only_accept_complete_matching_tail() {
        assert_eq!(range_total("bytes 5-9/10", 5), Some(10));
        for h in ["bytes 0-9/10", "bytes 5-7/10", "bytes 5-9/*", "bytes 5-9/9"] {
            assert_eq!(range_total(h, 5), None)
        }
    }
    #[tokio::test]
    async fn concurrent_publication_does_not_overwrite() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&dir).await.unwrap();
        let part = dir.join("temp");
        fs::write(&part, b"new").await.unwrap();
        fs::write(dir.join("a.zip"), b"old").await.unwrap();
        let name = filename("../../a.zip");
        let (a, b) = tokio::join!(publish(&dir, &part, &name), publish(&dir, &part, &name));
        assert_ne!(a.unwrap(), b.unwrap());
        assert_eq!(fs::read(dir.join("a.zip")).await.unwrap(), b"old");
        assert_eq!(fs::read(dir.join("a (2).zip")).await.unwrap(), b"new");
        fs::remove_dir_all(dir).await.unwrap();
    }

    #[tokio::test]
    async fn resume_validates_the_committed_prefix_and_rejects_equal_size_edits() {
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let mut s = Spec::new(
            Service::Jira,
            "A",
            "x".into(),
            "url".into(),
            "a".into(),
            false,
        );
        s.etag = Some("\"v1\"".into());
        s.prefix = Some((4, format!("{:x}", Sha256::digest(b"good"))));
        fs::write(&path, b"goodtrail").await.unwrap();
        let (mut file, _, offset) = verified_prefix(&path, &s).await.unwrap().unwrap();
        assert_eq!(offset, 4);
        file.write_all(b"tail").await.unwrap();
        file.flush().await.unwrap();
        drop(file);
        assert_eq!(fs::read(&path).await.unwrap(), b"goodtail");
        for bytes in ["oops", "bad"] {
            fs::write(&path, bytes).await.unwrap();
            assert!(verified_prefix(&path, &s).await.unwrap().is_none());
        }
        fs::remove_file(&path).await.unwrap();
    }
    #[tokio::test]
    async fn copy_fallback_is_exclusive_and_preserves_old_file() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&dir).await.unwrap();
        let part = dir.join("part");
        fs::write(&part, b"new").await.unwrap();
        fs::write(dir.join("report.pdf"), b"old").await.unwrap();
        let saved = publish_using(&dir, &part, "report.pdf", false)
            .await
            .unwrap();
        assert_eq!(saved, dir.join("report (1).pdf"));
        assert_eq!(fs::read(saved).await.unwrap(), b"new");
        assert_eq!(fs::read(dir.join("report.pdf")).await.unwrap(), b"old");
        fs::remove_dir_all(dir).await.unwrap();
    }
}
