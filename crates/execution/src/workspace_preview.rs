//! Local-only workspace inspection. No fetch, checkout, index refresh or initialization.
use std::path::{Path, PathBuf};

use seevon_core::{Error, Result};
use serde::Serialize;

use crate::worktree::git_base_command;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryPreview {
    pub root: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub default_branch: Option<String>,
    pub dirty: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspacePreview {
    pub path: PathBuf,
    pub container: bool,
    pub repositories: Vec<RepositoryPreview>,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub project_guides: Vec<&'static str>,
}

/// Only advertise known names under this directory. Never open the files,
/// follow document links, or search parent directories and sibling projects.
async fn project_guides(root: &Path) -> Vec<&'static str> {
    let mut guides = Vec::new();
    for name in ["AGENTS.md", "PRODUCT.md"] {
        if tokio::fs::symlink_metadata(root.join(name))
            .await
            .is_ok_and(|m| m.is_file())
        {
            guides.push(name);
        }
    }
    for dir in ["docs", "docs/agents"] {
        if !tokio::fs::symlink_metadata(root.join(dir))
            .await
            .is_ok_and(|m| m.is_dir())
        {
            return guides;
        }
    }
    for name in ["docs/agents/ui.md", "docs/agents/verification.md"] {
        if tokio::fs::symlink_metadata(root.join(name))
            .await
            .is_ok_and(|m| m.is_file())
        {
            guides.push(name);
        }
    }
    guides
}

fn directory(path: &Path) -> Result<PathBuf> {
    let path = path
        .canonicalize()
        .map_err(|e| Error::Other(format!("无法访问目录 {}：{e}", path.display())))?;
    if !path.is_dir() {
        return Err(Error::Other(format!("请选择文件夹：{}", path.display())));
    }
    Ok(path)
}

async fn inspect_git(root: PathBuf, details: bool) -> Result<RepositoryPreview> {
    let read = |args: &[&str]| {
        let mut cmd = git_base_command(&root);
        cmd.env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("LC_ALL", "C")
            .args(["-c", "core.fsmonitor=false"])
            .args(args)
            .kill_on_drop(true);
        async move {
            let out = tokio::time::timeout(std::time::Duration::from_secs(8), cmd.output())
                .await
                .map_err(|_| Error::Other("Git 目录检查超时".into()))?
                .map_err(|e| Error::Other(format!("无法运行 Git：{e}")))?;
            Ok::<_, Error>(
                out.status
                    .success()
                    .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()),
            )
        }
    };
    let top = read(&["rev-parse", "--show-toplevel"])
        .await?
        .ok_or_else(|| {
            Error::Other(format!(
                "无法确认 Git 工作树，请检查权限和仓库状态：{}",
                root.display()
            ))
        })?;
    if directory(Path::new(&top))? != root {
        return Err(Error::Other(format!(
            "Git 根目录不匹配：{}",
            root.display()
        )));
    }
    let head = read(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await?;
    let (branch, default_branch, dirty) = if details {
        let branch = read(&["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
        let default_branch = read(&["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])
            .await?
            .and_then(|s| s.strip_prefix("refs/remotes/origin/").map(str::to_owned));
        let dirty = read(&[
            "status",
            "--porcelain=v1",
            "--untracked-files=normal",
            "--ignore-submodules=all",
        ])
        .await?
        .map(|s| !s.is_empty());
        (branch, default_branch, dirty)
    } else {
        (None, None, None)
    };
    Ok(RepositoryPreview {
        root,
        branch,
        head,
        default_branch,
        dirty,
    })
}

fn enclosing_root(path: &Path) -> Result<Option<&Path>> {
    for parent in path.ancestors() {
        match std::fs::symlink_metadata(parent.join(".git")) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(Error::Other("不支持符号链接形式的 .git".into()));
            }
            Ok(_) => return Ok(Some(parent)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

/// Used at submission too. A missing repository must never fall back to a writable folder.
pub async fn resolve_repository(path: &Path) -> Result<(RepositoryPreview, PathBuf)> {
    let path = directory(path)?;
    let Some(root) = enclosing_root(&path)? else {
        if let Ok(preview) = preview_workspace(&path).await
            && !preview.repositories.is_empty()
        {
            if preview.repositories.len() == 1 {
                let only = &preview.repositories[0].root;
                let name = only
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("子仓库");
                return Err(Error::Other(format!(
                    "目录未绑定 Git 仓库。检测到唯一子仓库 {name}（{}），请直接选择该子仓库，或清空目录使用临时沙箱。",
                    only.display()
                )));
            }
            let names: Vec<String> = preview
                .repositories
                .iter()
                .take(4)
                .map(|r| {
                    r.root
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("子仓库")
                        .to_string()
                })
                .collect();
            let suffix = if preview.repositories.len() > 4 {
                format!(" 等 {} 个子仓库", preview.repositories.len())
            } else {
                String::new()
            };
            return Err(Error::Other(format!(
                "目录未绑定 Git 仓库。检测到子仓库：{}{}。请选择单个子仓库、创建多仓库任务组或清空目录使用临时沙箱。",
                names.join("、"),
                suffix
            )));
        }
        return Err(Error::Other(
            "目录未绑定 Git 仓库。请选择子仓库、创建多仓库任务组或清空目录使用临时沙箱。".into(),
        ));
    };
    let sub = path.strip_prefix(root).expect("ancestor").to_path_buf();
    if sub
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
    {
        return Err(Error::Other("不能在 Git 元数据目录运行任务".into()));
    }
    let repo = inspect_git(root.to_owned(), false).await?;
    let head = repo
        .head
        .as_deref()
        .ok_or_else(|| Error::Other(format!("仓库尚无可用提交：{}", root.display())))?;
    if !sub.as_os_str().is_empty() {
        let object = format!(
            "{head}:{}",
            sub.to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        );
        let out = git_base_command(root)
            .env("GIT_NO_LAZY_FETCH", "1")
            .args(["cat-file", "-t", &object])
            .output()
            .await?;
        if !out.status.success() || out.stdout != b"tree\n" {
            return Err(Error::Other(
                "当前提交中没有所选子目录，请选择已提交的目录".into(),
            ));
        }
    }
    Ok((repo, sub))
}

pub async fn preview_workspace(path: &Path) -> Result<WorkspacePreview> {
    let path = directory(path)?;
    let mut repositories = Vec::new();
    let mut warnings = Vec::new();
    let mut candidates = Vec::new();
    let enclosing = enclosing_root(&path)?;
    if let Some(root) = enclosing {
        if path
            .strip_prefix(root)
            .expect("ancestor")
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
        {
            return Err(Error::Other("不能在 Git 元数据目录运行任务".into()));
        }
        repositories.push(inspect_git(root.to_owned(), true).await?);
    } else {
        let mut entries = tokio::fs::read_dir(&path).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.')
                || matches!(
                    name.as_ref(),
                    "node_modules"
                        | "target"
                        | "dist"
                        | "out"
                        | "logs"
                        | "build"
                        | "vendor"
                        | "__pycache__"
                )
            {
                continue;
            }
            let child = entry.path();
            match entry.file_type().await {
                Ok(ft) if ft.is_dir() => (),
                Ok(_) => continue,
                Err(e) => {
                    warnings.push(format!("无法检查 {name}：{e}"));
                    continue;
                }
            }
            match tokio::fs::symlink_metadata(child.join(".git")).await {
                Ok(m) if m.is_dir() || m.is_file() => (),
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    warnings.push(format!("无法检查 {name}：{e}"));
                    continue;
                }
                _ => continue,
            }
            candidates.push(child);
        }
        candidates.sort();
        if candidates.len() > 32 {
            candidates.truncate(32);
            warnings.push("候选目录较多，仅检查前 32 项，其余请单独选择".into());
        }
        for child in candidates {
            match inspect_git(child.clone(), true).await {
                Ok(repo) => repositories.push(repo),
                Err(e) => warnings.push(format!("{}：{e}", child.display())),
            }
        }
    }
    let container = enclosing.is_none() && !repositories.is_empty();
    Ok(WorkspacePreview {
        project_guides: project_guides(&path).await,
        path,
        repositories,
        warnings,
        container,
    })
}
