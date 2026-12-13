//! 操作系统级安全沙箱、同 UID 本地 IPC 防提权护栏与防 `EBUSY` 进程组监督器（PRD §11.4 / §15 / SEC-02）。

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use seevon_core::{AppPaths, Error, Result};
use tokio::process::{Child, Command};
use uuid::Uuid;

/// 沙箱强隔离要求级别（Fail-Closed：若当前平台缺失强制沙箱工具且 `require_os_sandbox = true`，拒绝启动）。
#[derive(Clone, Debug)]
pub struct SandboxPolicy {
    pub app_paths: AppPaths,
    pub workspace_root: PathBuf,
    pub git_common_dir: Option<PathBuf>,
    pub extra_read_paths: Vec<PathBuf>,
    pub extra_write_paths: Vec<PathBuf>,
    pub read_only_workspace: bool,
    pub allow_network: bool,
    pub require_os_sandbox: bool,
    pub env_overrides: BTreeMap<String, String>,
}

impl SandboxPolicy {
    pub fn for_workspace(app_paths: AppPaths, workspace_root: PathBuf) -> Self {
        Self {
            app_paths,
            workspace_root,
            git_common_dir: None,
            extra_read_paths: Vec::new(),
            extra_write_paths: Vec::new(),
            read_only_workspace: false,
            allow_network: true,
            require_os_sandbox: cfg!(target_os = "macos"),
            env_overrides: BTreeMap::new(),
        }
    }

    /// 返回当前操作系统可用的强制沙箱后端名称；不可用时返回 `None`。
    pub fn available_os_sandbox_backend() -> Option<&'static str> {
        #[cfg(target_os = "macos")]
        {
            if Path::new("/usr/bin/sandbox-exec").is_file() {
                return Some("macos-seatbelt");
            }
            None
        }
        #[cfg(target_os = "linux")]
        {
            for candidate in ["/usr/bin/bwrap", "/bin/bwrap"] {
                if Path::new(candidate).is_file() {
                    return Some("linux-bwrap");
                }
            }
            None
        }
        #[cfg(windows)]
        {
            Some("windows-job-restricted")
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        {
            None
        }
    }

    /// 收集所有同 UID 严禁被子 Agent 或测试脚本读取/连接的宿主机敏感文件与目录（PRD §11.4 / SEC-02）。
    /// 注意在 macOS 与 `SEEVON_HOME` 模式下 `config_dir` 与 `data_dir` 共享同一父目录，
    /// 因此按精确敏感数据库、凭据文件与缓存 IPC 端点拉黑，确保不阻断同父目录下 `<data_dir>/worktrees/<task>` 的 `getcwd` 路径遍历。
    pub fn denied_sensitive_paths(&self) -> Vec<PathBuf> {
        let mut out = vec![
            self.app_paths.ipc_endpoint_file(),
            self.app_paths.ipc_socket_path(),
            self.app_paths.daemon_meta_file(),
            self.app_paths.daemon_socket_path(),
            self.app_paths.config_file(),
            self.app_paths.dev_credentials_file(),
            self.app_paths.config_dir.join("credentials.json"),
            self.app_paths.config_dir.join("agent-credentials.json"),
            self.app_paths.config_dir.join("web-sessions.json"),
            self.app_paths.data_dir.join("backups"),
            PathBuf::from("/var/run/docker.sock"),
            PathBuf::from("/private/var/run/docker.sock"),
        ];
        for db in [
            self.app_paths.workspace_db(),
            self.app_paths.jira_index_db(),
            self.app_paths.wiki_index_db(),
            self.app_paths.data_dir.join("activity.db"),
        ] {
            out.push(db.clone());
            out.push(append_suffix(&db, "-wal"));
            out.push(append_suffix(&db, "-shm"));
            out.push(append_suffix(&db, "-journal"));
        }
        if let Ok(entries) = std::fs::read_dir(&self.app_paths.config_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(name) = p.file_name().and_then(|n| n.to_str())
                    && ((name.starts_with("web-sessions") && name.ends_with(".json"))
                        || name.ends_with("credentials.json"))
                {
                    out.push(p);
                }
            }
        }
        if let Some(home) = dirs::home_dir() {
            out.push(home.join(".ssh"));
            out.push(home.join(".gnupg"));
            out.push(home.join(".aws"));
            out.push(home.join(".docker"));
            out.push(home.join("Library").join("Keychains"));
        }
        out
    }

    /// 生成 macOS Seatbelt (`sandbox-exec -p`) SBPL 规则：
    /// 注意 SBPL 采用“后声明规则覆盖先声明规则”语义，因此将硬性敏感路径封禁置于末尾以确保不可绕过。
    pub fn build_macos_seatbelt_profile(&self, external_tmpdir: &Path) -> String {
        let mut sb = String::from("(version 1)\n(allow default)\n");

        // 限制写范围：仅放行受控工作区（非只读模式）、独立外部 TMPDIR、系统设备空洞与显式附加写路径（如 CLI 会话状态目录）
        sb.push_str("(deny file-write*)\n");
        for dev in [
            "/dev/null",
            "/dev/tty",
            "/dev/dtracehelper",
            "/dev/urandom",
            "/dev/random",
        ] {
            sb.push_str(&format!(
                "(allow file-write* (literal \"{}\"))\n",
                escape_sbpl(dev)
            ));
        }
        for p in expand_canonical_variants(external_tmpdir) {
            sb.push_str(&format!(
                "(allow file-write* (subpath \"{}\"))\n",
                escape_sbpl(&p)
            ));
        }
        if !self.read_only_workspace {
            for p in expand_canonical_variants(&self.workspace_root) {
                sb.push_str(&format!(
                    "(allow file-write* (subpath \"{}\"))\n",
                    escape_sbpl(&p)
                ));
            }
        }
        if let Some(ref git_common) = self.git_common_dir
            && !self.read_only_workspace
        {
            for p in expand_canonical_variants(git_common) {
                sb.push_str(&format!(
                    "(allow file-write* (subpath \"{}\"))\n",
                    escape_sbpl(&p)
                ));
            }
        }
        for extra in &self.extra_write_paths {
            for p in expand_canonical_variants(extra) {
                sb.push_str(&format!(
                    "(allow file-write* (subpath \"{}\"))\n",
                    escape_sbpl(&p)
                ));
            }
        }

        // 网络出站门禁
        if !self.allow_network {
            sb.push_str("(deny network-outbound (remote ip))\n");
        }

        // 硬性禁止修改仓库 `.git/hooks` 与 `.git/config`（防止 Git Hook 持久化代码执行劫持）
        let mut git_dirs = vec![self.workspace_root.join(".git")];
        if let Some(ref common) = self.git_common_dir {
            git_dirs.push(common.clone());
        }
        for gd in git_dirs {
            for p in expand_canonical_variants(&gd.join("hooks")) {
                sb.push_str(&format!(
                    "(deny file-write* (subpath \"{}\"))\n",
                    escape_sbpl(&p)
                ));
            }
            for p in expand_canonical_variants(&gd.join("config")) {
                sb.push_str(&format!(
                    "(deny file-write* (literal \"{}\"))\n",
                    escape_sbpl(&p)
                ));
            }
        }

        // 最高优先级黑名单（L3）：封禁同 UID IPC 令牌/Socket、主数据库、Seevon 凭据目录、SSH 私钥、钥匙串与 Docker Socket
        for denied in self.denied_sensitive_paths() {
            for p in expand_canonical_variants(&denied) {
                let esc = escape_sbpl(&p);
                sb.push_str(&format!(
                    "(deny file-read* file-write* (subpath \"{esc}\"))\n"
                ));
                sb.push_str(&format!(
                    "(deny file-read* file-write* (literal \"{esc}\"))\n"
                ));
            }
        }
        for sock_variant in expand_canonical_variants(&self.app_paths.ipc_socket_path()) {
            let esc = escape_sbpl(&sock_variant);
            sb.push_str(&format!(
                "(deny network-outbound (remote unix-socket (path-literal \"{esc}\")))\n"
            ));
        }
        for docker_sock in ["/var/run/docker.sock", "/private/var/run/docker.sock"] {
            sb.push_str(&format!(
                "(deny network-outbound (remote unix-socket (path-literal \"{docker_sock}\")))\n"
            ));
        }

        sb
    }
}

/// 进程组与外部临时目录监督器：确保取消、超时或卸载 Worktree 前整棵子孙进程树被 `SIGKILL` 彻底回收（防 `EBUSY`）。
pub struct ProcessGroupSupervisor {
    external_tmpdir: PathBuf,
    pgids: Mutex<HashSet<i32>>,
}

impl ProcessGroupSupervisor {
    pub fn new(cache_dir: &Path, scope_id: &str) -> Result<Self> {
        let safe_scope: String = scope_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(48)
            .collect();
        let tmp = cache_dir
            .join("exec-tmp")
            .join(format!("{safe_scope}-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700));
        }
        Ok(Self {
            external_tmpdir: tmp,
            pgids: Mutex::new(HashSet::new()),
        })
    }

    pub fn external_tmpdir(&self) -> &Path {
        &self.external_tmpdir
    }

    /// 构建经过环境变量净化、强制禁用 Git Hooks、绑定外部 `TMPDIR`、独立进程组与 OS 沙箱包裹的 `tokio::process::Command`。
    pub fn build_sandboxed_command(
        &self,
        program: &Path,
        args: &[String],
        policy: &SandboxPolicy,
    ) -> Result<Command> {
        if policy.require_os_sandbox && SandboxPolicy::available_os_sandbox_backend().is_none() {
            return Err(Error::PolicyDenied(
                "当前运行环境缺少操作系统强制沙箱支持（Fail-Closed），已阻断不可信命令执行".into(),
            ));
        }

        #[cfg(target_os = "macos")]
        let mut cmd = if Path::new("/usr/bin/sandbox-exec").is_file() {
            let profile = policy.build_macos_seatbelt_profile(&self.external_tmpdir);
            let mut c = Command::new("/usr/bin/sandbox-exec");
            c.arg("-p").arg(profile).arg(program).args(args);
            c
        } else {
            let mut c = Command::new(program);
            c.args(args);
            c
        };

        #[cfg(target_os = "linux")]
        let mut cmd = if let Some(bwrap) = ["/usr/bin/bwrap", "/bin/bwrap"]
            .into_iter()
            .find(|p| Path::new(p).is_file())
        {
            let mut c = Command::new(bwrap);
            c.args([
                "--die-with-parent",
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
            ]);
            c.arg("--bind")
                .arg(&self.external_tmpdir)
                .arg(&self.external_tmpdir);
            if policy.read_only_workspace {
                c.arg("--ro-bind")
                    .arg(&policy.workspace_root)
                    .arg(&policy.workspace_root);
            } else {
                c.arg("--bind")
                    .arg(&policy.workspace_root)
                    .arg(&policy.workspace_root);
            }
            for extra in &policy.extra_write_paths {
                if extra.exists() {
                    c.arg("--bind").arg(extra).arg(extra);
                }
            }
            if !policy.allow_network {
                c.arg("--unshare-net");
            }
            // 将敏感目录遮蔽为空 tmpfs，阻断同 UID IPC 与凭据读取
            if policy.app_paths.cache_dir.exists() {
                c.arg("--tmpfs").arg(&policy.app_paths.cache_dir);
                c.arg("--bind")
                    .arg(&self.external_tmpdir)
                    .arg(&self.external_tmpdir);
            }
            if policy.app_paths.config_dir.exists() {
                c.arg("--tmpfs").arg(&policy.app_paths.config_dir);
            }
            c.arg("--").arg(program).args(args);
            c
        } else {
            let mut c = Command::new(program);
            c.args(args);
            c
        };

        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let mut cmd = {
            let mut c = Command::new(program);
            c.args(args);
            c
        };

        cmd.current_dir(&policy.workspace_root);
        apply_sanitized_env(&mut cmd, &self.external_tmpdir, &policy.env_overrides);

        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        cmd.kill_on_drop(true);
        Ok(cmd)
    }

    pub fn spawn_sandboxed(
        &self,
        program: &Path,
        args: &[String],
        policy: &SandboxPolicy,
        piped_stdio: bool,
    ) -> Result<Child> {
        let mut cmd = self.build_sandboxed_command(program, args, policy)?;
        if piped_stdio {
            cmd.stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
        } else {
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
        }
        let child = cmd
            .spawn()
            .map_err(|e| Error::Other(format!("启动受控子进程 {} 失败：{e}", program.display())))?;
        if let Some(pid) = child.id() {
            self.pgids.lock().unwrap().insert(pid as i32);
        }
        Ok(child)
    }

    /// 在受控沙箱与独立进程组中执行一次性结构化命令并实施超时强杀。
    pub async fn run_bounded_command(
        &self,
        program: &Path,
        args: &[String],
        policy: &SandboxPolicy,
        timeout: Duration,
    ) -> Result<BoundedCommandOutput> {
        let started = std::time::Instant::now();
        let child = self.spawn_sandboxed(program, args, policy, false)?;
        let pid = child.id().map(|p| p as i32);

        match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Ok(Ok(out)) => {
                if let Some(p) = pid {
                    kill_process_group_best_effort(p);
                    self.pgids.lock().unwrap().remove(&p);
                }
                Ok(BoundedCommandOutput {
                    exit_code: out.status.code().unwrap_or(-1),
                    stdout: truncate_utf8(&out.stdout, 128 * 1024),
                    stderr: truncate_utf8(&out.stderr, 128 * 1024),
                    duration_ms: started.elapsed().as_millis() as u64,
                    timed_out: false,
                })
            }
            Ok(Err(e)) => {
                if let Some(p) = pid {
                    kill_process_group_best_effort(p);
                    self.pgids.lock().unwrap().remove(&p);
                }
                Err(Error::Io(e))
            }
            Err(_) => {
                if let Some(p) = pid {
                    kill_process_group_best_effort(p);
                    self.pgids.lock().unwrap().remove(&p);
                }
                Ok(BoundedCommandOutput {
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: format!(
                        "命令执行超过超时上限（{}s），已强制终止整棵进程树",
                        timeout.as_secs()
                    ),
                    duration_ms: started.elapsed().as_millis() as u64,
                    timed_out: true,
                })
            }
        }
    }

    /// 强杀当前监督器登记的全部活跃进程组并清理外部临时目录。
    pub fn kill_all_and_cleanup(&self) {
        let tracked: Vec<i32> = self.pgids.lock().unwrap().drain().collect();
        for pgid in tracked {
            kill_process_group_best_effort(pgid);
        }
        let _ = std::fs::remove_dir_all(&self.external_tmpdir);
    }
}

impl Drop for ProcessGroupSupervisor {
    fn drop(&mut self) {
        self.kill_all_and_cleanup();
    }
}

#[derive(Clone, Debug)]
pub struct BoundedCommandOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
    pub timed_out: bool,
}

fn apply_sanitized_env(
    cmd: &mut Command,
    external_tmpdir: &Path,
    overrides: &BTreeMap<String, String>,
) {
    cmd.env_clear();
    const SAFE_PASSTHROUGH_KEYS: &[&str] = &[
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TERM",
        "SHELL",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "SYSTEMROOT",
        "COMSPEC",
        "PATHEXT",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
    ];
    for key in SAFE_PASSTHROUGH_KEYS {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    // 强制将子进程临时目录导向工作区外部，杜绝遗留句柄锁死 Worktree
    cmd.env("TMPDIR", external_tmpdir);
    cmd.env("TMP", external_tmpdir);
    cmd.env("TEMP", external_tmpdir);
    cmd.env("CI", "1");
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    // 强制覆盖 Git hooksPath 为 /dev/null，阻断恶意仓库 `.git/hooks` 自动执行
    cmd.env("GIT_CONFIG_COUNT", "1");
    cmd.env("GIT_CONFIG_KEY_0", "core.hooksPath");
    cmd.env("GIT_CONFIG_VALUE_0", "/dev/null");

    for (k, v) in overrides {
        if is_safe_override_env_key(k) {
            cmd.env(k, v);
        }
    }
}

pub fn is_safe_override_env_key(key: &str) -> bool {
    let upper = key.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return false;
    }
    !matches!(
        upper.as_str(),
        "LD_PRELOAD"
            | "LD_LIBRARY_PATH"
            | "DYLD_INSERT_LIBRARIES"
            | "DYLD_LIBRARY_PATH"
            | "GIT_CONFIG_COUNT"
            | "GIT_CONFIG_KEY_0"
            | "GIT_CONFIG_VALUE_0"
            | "GIT_SSH_COMMAND"
            | "GIT_EXEC_PATH"
            | "SEEVON_CREDENTIALS_FILE"
            | "SEEVON_JIRA_TOKEN"
            | "SEEVON_CONFLUENCE_TOKEN"
            | "SEEVON_WIKI_TOKEN"
            | "SEEVON_GITLAB_TOKEN"
    )
}

pub fn kill_process_group_best_effort(pgid: i32) {
    if pgid <= 1 {
        return;
    }
    #[cfg(unix)]
    unsafe {
        let _ = libc::killpg(pgid, libc::SIGKILL);
        let _ = libc::kill(pgid, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pgid.to_string()])
            .output();
    }
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// 解析路径及其符号链接规范化变体（处理 macOS `/var -> /private/var`、`/tmp -> /private/tmp` 映射）。
fn expand_canonical_variants(path: &Path) -> Vec<String> {
    let mut variants = Vec::new();
    let raw = path.to_string_lossy().to_string();
    if !raw.is_empty() {
        variants.push(raw.clone());
    }
    if let Ok(canon) = std::fs::canonicalize(path) {
        let c = canon.to_string_lossy().to_string();
        if !variants.contains(&c) {
            variants.push(c);
        }
    } else {
        // 目标文件尚未创建时，规范化其最近存在的祖先目录并拼接剩余相对段
        let mut cur = Some(path);
        let mut tail = Vec::new();
        while let Some(p) = cur {
            if let Ok(canon_anc) = std::fs::canonicalize(p) {
                let mut rebuilt = canon_anc;
                for comp in tail.iter().rev() {
                    rebuilt.push(comp);
                }
                let s = rebuilt.to_string_lossy().to_string();
                if !variants.contains(&s) {
                    variants.push(s);
                }
                break;
            }
            if let Some(name) = p.file_name() {
                tail.push(name.to_os_string());
            }
            cur = p.parent();
        }
    }
    variants
}

fn escape_sbpl(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn truncate_utf8(bytes: &[u8], max_bytes: usize) -> String {
    if bytes.len() <= max_bytes {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let slice = &bytes[..max_bytes];
    format!("{}…\n[已截断超长输出]", String::from_utf8_lossy(slice))
}
