//! 隐藏 Git 引用每轮检查点（`refs/seevon/checkpoints/<task_id>/turn/<seq>`）、
//! 三态结构化 Diff（`turn` / `unstaged` / `branch`）、一键回退与防仓库膨胀回收（PRD §11.3 / TK-02 / WF-01）。

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use seevon_core::{AppPaths, Error, Result};
use seevon_domain::{CheckoutMode, TaskCheckpoint};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::worktree::{
    PreparedWorkspace, git_base_command, git_stdout, list_porcelain_paths, run_git,
    sanitize_segment, sha256_hex,
};

/// 未跟踪文件进入检查点的单文件体积上限：10 MB（防二进制大产物膨胀对象库，PRD §11.3）。
pub const MAX_CHECKPOINT_UNTRACKED_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffScopeKind {
    Turn,
    Unstaged,
    Branch,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDiffLine {
    pub kind: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDiffHunk {
    pub header: String,
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<TaskDiffLine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDiffFile {
    pub path: String,
    pub old_path: Option<String>,
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    pub hunks: Vec<TaskDiffHunk>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDiffView {
    pub scope: DiffScopeKind,
    pub turn_seq: Option<u32>,
    pub from_ref: String,
    pub to_ref: String,
    pub total_additions: u32,
    pub total_deletions: u32,
    pub files: Vec<TaskDiffFile>,
    pub raw_patch: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedCheckpoint {
    pub checkpoint: TaskCheckpoint,
    pub skipped_large_files: Vec<String>,
}

pub struct CheckpointStore {
    paths: AppPaths,
}

/// 完成临时文件准备后，调用方可在认领交付前做只读检查。
pub struct PreparedPatch {
    repo: PathBuf,
    path: PathBuf,
}
impl Drop for PreparedPatch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
impl PreparedPatch {
    pub async fn already_applied(&self) -> Result<bool> {
        let reverse = git_base_command(&self.repo)
            .args(["apply", "--reverse", "--check"])
            .arg(&self.path)
            .output()
            .await?;
        if !reverse.status.success() {
            return Ok(false);
        }
        let forward = git_base_command(&self.repo)
            .args(["apply", "--check"])
            .arg(&self.path)
            .output()
            .await?;
        Ok(forward.status.code() == Some(1))
    }

    pub async fn check(self) -> Result<CheckedPatch> {
        run_git(
            &self.repo,
            &["apply", "--check", &self.path.to_string_lossy()],
        )
        .await
        .map_err(|e| Error::Conflict(format!("目标工作区存在冲突，补丁预检未通过：{e}")))?;
        Ok(CheckedPatch(self))
    }
}

pub struct CheckedPatch(PreparedPatch);
impl CheckedPatch {
    pub async fn apply(self) -> Result<()> {
        run_git(&self.0.repo, &["apply", &self.0.path.to_string_lossy()]).await?;
        Ok(())
    }
}

impl CheckpointStore {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    pub fn checkpoint_ref_name(task_id: &str, turn_seq: u32) -> String {
        format!(
            "refs/seevon/checkpoints/{}/turn/{turn_seq}",
            sanitize_segment(task_id)
        )
    }

    /// 计算当前工作区实时树哈希（不写入任何引用，供 D-10 新鲜度对比与候选哈希计算）。
    pub async fn snapshot_workspace_tree_hash(
        &self,
        ws: &PreparedWorkspace,
    ) -> Result<(String, Vec<String>)> {
        match ws.checkout_mode {
            CheckoutMode::ScratchWorkspace => {
                let (manifest_hash, skipped) = compute_scratch_manifest_hash(&ws.root_path).await?;
                Ok((manifest_hash, skipped))
            }
            CheckoutMode::IsolatedWorktree | CheckoutMode::InPlaceLocal => {
                let (tree_hash, _changed_count, skipped) = self
                    .write_git_working_tree_via_temp_index(&ws.root_path)
                    .await?;
                Ok((tree_hash, skipped))
            }
        }
    }

    /// 捕获指定轮次的无父提交快照至隐藏引用 `refs/seevon/checkpoints/<task_id>/turn/<seq>`，
    /// 不修改 `.git/index` 与 `refs/heads/*`（PRD §11.3）。
    pub async fn capture_turn_checkpoint(
        &self,
        ws: &PreparedWorkspace,
        task_id: &str,
        turn_seq: u32,
        summary: &str,
    ) -> Result<CapturedCheckpoint> {
        let now = chrono::Utc::now().timestamp_millis();
        match ws.checkout_mode {
            CheckoutMode::ScratchWorkspace => {
                let (tree_hash, files_changed, skipped) =
                    snapshot_scratch_turn(&ws.root_path, turn_seq).await?;
                let git_ref = format!(
                    "scratch://checkpoints/{}/turn/{turn_seq}",
                    sanitize_segment(task_id)
                );
                Ok(CapturedCheckpoint {
                    checkpoint: TaskCheckpoint {
                        task_id: task_id.to_string(),
                        turn_seq,
                        git_ref,
                        commit_hash: tree_hash.clone(),
                        tree_hash,
                        summary: summary.to_string(),
                        files_changed,
                        created_at: now,
                    },
                    skipped_large_files: skipped,
                })
            }
            CheckoutMode::IsolatedWorktree | CheckoutMode::InPlaceLocal => {
                let (tree_hash, files_changed, skipped) = self
                    .write_git_working_tree_via_temp_index(&ws.root_path)
                    .await?;
                let commit_msg = format!("seevon checkpoint task={task_id} turn={turn_seq}");
                let commit_hash = self
                    .create_rootless_commit(&ws.root_path, &tree_hash, &commit_msg)
                    .await?;
                let ref_name = Self::checkpoint_ref_name(task_id, turn_seq);
                run_git(&ws.root_path, &["update-ref", &ref_name, &commit_hash]).await?;

                Ok(CapturedCheckpoint {
                    checkpoint: TaskCheckpoint {
                        task_id: task_id.to_string(),
                        turn_seq,
                        git_ref: ref_name,
                        commit_hash,
                        tree_hash,
                        summary: summary.to_string(),
                        files_changed,
                        created_at: now,
                    },
                    skipped_large_files: skipped,
                })
            }
        }
    }

    /// 将工作区回退至第 `turn_seq` 轮检查点（保留 `.gitignore` 缓存目录、`.seevon/` 以及原位模式启动前用户已有的未提交修改，PRD §11.1 & §11.3）。
    pub async fn revert_to_checkpoint(
        &self,
        ws: &PreparedWorkspace,
        task_id: &str,
        turn_seq: u32,
    ) -> Result<String> {
        match ws.checkout_mode {
            CheckoutMode::ScratchWorkspace => restore_scratch_turn(&ws.root_path, turn_seq).await,
            CheckoutMode::IsolatedWorktree | CheckoutMode::InPlaceLocal => {
                let ref_name = Self::checkpoint_ref_name(task_id, turn_seq);
                let target_tree = git_stdout(
                    &ws.root_path,
                    &["rev-parse", &format!("{ref_name}^{{tree}}")],
                )
                .await
                .map_err(|_| Error::Other(format!("未找到检查点引用：{ref_name}")))?;

                let protected: HashSet<&str> = ws
                    .pre_existing_dirty_files
                    .iter()
                    .map(String::as_str)
                    .collect();

                // 收集目标检查点树内的所有文件路径
                let target_files_out = run_git(
                    &ws.root_path,
                    &["ls-tree", "-r", "-z", "--name-only", &target_tree],
                )
                .await?;
                let target_files: HashSet<String> = target_files_out
                    .stdout
                    .split(|&b| b == 0)
                    .filter(|s| !s.is_empty())
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .collect();

                // 收集当前工作区变动与未跟踪文件（自动遵守 .gitignore，因此绝不会误删 target/ 或 node_modules/）
                let current_dirty = list_porcelain_paths(&ws.root_path).await?;
                let tracked_head_out = run_git(
                    &ws.root_path,
                    &["ls-tree", "-r", "-z", "--name-only", "HEAD"],
                )
                .await
                .map(|o| o.stdout)
                .unwrap_or_default();
                for tracked in tracked_head_out
                    .split(|&b| b == 0)
                    .filter(|s| !s.is_empty())
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                {
                    if !target_files.contains(&tracked) && !protected.contains(tracked.as_str()) {
                        let _ = tokio::fs::remove_file(ws.root_path.join(&tracked)).await;
                    }
                }
                for dirty_rel in current_dirty {
                    if !target_files.contains(&dirty_rel) && !protected.contains(dirty_rel.as_str())
                    {
                        let full = ws.root_path.join(&dirty_rel);
                        if full.is_file() || full.is_symlink() {
                            let _ = tokio::fs::remove_file(&full).await;
                        }
                    }
                }

                // 通过独立临时索引将 target_tree 中的所有非保护文件检出写回工作区（不污染真实 .git/index）
                let tmp_idx = self.temp_index_path();
                let res = async {
                    git_with_index(&ws.root_path, &tmp_idx, &["read-tree", &target_tree]).await?;
                    if protected.is_empty() {
                        git_with_index(
                            &ws.root_path,
                            &tmp_idx,
                            &["checkout-index", "--all", "--force"],
                        )
                        .await?;
                    } else {
                        for rel in &target_files {
                            if !protected.contains(rel.as_str()) {
                                git_with_index(
                                    &ws.root_path,
                                    &tmp_idx,
                                    &["checkout-index", "--force", "--", rel],
                                )
                                .await?;
                            }
                        }
                    }
                    Ok::<(), Error>(())
                }
                .await;
                let _ = tokio::fs::remove_file(&tmp_idx).await;
                res?;

                Ok(target_tree)
            }
        }
    }

    /// 计算三态结构化 Diff（`turn` / `unstaged` / `branch`，PRD §11.3 / §14.3）。
    pub async fn compute_diff(
        &self,
        ws: &PreparedWorkspace,
        task_id: &str,
        scope: DiffScopeKind,
        turn_seq: Option<u32>,
    ) -> Result<TaskDiffView> {
        if ws.checkout_mode == CheckoutMode::ScratchWorkspace {
            return compute_scratch_diff(&ws.root_path, scope, turn_seq).await;
        }

        let base_tree = match ws.base_commit.as_deref() {
            Some(c) => git_stdout(&ws.root_path, &["rev-parse", &format!("{c}^{{tree}}")]).await?,
            None => git_stdout(&ws.root_path, &["rev-parse", "HEAD^{tree}"]).await?,
        };

        let checkpoints = self
            .list_git_checkpoint_seqs(&ws.root_path, task_id)
            .await?;
        let (from_tree, to_tree, resolved_seq) = match scope {
            DiffScopeKind::Turn => {
                let target_seq = turn_seq.or_else(|| checkpoints.last().copied());
                match target_seq {
                    Some(seq) => {
                        let prev_seq = checkpoints.iter().copied().filter(|&s| s < seq).max();
                        let prev_tree = match prev_seq {
                            Some(ps) => {
                                let pref = Self::checkpoint_ref_name(task_id, ps);
                                git_stdout(
                                    &ws.root_path,
                                    &["rev-parse", &format!("{pref}^{{tree}}")],
                                )
                                .await
                                .unwrap_or_else(|_| base_tree.clone())
                            }
                            None => base_tree.clone(),
                        };
                        let curr_ref = Self::checkpoint_ref_name(task_id, seq);
                        let curr_tree = match git_stdout(
                            &ws.root_path,
                            &["rev-parse", &format!("{curr_ref}^{{tree}}")],
                        )
                        .await
                        {
                            Ok(tree) => tree,
                            Err(_) => {
                                let next_in_progress =
                                    checkpoints.last().copied().unwrap_or(0) + 1;
                                if seq == next_in_progress {
                                    let (live_tree, _, _) = self
                                        .write_git_working_tree_via_temp_index(&ws.root_path)
                                        .await?;
                                    live_tree
                                } else {
                                    return Err(Error::Other(format!(
                                        "未找到 Turn #{seq} 检查点"
                                    )));
                                }
                            }
                        };
                        (prev_tree, curr_tree, Some(seq))
                    }
                    None => {
                        let (live_tree, _, _) = self
                            .write_git_working_tree_via_temp_index(&ws.root_path)
                            .await?;
                        (base_tree, live_tree, None)
                    }
                }
            }
            DiffScopeKind::Unstaged => {
                let baseline_tree = match checkpoints.last().copied() {
                    Some(seq) => {
                        let r = Self::checkpoint_ref_name(task_id, seq);
                        git_stdout(&ws.root_path, &["rev-parse", &format!("{r}^{{tree}}")])
                            .await
                            .unwrap_or_else(|_| base_tree.clone())
                    }
                    None => git_stdout(&ws.root_path, &["rev-parse", "HEAD^{tree}"])
                        .await
                        .unwrap_or_else(|_| base_tree.clone()),
                };
                let (live_tree, _, _) = self
                    .write_git_working_tree_via_temp_index(&ws.root_path)
                    .await?;
                (baseline_tree, live_tree, checkpoints.last().copied())
            }
            DiffScopeKind::Branch => {
                let (live_tree, _, _) = self
                    .write_git_working_tree_via_temp_index(&ws.root_path)
                    .await?;
                (base_tree, live_tree, checkpoints.last().copied())
            }
        };

        let raw_out = run_git(
            &ws.root_path,
            &[
                "diff-tree",
                "-p",
                "--no-ext-diff",
                "-M",
                "-U3",
                &from_tree,
                &to_tree,
            ],
        )
        .await?;
        let raw_patch = crate::encoding::decode_diff_display(&raw_out.stdout);
        let files = parse_unified_diff(&raw_patch);
        let total_additions = files.iter().map(|f| f.additions).sum();
        let total_deletions = files.iter().map(|f| f.deletions).sum();

        Ok(TaskDiffView {
            scope,
            turn_seq: resolved_seq,
            from_ref: from_tree[..from_tree.len().min(12)].to_string(),
            to_ref: to_tree[..to_tree.len().min(12)].to_string(),
            total_additions,
            total_deletions,
            files,
            raw_patch,
        })
    }

    /// 导出从 `base_commit` 到当前候选树的原始字节级可应用补丁（保留 GBK/GB18030 与二进制原始字节）。
    pub async fn export_verified_patch_bytes(
        &self,
        ws: &PreparedWorkspace,
        expected_candidate_hash: &str,
    ) -> Result<Vec<u8>> {
        let (live_tree, _) = self.snapshot_workspace_tree_hash(ws).await?;
        if live_tree != expected_candidate_hash {
            return Err(Error::PolicyDenied(format!(
                "工作区候选哈希已变化（验证时为 {}，当前为 {}），请重新运行独立验收后再导出补丁",
                &expected_candidate_hash[..expected_candidate_hash.len().min(8)],
                &live_tree[..live_tree.len().min(8)],
            )));
        }
        let Some(ref base) = ws.base_commit else {
            return Err(Error::Other(
                "无 Git 基线提交的工作区不支持导出 Git 补丁".into(),
            ));
        };
        let base_tree =
            git_stdout(&ws.root_path, &["rev-parse", &format!("{base}^{{tree}}")]).await?;
        let out = run_git(
            &ws.root_path,
            &[
                "diff-tree",
                "-p",
                "--binary",
                "--no-ext-diff",
                &base_tree,
                &live_tree,
            ],
        )
        .await?;
        Ok(out.stdout)
    }

    /// 导出从 `base_commit` 到当前候选树的文本展示补丁（非 UTF-8 内容按 GB18030 解码供阅读；落盘/应用请优先使用 `export_verified_patch_bytes`）。
    pub async fn export_verified_patch(
        &self,
        ws: &PreparedWorkspace,
        expected_candidate_hash: &str,
    ) -> Result<String> {
        let bytes = self
            .export_verified_patch_bytes(ws, expected_candidate_hash)
            .await?;
        Ok(crate::encoding::decode_diff_display(&bytes))
    }

    /// 先执行 `git apply --check` 预检再安全将补丁应用至目标仓库（PRD §12 / DL-01）。
    pub async fn apply_patch_to_repo(&self, target_repo: &Path, patch_content: &str) -> Result<()> {
        self.apply_patch_bytes_to_repo(target_repo, patch_content.as_bytes())
            .await
    }

    /// 以原始字节方式执行 `git apply --check` 并应用补丁，避免非 UTF-8 仓库在转换过程中损毁字节。
    pub async fn apply_patch_bytes_to_repo(
        &self,
        target_repo: &Path,
        patch_bytes: &[u8],
    ) -> Result<()> {
        self.prepare_patch_bytes(target_repo, patch_bytes)
            .await?
            .check()
            .await?
            .apply()
            .await
    }

    pub async fn prepare_patch(
        &self,
        target_repo: &Path,
        patch_content: &str,
    ) -> Result<PreparedPatch> {
        self.prepare_patch_bytes(target_repo, patch_content.as_bytes())
            .await
    }

    pub async fn prepare_patch_bytes(
        &self,
        target_repo: &Path,
        patch_bytes: &[u8],
    ) -> Result<PreparedPatch> {
        if patch_bytes.iter().all(|b| b.is_ascii_whitespace()) {
            return Err(Error::Other("补丁内容为空，无需应用".into()));
        }
        tokio::fs::create_dir_all(&self.paths.cache_dir).await?;
        let patch = PreparedPatch {
            repo: target_repo.to_owned(),
            path: self
                .paths
                .cache_dir
                .join(format!("apply-{}.patch", Uuid::new_v4().simple())),
        };
        tokio::fs::write(&patch.path, patch_bytes).await?;
        Ok(patch)
    }

    /// 删除指定任务的全部隐藏检查点引用（确保 `git gc` 立即回收孤立无父快照对象，PRD §11.3 / WF-01）。
    pub async fn gc_task_checkpoints(
        &self,
        repo_or_worktree: &Path,
        task_id: &str,
    ) -> Result<usize> {
        let prefix = format!("refs/seevon/checkpoints/{}/", sanitize_segment(task_id));
        let out = run_git(
            repo_or_worktree,
            &["for-each-ref", "--format=%(refname)", &prefix],
        )
        .await?;
        let refs: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let mut deleted = 0;
        for r in refs {
            run_git(repo_or_worktree, &["update-ref", "-d", &r]).await?;
            deleted += 1;
        }
        Ok(deleted)
    }

    async fn list_git_checkpoint_seqs(&self, cwd: &Path, task_id: &str) -> Result<Vec<u32>> {
        let prefix = format!(
            "refs/seevon/checkpoints/{}/turn/",
            sanitize_segment(task_id)
        );
        let out = run_git(cwd, &["for-each-ref", "--format=%(refname)", &prefix]).await?;
        let mut seqs: Vec<u32> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| line.trim().strip_prefix(&prefix)?.parse::<u32>().ok())
            .collect();
        seqs.sort_unstable();
        seqs.dedup();
        Ok(seqs)
    }

    fn temp_index_path(&self) -> PathBuf {
        let dir = self.paths.cache_dir.join("git-tmp-idx");
        let _ = std::fs::create_dir_all(&dir);
        dir.join(format!("idx-{}", Uuid::new_v4().simple()))
    }

    async fn write_git_working_tree_via_temp_index(
        &self,
        worktree_root: &Path,
    ) -> Result<(String, u32, Vec<String>)> {
        let tmp_idx = self.temp_index_path();
        let result = async {
            if run_git(worktree_root, &["rev-parse", "--verify", "HEAD"])
                .await
                .is_ok()
            {
                git_with_index(worktree_root, &tmp_idx, &["read-tree", "HEAD"]).await?;
            }

            let porcelain_out = git_with_index_output(
                worktree_root,
                &tmp_idx,
                &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
            )
            .await?;

            let mut to_stage: Vec<String> = Vec::new();
            let mut skipped_large: Vec<String> = Vec::new();
            let mut entries = porcelain_out
                .stdout
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty());
            while let Some(entry) = entries.next() {
                if entry.len() < 4 {
                    continue;
                }
                let status = &entry[..2];
                let rel = String::from_utf8_lossy(&entry[3..]).into_owned();
                let is_untracked = status == b"??";

                if (status[0] == b'R'
                    || status[0] == b'C'
                    || status[1] == b'R'
                    || status[1] == b'C')
                    && let Some(orig) = entries.next()
                {
                    let orig_rel = String::from_utf8_lossy(orig).into_owned();
                    if !orig_rel.starts_with(".seevon/") && orig_rel != ".seevon" {
                        to_stage.push(orig_rel);
                    }
                }

                if rel.is_empty() || rel == ".seevon" || rel.starts_with(".seevon/") {
                    continue;
                }

                let full = worktree_root.join(&rel);
                if is_untracked
                    && let Ok(meta) = tokio::fs::symlink_metadata(&full).await
                    && meta.is_file()
                    && meta.len() > MAX_CHECKPOINT_UNTRACKED_BYTES
                {
                    skipped_large.push(rel);
                    continue;
                }
                to_stage.push(rel);
            }

            let changed_count = to_stage.len() as u32;
            if !to_stage.is_empty() {
                let mut child = git_base_command(worktree_root)
                    .env("GIT_INDEX_FILE", &tmp_idx)
                    .args(["update-index", "--add", "--remove", "-z", "--stdin"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;
                if let Some(mut stdin) = child.stdin.take() {
                    let mut buf = Vec::new();
                    for rel in &to_stage {
                        buf.extend_from_slice(rel.as_bytes());
                        buf.push(0);
                    }
                    stdin.write_all(&buf).await?;
                }
                let out = child.wait_with_output().await?;
                if !out.status.success() {
                    return Err(Error::Other(format!(
                        "git update-index 失败：{}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )));
                }
            }

            let write_out = git_with_index_output(worktree_root, &tmp_idx, &["write-tree"]).await?;
            let tree_hash = String::from_utf8_lossy(&write_out.stdout)
                .trim()
                .to_string();
            Ok((tree_hash, changed_count, skipped_large))
        }
        .await;

        let _ = tokio::fs::remove_file(&tmp_idx).await;
        result
    }

    async fn create_rootless_commit(
        &self,
        worktree_root: &Path,
        tree_hash: &str,
        message: &str,
    ) -> Result<String> {
        let out = git_base_command(worktree_root)
            .env("GIT_AUTHOR_NAME", "Seevon Checkpoint")
            .env("GIT_AUTHOR_EMAIL", "checkpoint@seevon.local")
            .env("GIT_COMMITTER_NAME", "Seevon Checkpoint")
            .env("GIT_COMMITTER_EMAIL", "checkpoint@seevon.local")
            .args(["commit-tree", tree_hash, "-m", message])
            .output()
            .await?;
        if !out.status.success() {
            return Err(Error::Other(format!(
                "git commit-tree 失败：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

async fn git_with_index(cwd: &Path, idx: &Path, args: &[&str]) -> Result<()> {
    let _ = git_with_index_output(cwd, idx, args).await?;
    Ok(())
}

async fn git_with_index_output(
    cwd: &Path,
    idx: &Path,
    args: &[&str],
) -> Result<std::process::Output> {
    let out = git_base_command(cwd)
        .env("GIT_INDEX_FILE", idx)
        .args(args)
        .output()
        .await?;
    if !out.status.success() {
        return Err(Error::Other(format!(
            "git {} 失败：{}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out)
}

// ==================== ScratchWorkspace 检查点与 Diff 支持 ====================

async fn collect_scratch_files(root: &Path) -> Result<(BTreeMap<String, Vec<u8>>, Vec<String>)> {
    let mut files = BTreeMap::new();
    let mut skipped = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let path = entry.path();
            let Ok(rel_path) = path.strip_prefix(root) else {
                continue;
            };
            let rel_str = rel_path.to_string_lossy().replace('\\', "/");
            if rel_str == ".seevon" || rel_str.starts_with(".seevon/") {
                continue;
            }
            let Ok(meta) = tokio::fs::symlink_metadata(&path).await else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                if meta.len() > MAX_CHECKPOINT_UNTRACKED_BYTES {
                    skipped.push(rel_str);
                } else if let Ok(bytes) = tokio::fs::read(&path).await {
                    files.insert(rel_str, bytes);
                }
            }
        }
    }
    Ok((files, skipped))
}

async fn compute_scratch_manifest_hash(root: &Path) -> Result<(String, Vec<String>)> {
    let (files, skipped) = collect_scratch_files(root).await?;
    let mut acc = Vec::new();
    for (rel, content) in &files {
        acc.extend_from_slice(rel.as_bytes());
        acc.push(b':');
        acc.extend_from_slice(sha256_hex(content).as_bytes());
        acc.push(b'\n');
    }
    Ok((sha256_hex(&acc), skipped))
}

async fn snapshot_scratch_turn(root: &Path, turn_seq: u32) -> Result<(String, u32, Vec<String>)> {
    let (files, skipped) = collect_scratch_files(root).await?;
    let snap_dir = root
        .join(".seevon")
        .join("checkpoints")
        .join(format!("turn-{turn_seq}"));
    if snap_dir.exists() {
        let _ = tokio::fs::remove_dir_all(&snap_dir).await;
    }
    tokio::fs::create_dir_all(&snap_dir).await?;
    let mut acc = Vec::new();
    for (rel, content) in &files {
        let target = snap_dir.join(rel);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&target, content).await?;
        acc.extend_from_slice(rel.as_bytes());
        acc.push(b':');
        acc.extend_from_slice(sha256_hex(content).as_bytes());
        acc.push(b'\n');
    }
    Ok((sha256_hex(&acc), files.len() as u32, skipped))
}

async fn restore_scratch_turn(root: &Path, turn_seq: u32) -> Result<String> {
    let snap_dir = root
        .join(".seevon")
        .join("checkpoints")
        .join(format!("turn-{turn_seq}"));
    if !snap_dir.is_dir() {
        return Err(Error::Other(format!("沙箱检查点不存在：Turn #{turn_seq}")));
    }
    let (current_files, _) = collect_scratch_files(root).await?;
    for rel in current_files.keys() {
        let _ = tokio::fs::remove_file(root.join(rel)).await;
    }
    let (snap_files, _) = collect_scratch_files(&snap_dir).await?;
    for (rel, bytes) in &snap_files {
        let dst = root.join(rel);
        if let Some(p) = dst.parent() {
            tokio::fs::create_dir_all(p).await?;
        }
        tokio::fs::write(&dst, bytes).await?;
    }
    let (hash, _) = compute_scratch_manifest_hash(root).await?;
    Ok(hash)
}

async fn compute_scratch_diff(
    root: &Path,
    scope: DiffScopeKind,
    turn_seq: Option<u32>,
) -> Result<TaskDiffView> {
    let (live_files, _) = collect_scratch_files(root).await?;
    let base_files: BTreeMap<String, Vec<u8>> = if let Some(seq) = turn_seq.filter(|&s| s > 1) {
        let prev_dir = root
            .join(".seevon")
            .join("checkpoints")
            .join(format!("turn-{}", seq - 1));
        if prev_dir.is_dir() {
            collect_scratch_files(&prev_dir).await?.0
        } else {
            BTreeMap::new()
        }
    } else {
        BTreeMap::new()
    };

    let mut all_keys: HashSet<String> = base_files.keys().cloned().collect();
    all_keys.extend(live_files.keys().cloned());
    let mut sorted_keys: Vec<String> = all_keys.into_iter().collect();
    sorted_keys.sort();

    let mut raw_patch = String::new();
    for path in sorted_keys {
        let old_str = base_files
            .get(&path)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        let new_str = live_files
            .get(&path)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        if old_str == new_str {
            continue;
        }
        let udiff = similar::TextDiff::from_lines(&old_str, &new_str)
            .unified_diff()
            .context_radius(3)
            .header(&format!("a/{path}"), &format!("b/{path}"))
            .to_string();
        raw_patch.push_str(&format!("diff --git a/{path} b/{path}\n{udiff}"));
    }

    let files = parse_unified_diff(&raw_patch);
    let total_additions = files.iter().map(|f| f.additions).sum();
    let total_deletions = files.iter().map(|f| f.deletions).sum();

    Ok(TaskDiffView {
        scope,
        turn_seq,
        from_ref: "scratch-base".into(),
        to_ref: "scratch-live".into(),
        total_additions,
        total_deletions,
        files,
        raw_patch,
    })
}

/// 将标准 `git diff` 统一补丁解析为结构化文件/Hunk/行模型（精确附带 `old_line` 与 `new_line` 行号）。
pub fn parse_unified_diff(patch: &str) -> Vec<TaskDiffFile> {
    let mut files: Vec<TaskDiffFile> = Vec::new();
    let mut cur_file: Option<TaskDiffFile> = None;
    let mut cur_hunk: Option<TaskDiffHunk> = None;
    let mut old_ln = 0u32;
    let mut new_ln = 0u32;

    let flush_hunk = |file: &mut Option<TaskDiffFile>, hunk: &mut Option<TaskDiffHunk>| {
        if let (Some(f), Some(h)) = (file.as_mut(), hunk.take()) {
            f.hunks.push(h);
        }
    };

    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush_hunk(&mut cur_file, &mut cur_hunk);
            if let Some(f) = cur_file.take() {
                files.push(f);
            }
            let (old_p, new_p) = parse_diff_git_header(rest);
            cur_file = Some(TaskDiffFile {
                path: new_p.clone(),
                old_path: (old_p != new_p).then_some(old_p),
                status: "modified".into(),
                additions: 0,
                deletions: 0,
                binary: false,
                hunks: Vec::new(),
            });
            continue;
        }

        let Some(ref mut f) = cur_file else {
            continue;
        };

        if line.starts_with("new file mode ") {
            f.status = "added".into();
            continue;
        }
        if line.starts_with("deleted file mode ") {
            f.status = "deleted".into();
            continue;
        }
        if line.starts_with("rename from ") {
            f.status = "renamed".into();
            f.old_path = line.strip_prefix("rename from ").map(str::to_string);
            continue;
        }
        if let Some(to) = line.strip_prefix("rename to ") {
            f.path = to.to_string();
            continue;
        }
        if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            f.binary = true;
            continue;
        }
        if line.starts_with("@@ ") {
            if let Some(h) = cur_hunk.take() {
                f.hunks.push(h);
            }
            let (os, ol, ns, nl) = parse_hunk_range(line);
            old_ln = os;
            new_ln = ns;
            cur_hunk = Some(TaskDiffHunk {
                header: line.to_string(),
                old_start: os,
                old_lines: ol,
                new_start: ns,
                new_lines: nl,
                lines: Vec::new(),
            });
            continue;
        }

        if let Some(ref mut h) = cur_hunk {
            if let Some(added) = line.strip_prefix('+') {
                f.additions += 1;
                h.lines.push(TaskDiffLine {
                    kind: "add".into(),
                    old_line: None,
                    new_line: Some(new_ln),
                    content: added.to_string(),
                });
                new_ln += 1;
            } else if let Some(removed) = line.strip_prefix('-') {
                f.deletions += 1;
                h.lines.push(TaskDiffLine {
                    kind: "del".into(),
                    old_line: Some(old_ln),
                    new_line: None,
                    content: removed.to_string(),
                });
                old_ln += 1;
            } else if let Some(ctx) = line.strip_prefix(' ') {
                h.lines.push(TaskDiffLine {
                    kind: "ctx".into(),
                    old_line: Some(old_ln),
                    new_line: Some(new_ln),
                    content: ctx.to_string(),
                });
                old_ln += 1;
                new_ln += 1;
            }
        }
    }

    flush_hunk(&mut cur_file, &mut cur_hunk);
    if let Some(f) = cur_file {
        files.push(f);
    }
    files
}

fn parse_diff_git_header(rest: &str) -> (String, String) {
    if let Some((left, right)) = rest.split_once(" b/") {
        let old_p = left.trim_start_matches("a/").trim_matches('"').to_string();
        let new_p = right.trim_matches('"').to_string();
        return (old_p, new_p);
    }
    let clean = rest.trim_matches('"').to_string();
    (clean.clone(), clean)
}

fn parse_hunk_range(header: &str) -> (u32, u32, u32, u32) {
    // 形如 `@@ -10,6 +12,8 @@ optional fn`
    let inner = header
        .strip_prefix("@@ ")
        .and_then(|s| s.split_once(" @@"))
        .map(|(r, _)| r)
        .unwrap_or("");
    let mut parts = inner.split_whitespace();
    let (os, ol) = parse_one_range(parts.next().unwrap_or("-1,0"), '-');
    let (ns, nl) = parse_one_range(parts.next().unwrap_or("+1,0"), '+');
    (os, ol, ns, nl)
}

fn parse_one_range(token: &str, prefix: char) -> (u32, u32) {
    let s = token.trim_start_matches(prefix);
    match s.split_once(',') {
        Some((start, count)) => (start.parse().unwrap_or(1), count.parse().unwrap_or(0)),
        None => (s.parse().unwrap_or(1), 1),
    }
}
