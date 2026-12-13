//! Desktop-owned queue. Webviews can disappear without dropping a running request.
mod download;
use crate::state::AppState;
use seevon_application::{AppContext, context::ServiceContext};
use seevon_core::{Error, Result, Service};
use seevon_jira::Attachment;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Queued,
    Running,
    Saving,
    Pausing,
    Paused,
    Cancelling,
    Cancelled,
    Done,
    Failed,
    Uncertain,
}
use Phase::*;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    id: String,
    batch: String,
    attempt: u32,
    service: Service,
    source: String,
    name: String,
    upload: bool,
    phase: Phase,
    sent: u64,
    total: u64,
    speed: u64,
    error: String,
    ended: i64,
    linked: bool,
    #[serde(default)]
    attachment_id: String,
}
impl Row {
    fn active(&self) -> bool {
        matches!(self.phase, Queued | Running | Saving | Pausing | Cancelling)
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Spec {
    row: Row,
    account: String,
    input: String,
    mime: String,
    etag: Option<String>,
}
impl Spec {
    fn new(
        service: Service,
        source: &str,
        name: String,
        input: String,
        account: String,
        upload: bool,
    ) -> Self {
        let id = Uuid::new_v4().to_string();
        Self {
            row: Row {
                id: id.clone(),
                batch: id,
                attempt: 0,
                service,
                source: source.into(),
                name,
                upload,
                phase: Queued,
                sent: 0,
                total: 0,
                speed: 0,
                error: String::new(),
                ended: 0,
                linked: false,
                attachment_id: String::new(),
            },
            account,
            input,
            mime: String::new(),
            etag: None,
        }
    }
}
struct Job {
    spec: Spec,
    path: Option<PathBuf>,
    signal: Option<watch::Sender<bool>>,
    reply: Option<oneshot::Sender<Result<Vec<Attachment>>>>,
    sample: (Instant, u64),
}
impl Job {
    fn new(spec: Spec) -> Self {
        Self {
            spec,
            path: None,
            signal: None,
            reply: None,
            sample: (Instant::now(), 0),
        }
    }
}
#[derive(Default)]
struct Queue {
    jobs: Vec<Job>,
    version: u64,
}
impl Queue {
    fn changed(&mut self, app: &AppHandle) {
        self.version += 1;
        let _ = app.emit("transfers-changed", self.version);
    }
    fn next(&mut self, upload: bool) -> Option<&mut Job> {
        let limit = if upload { 1 } else { 2 };
        if self
            .jobs
            .iter()
            .filter(|j| j.spec.row.upload == upload && j.signal.is_some())
            .count()
            >= limit
        {
            return None;
        }
        self.jobs
            .iter_mut()
            .find(|j| j.spec.row.upload == upload && j.spec.row.phase == Queued)
    }
    fn trim(&mut self) {
        let mut times: Vec<_> = self
            .jobs
            .iter()
            .filter(|j| matches!(j.spec.row.phase, Done | Cancelled))
            .map(|j| j.spec.row.ended)
            .collect();
        if times.len() > 100 {
            times.sort_unstable();
            let cutoff = times[times.len() - 100];
            let mut extra = 100 - times.iter().filter(|t| **t > cutoff).count();
            self.jobs.retain(|j| {
                let r = &j.spec.row;
                if !matches!(r.phase, Done | Cancelled) || r.ended > cutoff {
                    return true;
                }
                if r.ended == cutoff && extra > 0 {
                    extra -= 1;
                    return true;
                }
                false
            });
        }
    }
}
#[derive(Default)]
pub struct Transfers(Mutex<Queue>);
impl Transfers {
    pub fn count(&self) -> usize {
        self.0
            .lock()
            .unwrap()
            .jobs
            .iter()
            .filter(|j| j.spec.row.active())
            .count()
    }
    pub fn load(app: &AppHandle) -> Self {
        let jobs = download::recover(app).into_iter().map(Job::new).collect();
        Self(Mutex::new(Queue { jobs, version: 1 }))
    }
}
fn account(c: &ServiceContext) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("{}\0{}", c.base_url, c.token))
    )
}
fn connection(ctx: &AppContext, s: &Spec) -> Result<ServiceContext> {
    let c = ctx.context(s.row.service)?;
    if account(&c) != s.account {
        return Err(Error::Other("连接已更改，请使用原账号".into()));
    }
    Ok(c)
}
#[tauri::command]
pub async fn transfer_list(
    state: State<'_, AppState>,
    tasks: State<'_, Transfers>,
) -> Result<(u64, Vec<Row>)> {
    let accounts: Vec<_> = Service::ALL
        .into_iter()
        .filter_map(|s| state.ctx.context(s).ok().map(|c| (s, account(&c))))
        .collect();
    let q = tasks.0.lock().unwrap();
    Ok((
        q.version,
        q.jobs
            .iter()
            .filter(|j| {
                accounts
                    .iter()
                    .any(|(s, a)| *s == j.spec.row.service && a == &j.spec.account)
            })
            .map(|j| j.spec.row.clone())
            .collect(),
    ))
}
#[tauri::command]
pub fn transfer_show(app: AppHandle, id: String) {
    crate::tray::show_main(&app);
    let _ = app.emit_to("main", "show-transfers", id);
}
#[tauri::command]
pub async fn transfer_download(
    app: AppHandle,
    state: State<'_, AppState>,
    attachment_id: Option<String>,
    service: Service,
    source: String,
    name: String,
    url: String,
) -> Result<(String, bool)> {
    let c = state.ctx.context(service)?;
    let url = state.ctx.resolve_url(service, &url)?;
    let tasks = app.state::<Transfers>();
    let mut spec = Spec::new(
        service,
        &source,
        download::filename(&name),
        url,
        account(&c),
        false,
    );
    // Rich HTML previews can supply a URL as their synthetic ID.
    spec.row.attachment_id = attachment_id
        .filter(|v| {
            v.len() <= 128
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        .unwrap_or_default();
    let id = spec.row.id.clone();
    {
        let mut q = tasks.0.lock().unwrap();
        if let Some(old) = q.jobs.iter().find(|j| {
            !j.spec.row.upload
                && j.spec.row.service == service
                && j.spec.account == spec.account
                && j.spec.input == spec.input
                && (j.spec.row.active() || j.spec.row.phase == Paused)
        }) {
            return Ok((old.spec.row.id.clone(), true));
        }
        download::save_pending(&app, &spec)?;
        q.jobs.push(Job::new(spec));
        q.changed(&app);
    }
    pump(&app);
    Ok((id, false))
}

pub struct FileInput {
    pub path: String,
    pub name: String,
    pub mime: String,
}
impl From<String> for FileInput {
    fn from(path: String) -> Self {
        let name = Path::new(&path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mime = mime_guess::from_path(&path)
            .first_or_octet_stream()
            .to_string();
        Self { path, name, mime }
    }
}
#[derive(Clone, Copy, PartialEq)]
pub enum UploadMode {
    Background,
    Editor,
    CreatedIssue,
}
pub async fn uploads(
    app: &AppHandle,
    service: Service,
    source: &str,
    files: Vec<FileInput>,
    mode: UploadMode,
) -> Result<Vec<Attachment>> {
    if source.is_empty()
        || !source.bytes().all(|b| {
            b.is_ascii_digit()
                || (service == Service::Jira
                    && (b.is_ascii_alphabetic() || matches!(b, b'-' | b'_')))
        })
        || service == Service::Gitlab
    {
        return Err(Error::Other("无法识别附件目标".into()));
    }
    if files.is_empty() {
        return Ok(vec![]);
    }
    let linked = mode == UploadMode::Editor;
    let acc = account(&app.state::<AppState>().ctx.context(service)?);
    let batch = Uuid::new_v4().to_string();
    let mut replies = Vec::new();
    {
        let tasks = app.state::<Transfers>();
        let mut q = tasks.0.lock().unwrap();
        if linked {
            // Editor resubmission must not silently replay uncertain writes.
            if q.jobs.iter().any(|j| {
                j.spec.account == acc
                    && j.spec.row.service == service
                    && j.spec.row.source == source
                    && j.spec.row.linked
                    && (j.spec.row.active() || j.spec.row.phase == Uncertain)
                    && files.iter().any(|f| f.path == j.spec.input)
            }) {
                return Err(Error::Other(
                    "附件仍在上传或结果待确认，请先在文件传输中核对".into(),
                ));
            }
        }
        for file in files {
            if linked {
                let matches = |j: &Job| {
                    j.spec.account == acc
                        && j.spec.row.service == service
                        && j.spec.row.source == source
                        && j.spec.row.linked
                        && j.spec.input == file.path
                };
                if q.jobs
                    .iter()
                    .any(|j| matches(j) && j.spec.row.phase == Done)
                {
                    continue;
                }
                q.jobs.retain(|j| !matches(j) || j.spec.row.phase != Failed);
            }
            let mut spec = Spec::new(service, source, file.name, file.path, acc.clone(), true);
            spec.mime = file.mime;
            spec.row.batch = batch.clone();
            spec.row.linked = linked;
            let mut job = Job::new(spec);
            if mode != UploadMode::Background {
                let (tx, rx) = oneshot::channel();
                job.reply = Some(tx);
                replies.push(rx);
            }
            q.jobs.push(job);
        }
        q.changed(app);
    }
    pump(app);
    let mut added = vec![];
    let mut failures = Vec::new();
    for rx in replies {
        match rx.await.map_err(|_| Error::Other("上传已中断".into()))? {
            Ok(files) => added.extend(files),
            Err(e) => failures.push(e.to_string()),
        }
    }
    if failures.is_empty() {
        Ok(added)
    } else {
        Err(Error::Other(failures.join("；")))
    }
}
#[tauri::command]
pub async fn transfer_upload(
    app: AppHandle,
    service: Service,
    source: String,
    paths: Vec<String>,
) -> Result<()> {
    uploads(
        &app,
        service,
        &source,
        paths.into_iter().map(Into::into).collect(),
        UploadMode::Background,
    )
    .await
    .map(|_| ())
}

fn pump(app: &AppHandle) {
    let tasks = app.state::<Transfers>();
    let mut q = tasks.0.lock().unwrap();
    for upload in [false, true] {
        while let Some(j) = q.next(upload) {
            let (tx, rx) = watch::channel(false);
            j.signal = Some(tx);
            j.spec.row.phase = Running;
            j.spec.row.attempt += 1;
            j.sample = (Instant::now(), j.spec.row.sent);
            let work = Work {
                app: app.clone(),
                ctx: app.state::<AppState>().ctx.clone(),
                spec: j.spec.clone(),
            };
            q.changed(app);
            tauri::async_runtime::spawn(async move {
                work.run(rx).await;
            });
        }
    }
}
#[derive(Clone)]
struct Work {
    app: AppHandle,
    ctx: Arc<AppContext>,
    spec: Spec,
}
impl Work {
    fn update<T>(&self, stale: T, f: impl FnOnce(&mut Job) -> (T, bool)) -> T {
        let tasks = self.app.state::<Transfers>();
        let mut q = tasks.0.lock().unwrap();
        let Some(job) = q.jobs.iter_mut().find(|j| {
            j.spec.row.id == self.spec.row.id
                && j.spec.row.attempt == self.spec.row.attempt
                && j.signal.is_some()
        }) else {
            return stale;
        };
        let (result, notify) = f(job);
        if notify {
            q.changed(&self.app)
        }
        result
    }
    fn progress(&self, sent: u64, total: u64) {
        self.update((), |j| {
            let r = &mut j.spec.row;
            let elapsed = j.sample.0.elapsed().as_secs_f64();
            if !matches!(r.phase, Running | Saving) {
                return ((), false);
            }
            let notify = elapsed >= 0.25 || r.total != total || sent == total;
            r.sent = sent;
            r.total = total;
            if elapsed >= 0.25 {
                r.speed = (sent.saturating_sub(j.sample.1) as f64 / elapsed) as u64;
                j.sample = (Instant::now(), sent);
            }
            if r.upload && sent == total {
                r.phase = Saving;
            }
            ((), notify)
        })
    }
    async fn upload(&self) -> Result<Vec<Attachment>> {
        let r = &self.spec.row;
        let c = connection(&self.ctx, &self.spec)?;
        let path = Path::new(&self.spec.input);
        let len = tokio::fs::metadata(path).await?.len();
        self.progress(0, len);
        let work = self.clone();
        let report = move |sent, total| work.progress(sent, total);
        if r.service == Service::Jira {
            seevon_jira::JiraClient::new(c.transfer_http, c.base_url, c.token)
                .upload_attachment_with_progress(&r.source, path, report)
                .await
        } else {
            seevon_confluence::ConfluenceClient::new(c.transfer_http, c.base_url, c.token)
                .attach_file_with_progress(&r.source, &r.name, &self.spec.mime, path, report)
                .await?;
            Ok(vec![])
        }
    }
    async fn run(self, mut stop: watch::Receiver<bool>) {
        let r = &self.spec.row;
        let mut path = None;
        let result = if r.upload {
            self.upload().await
        } else {
            self.download(&mut stop).await.map(|p| {
                path = Some(p);
                vec![]
            })
        };
        let phase = self.update(Cancelled, |j| {
            let row = &mut j.spec.row;
            let phase = match row.phase {
                Pausing => Paused,
                Cancelling => Cancelled,
                _ => match &result {
                    Ok(_) => Done,
                    Err(e) if r.upload && ambiguous(e) => Uncertain,
                    Err(_) => Failed,
                },
            };
            if row.phase == Running {
                row.phase = Saving;
            }
            (phase, false)
        });
        if !r.upload && phase != Paused {
            download::cleanup(&self.app, &r.id).await;
        }
        self.update((), |j| {
            let row = &mut j.spec.row;
            row.phase = phase;
            if phase == Done && row.upload {
                row.sent = row.total;
            }
            row.ended = chrono::Utc::now().timestamp_millis();
            row.speed = 0;
            if let Some(p) = path {
                row.name = p.file_name().unwrap().to_string_lossy().into_owned();
                j.path = Some(p);
            }
            if let Err(e) = &result {
                row.error = match phase {
                    Uncertain => "上传结果待确认，请先核对目标附件".into(),
                    Failed => message(e),
                    _ => String::new(),
                };
            }
            if phase == Cancelled {
                row.sent = 0;
            }
            if let Some(tx) = j.reply.take() {
                let _ = tx
                    .send(result.map_err(|_| Error::Other(format!("{}：{}", row.name, row.error))));
            }
            j.signal = None;
            ((), true)
        });
        self.app.state::<Transfers>().0.lock().unwrap().trim();
        pump(&self.app);
    }
}
fn ambiguous(e: &Error) -> bool {
    matches!(e,Error::Network(n) if !n.is_connect()&&!n.is_builder())
        || matches!(
            e,
            Error::Http {
                status: 500..=599,
                ..
            } | Error::Json(_)
        )
}
fn message(e: &Error) -> String {
    match e {
        Error::Http { status, .. } => format!("服务器返回 HTTP {status}"),
        Error::Forbidden { .. } => "没有访问权限".into(),
        Error::InvalidUrl(_) => "附件地址已失效".into(),
        Error::Io(err) if err.kind() == std::io::ErrorKind::StorageFull => {
            "磁盘空间不足，请释放空间后重试".into()
        }
        _ => e.to_string(),
    }
}

#[tauri::command]
pub async fn transfer_action(
    app: AppHandle,
    tasks: State<'_, Transfers>,
    state: State<'_, AppState>,
    id: String,
    action: String,
) -> Result<()> {
    let mut cleanup = false;
    {
        let mut q = tasks.0.lock().unwrap();
        if action == "clear" {
            q.jobs
                .retain(|j| j.spec.row.phase != Done || connection(&state.ctx, &j.spec).is_err());
            q.changed(&app);
            return Ok(());
        }
        let pos = q
            .jobs
            .iter()
            .position(|j| j.spec.row.id == id)
            .ok_or_else(|| Error::Other("传输记录已移除".into()))?;
        let j = &mut q.jobs[pos];
        connection(&state.ctx, &j.spec)?;
        let r = &mut j.spec.row;
        match (action.as_str(), r.phase) {
            ("cancel", Running) | ("pause", Running) if !r.upload => {
                r.phase = if action == "pause" {
                    Pausing
                } else {
                    Cancelling
                };
                if let Some(stop) = &j.signal {
                    let _ = stop.send(true);
                }
            }
            ("cancel", Queued | Paused) if !r.linked => {
                if let Some(tx) = j.reply.take() {
                    let _ = tx.send(Err(Error::Other(format!("{} 已取消", r.name))));
                }
                cleanup = !r.upload;
                r.phase = if cleanup { Cancelling } else { Cancelled };
                r.sent = 0;
                r.ended = chrono::Utc::now().timestamp_millis();
            }
            ("resume", Paused) | ("retry", Failed | Cancelled) | ("retry", Done)
                if !r.linked && !(r.upload && r.phase == Done) =>
            {
                if r.phase != Paused {
                    r.sent = 0;
                    j.spec.etag = None;
                }
                r.phase = Queued;
                r.error.clear();
                r.ended = 0;
                j.path = None;
                let job = q.jobs.remove(pos);
                q.jobs.push(job);
            }
            ("verified", Uncertain) if r.upload => {
                r.phase = Done;
                r.sent = r.total;
                r.error.clear();
                r.ended = chrono::Utc::now().timestamp_millis();
            }
            ("remove", Failed | Uncertain | Done | Cancelled) => {
                q.jobs.remove(pos);
            }
            ("reveal", Done) if !r.upload => {
                let path = j
                    .path
                    .as_ref()
                    .filter(|p| p.is_file())
                    .ok_or_else(|| Error::Other("文件已移动或删除，请重新下载".into()))?;
                return app
                    .opener()
                    .reveal_item_in_dir(path)
                    .map_err(|e| Error::Other(e.to_string()));
            }
            _ => return Err(Error::Other("任务状态已变化，请刷新后重试".into())),
        }
        q.trim();
        q.changed(&app);
    }
    if cleanup {
        download::cleanup(&app, &id).await;
        let mut q = tasks.0.lock().unwrap();
        if let Some(job) = q.jobs.iter_mut().find(|j| j.spec.row.id == id) {
            job.spec.row.phase = Cancelled;
        }
        q.trim();
        q.changed(&app);
    }
    pump(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn job(upload: bool, phase: Phase, ended: i64) -> Job {
        let mut spec = Spec::new(
            Service::Jira,
            "A-1",
            "file".into(),
            "private".into(),
            "account".into(),
            upload,
        );
        spec.row.phase = phase;
        spec.row.ended = ended;
        Job::new(spec)
    }
    #[test]
    fn scheduler_uses_separate_fifo_limits_and_releases_a_paused_slot() {
        let mut q = Queue::default();
        for upload in [true, true, false, false, false] {
            q.jobs.push(job(upload, Queued, 0));
        }
        for (up, index) in [(false, 2), (true, 0), (false, 3)] {
            let expected = q.jobs[index].spec.row.id.clone();
            let j = q.next(up).unwrap();
            assert_eq!(j.spec.row.id, expected);
            j.signal = Some(watch::channel(false).0);
            j.spec.row.phase = Running;
        }
        assert!(q.next(true).is_none());
        assert!(q.next(false).is_none());
        q.jobs[2].spec.row.phase = Paused;
        q.jobs[2].signal = None;
        let expected = q.jobs[4].spec.row.id.clone();
        assert_eq!(q.next(false).unwrap().spec.row.id, expected);
    }
    #[test]
    fn history_retains_unresolved_jobs_and_latest_hundred() {
        let mut q = Queue::default();
        for n in (0..110).rev() {
            q.jobs.push(job(false, Done, n));
        }
        for phase in [Failed, Running, Queued, Uncertain, Paused] {
            q.jobs.push(job(true, phase, 0));
        }
        q.trim();
        assert_eq!(q.jobs.len(), 105);
        assert!(
            q.jobs
                .iter()
                .all(|j| j.spec.row.phase != Done || j.spec.row.ended >= 10)
        );
    }
    #[test]
    fn public_snapshot_omits_paths_and_credentials() {
        let j = job(true, Queued, 0);
        let payload = serde_json::to_string(&j.spec.row).unwrap();
        assert!(!payload.contains("private") && !payload.contains("account"));
        assert!(ambiguous(&Error::Http {
            status: 502,
            body: String::new()
        }));
        assert!(!ambiguous(&Error::Http {
            status: 413,
            body: String::new()
        }));
    }
}
