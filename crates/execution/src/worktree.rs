//! 三态工作区管理（`IsolatedWorktree` / `InPlaceLocal` / `ScratchWorkspace`）、
//! `.seevon/worktree.toml` 零拷贝缓存冷启动配方、哈希审批护栏及并行节点 `Integrator` 合并（PRD §11.1–11.2 / §9.2 / TK-01 / AG-04）。

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use seevon_core::{AppPaths, Error, Result};
use seevon_domain::CheckoutMode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;

use crate::sandbox::{ProcessGroupSupervisor, SandboxPolicy, is_safe_override_env_key};

/// `.seevon/worktree.toml` 声明式冷启动配方（不可信仓库输入，钩子必须绑定 SHA-256 哈希审批，PRD §11.2）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorktreeRecipe {
    /// 需要零拷贝克隆（APFS `cp -c` / Reflink）的构建缓存相对目录（如 `["target", "node_modules"]`）。
    pub copy_caches: Vec<String>,
    /// 需要拷贝到新 Worktree 的非敏感模板文件（默认排除 `.env*` 与私钥文件）。
    pub copy_files: Vec<String>,
    /// 是否允许拷贝 `.env` 文件（仅在该配方哈希已被用户显式批准时才允许生效）。
    pub allow_dotenv: bool,
    /// 注入子进程的安全共享环境变量（禁止 `LD_PRELOAD` 等危险键）。
    pub shared_env: BTreeMap<String, String>,
    /// 结构化初始化钩子（每项为 `[program, arg1, arg2, ...]` 参数数组，严禁任意 Shell 字符串拼接）。
    pub setup: Vec<Vec<String>>,
    /// 结构化清理钩子。
    pub teardown: Vec<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRecipeApproval {
    pub repo_path: String,
    pub recipe_path: String,
    pub config_sha256: String,
    pub setup_commands: Vec<Vec<String>>,
    pub teardown_commands: Vec<Vec<String>>,
    pub allow_dotenv: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedWorkspace {
    pub checkout_mode: CheckoutMode,
    pub root_path: PathBuf,
    /// Git paths are relative to root_path. Agents start inside this subtree.
    #[serde(default)]
    pub working_subdir: PathBuf,
    pub repo_path: Option<PathBuf>,
    pub git_common_dir: Option<PathBuf>,
    pub branch_name: Option<String>,
    pub base_commit: Option<String>,
    /// `InPlaceLocal` 启动前已存在的未提交脏文件路径集合（回退或清理时严禁覆盖或清除，PRD §11.1）。
    pub pre_existing_dirty_files: Vec<String>,
    pub cloned_caches: Vec<String>,
    pub shared_env: BTreeMap<String, String>,
    pub pending_recipe_approval: Option<PendingRecipeApproval>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IntegrationOutcome {
    Merged {
        commit_hash: String,
        tree_hash: String,
        merged_branches: Vec<String>,
    },
    Conflict {
        conflicted_branch: String,
        conflicting_files: Vec<String>,
    },
}

impl PreparedWorkspace {
    pub fn working_dir(&self) -> Result<PathBuf> {
        if self.working_subdir.as_os_str().is_empty() {
            return Ok(self.root_path.clone());
        }
        let root = self.root_path.canonicalize()?;
        let dir = root.join(&self.working_subdir);
        if !dir.is_dir() || !dir.starts_with(&root) || dir.canonicalize()? != dir {
            return Err(Error::Conflict("任务子目录已缺失或被重定向".into()));
        }
        Ok(dir)
    }

    pub fn relative_to_scope<'a>(&self, path: &'a str) -> Option<&'a str> {
        Path::new(path)
            .strip_prefix(&self.working_subdir)
            .ok()?
            .to_str()
            .filter(|s| !s.is_empty())
    }

    pub fn agent_git_dir(&self) -> Option<PathBuf> {
        self.working_subdir
            .as_os_str()
            .is_empty()
            .then(|| self.git_common_dir.clone())
            .flatten()
    }
}

pub struct WorktreeManager {
    paths: AppPaths,
}

impl WorktreeManager {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    /// 准备任务主工作区（支持 `IsolatedWorktree`、`InPlaceLocal` 与无仓库 `ScratchWorkspace`）。
    pub async fn prepare_workspace(
        &self,
        task_id: &str,
        requested_mode: CheckoutMode,
        repo_path: Option<&Path>,
        approved_recipe_hashes: &HashSet<String>,
    ) -> Result<PreparedWorkspace> {
        self.prepare_workspace_with_base(
            task_id,
            requested_mode,
            repo_path,
            None,
            approved_recipe_hashes,
        )
        .await
    }

    /// 准备任务主工作区，并在新建工作区前校验期望的源仓库 `base_commit`，避免漂移时残留孤儿 Worktree。
    pub async fn prepare_workspace_with_base(
        &self,
        task_id: &str,
        requested_mode: CheckoutMode,
        repo_path: Option<&Path>,
        expected_base_commit: Option<&str>,
        approved_recipe_hashes: &HashSet<String>,
    ) -> Result<PreparedWorkspace> {
        let effective_mode = match repo_path {
            Some(p) if !p.as_os_str().is_empty() => requested_mode,
            _ => CheckoutMode::ScratchWorkspace,
        };
        let expected_base = expected_base_commit
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match effective_mode {
            CheckoutMode::ScratchWorkspace => self.prepare_scratch(task_id).await,
            CheckoutMode::InPlaceLocal => {
                let repo = repo_path
                    .ok_or_else(|| Error::Other("InPlaceLocal 模式必须指定本地仓库目录".into()))?;
                let (source, sub) = crate::workspace_preview::resolve_repository(repo).await?;
                if !sub.as_os_str().is_empty() {
                    return Err(Error::Other("原目录直改仅支持 Git 仓库根目录".into()));
                }
                if let Some(expected) = expected_base
                    && source.head.as_deref() != Some(expected)
                {
                    return Err(Error::Conflict(
                        "创建工作区期间仓库提交已变化，请重新检查".into(),
                    ));
                }
                self.prepare_in_place(task_id, &source.root).await
            }
            CheckoutMode::IsolatedWorktree => {
                let repo = repo_path.ok_or_else(|| {
                    Error::Other("IsolatedWorktree 模式必须指定本地 Git 仓库目录".into())
                })?;
                let (source, sub) = crate::workspace_preview::resolve_repository(repo).await?;
                let mut ws = self
                    .prepare_isolated_worktree(
                        task_id,
                        None,
                        &source.root,
                        source.head.as_deref(),
                        expected_base,
                        Some(approved_recipe_hashes),
                    )
                    .await?;
                ws.working_subdir = sub;
                ws.working_dir()?;
                Ok(ws)
            }
        }
    }

    /// 为治理轨并行 DAG 子节点创建基于锁定 `base_commit` 的独立子 Worktree（PRD §9.2 / AG-04）。
    pub async fn prepare_node_worktree(
        &self,
        task_id: &str,
        node_id: &str,
        repo_path: &Path,
        base_commit: &str,
        approved_recipe_hashes: &HashSet<String>,
    ) -> Result<PreparedWorkspace> {
        self.prepare_isolated_worktree(
            task_id,
            Some(node_id),
            repo_path,
            Some(base_commit),
            None,
            Some(approved_recipe_hashes),
        )
        .await
    }

    async fn prepare_scratch(&self, task_id: &str) -> Result<PreparedWorkspace> {
        let safe_id = sanitize_segment(task_id);
        let root = self.paths.sandboxes_dir().join(&safe_id);
        let ctx_dir = root.join(".seevon").join("context");
        tokio::fs::create_dir_all(&ctx_dir).await?;
        Ok(PreparedWorkspace {
            working_subdir: PathBuf::new(),
            checkout_mode: CheckoutMode::ScratchWorkspace,
            root_path: root,
            repo_path: None,
            git_common_dir: None,
            branch_name: None,
            base_commit: None,
            pre_existing_dirty_files: Vec::new(),
            cloned_caches: Vec::new(),
            shared_env: BTreeMap::new(),
            pending_recipe_approval: None,
        })
    }

    async fn prepare_in_place(
        &self,
        _task_id: &str,
        repo_path: &Path,
    ) -> Result<PreparedWorkspace> {
        let canon_repo = std::fs::canonicalize(repo_path).map_err(|e| {
            Error::Other(format!(
                "无法访问本地工作区目录 {}：{e}",
                repo_path.display()
            ))
        })?;
        let base_commit = git_stdout(&canon_repo, &["rev-parse", "HEAD"]).await.ok();
        let branch_name = git_stdout(&canon_repo, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .ok();
        let git_common_dir = resolve_git_common_dir(&canon_repo).await.ok();
        let pre_existing_dirty_files = list_porcelain_paths(&canon_repo).await.unwrap_or_default();

        ensure_seevon_git_exclude(&canon_repo, git_common_dir.as_deref()).await;
        tokio::fs::create_dir_all(canon_repo.join(".seevon").join("context")).await?;

        Ok(PreparedWorkspace {
            working_subdir: PathBuf::new(),
            checkout_mode: CheckoutMode::InPlaceLocal,
            root_path: canon_repo.clone(),
            repo_path: Some(canon_repo),
            git_common_dir,
            branch_name,
            base_commit,
            pre_existing_dirty_files,
            cloned_caches: Vec::new(),
            shared_env: BTreeMap::new(),
            pending_recipe_approval: None,
        })
    }

    /// 只读调研不执行仓库配方、复制缓存或引入环境文件。
    pub async fn prepare_research(
        &self,
        task_id: &str,
        path: &Path,
        expected: Option<&str>,
    ) -> Result<PreparedWorkspace> {
        let (repo, sub) = crate::workspace_preview::resolve_repository(path).await?;
        let mut ws = self
            .prepare_isolated_worktree(
                task_id,
                None,
                &repo.root,
                repo.head.as_deref(),
                expected,
                None,
            )
            .await?;
        ws.working_subdir = sub;
        ws.working_dir()?;
        Ok(ws)
    }

    /// 仅回收已结束的调研副本。保留隐藏检查点，拒绝强制删除或删除基线后的提交。
    pub async fn release_research(&self, task: &str, ws: &PreparedWorkspace) -> Result<()> {
        let blocked = || Error::Conflict("工作区归属不明或有本地内容，已保留".into());
        let root = &ws.root_path;
        let repo = ws.repo_path.as_deref().ok_or_else(blocked)?;
        let base = ws.base_commit.as_deref().ok_or_else(blocked)?;
        let branch = format!("seevon/task-{}", short_slug(task, 12));
        if ws.checkout_mode != CheckoutMode::IsolatedWorktree
            || *root != self.paths.worktrees_dir().join(sanitize_segment(task))
            || root.is_symlink()
            || self.paths.worktrees_dir().is_symlink()
            || !root.join(".git").is_file()
            || ws.branch_name.as_deref() != Some(&branch)
            || resolve_git_common_dir(root).await? != resolve_git_common_dir(repo).await?
            || git_stdout(root, &["symbolic-ref", "--short", "HEAD"]).await? != branch
            || git_stdout(root, &["rev-parse", "HEAD"]).await? != base
            || !git_stdout(
                root,
                &[
                    "status",
                    "--porcelain",
                    "--ignored",
                    "--untracked-files=all",
                ],
            )
            .await?
            .is_empty()
        {
            return Err(blocked());
        }
        run_git(repo, &["merge-base", "--is-ancestor", base, "HEAD"]).await?;
        run_git(repo, &["worktree", "remove", &root.to_string_lossy()]).await?;
        run_git(
            repo,
            &["update-ref", "-d", &format!("refs/heads/{branch}"), base],
        )
        .await?;
        Ok(())
    }

    async fn prepare_isolated_worktree(
        &self,
        task_id: &str,
        node_id: Option<&str>,
        repo_path: &Path,
        explicit_base_commit: Option<&str>,
        expected_new_base_commit: Option<&str>,
        approved_recipe_hashes: Option<&HashSet<String>>,
    ) -> Result<PreparedWorkspace> {
        let canon_repo = std::fs::canonicalize(repo_path).map_err(|e| {
            Error::Other(format!(
                "无法访问 Git 仓库目录 {}：{e}",
                repo_path.display()
            ))
        })?;
        let git_common_dir = resolve_git_common_dir(&canon_repo).await?;

        let short_task = short_slug(task_id, 12);
        let (worktree_dir, branch_name) = match node_id {
            Some(nid) => {
                let safe_node = sanitize_segment(nid);
                (
                    self.paths
                        .worktrees_dir()
                        .join(format!("{}-nodes", sanitize_segment(task_id)))
                        .join(&safe_node),
                    format!("seevon/task-{short_task}-{safe_node}"),
                )
            }
            None => (
                self.paths.worktrees_dir().join(sanitize_segment(task_id)),
                format!("seevon/task-{short_task}"),
            ),
        };

        if let Some(parent) = worktree_dir.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }

        // 若该任务的隔离 Worktree 尚不存在（非崩溃恢复/钩子审批重入），先核对期望基线再创建全新隔离检出
        let created_base = if !worktree_dir.join(".git").exists() {
            let base_commit = match explicit_base_commit.filter(|s| !s.trim().is_empty()) {
                Some(c) => c.trim().to_string(),
                None => git_stdout(&canon_repo, &["rev-parse", "HEAD"])
                    .await
                    .map_err(|e| {
                        Error::Other(format!(
                            "目录 {} 不是具有初始提交的 Git 仓库：{e}",
                            canon_repo.display()
                        ))
                    })?,
            };
            if let Some(expected) = expected_new_base_commit
                && base_commit != expected
            {
                return Err(Error::Conflict(
                    "创建工作区期间仓库提交已变化，请重新检查".into(),
                ));
            }
            let wt_str = worktree_dir.to_string_lossy().to_string();
            run_git(
                &canon_repo,
                &["worktree", "add", "-b", &branch_name, &wt_str, &base_commit],
            )
            .await?;
            Some(base_commit)
        } else {
            None
        };

        if worktree_dir.is_symlink()
            || worktree_dir.parent().is_some_and(Path::is_symlink)
            || !worktree_dir.join(".git").is_file()
            || resolve_git_common_dir(&worktree_dir).await? != git_common_dir
            || git_stdout(&worktree_dir, &["symbolic-ref", "--short", "HEAD"]).await? != branch_name
        {
            return Err(Error::Conflict(
                "隔离工作区归属或分支发生变化，已停止写入".into(),
            ));
        }
        // 复用已存在的 Worktree（如钩子审批重入）时保留 Worktree 自身基线，不被源仓库新提交覆盖
        let base_commit = match created_base {
            Some(c) => c,
            None => match expected_new_base_commit {
                Some(c) => c.to_string(),
                None => git_stdout(&worktree_dir, &["rev-parse", "HEAD"]).await?,
            },
        };
        ensure_seevon_git_exclude(&worktree_dir, Some(&git_common_dir)).await;
        tokio::fs::create_dir_all(worktree_dir.join(".seevon").join("context")).await?;

        // 应用 `.seevon/worktree.toml` 与 `.worktreeinclude` 冷启动加速配方
        let (cloned_caches, shared_env, pending_recipe_approval) =
            if let Some(approved_recipe_hashes) = approved_recipe_hashes {
                self.apply_cold_start_recipe(
                    task_id,
                    &canon_repo,
                    &worktree_dir,
                    &git_common_dir,
                    approved_recipe_hashes,
                )
                .await?
            } else {
                Default::default()
            };

        Ok(PreparedWorkspace {
            working_subdir: PathBuf::new(),
            checkout_mode: CheckoutMode::IsolatedWorktree,
            root_path: worktree_dir,
            repo_path: Some(canon_repo),
            git_common_dir: Some(git_common_dir),
            branch_name: Some(branch_name),
            base_commit: Some(base_commit),
            pre_existing_dirty_files: Vec::new(),
            cloned_caches,
            shared_env,
            pending_recipe_approval,
        })
    }

    async fn apply_cold_start_recipe(
        &self,
        task_id: &str,
        source_repo: &Path,
        worktree_dir: &Path,
        git_common_dir: &Path,
        approved_recipe_hashes: &HashSet<String>,
    ) -> Result<(
        Vec<String>,
        BTreeMap<String, String>,
        Option<PendingRecipeApproval>,
    )> {
        let mut recipe = WorktreeRecipe::default();
        let mut config_sha256 = None;
        let recipe_file = source_repo.join(".seevon").join("worktree.toml");

        if recipe_file.is_file() {
            let raw = tokio::fs::read_to_string(&recipe_file).await?;
            let hash = sha256_hex(raw.as_bytes());
            config_sha256 = Some(hash);
            recipe = toml::from_str::<WorktreeRecipe>(&raw)
                .map_err(|e| Error::Other(format!("解析 `.seevon/worktree.toml` 失败：{e}")))?;
        } else {
            // 未显式提供配方时，默认对同盘常见构建缓存目录启用安全零拷贝克隆加速
            for default_cache in ["target", "node_modules"] {
                if source_repo.join(default_cache).is_dir() {
                    recipe.copy_caches.push(default_cache.into());
                }
            }
        }

        // 兼容 `.worktreeinclude` 非敏感模板列表
        let wt_include = source_repo.join(".worktreeinclude");
        if wt_include.is_file()
            && let Ok(text) = tokio::fs::read_to_string(&wt_include).await
        {
            for line in text.lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    recipe.copy_files.push(trimmed.to_string());
                }
            }
        }

        let is_hash_approved = config_sha256
            .as_ref()
            .is_some_and(|h| approved_recipe_hashes.contains(h));

        // 1. 零拷贝缓存目录克隆（严格校验相对路径且必须在 gitignore 忽略范围内）
        let mut cloned_caches = Vec::new();
        for rel in &recipe.copy_caches {
            if !is_safe_relative_repo_subpath(rel) || is_sensitive_secret_filename(rel) {
                continue;
            }
            let src = source_repo.join(rel);
            let dst = worktree_dir.join(rel);
            if src.is_dir()
                && !src.is_symlink()
                && !dst.exists()
                && is_git_ignored(source_repo, rel).await
                && clone_directory_cow(&src, &dst).await.is_ok()
            {
                cloned_caches.push(rel.clone());
            }
        }

        // 2. 非敏感本地模板拷贝（严禁未经哈希审批自动拷贝 `.env*` 或私钥文件，PRD §11.2）
        for rel in &recipe.copy_files {
            if !is_safe_relative_repo_subpath(rel) {
                continue;
            }
            if is_sensitive_secret_filename(rel) && !(recipe.allow_dotenv && is_hash_approved) {
                continue;
            }
            let src = source_repo.join(rel);
            let dst = worktree_dir.join(rel);
            if src.is_file() && !src.is_symlink() && !dst.exists() {
                if let Some(parent) = dst.parent() {
                    let _ = tokio::fs::create_dir_all(parent).await;
                }
                let _ = tokio::fs::copy(&src, &dst).await;
            }
        }

        // 3. 过滤共享环境变量
        let mut safe_env = BTreeMap::new();
        for (k, v) in &recipe.shared_env {
            if is_safe_override_env_key(k) {
                safe_env.insert(k.clone(), v.clone());
            }
        }

        // 4. 钩子哈希审批门禁：未获批的 setup/teardown 或 allow_dotenv 一律拦截并返回待审批摘要
        let has_hooks =
            !recipe.setup.is_empty() || !recipe.teardown.is_empty() || recipe.allow_dotenv;
        if has_hooks && let Some(sha) = config_sha256 {
            if !is_hash_approved {
                return Ok((
                    cloned_caches,
                    safe_env,
                    Some(PendingRecipeApproval {
                        repo_path: source_repo.to_string_lossy().to_string(),
                        recipe_path: recipe_file.to_string_lossy().to_string(),
                        config_sha256: sha,
                        setup_commands: recipe.setup,
                        teardown_commands: recipe.teardown,
                        allow_dotenv: recipe.allow_dotenv,
                    }),
                ));
            }

            // 已由用户针对当前精确 SHA-256 批准：在受限进程组与 OS 沙箱内顺序运行结构化 setup 参数数组
            let supervisor =
                ProcessGroupSupervisor::new(&self.paths.cache_dir, &format!("wt-setup-{task_id}"))?;
            let mut policy =
                SandboxPolicy::for_workspace(self.paths.clone(), worktree_dir.to_path_buf());
            policy.git_common_dir = Some(git_common_dir.to_path_buf());
            policy.env_overrides = safe_env.clone();

            for argv in &recipe.setup {
                let Some((prog, args)) = argv.split_first() else {
                    continue;
                };
                let out = supervisor
                    .run_bounded_command(Path::new(prog), args, &policy, Duration::from_secs(300))
                    .await?;
                if out.exit_code != 0 {
                    return Err(Error::Other(format!(
                        "Worktree setup 钩子 `{}` 执行失败（exit={}）：{}",
                        argv.join(" "),
                        out.exit_code,
                        out.stderr.trim()
                    )));
                }
            }
        }

        Ok((cloned_caches, safe_env, None))
    }

    /// 将并行子节点的各自 Worktree 改动提交到对应节点分支，返回分支名与最新提交 SHA（供 `Integrator` 合并）。
    pub async fn commit_node_worktree(
        &self,
        node_ws: &PreparedWorkspace,
        node_id: &str,
        summary: &str,
    ) -> Result<Option<String>> {
        if node_ws.checkout_mode != CheckoutMode::IsolatedWorktree {
            return Ok(None);
        }
        let status = list_porcelain_paths(&node_ws.root_path).await?;
        if status.is_empty() {
            return git_stdout(&node_ws.root_path, &["rev-parse", "HEAD"])
                .await
                .map(Some);
        }
        run_git(&node_ws.root_path, &["add", "-A"]).await?;
        // 确保 `.seevon/` 上下文快照不被提交进业务分支
        let _ = run_git(&node_ws.root_path, &["reset", "-q", "--", ".seevon"]).await;
        let staged = git_stdout(&node_ws.root_path, &["diff", "--cached", "--name-only"]).await?;
        if staged.trim().is_empty() {
            return git_stdout(&node_ws.root_path, &["rev-parse", "HEAD"])
                .await
                .map(Some);
        }
        let msg = format!(
            "seevon(node:{node_id}): {}",
            summary.lines().next().unwrap_or("node output")
        );
        run_git(
            &node_ws.root_path,
            &[
                "-c",
                "user.name=Seevon Integrator",
                "-c",
                "user.email=integrator@seevon.local",
                "commit",
                "-m",
                &msg,
            ],
        )
        .await?;
        git_stdout(&node_ws.root_path, &["rev-parse", "HEAD"])
            .await
            .map(Some)
    }

    /// `Integrator` 在集成 Worktree 中按拓扑顺序合并多个并行节点分支（PRD §9.2 / AG-04）。
    pub async fn integrate_node_branches(
        &self,
        integration_ws: &PreparedWorkspace,
        node_branches: &[String],
    ) -> Result<IntegrationOutcome> {
        let root = &integration_ws.root_path;
        let head = git_stdout(root, &["rev-parse", "HEAD"]).await?;
        let staging = self
            .paths
            .worktrees_dir()
            .join(format!("integration-{}", uuid::Uuid::new_v4()));
        let dir = staging.to_string_lossy().to_string();
        run_git(root, &["worktree", "add", "--detach", &dir, &head]).await?;
        let result = Self::merge_staged(&staging, node_branches).await;
        let cleanup = run_git(root, &["worktree", "remove", "--force", &dir]).await;
        let outcome = result?;
        cleanup?;
        if let IntegrationOutcome::Merged { commit_hash, .. } = &outcome {
            if git_stdout(root, &["rev-parse", "HEAD"]).await? != head {
                return Err(Error::Conflict("集成期间基线变化，请重新核对".into()));
            }
            run_git(root, &["merge", "--ff-only", commit_hash]).await?;
        }
        Ok(outcome)
    }

    /// Only a directly owned, clean child whose exact commit is reachable from the
    /// task branch is eligible. A fresh check is performed on every release.
    pub async fn inspect_child(
        &self,
        main: &PreparedWorkspace,
        task: &str,
        attempt: &seevon_domain::NodeAttempt,
        commit: &str,
        release: bool,
    ) -> Result<u64> {
        let blocked = || Error::Conflict("工作区归属未知、仍有本地文件或提交尚未集成".into());
        let path = Path::new(attempt.worktree_path.as_deref().ok_or_else(blocked)?);
        let expected = self
            .paths
            .worktrees_dir()
            .join(format!("{}-nodes", sanitize_segment(task)));
        let branch = attempt.branch_name.as_deref().ok_or_else(blocked)?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(blocked)?;
        if main.checkout_mode != CheckoutMode::IsolatedWorktree
            || path.parent() != Some(&expected)
            || path.is_symlink()
            || expected.is_symlink()
            || !path.join(".git").is_file()
            || branch
                != format!(
                    "seevon/task-{}-{}",
                    short_slug(task, 12),
                    sanitize_segment(name)
                )
            || resolve_git_common_dir(path).await?
                != resolve_git_common_dir(&main.root_path).await?
            || git_stdout(path, &["symbolic-ref", "--short", "HEAD"]).await? != branch
            || git_stdout(path, &["rev-parse", "HEAD"]).await? != commit
            || !git_stdout(
                path,
                &[
                    "status",
                    "--porcelain",
                    "--ignored",
                    "--untracked-files=all",
                ],
            )
            .await?
            .is_empty()
            || run_git(
                &main.root_path,
                &["merge-base", "--is-ancestor", commit, "HEAD"],
            )
            .await
            .is_err()
        {
            return Err(blocked());
        }
        let dir = path.to_owned();
        let total = tokio::task::spawn_blocking(move || tree_size(&dir))
            .await
            .map_err(|e| Error::Other(e.to_string()))??;
        if release {
            run_git(
                &main.root_path,
                &["worktree", "remove", &path.to_string_lossy()],
            )
            .await?;
            run_git(
                &main.root_path,
                &["update-ref", "-d", &format!("refs/heads/{branch}"), commit],
            )
            .await?;
        }
        Ok(total)
    }

    pub async fn child_patch(
        &self,
        main: &PreparedWorkspace,
        from: &str,
        to: &str,
    ) -> Result<String> {
        if !self.has_commit(main, from).await || !self.has_commit(main, to).await {
            return Err(Error::Other("节点提交已不可用".into()));
        }
        git_stdout(
            &main.root_path,
            &["diff", "--no-ext-diff", "--no-textconv", from, to, "--"],
        )
        .await
    }

    pub async fn head(&self, ws: &PreparedWorkspace) -> Result<String> {
        git_stdout(&ws.root_path, &["rev-parse", "HEAD"]).await
    }

    pub async fn changed_files(&self, ws: &PreparedWorkspace, base: &str) -> Result<Vec<String>> {
        let output = run_git(
            &ws.root_path,
            &[
                "diff",
                "--no-renames",
                "--name-only",
                "-z",
                base,
                "HEAD",
                "--",
            ],
        )
        .await?;
        let text = String::from_utf8(output.stdout)
            .map_err(|_| Error::Other("无法核验非 UTF-8 文件名".into()))?;
        Ok(text.split_terminator('\0').map(String::from).collect())
    }

    pub async fn check_ancestry(&self, ws: &PreparedWorkspace, base: &str) -> Result<()> {
        if !self.has_commit(ws, base).await
            || run_git(
                &ws.root_path,
                &["merge-base", "--is-ancestor", base, "HEAD"],
            )
            .await
            .is_err()
        {
            return Err(Error::Conflict(
                "工作区与冻结基线不一致，请核对分支或从检查点新建".into(),
            ));
        }
        Ok(())
    }

    pub async fn has_commit(&self, ws: &PreparedWorkspace, sha: &str) -> bool {
        sha.len() >= 40
            && sha.bytes().all(|b| b.is_ascii_hexdigit())
            && run_git(
                &ws.root_path,
                &["cat-file", "-e", &format!("{sha}^{{commit}}")],
            )
            .await
            .is_ok()
    }

    async fn merge_staged(root: &Path, node_branches: &[String]) -> Result<IntegrationOutcome> {
        let mut merged = Vec::new();
        for branch in node_branches {
            let res = run_git(
                root,
                &[
                    "-c",
                    "user.name=Seevon Integrator",
                    "-c",
                    "user.email=integrator@seevon.local",
                    "merge",
                    "--no-ff",
                    "--no-edit",
                    branch,
                ],
            )
            .await;
            if let Err(error) = res {
                let conflicts_raw = git_stdout(root, &["diff", "--name-only", "--diff-filter=U"])
                    .await
                    .unwrap_or_default();
                let conflicting_files: Vec<String> = conflicts_raw
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                let _ = run_git(root, &["merge", "--abort"]).await;
                if conflicting_files.is_empty() {
                    return Err(error);
                }
                return Ok(IntegrationOutcome::Conflict {
                    conflicted_branch: branch.clone(),
                    conflicting_files,
                });
            }
            merged.push(branch.clone());
        }

        let commit_hash = git_stdout(root, &["rev-parse", "HEAD"]).await?;
        let tree_hash = git_stdout(root, &["rev-parse", "HEAD^{tree}"]).await?;
        Ok(IntegrationOutcome::Merged {
            commit_hash,
            tree_hash,
            merged_branches: merged,
        })
    }

    /// 安全卸载并回收任务工作区（先清扫残留进程组，且对 `InPlaceLocal` 绝不执行破坏性删除，PRD §11.1 & §11.4）。
    pub async fn teardown_workspace(
        &self,
        ws: &PreparedWorkspace,
        supervisor: Option<&ProcessGroupSupervisor>,
        delete_branch: bool,
    ) -> Result<()> {
        if let Some(sup) = supervisor {
            sup.kill_all_and_cleanup();
        }
        match ws.checkout_mode {
            CheckoutMode::InPlaceLocal => {
                // 原位模式仅清理 `.seevon/context` 只读快照，绝不触碰用户工作区代码
                let _ =
                    tokio::fs::remove_dir_all(ws.root_path.join(".seevon").join("context")).await;
                Ok(())
            }
            CheckoutMode::ScratchWorkspace => {
                if ws.root_path.starts_with(self.paths.sandboxes_dir()) && ws.root_path.exists() {
                    tokio::fs::remove_dir_all(&ws.root_path).await?;
                }
                Ok(())
            }
            CheckoutMode::IsolatedWorktree => {
                let blocked = || {
                    Error::Conflict("隔离工作区或分支归属已变化，已保留任务，请核对后重试".into())
                };
                let repo = ws.repo_path.as_deref().ok_or_else(blocked)?;
                let root = &ws.root_path;
                let relative = root
                    .strip_prefix(self.paths.worktrees_dir())
                    .map_err(|_| blocked())?;
                let names = relative
                    .iter()
                    .map(|n| n.to_str().ok_or_else(blocked))
                    .collect::<Result<Vec<_>>>()?;
                let expected = match names.as_slice() {
                    [task] => format!("seevon/task-{}", short_slug(task, 12)),
                    [group, node] => format!(
                        "seevon/task-{}-{node}",
                        short_slug(group.strip_suffix("-nodes").ok_or_else(blocked)?, 12)
                    ),
                    _ => return Err(blocked()),
                };
                if ws.branch_name.as_ref() != Some(&expected)
                    || root.is_symlink()
                    || self.paths.worktrees_dir().is_symlink()
                    || root.parent().is_some_and(|p| p.is_symlink())
                {
                    return Err(blocked());
                }
                let reference = format!("refs/heads/{expected}");
                let exists = root.try_exists()?;
                if exists
                    && (!root.join(".git").is_file()
                        || resolve_git_common_dir(root).await?
                            != resolve_git_common_dir(repo).await?
                        || git_stdout(root, &["symbolic-ref", "HEAD"]).await? != reference)
                {
                    return Err(blocked());
                }
                // 只移除本任务的注册信息，不能 prune 同一仓库中的其他工作树。
                let registered =
                    git_stdout(repo, &["worktree", "list", "--porcelain", "-z"]).await?;
                let parent = root.parent().ok_or_else(blocked)?;
                let path = parent
                    .canonicalize()
                    .unwrap_or_else(|_| parent.into())
                    .join(root.file_name().ok_or_else(blocked)?);
                let entry = format!("worktree {}", path.to_string_lossy());
                let branch = format!("branch {reference}");
                let mut remove = exists;
                for item in registered.split("\0\0") {
                    let mut fields = item.split('\0');
                    let owned = fields.next() == Some(entry.as_str());
                    if owned != fields.any(|field| field == branch) {
                        return Err(blocked());
                    }
                    remove |= owned;
                }
                let tip = git_stdout(
                    repo,
                    &["for-each-ref", "--format=%(objectname)", &reference],
                )
                .await?;
                if !exists && !tip.is_empty() && ws.base_commit.as_ref() != Some(&tip) {
                    return Err(blocked());
                }
                if remove {
                    run_git(
                        repo,
                        &["worktree", "remove", "--force", &root.to_string_lossy()],
                    )
                    .await?;
                }
                if delete_branch && !tip.is_empty() {
                    run_git(repo, &["update-ref", "-d", &reference, &tip]).await?;
                }
                Ok(())
            }
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub(crate) fn sanitize_segment(raw: &str) -> String {
    let out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    if out.is_empty() { "task".into() } else { out }
}

fn short_slug(raw: &str, len: usize) -> String {
    let s: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(len)
        .collect();
    if s.is_empty() {
        "work".into()
    } else {
        s.to_ascii_lowercase()
    }
}

fn is_safe_relative_repo_subpath(rel: &str) -> bool {
    let p = Path::new(rel.trim());
    if p.as_os_str().is_empty() || p.is_absolute() {
        return false;
    }
    for comp in p.components() {
        match comp {
            std::path::Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s == ".git" || s == ".seevon" {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

pub(crate) fn is_sensitive_secret_filename(rel: &str) -> bool {
    let lower = Path::new(rel)
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    lower == ".env"
        || (lower.starts_with(".env.")
            && !lower.ends_with(".example")
            && !lower.ends_with(".sample"))
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower == "id_rsa"
        || lower == "id_ed25519"
}

async fn is_git_ignored(repo_dir: &Path, rel: &str) -> bool {
    let dir_probe = format!("{}/", rel.trim_end_matches('/'));
    let mut cmd = git_base_command(repo_dir);
    cmd.args(["check-ignore", "-q", "--", &dir_probe]);
    cmd.status().await.is_ok_and(|s| s.success())
}

async fn clone_directory_cow(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    #[cfg(target_os = "macos")]
    {
        let status = Command::new("/bin/cp")
            .arg("-cR")
            .arg(src)
            .arg(dst)
            .status()
            .await;
        if status.is_ok_and(|s| s.success()) {
            return Ok(());
        }
    }
    #[cfg(target_os = "linux")]
    {
        let status = Command::new("cp")
            .args(["--reflink=auto", "-a"])
            .arg(src)
            .arg(dst)
            .status()
            .await;
        if status.is_ok_and(|s| s.success()) {
            return Ok(());
        }
    }
    Err(Error::Other("零拷贝克隆不可用".into()))
}

async fn ensure_seevon_git_exclude(worktree_dir: &Path, git_common_dir: Option<&Path>) {
    let Some(common) = git_common_dir else {
        return;
    };
    let exclude_path = common.join("info").join("exclude");
    if let Some(parent) = exclude_path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    let existing = tokio::fs::read_to_string(&exclude_path)
        .await
        .unwrap_or_default();
    if !existing
        .lines()
        .any(|l| l.trim() == ".seevon/" || l.trim() == ".seevon")
    {
        let mut next = existing;
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(".seevon/\n");
        let _ = tokio::fs::write(&exclude_path, next).await;
    }
    let _ = worktree_dir;
}

pub(crate) fn git_base_command(cwd: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_0", "/dev/null");
    cmd
}

pub(crate) async fn run_git(cwd: &Path, args: &[&str]) -> Result<std::process::Output> {
    let out = git_base_command(cwd)
        .args(args)
        .output()
        .await
        .map_err(|e| Error::Other(format!("调用 git 失败：{e}")))?;
    if !out.status.success() {
        return Err(Error::Other(format!(
            "git {} 失败：{}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out)
}

pub(crate) async fn git_stdout(cwd: &Path, args: &[&str]) -> Result<String> {
    let out = run_git(cwd, args).await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub(crate) async fn resolve_git_common_dir(repo_or_worktree: &Path) -> Result<PathBuf> {
    let raw = git_stdout(repo_or_worktree, &["rev-parse", "--git-common-dir"]).await?;
    let p = Path::new(&raw);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        repo_or_worktree.join(p)
    };
    Ok(std::fs::canonicalize(&joined).unwrap_or(joined))
}

pub(crate) async fn list_porcelain_paths(cwd: &Path) -> Result<Vec<String>> {
    let out = run_git(
        cwd,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )
    .await?;
    Ok(parse_porcelain_z_paths(&out.stdout))
}

pub(crate) fn parse_porcelain_z_paths(bytes: &[u8]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut entries = bytes.split(|&b| b == 0).filter(|s| !s.is_empty());
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            continue;
        }
        let status = &entry[..2];
        let path_bytes = &entry[3..];
        let path_str = String::from_utf8_lossy(path_bytes).to_string();
        if !path_str.is_empty() && !path_str.starts_with(".seevon/") && path_str != ".seevon" {
            paths.push(path_str);
        }
        // Rename/copy 在 `-z` 下带有紧随其后的源路径字段
        if (status[0] == b'R' || status[0] == b'C' || status[1] == b'R' || status[1] == b'C')
            && let Some(orig) = entries.next()
        {
            let orig_str = String::from_utf8_lossy(orig).to_string();
            if !orig_str.is_empty() && !orig_str.starts_with(".seevon/") {
                paths.push(orig_str);
            }
        }
    }
    paths
}

fn tree_size(root: &Path) -> Result<u64> {
    let mut dirs = vec![root.to_owned()];
    let mut bytes = 0;
    while let Some(path) = dirs.pop() {
        for entry in std::fs::read_dir(path)? {
            let e = entry?;
            if e.file_type()?.is_dir() {
                dirs.push(e.path())
            } else if e.file_type()?.is_file() {
                bytes += e.metadata()?.len()
            }
        }
    }
    Ok(bytes)
}
