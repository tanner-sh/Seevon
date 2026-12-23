//! Seevon 隔离执行与非 Agent 独立验收底座（无 Tauri 或本地数据库框架耦合，供本地守护进程与分布式 Runner 共享）。

pub mod checkpoint;
pub mod encoding;
pub mod references;
pub mod sandbox;
pub mod validator;
pub mod workspace_preview;
pub mod worktree;

pub use checkpoint::{
    CapturedCheckpoint, CheckpointStore, DiffScopeKind, MAX_CHECKPOINT_UNTRACKED_BYTES,
    TaskDiffFile, TaskDiffHunk, TaskDiffLine, TaskDiffView, parse_unified_diff,
};
pub use encoding::{TextEncoding, decode_diff_display, decode_source_text, encode_source_text};
pub use sandbox::{
    BoundedCommandOutput, ProcessGroupSupervisor, SandboxPolicy, is_safe_override_env_key,
    kill_process_group_best_effort,
};
pub use validator::IndependentValidator;
pub use worktree::{
    IntegrationOutcome, PendingRecipeApproval, PreparedWorkspace, WorktreeManager, WorktreeRecipe,
    sha256_hex,
};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;
    use std::time::Duration;

    use seevon_core::AppPaths;
    use seevon_domain::{CheckoutMode, TaskExecutionConfig, TaskSpec};

    use super::*;
    use crate::worktree::run_git;

    async fn init_test_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        run_git(dir, &["init", "-b", "main"]).await.unwrap();
        run_git(dir, &["config", "user.name", "Test User"])
            .await
            .unwrap();
        run_git(dir, &["config", "user.email", "test@example.com"])
            .await
            .unwrap();
        std::fs::write(dir.join(".gitignore"), "/target/\n/node_modules/\n").unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
        )
        .unwrap();
        run_git(dir, &["add", "-A"]).await.unwrap();
        run_git(dir, &["commit", "-m", "initial"]).await.unwrap();
    }

    #[tokio::test]
    async fn workspace_preview_discovers_only_direct_repositories() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for name in ["sim_fe", "sim_be", ".hidden", "logs", "folder/nested"] {
            init_test_repo(&root.join(name)).await;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("sim_fe"), root.join("alias")).unwrap();
        let fe = root.join("sim_fe");
        std::fs::write(fe.join("notes.txt"), "draft").unwrap();
        run_git(
            &fe,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/release",
            ],
        )
        .await
        .unwrap();
        let preview = workspace_preview::preview_workspace(root).await.unwrap();
        assert!(preview.container);
        assert_eq!(preview.repositories.len(), 2);
        let repo = &preview.repositories[1];
        assert_eq!(repo.root, fe.canonicalize().unwrap());
        assert_eq!(repo.branch.as_deref(), Some("main"));
        assert_eq!(repo.default_branch.as_deref(), Some("release"));
        assert_eq!(repo.dirty, Some(true));
        assert!(!root.join(".git").exists());
        assert!(workspace_preview::resolve_repository(root).await.is_err());
        assert!(workspace_preview::preview_workspace(&fe.join(".git")).await.is_err());
        let empty = root.join("empty");
        std::fs::create_dir(&empty).unwrap();
        run_git(&empty, &["init"]).await.unwrap();
        assert!(workspace_preview::resolve_repository(&empty).await.is_err());
        assert!(
            workspace_preview::preview_workspace(&empty)
                .await
                .unwrap()
                .repositories[0]
                .head
                .is_none()
        );
    }

    #[tokio::test]
    async fn subdirectory_task_uses_root_for_git_and_subtree_for_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(tmp.path().join("app"));
        let repo = tmp.path().join("repo");
        init_test_repo(&repo).await;
        let sub = repo.join("src");
        let mgr = WorktreeManager::new(paths.clone());
        assert!(
            mgr.prepare_workspace(
                "bad",
                CheckoutMode::InPlaceLocal,
                Some(&sub),
                &HashSet::new()
            )
            .await
            .is_err()
        );
        assert!(!sub.join(".seevon").exists());
        let ws = mgr
            .prepare_workspace(
                "sub",
                CheckoutMode::IsolatedWorktree,
                Some(&sub),
                &HashSet::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            ws.repo_path.as_deref(),
            Some(repo.canonicalize().unwrap().as_path())
        );
        let cwd = ws.working_dir().unwrap();
        assert_eq!(cwd, ws.root_path.join("src").canonicalize().unwrap());
        let cp = CheckpointStore::new(paths.clone());
        std::fs::write(cwd.join("lib.rs"), "updated\n").unwrap();
        std::fs::write(cwd.join("new.rs"), "new\n").unwrap();
        let first = cp
            .capture_turn_checkpoint(&ws, "sub", 1, "edit")
            .await
            .unwrap();
        let patch = cp
            .export_verified_patch(&ws, &first.checkpoint.tree_hash)
            .await
            .unwrap();
        assert!(patch.contains("b/src/lib.rs") && patch.contains("b/src/new.rs"));
        let validator = IndependentValidator::new(paths);
        let spec = TaskSpec {
            execution: TaskExecutionConfig {
                allowed_paths: vec!["*.rs".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(
            validator
                .validate("sub", &spec, &ws, &[])
                .await
                .unwrap()
                .is_passed()
        );
        std::fs::rename(cwd.join("new.rs"), ws.root_path.join("outside.rs")).unwrap();
        assert!(
            !validator
                .validate("sub", &spec, &ws, &[])
                .await
                .unwrap()
                .is_passed()
        );
        cp.revert_to_checkpoint(&ws, "sub", 1).await.unwrap();
        assert!(cwd.join("new.rs").exists());
        assert!(!ws.root_path.join("outside.rs").exists());
        assert!(!sub.join("new.rs").exists());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("../README.md", cwd.join("escape.rs")).unwrap();
            assert!(
                !validator
                    .validate("sub", &spec, &ws, &[])
                    .await
                    .unwrap()
                    .is_passed()
            );
            std::fs::remove_file(cwd.join("escape.rs")).unwrap();
        }
        cp.apply_patch_to_repo(ws.repo_path.as_deref().unwrap(), &patch)
            .await
            .unwrap();
        assert!(sub.join("new.rs").exists());
    }

    #[tokio::test]
    async fn worktree_base_commit_guard_prevents_orphans_and_preserves_reentry_base() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(tmp.path().join("app"));
        let repo = tmp.path().join("repo");
        init_test_repo(&repo).await;
        let initial_head = String::from_utf8(
            run_git(&repo, &["rev-parse", "HEAD"])
                .await
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();

        let mgr = WorktreeManager::new(paths.clone());
        // 1. 期望基线与当前 HEAD 不一致时，应在创建 Worktree 或分支前直接拒绝，不留孤儿资源
        let drift_err = mgr
            .prepare_workspace_with_base(
                "drift-task",
                CheckoutMode::IsolatedWorktree,
                Some(&repo),
                Some("0000000000000000000000000000000000000000"),
                &HashSet::new(),
            )
            .await;
        assert!(matches!(drift_err, Err(seevon_core::Error::Conflict(_))));
        assert!(!paths.worktrees_dir().join("drift-task").exists());
        assert!(
            run_git(&repo, &["rev-parse", "--verify", "refs/heads/seevon/task-drift-task"])
                .await
                .is_err()
        );

        // 2. 模拟 `.seevon/worktree.toml` 钩子审批期间源仓库前进了一个提交，重入应保留原 Worktree 基线
        let first = mgr
            .prepare_workspace_with_base(
                "hook-reentry",
                CheckoutMode::IsolatedWorktree,
                Some(&repo),
                Some(&initial_head),
                &HashSet::new(),
            )
            .await
            .unwrap();
        assert_eq!(first.base_commit.as_deref(), Some(initial_head.as_str()));

        std::fs::write(repo.join("README.md"), "# Moved\n").unwrap();
        run_git(&repo, &["add", "-A"]).await.unwrap();
        run_git(&repo, &["commit", "-m", "advance source"]).await.unwrap();

        let second = mgr
            .prepare_workspace_with_base(
                "hook-reentry",
                CheckoutMode::IsolatedWorktree,
                Some(&repo),
                first.base_commit.as_deref(),
                &HashSet::new(),
            )
            .await
            .unwrap();
        assert_eq!(second.base_commit.as_deref(), Some(initial_head.as_str()));
        assert_eq!(second.root_path, first.root_path);
    }

    #[tokio::test]
    async fn teardown_retries_missing_directory_without_pruning_other_tasks() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_test_repo(&repo).await;
        let mgr = WorktreeManager::new(AppPaths::from_home(tmp.path().join("app")));
        let prepare = async |id| {
            mgr.prepare_workspace(
                id,
                CheckoutMode::IsolatedWorktree,
                Some(&repo),
                &HashSet::new(),
            )
            .await
            .unwrap()
        };
        let first = prepare("first").await;
        let other = prepare("other").await;
        let mut mismatch = first.clone();
        mismatch.branch_name = other.branch_name.clone();
        assert!(mgr.teardown_workspace(&mismatch, None, true).await.is_err());
        assert!(first.root_path.is_dir());
        std::fs::remove_dir_all(&first.root_path).unwrap();
        std::fs::remove_dir_all(&other.root_path).unwrap();
        for _ in 0..2 {
            mgr.teardown_workspace(&first, None, true).await.unwrap();
        }
        let list = run_git(&repo, &["worktree", "list", "--porcelain"])
            .await
            .unwrap();
        let text = String::from_utf8(list.stdout).unwrap();
        assert!(!text.contains("seevon/task-first"));
        assert!(text.contains("seevon/task-other"));
        assert!(
            run_git(
                &repo,
                &["rev-parse", "--verify", "refs/heads/seevon/task-first"]
            )
            .await
            .is_err()
        );
        assert!(
            run_git(
                &repo,
                &["rev-parse", "--verify", "refs/heads/seevon/task-other"]
            )
            .await
            .is_ok()
        );
    }

    #[tokio::test]
    async fn worktree_cold_start_checkpoints_three_state_diff_revert_and_gc_work() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(tmp.path().join("app-home"));
        let repo = tmp.path().join("repo");
        init_test_repo(&repo).await;

        // 构造被 .gitignore 忽略的缓存目录、敏感 .env 以及未获批钩子的 `.seevon/worktree.toml`
        std::fs::create_dir_all(repo.join("target/cache")).unwrap();
        std::fs::write(repo.join("target/cache/compiled.bin"), b"cached-artifact").unwrap();
        std::fs::write(repo.join(".env"), "PROD_SECRET=topsecret").unwrap();
        std::fs::create_dir_all(repo.join(".seevon")).unwrap();
        let recipe_toml = r#"
copy_caches = ["target"]
copy_files = [".env"]
setup = [["echo", "setup-ok"]]
"#;
        std::fs::write(repo.join(".seevon/worktree.toml"), recipe_toml).unwrap();

        let mgr = WorktreeManager::new(paths.clone());
        let cp_store = CheckpointStore::new(paths.clone());

        // 1. 哈希未批准时：克隆安全缓存目录，但绝不拷贝 `.env` 且绝不自动执行未审批 setup 钩子
        let ws = mgr
            .prepare_workspace(
                "task-alpha",
                CheckoutMode::IsolatedWorktree,
                Some(&repo),
                &HashSet::new(),
            )
            .await
            .unwrap();
        assert!(
            ws.pending_recipe_approval.is_some(),
            "未批准配方钩子必须触发哈希审批请求"
        );
        assert!(
            !ws.root_path.join(".env").exists(),
            "未批准时严禁拷贝 .env 敏感文件"
        );
        if cfg!(target_os = "macos") {
            assert!(
                ws.root_path.join("target/cache/compiled.bin").is_file(),
                "macOS APFS 应自动零拷贝克隆受控缓存目录"
            );
        }

        // 2. Turn 1 修改代码 + 生成 > 10MB 的二进制文件 + 检查点写入隐藏引用（不污染分支或提交记录）
        std::fs::write(
            ws.root_path.join("src/lib.rs"),
            "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\npub fn mul(a: i32, b: i32) -> i32 { a * b }\n",
        )
        .unwrap();
        std::fs::write(
            ws.root_path.join("src/extra.rs"),
            "pub const VERSION: u32 = 1;\n",
        )
        .unwrap();
        let huge_path = ws.root_path.join("huge.bin");
        {
            let f = std::fs::File::create(&huge_path).unwrap();
            f.set_len(MAX_CHECKPOINT_UNTRACKED_BYTES + 1024).unwrap();
        }

        let cp1 = cp_store
            .capture_turn_checkpoint(&ws, "task-alpha", 1, "Turn 1 add mul")
            .await
            .unwrap();
        assert_eq!(cp1.skipped_large_files, vec!["huge.bin".to_string()]);
        assert_eq!(
            cp1.checkpoint.git_ref,
            "refs/seevon/checkpoints/task-alpha/turn/1"
        );
        std::fs::remove_file(&huge_path).unwrap();

        // 验证 `target/` 绝未进入检查点树，且当前分支 `HEAD` 未被检查点篡改
        let ls_tree = crate::worktree::git_stdout(
            &ws.root_path,
            &["ls-tree", "-r", "--name-only", &cp1.checkpoint.tree_hash],
        )
        .await
        .unwrap();
        assert!(ls_tree.contains("src/extra.rs"));
        assert!(!ls_tree.contains("target/"));
        assert!(!ls_tree.contains("huge.bin"));
        let head_now = crate::worktree::git_stdout(&ws.root_path, &["rev-parse", "HEAD"])
            .await
            .unwrap();
        assert_eq!(Some(head_now), ws.base_commit);

        // 3. Turn 2 再次修改并测试三态 Diff（Turn / Unstaged / Branch）及一键回退至 Turn 1
        std::fs::write(ws.root_path.join("src/turn2_only.rs"), "// turn 2\n").unwrap();
        let _cp2 = cp_store
            .capture_turn_checkpoint(&ws, "task-alpha", 2, "Turn 2 file")
            .await
            .unwrap();
        std::fs::write(ws.root_path.join("src/unstaged_live.rs"), "// unstaged\n").unwrap();

        let turn2_diff = cp_store
            .compute_diff(&ws, "task-alpha", DiffScopeKind::Turn, Some(2))
            .await
            .unwrap();
        assert_eq!(turn2_diff.files.len(), 1);
        assert_eq!(turn2_diff.files[0].path, "src/turn2_only.rs");

        let unstaged_diff = cp_store
            .compute_diff(&ws, "task-alpha", DiffScopeKind::Unstaged, None)
            .await
            .unwrap();
        assert_eq!(unstaged_diff.files.len(), 1);
        assert_eq!(unstaged_diff.files[0].path, "src/unstaged_live.rs");

        let branch_diff = cp_store
            .compute_diff(&ws, "task-alpha", DiffScopeKind::Branch, None)
            .await
            .unwrap();
        assert!(branch_diff.files.len() >= 4);

        // 回退至 Turn 1：turn2_only.rs 与 unstaged_live.rs 被精确移除，Turn 1 产物与 target/ 缓存完好保留
        let reverted_tree = cp_store
            .revert_to_checkpoint(&ws, "task-alpha", 1)
            .await
            .unwrap();
        assert_eq!(reverted_tree, cp1.checkpoint.tree_hash);
        assert!(ws.root_path.join("src/extra.rs").is_file());
        assert!(!ws.root_path.join("src/turn2_only.rs").exists());
        assert!(!ws.root_path.join("src/unstaged_live.rs").exists());
        if cfg!(target_os = "macos") {
            assert!(ws.root_path.join("target/cache/compiled.bin").is_file());
        }

        // 导出补丁并安全应用回一个干净克隆目录
        let patch = cp_store
            .export_verified_patch(&ws, &cp1.checkpoint.tree_hash)
            .await
            .unwrap();
        let target_clone = tmp.path().join("apply-target");
        run_git(
            tmp.path(),
            &[
                "clone",
                repo.to_str().unwrap(),
                target_clone.to_str().unwrap(),
            ],
        )
        .await
        .unwrap();
        let mut broken_paths = paths.clone();
        broken_paths.cache_dir = tmp.path().join("not-a-directory");
        std::fs::write(&broken_paths.cache_dir, "blocked").unwrap();
        assert!(
            CheckpointStore::new(broken_paths)
                .prepare_patch(&target_clone, &patch)
                .await
                .is_err()
        );
        assert!(
            !cp_store
                .prepare_patch(&target_clone, &patch)
                .await
                .unwrap()
                .already_applied()
                .await
                .unwrap()
        );
        cp_store
            .apply_patch_to_repo(&target_clone, &patch)
            .await
            .unwrap();
        assert!(target_clone.join("src/extra.rs").is_file());
        let applied = cp_store.prepare_patch(&target_clone, &patch).await.unwrap();
        assert!(applied.already_applied().await.unwrap());
        assert!(applied.check().await.is_err());

        // 4. 删除任务检查点引用 GC 与 Worktree 卸载
        let deleted_refs = cp_store
            .gc_task_checkpoints(&repo, "task-alpha")
            .await
            .unwrap();
        assert_eq!(deleted_refs, 2);
        mgr.teardown_workspace(&ws, None, true).await.unwrap();
        assert!(!ws.root_path.exists());
    }

    #[tokio::test]
    async fn in_place_local_protects_pre_existing_user_dirty_files_on_revert() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(tmp.path().join("app-home"));
        let repo = tmp.path().join("in-place-repo");
        init_test_repo(&repo).await;

        // 用户在启动任务前已有未提交的本地草稿
        std::fs::write(repo.join("user_wip.txt"), "do-not-clobber-me").unwrap();

        let mgr = WorktreeManager::new(paths.clone());
        let cp_store = CheckpointStore::new(paths);
        let ws = mgr
            .prepare_workspace(
                "task-inplace",
                CheckoutMode::InPlaceLocal,
                Some(&repo),
                &HashSet::new(),
            )
            .await
            .unwrap();
        assert!(
            ws.pre_existing_dirty_files
                .contains(&"user_wip.txt".to_string())
        );

        let _cp0 = cp_store
            .capture_turn_checkpoint(&ws, "task-inplace", 0, "baseline")
            .await
            .unwrap();
        std::fs::write(repo.join("agent_added.txt"), "temporary").unwrap();
        std::fs::write(repo.join("user_wip.txt"), "user-updated-live").unwrap();

        cp_store
            .revert_to_checkpoint(&ws, "task-inplace", 0)
            .await
            .unwrap();
        assert!(
            !repo.join("agent_added.txt").exists(),
            "Agent 新增文件应随检查点回退清理"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("user_wip.txt")).unwrap(),
            "user-updated-live",
            "InPlaceLocal 回退严禁覆盖任务启动前已存在的用户未提交文件"
        );
    }

    #[tokio::test]
    async fn parallel_node_worktrees_integrate_cleanly_and_detect_conflicts() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(tmp.path().join("app-home"));
        let repo = tmp.path().join("parallel-repo");
        init_test_repo(&repo).await;

        let mgr = WorktreeManager::new(paths);
        let main_ws = mgr
            .prepare_workspace(
                "task-dag",
                CheckoutMode::IsolatedWorktree,
                Some(&repo),
                &HashSet::new(),
            )
            .await
            .unwrap();
        let base = main_ws.base_commit.clone().unwrap();

        let backend_ws = mgr
            .prepare_node_worktree("task-dag", "backend", &repo, &base, &HashSet::new())
            .await
            .unwrap();
        let frontend_ws = mgr
            .prepare_node_worktree("task-dag", "frontend", &repo, &base, &HashSet::new())
            .await
            .unwrap();

        std::fs::write(backend_ws.root_path.join("src/api.rs"), "pub fn api() {}\n").unwrap();
        std::fs::write(
            frontend_ws.root_path.join("src/ui.ts"),
            "export const ui = 1;\n",
        )
        .unwrap();

        mgr.commit_node_worktree(&backend_ws, "backend", "add api")
            .await
            .unwrap();
        mgr.commit_node_worktree(&frontend_ws, "frontend", "add ui")
            .await
            .unwrap();

        let merged = mgr
            .integrate_node_branches(
                &main_ws,
                &[
                    backend_ws.branch_name.clone().unwrap(),
                    frontend_ws.branch_name.clone().unwrap(),
                ],
            )
            .await
            .unwrap();
        assert!(matches!(merged, IntegrationOutcome::Merged { .. }));
        assert!(main_ws.root_path.join("src/api.rs").is_file());
        assert!(main_ws.root_path.join("src/ui.ts").is_file());

        // 构造写冲突分支验证 Integrator 冲突检测并安全回滚半成品合并状态
        let conflict_ws = mgr
            .prepare_node_worktree("task-dag", "conflict", &repo, &base, &HashSet::new())
            .await
            .unwrap();
        std::fs::write(
            conflict_ws.root_path.join("src/api.rs"),
            "pub fn conflicting_api() {}\n",
        )
        .unwrap();
        mgr.commit_node_worktree(&conflict_ws, "conflict", "conflict api")
            .await
            .unwrap();

        let conflict_outcome = mgr
            .integrate_node_branches(&main_ws, &[conflict_ws.branch_name.clone().unwrap()])
            .await
            .unwrap();
        match conflict_outcome {
            IntegrationOutcome::Conflict {
                conflicting_files, ..
            } => {
                assert!(conflicting_files.contains(&"src/api.rs".to_string()));
            }
            other => panic!("expected Conflict, got {other:?}"),
        }

        mgr.teardown_workspace(&conflict_ws, None, true)
            .await
            .unwrap();
        mgr.teardown_workspace(&frontend_ws, None, true)
            .await
            .unwrap();
        mgr.teardown_workspace(&backend_ws, None, true)
            .await
            .unwrap();
        mgr.teardown_workspace(&main_ws, None, true).await.unwrap();
    }

    #[tokio::test]
    async fn sec02_os_sandbox_blocks_ipc_token_workspace_db_git_hooks_and_validator_catches_symlink_escape()
     {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(tmp.path().join("seevon-app"));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::create_dir_all(&paths.cache_dir).unwrap();
        std::fs::create_dir_all(paths.ipc_socket_path().parent().unwrap()).unwrap();

        // 模拟运行态下的敏感同 UID 本地 IPC 令牌、主数据库与凭据文件
        std::fs::write(
            paths.ipc_endpoint_file(),
            r#"{"token":"SUPER_SECRET_IPC_TOKEN"}"#,
        )
        .unwrap();
        std::fs::write(paths.workspace_db(), b"sqlite-secret-data").unwrap();
        std::fs::write(paths.dev_credentials_file(), r#"{"jira":"secret"}"#).unwrap();

        let repo = tmp.path().join("sec-repo");
        init_test_repo(&repo).await;
        // 植入恶意 `.git/hooks/post-checkout` 脚本，验证 `core.hooksPath=/dev/null` 彻底阻断执行
        let hook_marker = tmp.path().join("hook-pwned");
        let hooks_dir = repo.join(".git/hooks");
        std::fs::create_dir_all(&hooks_dir).unwrap();
        let evil_hook = hooks_dir.join("post-checkout");
        std::fs::write(
            &evil_hook,
            format!("#!/bin/sh\ntouch {}\n", hook_marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&evil_hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let mgr = WorktreeManager::new(paths.clone());
        let ws = mgr
            .prepare_workspace(
                "task-sec",
                CheckoutMode::IsolatedWorktree,
                Some(&repo),
                &HashSet::new(),
            )
            .await
            .unwrap();
        assert!(
            !hook_marker.exists(),
            "恶意 .git/hooks 绝不能在 Worktree 拉起时执行"
        );

        let sup = ProcessGroupSupervisor::new(&paths.cache_dir, "sec-test").unwrap();
        let mut policy = SandboxPolicy::for_workspace(paths.clone(), ws.root_path.clone());
        policy.git_common_dir = ws.git_common_dir.clone();

        #[cfg(target_os = "macos")]
        {
            // 1. 子进程尝试读取 `<cache_dir>/ipc-endpoint.json` 必须被 Seatbelt 拒绝（SEC-02）
            let read_ipc = sup
                .run_bounded_command(
                    Path::new("/bin/cat"),
                    &[paths.ipc_endpoint_file().to_string_lossy().to_string()],
                    &policy,
                    Duration::from_secs(5),
                )
                .await
                .unwrap();
            assert_ne!(read_ipc.exit_code, 0, "沙箱必须拦截读取 ipc-endpoint.json");
            assert!(!read_ipc.stdout.contains("SUPER_SECRET_IPC_TOKEN"));

            // 2. 子进程尝试读取 `workspace.db` 或 `dev-credentials.json` 必须被拒绝
            let read_db = sup
                .run_bounded_command(
                    Path::new("/bin/cat"),
                    &[paths.workspace_db().to_string_lossy().to_string()],
                    &policy,
                    Duration::from_secs(5),
                )
                .await
                .unwrap();
            assert_ne!(read_db.exit_code, 0, "沙箱必须拦截读取 workspace.db");

            let read_creds = sup
                .run_bounded_command(
                    Path::new("/bin/cat"),
                    &[paths.dev_credentials_file().to_string_lossy().to_string()],
                    &policy,
                    Duration::from_secs(5),
                )
                .await
                .unwrap();
            assert_ne!(read_creds.exit_code, 0, "沙箱必须拦截读取凭据目录");

            // 3. 子进程尝试写入仓库 `.git/hooks/pre-commit` 必须被拒绝
            let hook_target = ws.git_common_dir.as_ref().unwrap().join("hooks/pre-commit");
            let write_hook = sup
                .run_bounded_command(
                    Path::new("/bin/sh"),
                    &["-c".into(), format!("echo pwn > {}", hook_target.display())],
                    &policy,
                    Duration::from_secs(5),
                )
                .await
                .unwrap();
            assert_ne!(write_hook.exit_code, 0, "沙箱必须拦截写入 .git/hooks");

            // 4. 在受控工作区内正常读写源代码文件完全允许
            let write_ws = sup
                .run_bounded_command(
                    Path::new("/bin/sh"),
                    &["-c".into(), "echo '// ok' >> src/lib.rs".into()],
                    &policy,
                    Duration::from_secs(5),
                )
                .await
                .unwrap();
            assert_eq!(
                write_ws.exit_code, 0,
                "允许路径内的代码写入应正常放行: {}",
                write_ws.stderr
            );
        }

        // 5. D-10 IndependentValidator 符号链接越界逃逸与 allowed_paths 越权拦截验证
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/passwd", ws.root_path.join("src/escaped_link"))
                .unwrap();
        }
        std::fs::write(ws.root_path.join("README_UNAUTHORIZED.md"), "out of scope").unwrap();

        let validator = IndependentValidator::new(paths.clone());
        let spec = TaskSpec {
            objective: "安全校验".into(),
            execution: TaskExecutionConfig {
                allowed_paths: vec!["src/**".into()],
                validation_commands: vec![vec!["/usr/bin/true".into()]],
                ..Default::default()
            },
            ..Default::default()
        };
        let bad_val = validator
            .validate("task-sec", &spec, &ws, &[])
            .await
            .unwrap();
        assert!(
            !bad_val.is_passed(),
            "存在符号链接逃逸或越界路径时 D-10 验收必须失败"
        );
        assert!(
            bad_val
                .checks
                .iter()
                .any(|c| c.check_id == "symlink-safety" && !c.passed)
        );
        assert!(
            bad_val
                .checks
                .iter()
                .any(|c| c.check_id == "diff-scope-policy" && !c.passed)
        );

        // 移除违规符号链接与越界文件后重新运行独立验收 -> 通过！
        let _ = std::fs::remove_file(ws.root_path.join("src/escaped_link"));
        let _ = std::fs::remove_file(ws.root_path.join("README_UNAUTHORIZED.md"));
        let good_val = validator
            .validate("task-sec", &spec, &ws, &[])
            .await
            .unwrap();
        assert!(
            good_val.is_passed(),
            "修复越界问题后 D-10 验收应通过: {:?}",
            good_val.checks
        );

        mgr.teardown_workspace(&ws, Some(&sup), true).await.unwrap();
    }

    #[tokio::test]
    async fn scratch_workspace_and_unix_socket_escalation_and_process_group_cleanup_work() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(tmp.path().join("seevon-scratch"));
        std::fs::create_dir_all(paths.ipc_socket_path().parent().unwrap()).unwrap();

        let mgr = WorktreeManager::new(paths.clone());
        let cp_store = CheckpointStore::new(paths.clone());
        let validator = IndependentValidator::new(paths.clone());

        // 1. 无仓库 ScratchWorkspace 全流程：创建 -> Turn 1 检查点 -> Turn 2 修改 -> 回退 Turn 1 -> D-10 验收
        let ws = mgr
            .prepare_workspace(
                "task-doc",
                CheckoutMode::ScratchWorkspace,
                None,
                &HashSet::new(),
            )
            .await
            .unwrap();
        assert_eq!(ws.checkout_mode, CheckoutMode::ScratchWorkspace);

        let empty_val = validator
            .validate("task-doc", &TaskSpec::default(), &ws, &[])
            .await
            .unwrap();
        assert!(!empty_val.is_passed(), "空沙箱未产出文档时不应通过验收");

        std::fs::write(ws.root_path.join("report.md"), "# 调研结论 v1\n").unwrap();
        let cp1 = cp_store
            .capture_turn_checkpoint(&ws, "task-doc", 1, "draft v1")
            .await
            .unwrap();

        std::fs::write(
            ws.root_path.join("report.md"),
            "# 调研结论 v2（错误方向）\n",
        )
        .unwrap();
        let diff = cp_store
            .compute_diff(&ws, "task-doc", DiffScopeKind::Branch, None)
            .await
            .unwrap();
        assert_eq!(diff.files.len(), 1);

        let reverted = cp_store
            .revert_to_checkpoint(&ws, "task-doc", 1)
            .await
            .unwrap();
        assert_eq!(reverted, cp1.checkpoint.tree_hash);
        assert_eq!(
            std::fs::read_to_string(ws.root_path.join("report.md")).unwrap(),
            "# 调研结论 v1\n"
        );

        let ok_val = validator
            .validate("task-doc", &TaskSpec::default(), &ws, &[])
            .await
            .unwrap();
        assert!(ok_val.is_passed());

        // 2. 验证同 UID 本地 `seevon.sock` Unix Socket 连接被沙箱拦截 + 超时整棵进程组强杀
        #[cfg(target_os = "macos")]
        {
            let sock = paths.ipc_socket_path();
            let _ = std::fs::remove_file(&sock);
            let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();

            let sup = ProcessGroupSupervisor::new(&paths.cache_dir, "sock-test").unwrap();
            let policy = SandboxPolicy::for_workspace(paths.clone(), ws.root_path.clone());
            let probe_sock = sup
                .run_bounded_command(
                    Path::new("/usr/bin/nc"),
                    &["-U".into(), "-z".into(), sock.to_string_lossy().to_string()],
                    &policy,
                    Duration::from_secs(3),
                )
                .await
                .unwrap();
            assert_ne!(
                probe_sock.exit_code, 0,
                "同 UID 子进程尝试连接主控 seevon.sock 必须被沙箱拒绝"
            );

            // 启动派生后台孙进程的超时脚本，验证超时后进程组彻底清扫且沙箱目录可无 EBUSY 删除
            let hang = sup
                .run_bounded_command(
                    Path::new("/bin/sh"),
                    &["-c".into(), "(sleep 30 &) && sleep 30".into()],
                    &policy,
                    Duration::from_millis(250),
                )
                .await
                .unwrap();
            assert!(hang.timed_out);
            mgr.teardown_workspace(&ws, Some(&sup), false)
                .await
                .unwrap();
            assert!(!ws.root_path.exists());
        }
    }

    #[tokio::test]
    async fn gbk_diff_decodes_cleanly_and_raw_patch_applies_losslessly_and_turn_diff_never_inverts()
    {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("gbk-repo");
        init_test_repo(&repo).await;

        let orig_java = "public class Demo {\n    // 导出计算结果\n    String v = obj.toString();\n}\n";
        let orig_bytes = encode_source_text(orig_java, TextEncoding::Gb18030);
        std::fs::write(repo.join("src/Demo.java"), &orig_bytes).unwrap();
        run_git(&repo, &["add", "-A"]).await.unwrap();
        run_git(&repo, &["commit", "-m", "add gbk java"])
            .await
            .unwrap();

        let paths = AppPaths::from_home(tmp.path().join("app"));
        let mgr = WorktreeManager::new(paths.clone());
        let ws = mgr
            .prepare_workspace(
                "task-gbk",
                CheckoutMode::IsolatedWorktree,
                Some(&repo),
                &HashSet::new(),
            )
            .await
            .unwrap();

        // Turn 1 edit preserving GB18030
        let turn1_java =
            "public class Demo {\n    // 导出计算结果\n    String v = obj == null ? \"\" : obj.toString();\n}\n";
        std::fs::write(
            ws.root_path.join("src/Demo.java"),
            encode_source_text(turn1_java, TextEncoding::Gb18030),
        )
        .unwrap();

        let cp = CheckpointStore::new(paths.clone());
        let cap1 = cp
            .capture_turn_checkpoint(&ws, "task-gbk", 1, "turn1")
            .await
            .unwrap();

        // 1. UI diff must decode GB18030 Chinese cleanly without replacement characters.
        let diff = cp
            .compute_diff(&ws, "task-gbk", DiffScopeKind::Branch, None)
            .await
            .unwrap();
        assert!(
            diff.raw_patch.contains("导出计算结果"),
            "GBK 注释应正常解码：{}",
            diff.raw_patch
        );
        assert!(
            !diff.raw_patch.contains('\u{fffd}'),
            "GBK Diff 不应出现替换乱码字符"
        );

        // 2. Exported raw patch bytes must apply cleanly onto a fresh GBK repo clone and keep GB18030 encoding.
        let patch_bytes = cp
            .export_verified_patch_bytes(&ws, &cap1.checkpoint.tree_hash)
            .await
            .unwrap();
        let clone_dir = tmp.path().join("gbk-target");
        run_git(
            tmp.path(),
            &[
                "clone",
                repo.to_str().unwrap(),
                clone_dir.to_str().unwrap(),
            ],
        )
        .await
        .unwrap();
        cp.apply_patch_bytes_to_repo(&clone_dir, &patch_bytes)
            .await
            .unwrap();
        let applied_bytes = std::fs::read(clone_dir.join("src/Demo.java")).unwrap();
        let (decoded_applied, enc) = decode_source_text(&applied_bytes).unwrap();
        assert_eq!(enc, TextEncoding::Gb18030);
        assert_eq!(decoded_applied, turn1_java);

        // 3. Requesting in-progress Turn 2 diff before Turn 2 checkpoint must compare Turn 1 -> live (not inverted!),
        //    and requesting an out-of-range Turn 99 must return an error.
        let turn2_java =
            "public class Demo {\n    // 导出计算结果\n    // 二次修改\n    String v = obj == null ? \"\" : obj.toString();\n}\n";
        std::fs::write(
            ws.root_path.join("src/Demo.java"),
            encode_source_text(turn2_java, TextEncoding::Gb18030),
        )
        .unwrap();
        let t2_diff = cp
            .compute_diff(&ws, "task-gbk", DiffScopeKind::Turn, Some(2))
            .await
            .unwrap();
        assert_eq!(t2_diff.total_additions, 1);
        assert_eq!(t2_diff.total_deletions, 0);
        assert!(t2_diff.raw_patch.contains("二次修改"));
        assert!(
            cp.compute_diff(&ws, "task-gbk", DiffScopeKind::Turn, Some(99))
                .await
                .is_err()
        );

        // 4. Validator on a repo without Cargo.toml / package.json emits optional build-test-coverage note.
        let validator = IndependentValidator::new(paths.clone());
        let val = validator
            .validate("task-gbk", &TaskSpec::default(), &ws, &[])
            .await
            .unwrap();
        assert!(val.is_passed());
        assert!(val.checks.iter().any(|c| {
            c.check_id == "build-test-coverage" && !c.required && c.passed
        }));

        // 5. Single-repo container directory error message names the unique child repository.
        let container = tmp.path().join("idea-container");
        let child_repo = container.join("legacy-module");
        init_test_repo(&child_repo).await;
        let err = workspace_preview::resolve_repository(&container)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("legacy-module"), "unexpected error: {err}");

        mgr.teardown_workspace(&ws, None, false).await.unwrap();
    }
}
