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
    Disconnected,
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
    #[serde(default)]
    batch_counts: Option<BatchCounts>,
    #[serde(default)]
    can_rebind: bool,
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
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    original: String,
    #[serde(default)]
    prefix: Option<(u64, String)>,
    #[serde(skip)]
    editor: Option<(String, String)>,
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
            owner: None,
            original: name.clone(),
            prefix: None,
            editor: None,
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
                batch_counts: None,
                can_rebind: false,
            },
            account,
            input,
            mime: String::new(),
            etag: None,
        }
    }
}

// Each job retains the batch counters even if completed siblings are cleared or evicted.
#[derive(Clone, Default, Serialize, Deserialize)]
struct BatchCounts {
    done: usize,
    failed: usize,
    cancelled: usize,
}
impl BatchCounts {
    fn change(&mut self, phase: Phase, add: bool) {
        let count = match phase {
            Done => &mut self.done,
            Failed | Uncertain => &mut self.failed,
            Cancelled => &mut self.cancelled,
            _ => return,
        };
        if add {
            *count += 1
        } else {
            *count = count.saturating_sub(1)
        }
    }
}
impl Spec {
    fn redownload(&self) -> Self {
        let mut next = Self::new(
            self.row.service,
            &self.row.source,
            self.original.clone(),
            self.input.clone(),
            self.account.clone(),
            false,
        );
        next.row.attachment_id = self.row.attachment_id.clone();
        next.owner = self.owner.clone();
        next
    }
    fn same_download(&self, other: &Self) -> bool {
        !self.row.upload
            && self.row.service == other.row.service
            && self.account == other.account
            && self.input == other.input
            && (self.row.active() || self.row.phase == Paused)
    }
}
struct Job {
    counts: Option<Arc<Mutex<BatchCounts>>>,
    spec: Spec,
    path: Option<PathBuf>,
    signal: Option<watch::Sender<bool>>,
    reply: Option<oneshot::Sender<Result<Vec<Attachment>>>>,
    sample: (Instant, u64),
}
impl Job {
    fn expire_speed(&mut self) -> bool {
        let row = &mut self.spec.row;
        let stale = row.phase == Running && row.speed > 0 && self.sample.0.elapsed().as_secs() >= 2;
        if stale {
            row.speed = 0;
        }
        stale
    }

    fn snapshot(&self, current: bool) -> Option<Row> {
        let mut r = self.spec.row.clone();
        if !current {
            if r.upload || !matches!(r.phase, Paused | Failed) {
                return None;
            }
            r.phase = Disconnected;
            r.can_rebind = self.spec.owner.is_some();
            r.name = "原连接的下载".into();
            r.source.clear();
            r.attachment_id.clear();
            r.sent = 0;
            r.total = 0;
            r.ended = 0;
            r.speed = 0;
            r.error = if self.spec.owner.is_some() {
                "连接已变更，核验原账号后可恢复".into()
            } else {
                "无法验证原账号，请切回原连接或清理".into()
            };
        }
        r.batch_counts = self.counts.as_ref().map(|c| c.lock().unwrap().clone());
        Some(r)
    }

    fn new(spec: Spec) -> Self {
        Self {
            spec,
            counts: None,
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
pub(crate) fn account(c: &ServiceContext) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("{}\0{}", c.base_url, c.token))
    )
}
fn changed_connection() -> Error {
    Error::Other("企业连接已更改，已停止操作，请返回原连接重试".into())
}
pub(crate) fn bound(ctx: &AppContext, service: Service, expected: &str) -> Result<ServiceContext> {
    let c = ctx.context(service)?;
    require_account(c, expected)
}
fn require_account(c: ServiceContext, expected: &str) -> Result<ServiceContext> {
    if account(&c) != expected {
        return Err(changed_connection());
    }
    Ok(c)
}
fn connection(ctx: &AppContext, s: &Spec) -> Result<ServiceContext> {
    bound(ctx, s.row.service, &s.account)
}

#[derive(Deserialize)]
pub struct EditorFiles {
    session: String,
    paths: Vec<String>,
}

pub async fn editor_client(
    app: &AppHandle,
    ctx: &AppContext,
    key: &str,
    editor: Option<EditorFiles>,
) -> Result<seevon_jira::JiraClient> {
    let c = ctx.context(Service::Jira)?;
    let acc = account(&c);
    if let Some(files) = editor {
        uploads(
            app,
            Service::Jira,
            key,
            files.paths.into_iter().map(Into::into).collect(),
            UploadMode::Editor(files.session),
            &acc,
        )
        .await?;
        bound(ctx, Service::Jira, &acc)?;
    }
    Ok(seevon_jira::JiraClient::new(c.http, c.base_url, c.token))
}
async fn fingerprint(path: &Path) -> Result<String> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path).await?;
    if !file.metadata().await?.is_file() {
        return Err(Error::Other("请选择文件".into()));
    }
    let mut buf = vec![0; 128 * 1024];
    let mut hash = Sha256::new();
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn same_edit(
    spec: &Spec,
    service: Service,
    source: &str,
    acc: &str,
    path: &str,
    editor: &Option<(String, String)>,
) -> bool {
    editor.is_some()
        && spec.account == acc
        && spec.row.service == service
        && spec.row.source == source
        && spec.input == path
        && &spec.editor == editor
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
            .filter_map(|j| {
                j.snapshot(
                    accounts
                        .iter()
                        .any(|(s, a)| *s == j.spec.row.service && a == &j.spec.account),
                )
            })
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
        if let Some(old) = q.jobs.iter().find(|j| j.spec.same_download(&spec)) {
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
#[derive(PartialEq)]
pub enum UploadMode {
    Background,
    Editor(String),
    CreatedIssue,
}
pub async fn uploads(
    app: &AppHandle,
    service: Service,
    source: &str,
    files: Vec<FileInput>,
    mode: UploadMode,
    acc: &str,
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
    let ctx = &app.state::<AppState>().ctx;
    bound(ctx, service, acc)?;
    let mut prepared = Vec::new();
    for file in files {
        let edit = if let UploadMode::Editor(session) = &mode {
            if prepared
                .iter()
                .any(|(f, _): &(FileInput, _)| f.path == file.path)
            {
                continue;
            }
            Some((session.clone(), fingerprint(Path::new(&file.path)).await?))
        } else {
            None
        };
        prepared.push((file, edit));
    }
    bound(ctx, service, acc)?;
    let batch = Uuid::new_v4().to_string();
    let counts = Arc::new(Mutex::new(BatchCounts::default()));
    let mut replies = Vec::new();
    {
        let tasks = app.state::<Transfers>();
        let mut q = tasks.0.lock().unwrap();
        if q.jobs.iter().any(|j| {
            (j.spec.row.active() || j.spec.row.phase == Uncertain)
                && prepared
                    .iter()
                    .any(|(file, edit)| same_edit(&j.spec, service, source, acc, &file.path, edit))
        }) {
            return Err(Error::Other(
                "附件仍在上传或结果待确认，请先在文件传输中核对".into(),
            ));
        }
        for (file, edit) in prepared {
            if edit.is_some() {
                let matches = |j: &Job| same_edit(&j.spec, service, source, acc, &file.path, &edit);
                if q.jobs
                    .iter()
                    .any(|j| matches(j) && j.spec.row.phase == Done)
                {
                    continue;
                }
                q.jobs.retain(|j| !matches(j) || j.spec.row.phase != Failed);
            }
            let mut spec = Spec::new(service, source, file.name, file.path, acc.to_owned(), true);
            spec.row.linked = edit.is_some();
            spec.editor = edit;
            spec.mime = file.mime;
            spec.row.batch = batch.clone();

            let mut job = Job::new(spec);
            job.counts = Some(counts.clone());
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
        &account(&app.state::<AppState>().ctx.context(service)?),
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
                let monitor = work.clone();
                let run = work.run(rx);
                tokio::pin!(run);
                loop {
                    tokio::select! {
                        _=&mut run=>break,
                        _=tokio::time::sleep(std::time::Duration::from_secs(1))=>{
                            monitor.update((),|j|{
                                let stale=j.expire_speed();
                                ((),stale)
                            });
                        }
                    }
                }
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
        let path = Path::new(&self.spec.input);
        if let Some((_, digest)) = &self.spec.editor
            && fingerprint(path).await? != *digest
        {
            return Err(Error::Other("排队期间文件内容已更改，请重新提交".into()));
        }
        let c = connection(&self.ctx, &self.spec)?;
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
            if let Some(counts) = &j.counts {
                counts.lock().unwrap().change(phase, true);
            }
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

// Reassociation is opt-in and requires a stable server-side user ID on the original host.
async fn owner(service: Service, c: &ServiceContext) -> Option<String> {
    let key = match service {
        Service::Jira => seevon_jira::JiraClient::new(c.http.clone(), &c.base_url, &c.token)
            .get_path("/rest/api/2/myself")
            .await
            .ok()?["key"]
            .as_str()?
            .to_owned(),
        Service::Confluence => {
            seevon_confluence::ConfluenceClient::new(c.http.clone(), &c.base_url, &c.token)
                .me()
                .await
                .ok()?
                .0
        }
        _ => return None,
    };
    if key.trim().is_empty() {
        return None;
    }
    Some(owner_id(service, &c.base_url, &key))
}
fn owner_id(service: Service, base: &str, key: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("{}\0{}\0{}", service.key(), base, key))
    )
}
async fn detached_action(
    app: &AppHandle,
    ctx: &AppContext,
    tasks: &Transfers,
    id: &str,
    action: &str,
) -> Result<()> {
    let spec = {
        let mut q = tasks.0.lock().unwrap();
        let pos = q
            .jobs
            .iter()
            .position(|j| {
                j.spec.row.id == id
                    && !j.spec.row.upload
                    && matches!(j.spec.row.phase, Paused | Failed)
                    && connection(ctx, &j.spec).is_err()
            })
            .ok_or_else(changed_connection)?;
        if action == "discard" {
            q.jobs.remove(pos);
            q.changed(app);
            None
        } else {
            Some(q.jobs[pos].spec.clone())
        }
    };
    let Some(mut s) = spec else {
        download::cleanup(app, id).await;
        return Ok(());
    };
    let c = ctx.context(s.row.service)?;
    if s.owner.is_none()
        || !s.input.starts_with(&format!("{}/", c.base_url))
        || owner(s.row.service, &c).await != s.owner
    {
        return Err(Error::Other(
            "无法确认是原站点的同一账号，请检查登录状态".into(),
        ));
    }
    let mut q = tasks.0.lock().unwrap();
    let j = q
        .jobs
        .iter_mut()
        .find(|j| {
            j.spec.row.id == id
                && j.spec.account == s.account
                && j.spec.row.phase == s.row.phase
                && j.signal.is_none()
        })
        .ok_or_else(changed_connection)?;
    s.account = account(&c);
    connection(ctx, &s)?;
    if s.row.phase == Paused {
        download::save_pending(app, &s)?;
    }
    j.spec = s;
    q.changed(app);
    Ok(())
}

#[tauri::command]
pub async fn transfer_action(
    app: AppHandle,
    tasks: State<'_, Transfers>,
    state: State<'_, AppState>,
    id: String,
    action: String,
) -> Result<()> {
    if action == "rebind" || action == "discard" {
        return detached_action(&app, &state.ctx, &tasks, &id, &action).await;
    }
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
        connection(&state.ctx, &q.jobs[pos].spec)?;
        if action == "retry" && !q.jobs[pos].spec.row.upload {
            let old = &q.jobs[pos].spec;
            if let Some(duplicate) = q
                .jobs
                .iter()
                .find(|j| j.spec.row.id != id && j.spec.same_download(old))
            {
                let target = duplicate.spec.row.id.clone();
                drop(q);
                transfer_show(app.clone(), target);
                return Ok(());
            }
            if old.row.phase == Done {
                let spec = old.redownload();
                download::save_pending(&app, &spec)?;
                q.jobs.push(Job::new(spec));
                q.changed(&app);
                drop(q);
                pump(&app);
                return Ok(());
            }
            if matches!(old.row.phase, Failed | Cancelled) {
                download::save_pending(&app, old)?;
            }
        }
        let j = &mut q.jobs[pos];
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
                if let Some(counts) = &j.counts {
                    counts.lock().unwrap().change(Cancelled, true);
                }
                cleanup = !r.upload;
                r.phase = if cleanup { Cancelling } else { Cancelled };
                r.sent = 0;
                r.ended = chrono::Utc::now().timestamp_millis();
            }
            ("resume", Paused) | ("retry", Failed | Cancelled) if !r.linked => {
                if let Some(counts) = &j.counts {
                    counts.lock().unwrap().change(r.phase, false);
                }
                if r.phase != Paused {
                    j.spec.prefix = None;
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
                if let Some(counts) = &j.counts {
                    let mut c = counts.lock().unwrap();
                    c.change(Uncertain, false);
                    c.change(Done, true);
                }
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

    #[tokio::test]
    async fn edit_retries_require_identical_content_and_session() {
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        tokio::fs::write(&path, b"first").await.unwrap();
        let hash = fingerprint(&path).await.unwrap();
        let mut j = job(true, Done, 1);
        j.spec.editor = Some(("edit1".into(), hash.clone()));
        let matches = |session: &str, digest: String| {
            same_edit(
                &j.spec,
                Service::Jira,
                "A-1",
                "account",
                "private",
                &Some((session.into(), digest)),
            )
        };
        assert!(matches("edit1", hash.clone()));
        assert!(!matches("edit2", hash));
        tokio::fs::write(&path, b"other").await.unwrap();
        assert!(!matches("edit1", fingerprint(&path).await.unwrap()));
        tokio::fs::remove_file(path).await.unwrap();
    }
    #[test]
    fn operation_rejects_switched_host_or_token() {
        let client = |base: &str, token: &str| ServiceContext {
            base_url: base.into(),
            token: token.into(),
            session_cookie: None,
            http: reqwest::Client::new(),
            transfer_http: reqwest::Client::new(),
        };
        let saved = account(&client("https://one", "first"));
        assert!(require_account(client("https://one", "first"), &saved).is_ok());
        assert!(require_account(client("https://two", "first"), &saved).is_err());
        assert!(require_account(client("https://one", "other"), &saved).is_err());
    }
    #[test]
    fn reassociation_is_site_service_and_identity_specific() {
        let id = owner_id(Service::Jira, "one", "u1");
        assert_ne!(id, owner_id(Service::Jira, "two", "u1"));
        assert_ne!(id, owner_id(Service::Jira, "one", "u2"));
        assert_ne!(id, owner_id(Service::Confluence, "one", "u1"));
        let mut paused = job(false, Paused, 2);
        paused.spec.row.sent = 55;
        let masked = paused.snapshot(false).unwrap();
        assert!(masked.source.is_empty() && masked.sent == 0 && !masked.can_rebind);
        assert_ne!(masked.name, paused.spec.row.name);
        paused.spec.owner = Some(id);
        assert!(paused.snapshot(false).unwrap().can_rebind);
        assert!(job(true, Failed, 1).snapshot(false).is_none());
    }
    #[test]
    fn redownload_preserves_original_name_and_completed_record() {
        let mut original = job(false, Done, 1);
        original.spec.row.name = "file (1)".into();
        original.path = Some("file (1)".into());
        let next = original.spec.redownload();
        assert_ne!(next.row.id, original.spec.row.id);
        assert_eq!(next.row.name, "file");
        assert_eq!(next.row.phase, Queued);
        assert!(next.same_download(&original.spec));
        assert_eq!(original.spec.row.phase, Done);
        assert!(original.path.is_some());
    }
    #[test]
    fn batch_counts_survive_history_clear_and_retry() {
        let mut q = Queue::default();
        let counts = Arc::new(Mutex::new(BatchCounts::default()));
        for phase in [Done, Failed] {
            let mut j = job(true, phase, 1);
            j.counts = Some(counts.clone());
            counts.lock().unwrap().change(phase, true);
            q.jobs.push(j);
        }
        q.jobs.retain(|j| j.spec.row.phase != Done);
        counts.lock().unwrap().change(Failed, false);
        counts.lock().unwrap().change(Done, true);
        let summary = q.jobs[0].snapshot(true).unwrap().batch_counts.unwrap();
        assert_eq!((summary.done, summary.failed), (2, 0));
    }
    #[test]
    fn idle_connection_does_not_display_the_last_speed() {
        let mut j = job(false, Running, 0);
        j.spec.row.speed = 55;
        assert!(!j.expire_speed());
        j.sample.0 -= std::time::Duration::from_secs(3);
        assert!(j.expire_speed());
        assert_eq!(j.spec.row.speed, 0);
    }
}
