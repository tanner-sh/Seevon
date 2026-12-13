use super::*;
use reqwest::header::{CONTENT_RANGE, ETAG};
use tokio::{fs, io::AsyncWriteExt};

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
    std::fs::write(dir.join(&s.row.id), record(s)?)?;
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
async fn publish(dir: &Path, part: &Path, name: &str) -> Result<PathBuf> {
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
        match fs::hard_link(part, &path).await {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    unreachable!()
}
impl Work {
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
        let offset = fs::symlink_metadata(&part)
            .await
            .ok()
            .filter(|m| m.is_file())
            .map_or(0, |m| m.len());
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
        if sent == 0 && fs::symlink_metadata(&part).await.is_ok() {
            fs::remove_file(&part).await?;
        }
        let mut file = fs::OpenOptions::new()
            .create_new(sent == 0)
            .write(true)
            .append(sent > 0)
            .open(&part)
            .await?;
        if sent == 0 {
            s.etag = tag;
        }
        s.row.total = total;
        checkpoint(&self.app, &s).await?;
        self.update((), |j| {
            j.spec.etag = s.etag.clone();
            j.sample = (Instant::now(), sent);
            ((), false)
        });
        self.progress(sent, total);
        loop {
            // Abort network waits promptly, but never abandon a partially written disk operation.
            let chunk = tokio::select! {
                biased;
                _=stop.changed()=>{
                    file.flush().await?;
                    return Err(Error::Other("已中断".into()))
                },
                chunk=response.chunk()=>chunk?,
            };
            let Some(chunk) = chunk else { break };
            file.write_all(&chunk).await?;
            sent += chunk.len() as u64;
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
        publish(&dir, &part, &s.row.name).await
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
}
