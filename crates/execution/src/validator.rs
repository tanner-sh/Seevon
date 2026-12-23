//! D-10 非 Agent 独立验收门禁（`IndependentValidator`，PRD §12 / VAL-01）：
//! 在 Agent 会话外部独立执行符号链接防逃逸检查、Diff 允许路径边界校验以及已批准的结构化编译/测试套件，
//! 产出绑定精确 `candidate_hash` 与 `evidence_hash` 的 `ValidationResult`。

use std::path::Path;
use std::time::Duration;

use seevon_core::{AppPaths, Result};
use seevon_domain::{CheckoutMode, TaskSpec, ValidationCheckResult, ValidationResult};

use crate::checkpoint::{CheckpointStore, DiffScopeKind};
use crate::sandbox::{ProcessGroupSupervisor, SandboxPolicy};
use crate::worktree::{PreparedWorkspace, sha256_hex};

pub struct IndependentValidator {
    paths: AppPaths,
    checkpoints: CheckpointStore,
}

impl IndependentValidator {
    pub fn new(paths: AppPaths) -> Self {
        let checkpoints = CheckpointStore::new(paths.clone());
        Self { paths, checkpoints }
    }

    /// 针对当前候选工作区运行完整 D-10 独立验收检查清单。
    /// `approved_commands` 仅接受来自项目配置或用户显式确认的结构化参数数组，绝不执行 Agent 自报文本命令。
    pub async fn validate(
        &self,
        task_id: &str,
        spec: &TaskSpec,
        ws: &PreparedWorkspace,
        approved_commands: &[Vec<String>],
    ) -> Result<ValidationResult> {
        self.validate_with_answer(task_id, spec, ws, approved_commands, None)
            .await
    }

    pub async fn validate_with_answer(
        &self,
        task_id: &str,
        spec: &TaskSpec,
        ws: &PreparedWorkspace,
        approved_commands: &[Vec<String>],
        answer: Option<&seevon_domain::TaskCheckpoint>,
    ) -> Result<ValidationResult> {
        let working_dir = ws.working_dir()?;
        let now = chrono::Utc::now().timestamp_millis();
        let (candidate_hash, skipped) = self.checkpoints.snapshot_workspace_tree_hash(ws).await?;
        let mut checks = Vec::new();

        // 1. 必选安全检查：符号链接目录逃逸检测（SEC-02 / PRD §12）
        let symlink_started = std::time::Instant::now();
        let escaped_links = scan_escaped_symlinks(&ws.root_path).await?;
        checks.push(ValidationCheckResult {
            check_id: "symlink-safety".into(),
            passed: escaped_links.is_empty(),
            required: true,
            summary: if escaped_links.is_empty() {
                "工作区符号链接边界安全检查通过".into()
            } else {
                format!(
                    "检测到指向工作区外部的越界符号链接：{}",
                    escaped_links.join(", ")
                )
            },
            command: None,
            exit_code: Some(if escaped_links.is_empty() { 0 } else { 1 }),
            duration_ms: symlink_started.elapsed().as_millis() as u64,
            output_excerpt: escaped_links.join("\n"),
        });

        // 2. Diff 允许路径范围检查（`allowed_paths` 配置非空或只读审查工作流时强制启用）
        let read_only_review = spec.workflow_id == "code-review-v1";
        if ws.working_subdir.as_os_str().is_empty()
            && (!spec.execution.allowed_paths.is_empty() || read_only_review)
        {
            let diff_started = std::time::Instant::now();
            let branch_diff = self
                .checkpoints
                .compute_diff(ws, task_id, DiffScopeKind::Branch, None)
                .await?;
            if read_only_review {
                let untouched = branch_diff.files.is_empty();
                checks.push(ValidationCheckResult {
                    check_id: "readonly-zero-diff".into(),
                    passed: untouched,
                    required: true,
                    summary: if untouched {
                        "只读审查工作流零文件改动校验通过".into()
                    } else {
                        format!(
                            "只读审查模式违规修改了 {} 个工作区文件",
                            branch_diff.files.len()
                        )
                    },
                    command: None,
                    exit_code: Some(if untouched { 0 } else { 1 }),
                    duration_ms: diff_started.elapsed().as_millis() as u64,
                    output_excerpt: branch_diff
                        .files
                        .iter()
                        .map(|f| f.path.as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                });
            } else {
                let violations = find_disallowed_diff_paths(
                    branch_diff.files.iter().map(|f| f.path.as_str()),
                    &spec.execution.allowed_paths,
                );
                checks.push(ValidationCheckResult {
                    check_id: "diff-scope-policy".into(),
                    passed: violations.is_empty(),
                    required: true,
                    summary: if violations.is_empty() {
                        format!(
                            "全部 {} 个变更文件均符合允许路径白名单",
                            branch_diff.files.len()
                        )
                    } else {
                        format!("发现超出允许路径白名单的修改：{}", violations.join(", "))
                    },
                    command: None,
                    exit_code: Some(if violations.is_empty() { 0 } else { 1 }),
                    duration_ms: diff_started.elapsed().as_millis() as u64,
                    output_excerpt: violations.join("\n"),
                });
            }
        }

        // 3. 客观构建与测试命令（按显式结构化配置 -> 项目标准构建清单自动识别）
        let effective_commands: Vec<Vec<String>> = if spec.is_research() {
            Vec::new()
        } else if !spec.execution.validation_commands.is_empty() {
            spec.execution.validation_commands.clone()
        } else if !approved_commands.is_empty() {
            approved_commands.to_vec()
        } else {
            discover_standard_validation_commands(&working_dir, ws.checkout_mode).await
        };

        if !effective_commands.is_empty() {
            let supervisor =
                ProcessGroupSupervisor::new(&self.paths.cache_dir, &format!("val-{task_id}"))?;
            let mut policy = SandboxPolicy::for_workspace(self.paths.clone(), working_dir.clone());
            policy.git_common_dir = ws.agent_git_dir();
            policy.env_overrides = ws.shared_env.clone();

            let per_cmd_timeout =
                Duration::from_secs(spec.execution.max_duration_seconds.clamp(30, 1800));
            for (idx, argv) in effective_commands.iter().enumerate() {
                let Some((prog, args)) = argv.split_first() else {
                    continue;
                };
                let check_id = format!("check-{}-{}", idx + 1, sanitize_id(prog));
                let cmd_display = argv.join(" ");
                match supervisor
                    .run_bounded_command(Path::new(prog), args, &policy, per_cmd_timeout)
                    .await
                {
                    Ok(out) => {
                        let passed = out.exit_code == 0 && !out.timed_out;
                        let combined = join_non_empty(&out.stdout, &out.stderr);
                        let summary = if passed {
                            format!("`{cmd_display}` 执行通过（{} ms）", out.duration_ms)
                        } else if out.timed_out {
                            format!("`{cmd_display}` 执行超时（{} ms）", out.duration_ms)
                        } else {
                            format!("`{cmd_display}` 失败（退出码 {}）", out.exit_code)
                        };
                        checks.push(ValidationCheckResult {
                            check_id,
                            passed,
                            required: true,
                            summary,
                            command: Some(cmd_display),
                            exit_code: Some(out.exit_code),
                            duration_ms: out.duration_ms,
                            output_excerpt: tail_chars(&combined, 4000),
                        });
                    }
                    Err(e) => {
                        checks.push(ValidationCheckResult {
                            check_id,
                            passed: false,
                            required: true,
                            summary: format!("无法启动验证命令 `{cmd_display}`：{e}"),
                            command: Some(cmd_display),
                            exit_code: Some(-1),
                            duration_ms: 0,
                            output_excerpt: e.to_string(),
                        });
                    }
                }
            }
        } else if ws.checkout_mode == CheckoutMode::ScratchWorkspace && !spec.is_research() {
            // 无代码仓库的调研/文档沙箱：校验已生成非空的输出文档或报告文件
            let doc_count = count_non_empty_scratch_outputs(&ws.root_path).await;
            checks.push(ValidationCheckResult {
                check_id: "scratch-deliverable-present".into(),
                passed: doc_count > 0,
                required: true,
                summary: if doc_count > 0 {
                    format!("沙箱已生成 {doc_count} 份非空输出产物")
                } else {
                    "沙箱尚未生成任何非空文档产物".into()
                },
                command: None,
                exit_code: Some(if doc_count > 0 { 0 } else { 1 }),
                duration_ms: 1,
                output_excerpt: String::new(),
            });
        } else if !spec.is_research() && !read_only_review {
            checks.push(ValidationCheckResult {
                check_id: "build-test-coverage".into(),
                passed: true,
                required: false,
                summary: "未配置且未自动发现标准编译或测试命令，代码逻辑待人工验证（本次仅完成安全与路径范围检查）".into(),
                command: None,
                exit_code: None,
                duration_ms: 0,
                output_excerpt: String::new(),
            });
        }

        // 若执行验证过程中某个测试命令在工作区留下了脏产物，再次采样确保候选哈希精确反映验证后工作区
        let (post_hash, post_skipped) = self.checkpoints.snapshot_workspace_tree_hash(ws).await?;
        if spec.is_research() {
            let base = if let Some(commit) = &ws.base_commit {
                crate::worktree::git_stdout(
                    &ws.root_path,
                    &["rev-parse", &format!("{commit}^{{tree}}")],
                )
                .await?
            } else {
                sha256_hex(&[])
            };
            let clean = base == candidate_hash
                && base == post_hash
                && skipped.is_empty()
                && post_skipped.is_empty();
            checks.push(ValidationCheckResult {
                check_id: "readonly-zero-diff".into(),
                passed: clean,
                required: true,
                summary: if clean {
                    "只读调研未更改工作区"
                } else {
                    "工作区偏离基线，禁止归档"
                }
                .into(),
                ..Default::default()
            });
            let answer =
                answer.filter(|c| c.tree_hash == post_hash && !c.summary.trim().is_empty());
            checks.push(ValidationCheckResult {
                check_id: "answer-present".into(),
                passed: answer.is_some(),
                required: true,
                summary: if answer.is_some() {
                    "已收到本轮回答，业务结论待核实"
                } else {
                    "本轮没有可归档的回答"
                }
                .into(),
                output_excerpt: answer
                    .map(|c| sha256_hex(c.summary.as_bytes()))
                    .unwrap_or_default(),
                ..Default::default()
            });
            if let Some(cp) = answer {
                let refs = crate::references::resolve(ws, &post_hash, &cp.summary, false).await?;
                let issues = refs
                    .iter()
                    .filter_map(|r| r.problem.as_ref().map(|p| format!("{} · {p}", r.label)))
                    .collect::<Vec<_>>();
                if !refs.is_empty() {
                    checks.push(ValidationCheckResult {
                        check_id: "source-locations".into(),
                        required: false,
                        passed: issues.is_empty(),
                        summary: format!(
                            "{} / {} 处引用已定位到候选版本，仅核对路径和行号",
                            refs.len() - issues.len(),
                            refs.len()
                        ),
                        output_excerpt: issues.join("\n"),
                        ..Default::default()
                    });
                }
            }
        }
        if !ws.working_subdir.as_os_str().is_empty() {
            let canon_working_dir =
                std::fs::canonicalize(&working_dir).unwrap_or_else(|_| working_dir.clone());
            let base = ws
                .base_commit
                .as_deref()
                .ok_or_else(|| seevon_core::Error::Other("缺少子目录任务基线".into()))?;
            // A skipped file is absent from the candidate tree and cannot be approved for delivery.
            let mut violations = skipped;
            violations.extend(post_skipped);
            // Inspect both sides of renames, without relying on the human-readable diff parser.
            for tree in [&candidate_hash, &post_hash] {
                let out = crate::worktree::run_git(
                    &ws.root_path,
                    &[
                        "diff",
                        "--no-renames",
                        "--name-only",
                        "-z",
                        base,
                        tree,
                        "--",
                    ],
                )
                .await?;
                let files = std::str::from_utf8(&out.stdout)
                    .map_err(|_| seevon_core::Error::Other("无法核验非 UTF-8 文件名".into()))?;
                for file in files.split_terminator('\0') {
                    let permitted = !read_only_review
                        && ws.relative_to_scope(file).is_some_and(|rel| {
                            spec.execution.allowed_paths.is_empty()
                                || find_disallowed_diff_paths(
                                    std::iter::once(rel),
                                    &spec.execution.allowed_paths,
                                )
                                .is_empty()
                        })
                        && !symlink_escapes_scope(&ws.root_path.join(file), &canon_working_dir)
                            .await;
                    if !permitted {
                        violations.push(file.to_string());
                    }
                }
                if candidate_hash == post_hash {
                    break;
                }
            }
            violations.sort();
            violations.dedup();
            checks.push(ValidationCheckResult {
                check_id: "subdirectory-scope".into(),
                passed: violations.is_empty(),
                required: true,
                summary: if violations.is_empty() {
                    "变更均在授权子目录内".into()
                } else {
                    format!("存在越界或未纳入快照的文件：{}", violations.join(", "))
                },
                command: None,
                exit_code: None,
                duration_ms: 0,
                output_excerpt: violations.join("\n"),
            });
        }

        let evidence_payload = serde_json::json!({
            "taskId": task_id,
            "candidateHash": post_hash,
            "validatedAt": now,
            "checks": checks,
        });
        let evidence_hash = format!(
            "sha256:{}",
            sha256_hex(evidence_payload.to_string().as_bytes())
        );

        Ok(ValidationResult {
            contract_version: 1,
            candidate_hash: post_hash,
            evidence_hash,
            validated_at: now,
            checks,
        })
    }
}

async fn discover_standard_validation_commands(
    root: &Path,
    mode: CheckoutMode,
) -> Vec<Vec<String>> {
    if mode == CheckoutMode::ScratchWorkspace {
        return Vec::new();
    }
    let mut cmds = Vec::new();
    if root.join("Cargo.toml").is_file() {
        cmds.push(vec!["cargo".into(), "test".into(), "--quiet".into()]);
    }
    if root.join("package.json").is_file()
        && let Ok(raw) = tokio::fs::read_to_string(root.join("package.json")).await
        && let Ok(pkg) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(scripts) = pkg.get("scripts").and_then(|s| s.as_object())
    {
        if scripts.contains_key("typecheck") {
            cmds.push(vec!["npm".into(), "run".into(), "typecheck".into()]);
        }
        if let Some(test_script) = scripts.get("test").and_then(|v| v.as_str())
            && !test_script.contains("no test specified")
        {
            cmds.push(vec!["npm".into(), "test".into()]);
        }
    }
    cmds
}

async fn symlink_escapes_scope(path: &Path, canon_scope: &Path) -> bool {
    let Ok(meta) = tokio::fs::symlink_metadata(path).await else {
        return false;
    };
    if !meta.file_type().is_symlink() {
        return false;
    }
    match std::fs::canonicalize(path) {
        Ok(resolved) => !resolved.starts_with(canon_scope),
        Err(_) => {
            let Ok(raw_target) = std::fs::read_link(path) else {
                return true;
            };
            if raw_target.is_absolute() {
                return true;
            }
            let parent = path
                .parent()
                .and_then(|p| std::fs::canonicalize(p).ok())
                .unwrap_or_else(|| canon_scope.to_path_buf());
            let mut normalized = std::path::PathBuf::new();
            for comp in parent.join(&raw_target).components() {
                match comp {
                    std::path::Component::ParentDir => {
                        if !normalized.pop() {
                            return true;
                        }
                    }
                    std::path::Component::CurDir => {}
                    other => normalized.push(other.as_os_str()),
                }
            }
            !normalized.starts_with(canon_scope)
        }
    }
}

async fn scan_escaped_symlinks(root: &Path) -> Result<Vec<String>> {
    let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut escaped = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if matches!(name, ".git" | "target" | "node_modules") {
                continue;
            }
            let Ok(meta) = tokio::fs::symlink_metadata(&path).await else {
                continue;
            };
            if meta.file_type().is_symlink() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                match std::fs::canonicalize(&path) {
                    Ok(resolved) => {
                        if !resolved.starts_with(&canon_root) {
                            escaped.push(format!("{rel} -> {}", resolved.display()));
                        }
                    }
                    Err(_) => {
                        // 悬空符号链接若指向绝对路径或父目录穿越，同样按越界处理
                        if let Ok(raw_target) = std::fs::read_link(&path) {
                            let joined = if raw_target.is_absolute() {
                                raw_target.clone()
                            } else {
                                dir.join(&raw_target)
                            };
                            if raw_target.is_absolute()
                                || raw_target
                                    .components()
                                    .any(|c| matches!(c, std::path::Component::ParentDir))
                            {
                                escaped.push(format!("{rel} -> {}", joined.display()));
                            }
                        }
                    }
                }
            } else if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    escaped.sort();
    Ok(escaped)
}

fn find_disallowed_diff_paths<'a>(
    changed_paths: impl Iterator<Item = &'a str>,
    allowed_patterns: &[String],
) -> Vec<String> {
    let compiled: Vec<glob::Pattern> = allowed_patterns
        .iter()
        .filter_map(|p| glob::Pattern::new(p.trim().trim_start_matches("./")).ok())
        .collect();
    let opts = glob::MatchOptions {
        case_sensitive: true,
        require_literal_separator: false,
        require_literal_leading_dot: false,
    };

    let mut violations = Vec::new();
    for path in changed_paths {
        let norm = path.trim_start_matches("./");
        let matched = compiled.iter().any(|pat| pat.matches_with(norm, opts));
        if !matched {
            violations.push(norm.to_string());
        }
    }
    violations
}

async fn count_non_empty_scratch_outputs(root: &Path) -> usize {
    let mut count = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let p = entry.path();
            if p.file_name().and_then(|n| n.to_str()) == Some(".seevon") {
                continue;
            }
            if let Ok(meta) = tokio::fs::symlink_metadata(&p).await {
                if meta.is_dir() {
                    stack.push(p);
                } else if meta.is_file() && meta.len() > 0 {
                    count += 1;
                }
            }
        }
    }
    count
}

fn sanitize_id(raw: &str) -> String {
    let name = Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(raw);
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect()
}

fn join_non_empty(a: &str, b: &str) -> String {
    match (a.trim().is_empty(), b.trim().is_empty()) {
        (true, true) => String::new(),
        (false, true) => a.trim().to_string(),
        (true, false) => b.trim().to_string(),
        (false, false) => format!("{}\n{}", a.trim(), b.trim()),
    }
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    let skip = total - max_chars;
    format!("…[前略]…\n{}", s.chars().skip(skip).collect::<String>())
}
