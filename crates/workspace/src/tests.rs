use seevon_domain::{ProviderType, TaskSource, TaskSourceKind, TaskSpec, TaskStatus};

use super::*;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("seevon-ws-{tag}-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn task_batch_rolls_back_and_reference_lifetime_follows_each_member() {
    let ws = Workspace::open(Path::new(":memory:")).unwrap();
    let input = |name: &str| CreateTaskInput {
        title: None,
        spec: TaskSpec {
            objective: name.into(),
            ..Default::default()
        },
        submit: false,
    };
    let files = std::collections::BTreeMap::from([("AGENTS.md".to_string(), "shared".to_string())]);
    assert!(
        ws.create_task_batch(vec![input("first"), input("")], &files)
            .is_err()
    );
    assert!(ws.list_tasks().unwrap().is_empty());
    assert_eq!(ws.latest_task_event_seq().unwrap(), 0);
    let (tasks, events) = ws
        .create_task_batch(vec![input("first"), input("second")], &files)
        .unwrap();
    assert!(!events.is_empty());
    ws.delete_task(&tasks[0].id).unwrap();
    assert!(ws.task_reference_files(&tasks[0].id).unwrap().is_empty());
    assert_eq!(
        ws.task_reference_files(&tasks[1].id).unwrap()[0].1,
        "shared"
    );
}

#[test]
fn schema_has_zero_inbox_table() {
    let dir = temp_dir("no-inbox");
    let ws = Workspace::open(&dir.join("workspace.db")).unwrap();
    let conn = ws.conn.lock().unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE lower(name) LIKE '%inbox%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0, "Seevon 数据库不得包含任何 inbox 表或索引");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn todo_attachments_markdown_and_repeat_withdrawal() {
    let dir = temp_dir("todo-enhancements");
    let ws = Workspace::open(&dir.join("workspace.db")).unwrap();

    let asset = ws.save_asset("application/pdf", b"%PDF-1.4").unwrap();
    let saved = ws
        .save_todo(TodoInput {
            title: "每周复盘".into(),
            notes: "**重点** 见设计文档".into(),
            markdown_notes: Some(true),
            due: Some("2026-11-29".into()),
            repeat: Some("weekly".into()),
            attachments: Some(vec![FileAttachment {
                id: asset.id.clone(),
                name: "架构评审稿.pdf".into(),
                mime: "application/pdf".into(),
                size: 8,
                created_at: asset.created_at,
            }]),
            ..Default::default()
        })
        .unwrap();

    // 附件文件名应被索引进 FTS5
    let hits = ws.search("架构评审稿", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, saved.id);

    // 完成重复待办生成下一条并记录 next_id
    let done = ws.set_todo_done(&saved.id, true).unwrap();
    assert!(done.done);
    assert!(done.next_id.is_some());
    assert_eq!(ws.todos().unwrap().len(), 2);

    // 取消完成时自动撤回未完成的下一条并恢复重复规则
    let undone = ws.set_todo_done(&saved.id, false).unwrap();
    assert!(!undone.done);
    assert_eq!(undone.repeat.as_deref(), Some("weekly"));
    assert_eq!(ws.todos().unwrap().len(), 1);

    // 软删除与恢复
    ws.delete_todo(&saved.id).unwrap();
    assert!(ws.todos().unwrap().is_empty());
    ws.restore_todo(&saved.id).unwrap();
    assert_eq!(ws.todos().unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn jira_synced_todo_preserves_manual_title_and_due_edits() {
    let dir = temp_dir("jira-sync");
    let ws = Workspace::open(&dir.join("workspace.db")).unwrap();

    ws.sync_jira_todos(&[AssignedIssue {
        key: "SV-10".into(),
        summary: "原始标题".into(),
        due: Some("2026-12-01".into()),
    }])
    .unwrap();

    // 用户手工修改标题，但保留截止日期
    let todo = ws.todo("jira-SV-10").unwrap().unwrap();
    ws.save_todo(TodoInput {
        id: Some(todo.id.clone()),
        title: "我的自定义标题".into(),
        due: todo.due.clone(),
        ref_system: todo.ref_system.clone(),
        ref_key: todo.ref_key.clone(),
        ref_title: todo.ref_title.clone(),
        ..Default::default()
    })
    .unwrap();

    // 上游标题和日期都变化：手工改过的标题保留，未改过的日期跟随更新
    ws.sync_jira_todos(&[AssignedIssue {
        key: "SV-10".into(),
        summary: "上游新标题".into(),
        due: Some("2026-12-05".into()),
    }])
    .unwrap();

    let updated = ws.todo("jira-SV-10").unwrap().unwrap();
    assert_eq!(updated.title, "我的自定义标题");
    assert_eq!(updated.due.as_deref(), Some("2026-12-05"));
    assert_eq!(updated.source_title.as_deref(), Some("上游新标题"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn daily_journal_is_rejected_and_legacy_daily_records_are_excluded_everywhere() {
    let dir = temp_dir("no-daily");
    let sync_root = dir.join("Seevon").join("v1");
    let ws = Workspace::open(&dir.join("workspace.db")).unwrap();

    // 显式拒绝创建 daily 文档
    let err = ws.save_doc(DocInput {
        kind: "daily".into(),
        title: "2026-12-01".into(),
        content: "不应允许写入".into(),
        ..Default::default()
    });
    assert!(err.is_err(), "save_doc 必须拒绝 kind == daily");

    // 模拟旧库物理表中残留的 daily 行与正常笔记共存
    let note = ws
        .save_doc(DocInput {
            kind: "note".into(),
            title: "架构周记".into(),
            content: "引用 PROJ-101 关键决策".into(),
            tags: vec!["架构".into()],
            ..Default::default()
        })
        .unwrap();
    {
        let conn = ws.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO docs (id, kind, title, content, tags, day, pinned, created_at, updated_at, updated_by, base_at, deleted, dirty)
             VALUES ('daily-2026-11-29', 'daily', '2026-11-29', 'PROJ-101 遗留日记内容', '[\"日记标签\"]', '2026-11-29', 0, 100, 100, 'legacy-dev', 0, 0, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO search (item_type, item_id, title, body) VALUES ('doc', 'daily-2026-11-29', '2026-11-29', 'PROJ-101 遗留日记内容')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO object_links (source_type, source_id, target_type, target_id, relation, created_at)
             VALUES ('doc', 'daily-2026-11-29', 'jira', 'PROJ-101', 'reference', 100)",
            [],
        )
        .unwrap();
    }

    assert!(ws.docs("daily").unwrap().is_empty());
    assert!(ws.full_docs("daily").unwrap().is_empty());
    assert!(ws.deleted_docs(Some("daily"), 0).unwrap().is_empty());
    assert!(ws.doc("daily-2026-11-29").unwrap().is_none());
    assert_eq!(ws.tags().unwrap(), vec![("架构".to_string(), 1)]);

    let hits = ws.search("遗留日记内容", 10).unwrap();
    assert!(hits.is_empty(), "全文搜索必须过滤 daily 文档");
    let jira_backlinks = ws.backlinks("jira", "PROJ-101").unwrap();
    assert_eq!(jira_backlinks.len(), 1);
    assert_eq!(jira_backlinks[0].id, note.id);

    // 对端旧版 JSONL 中若含有 incoming.kind == "daily"，同步导入必须直接跳过
    std::fs::create_dir_all(sync_root.join("devices")).unwrap();
    std::fs::write(
        sync_root.join("devices").join("peer-old.jsonl"),
        concat!(
            r#"{"type":"doc","row":{"id":"daily-2026-11-30","kind":"daily","title":"2026-11-30","content":"旧同步日记","tags":[],"day":"2026-11-30","pinned":false,"createdAt":200,"updatedAt":200,"updatedBy":"peer-old","baseAt":0,"deleted":false}}"#,
            "\n",
            r#"{"type":"doc","row":{"id":"note-from-old","kind":"note","title":"旧版无附件字段笔记","content":"正常同步内容","tags":[],"pinned":false,"createdAt":201,"updatedAt":201,"updatedBy":"peer-old","baseAt":0,"deleted":false}}"#,
            "\n"
        ),
    )
    .unwrap();
    let sync_rep = ws.sync(&sync_root).unwrap();
    assert_eq!(sync_rep.imported, 1);
    assert!(ws.doc("daily-2026-11-30").unwrap().is_none());
    let imported_note = ws.doc("note-from-old").unwrap().unwrap();
    assert_eq!(imported_note.title, "旧版无附件字段笔记");
    assert!(imported_note.attachments.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sync_preserves_concurrent_edits_in_both_timestamp_orders_idempotently_and_excludes_tasks() {
    let dir = temp_dir("sync-conflicts");
    let sync_root = dir.join("Seevon").join("v1");
    let ws_a = Workspace::open(&dir.join("a.db")).unwrap();
    let ws_b = Workspace::open(&dir.join("b.db")).unwrap();

    // 设备 A 创建两篇基线文档 + 一条本地自主任务（tasks 严禁参与同步）
    let doc_newer_peer = ws_a
        .save_doc(DocInput {
            id: Some("doc-peer-wins".into()),
            kind: "note".into(),
            title: "接口设计".into(),
            content: "v0 基线".into(),
            ..Default::default()
        })
        .unwrap();
    let doc_older_peer = ws_a
        .save_doc(DocInput {
            id: Some("doc-local-wins".into()),
            kind: "page".into(),
            title: "部署手册".into(),
            content: "v0 初始步骤".into(),
            ..Default::default()
        })
        .unwrap();
    ws_a.create_task(CreateTaskInput {
        title: Some("私密本地自主任务".into()),
        spec: TaskSpec {
            objective: "给登录接口增加限流".into(),
            workflow_id: "software-delivery-v1".into(),
            ..Default::default()
        },
        submit: true,
    })
    .unwrap();

    ws_a.sync(&sync_root).unwrap();
    ws_b.sync(&sync_root).unwrap();
    assert!(
        ws_b.list_tasks().unwrap().is_empty(),
        "自主任务不得通过同步文件夹同步"
    );

    // ---------------- 场景 1：incoming 时间戳较新（wins == true） ----------------
    let a_edit_1 = ws_a
        .save_doc(DocInput {
            id: Some(doc_newer_peer.id.clone()),
            kind: "note".into(),
            title: "接口设计".into(),
            content: "v0 基线\n设备A较早并发修改".into(),
            ..Default::default()
        })
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let b_edit_1 = ws_b
        .save_doc(DocInput {
            id: Some(doc_newer_peer.id.clone()),
            kind: "note".into(),
            title: "接口设计".into(),
            content: "v0 基线\n设备B较新并发修改".into(),
            ..Default::default()
        })
        .unwrap();

    // B 先导出较新修改，A 同步时 wins == true：主文档更新为 B 版本，A 本地版本存为确定性冲突副本
    ws_b.sync(&sync_root).unwrap();
    let rep_a1 = ws_a.sync(&sync_root).unwrap();
    assert_eq!(
        rep_a1.conflicts, 1,
        "wins == true 并发修改应产生 1 份冲突副本"
    );
    assert_eq!(
        ws_a.doc(&doc_newer_peer.id).unwrap().unwrap().content,
        b_edit_1.content
    );
    let expected_conflict_1 =
        crate::sync::conflict_doc_id(&a_edit_1.id, &a_edit_1.updated_by, a_edit_1.updated_at);
    assert!(crate::sync::safe_id(&expected_conflict_1));
    let copy_1 = ws_a
        .doc(&expected_conflict_1)
        .unwrap()
        .expect("应生成确定性 ID 的冲突副本");
    assert_eq!(copy_1.title, "接口设计（冲突副本）");
    assert_eq!(copy_1.content, a_edit_1.content);

    // ---------------- 场景 2：incoming 时间戳较旧（wins == false，修复静默丢数据 Bug） ----------------
    let a_edit_2 = ws_a
        .save_doc(DocInput {
            id: Some(doc_older_peer.id.clone()),
            kind: "page".into(),
            title: "部署手册-A离线修订".into(),
            content: "v0 初始步骤\n设备A离线较早保存的内容".into(),
            ..Default::default()
        })
        .unwrap();
    // A 先离线落盘到同步日志（时间戳较早），此时 B 尚未拉取
    ws_a.sync(&sync_root).unwrap();

    std::thread::sleep(std::time::Duration::from_millis(5));
    let b_edit_2 = ws_b
        .save_doc(DocInput {
            id: Some(doc_older_peer.id.clone()),
            kind: "page".into(),
            title: "部署手册".into(),
            content: "v0 初始步骤\n设备B稍晚保存的内容".into(),
            ..Default::default()
        })
        .unwrap();

    // B 执行同步：导出自身较新版本后读取 A 的较早并发记录（wins == false）
    let rep_b2 = ws_b.sync(&sync_root).unwrap();
    assert_eq!(
        rep_b2.conflicts, 1,
        "wins == false 时绝不能静默丢弃对端较早的并发修改"
    );
    assert_eq!(
        ws_b.doc(&doc_older_peer.id).unwrap().unwrap().content,
        b_edit_2.content,
        "主文档应继续保持时间戳较新的本机版本"
    );
    let expected_conflict_2 =
        crate::sync::conflict_doc_id(&a_edit_2.id, &a_edit_2.updated_by, a_edit_2.updated_at);
    assert!(crate::sync::safe_id(&expected_conflict_2));
    let copy_2_on_b = ws_b
        .doc(&expected_conflict_2)
        .unwrap()
        .expect("B 上必须保留 A 较早并发修改的冲突副本");
    assert_eq!(copy_2_on_b.title, "部署手册-A离线修订（冲突副本）");
    assert_eq!(copy_2_on_b.content, a_edit_2.content);

    // 双方继续同步收敛 + 强制触发 compact 快照重写重读，验证幂等性（绝不重复产生多余冲突副本）
    ws_b.sync(&sync_root).unwrap();
    ws_a.sync(&sync_root).unwrap();
    ws_b.sync(&sync_root).unwrap();

    {
        let conn_a = ws_a.conn.lock().unwrap();
        let log_a = sync_root
            .join("devices")
            .join(format!("{}.jsonl", ws_a.device_id()));
        crate::sync::compact(&conn_a, &log_a).unwrap();
        let conn_b = ws_b.conn.lock().unwrap();
        let log_b = sync_root
            .join("devices")
            .join(format!("{}.jsonl", ws_b.device_id()));
        crate::sync::compact(&conn_b, &log_b).unwrap();
    }

    let rep_after_compact_a = ws_a.sync(&sync_root).unwrap();
    let rep_after_compact_b = ws_b.sync(&sync_root).unwrap();
    assert_eq!(
        rep_after_compact_a.conflicts, 0,
        "快照重读不得重复生成冲突副本"
    );
    assert_eq!(
        rep_after_compact_b.conflicts, 0,
        "快照重读不得重复生成冲突副本"
    );

    assert_eq!(
        ws_a.docs("note").unwrap().len(),
        2,
        "note 应仅有主文档 + 1 份冲突副本"
    );
    assert_eq!(
        ws_b.docs("note").unwrap().len(),
        2,
        "对端也应看到回传的 note 冲突副本"
    );
    assert_eq!(
        ws_a.docs("page").unwrap().len(),
        2,
        "page 应仅有主文档 + 1 份冲突副本"
    );
    assert_eq!(
        ws_b.docs("page").unwrap().len(),
        2,
        "page 应仅有主文档 + 1 份冲突副本"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn task_delegation_creates_typed_link_and_enforces_state_machine() {
    let dir = temp_dir("task-domain");
    let ws = Workspace::open(&dir.join("workspace.db")).unwrap();

    let todo = ws
        .save_todo(TodoInput {
            title: "优化鉴权中间件".into(),
            ..Default::default()
        })
        .unwrap();
    let task = ws
        .create_task(CreateTaskInput {
            title: None,
            spec: TaskSpec {
                source: TaskSource {
                    kind: TaskSourceKind::TodoDelegation,
                    ref_id: Some(todo.id.clone()),
                    ref_title: Some(todo.title.clone()),
                },
                objective: "为鉴权中间件增加限流并补充单元测试".into(),
                project_id: Some("auth-service".into()),
                workflow_id: "software-delivery-v1".into(),
                acceptance_criteria: vec!["cargo test 通过".into()],
                ..Default::default()
            },
            submit: false,
        })
        .unwrap();

    assert_eq!(task.status, TaskStatus::Draft);
    let links = ws.object_links_for("todo", &todo.id).unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].target_id, task.id);
    assert_eq!(links[0].relation, "delegated_to");
    let related = ws.backlinks("todo", &todo.id).unwrap();
    assert_eq!(related.len(), 1);
    assert_eq!(related[0].kind, "task");
    assert_eq!(related[0].id, task.id);
    assert_eq!(ws.backlinks("task", &task.id).unwrap()[0].id, todo.id);

    // 禁止从 DRAFT 直接跳到 DELIVERED
    assert!(
        ws.transition_task_status(&task.id, TaskStatus::Delivered, Some(1))
            .is_err()
    );

    let mut edit = CreateTaskInput {
        title: Some("修改后的目标".into()),
        spec: task.spec.clone(),
        submit: false,
    };
    edit.spec.objective = "  补齐限流验证  ".into();
    edit.spec.source = Default::default();
    let edited = ws.update_task_draft(&task.id, edit.clone(), 1).unwrap();
    assert_eq!(edited.id, task.id);
    assert_eq!(edited.created_at, task.created_at);
    assert_eq!(edited.revision, 2);
    assert_eq!(edited.status, TaskStatus::Draft);
    assert_eq!(edited.spec.source, task.spec.source);
    assert_eq!(edited.objective, "补齐限流验证");
    assert_eq!(edited.spec.objective, edited.objective);
    assert_eq!(
        ws.backlinks("todo", &todo.id).unwrap()[0].title,
        edited.title
    );
    assert!(ws.update_task_draft(&task.id, edit.clone(), 1).is_err());

    edit.submit = true;
    let queued = ws.update_task_draft(&task.id, edit.clone(), 2).unwrap();
    assert_eq!(queued.revision, 3);
    assert_eq!(queued.status, TaskStatus::Queued);
    assert_eq!(
        ws.get_task(&task.id).unwrap().unwrap().status,
        TaskStatus::Queued
    );
    assert!(ws.update_task_draft(&task.id, edit.clone(), 3).is_err());
    assert!(
        ws.transition_task_status(&task.id, TaskStatus::Contextualizing, Some(1))
            .is_err()
    );

    let cancelled = ws.cancel_task(&task.id, queued.revision).unwrap();
    assert_eq!(cancelled.status, TaskStatus::Cancelled);
    let mut active = cancelled;
    for status in [
        TaskStatus::Queued,
        TaskStatus::Contextualizing,
        TaskStatus::Planning,
        TaskStatus::AwaitingApproval,
        TaskStatus::Running,
    ] {
        active = ws
            .transition_task_status(&active.id, status, Some(active.revision))
            .unwrap();
    }
    let cancelling = ws.cancel_task(&active.id, active.revision).unwrap();
    assert_eq!(cancelling.status, TaskStatus::Cancelling);
    assert!(ws.cancel_task(&active.id, cancelling.revision).is_err());

    // AgentProfile CRUD
    let prof = ws
        .save_agent_profile(SaveAgentProfileInput {
            name: "Codex Dev".into(),
            provider_type: ProviderType::CodexCli,
            role_default: Some("developer".into()),
            model: Some("gpt-5-codex".into()),
            enabled: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws.list_agent_profiles().unwrap().len(), 1);
    ws.delete_agent_profile(&prof.id).unwrap();
    assert!(ws.list_agent_profiles().unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn doc_cascade_delete_and_restore() {
    let dir = temp_dir("doc-restore");
    let ws = Workspace::open(&dir.join("workspace.db")).unwrap();

    let parent = ws
        .save_doc(DocInput {
            kind: "page".into(),
            title: "父页面".into(),
            ..Default::default()
        })
        .unwrap();
    let child = ws
        .save_doc(DocInput {
            kind: "page".into(),
            title: "子页面".into(),
            parent_id: Some(parent.id.clone()),
            ..Default::default()
        })
        .unwrap();

    assert_eq!(ws.delete_doc(&parent.id).unwrap(), 2);
    assert!(ws.docs("page").unwrap().is_empty());
    assert_eq!(ws.restore_doc(&parent.id).unwrap(), 2);
    assert_eq!(ws.docs("page").unwrap().len(), 2);
    assert_eq!(
        ws.doc(&child.id).unwrap().unwrap().parent_id.as_deref(),
        Some(parent.id.as_str())
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn patch_todo_and_doc_preserve_all_unspecified_fields_and_block_deleted_revival() {
    let dir = temp_dir("patch-preserve");
    let ws = Workspace::open(&dir.join("workspace.db")).unwrap();

    let created = ws
        .save_todo(TodoInput {
            title: "初始待办".into(),
            notes: "保留备注".into(),
            markdown_notes: Some(true),
            due: Some("2026-12-20".into()),
            priority: 3,
            ref_system: Some("jira".into()),
            ref_key: Some("SV-99".into()),
            ref_title: Some("关联单据".into()),
            remind_at: Some(1_765_000_000_000),
            repeat: Some("monthly".into()),
            checklist: vec![ChecklistItem {
                id: "c1".into(),
                text: "核对清单".into(),
                done: true,
            }],
            ..Default::default()
        })
        .unwrap();
    let completed = ws.set_todo_done(&created.id, true).unwrap();
    assert!(completed.done);

    // 仅修改标题，其他全部字段必须保持原值
    let renamed = ws
        .patch_todo(
            &completed.id,
            TodoPatch {
                title: Some("仅改名后的待办".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(renamed.title, "仅改名后的待办");
    assert!(renamed.done);
    assert_eq!(renamed.completed_at, completed.completed_at);
    assert_eq!(renamed.notes, "保留备注");
    assert!(renamed.markdown_notes);
    assert_eq!(renamed.due.as_deref(), Some("2026-12-20"));
    assert_eq!(renamed.priority, 3);
    assert_eq!(renamed.remind_at, Some(1_765_000_000_000));
    assert_eq!(renamed.next_id, completed.next_id);
    assert_eq!(renamed.checklist, completed.checklist);
    assert_eq!(renamed.ref_key.as_deref(), Some("SV-99"));

    // 文档局部更新保留正文、标签、父节点与置顶；删除后延迟普通保存不得将其复活
    let parent = ws
        .save_doc(DocInput {
            kind: "page".into(),
            title: "根目录".into(),
            ..Default::default()
        })
        .unwrap();
    let doc = ws
        .save_doc(DocInput {
            kind: "page".into(),
            title: "原文档".into(),
            content: "# 正文不丢".into(),
            parent_id: Some(parent.id.clone()),
            tags: vec!["架构".into()],
            pinned: true,
            published_url: Some(
                "https://wiki.example.com/pages/viewpage.action?pageId=1&pageVersion=1".into(),
            ),
            ..Default::default()
        })
        .unwrap();
    let patched_doc = ws
        .patch_doc(
            &doc.id,
            DocPatch {
                title: Some("新文档标题".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(patched_doc.title, "新文档标题");
    assert_eq!(patched_doc.content, "# 正文不丢");
    assert_eq!(patched_doc.parent_id.as_deref(), Some(parent.id.as_str()));
    assert_eq!(patched_doc.tags, vec!["架构"]);
    assert!(patched_doc.pinned);
    assert!(patched_doc.published_url.is_some());

    ws.delete_doc(&doc.id).unwrap();
    let late_save = ws.save_doc(DocInput {
        id: Some(doc.id.clone()),
        kind: "page".into(),
        title: "迟到的自动保存".into(),
        content: "旧内容".into(),
        ..Default::default()
    });
    assert!(late_save.is_err(), "软删除后的普通延迟保存必须被拒绝");
    assert!(
        ws.doc(&doc.id).unwrap().unwrap().deleted,
        "文档必须仍在回收站"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sync_migration_compaction_preserves_peer_records_and_resolves_parent_cycles() {
    let dir = temp_dir("sync-migrate-compact");
    let root_old = dir.join("old-sync");
    let root_new = dir.join("new-sync");
    let ws_a = Workspace::open(&dir.join("a.db")).unwrap();
    let ws_b = Workspace::open(&dir.join("b.db")).unwrap();
    let ws_c = Workspace::open(&dir.join("c.db")).unwrap();

    // A 创建两条记录并软删除其中一条；B 创建一条记录，通过旧目录同步
    let todo_a = ws_a
        .save_todo(TodoInput {
            title: "来自设备A的待办".into(),
            ..Default::default()
        })
        .unwrap();
    let todo_a_del = ws_a
        .save_todo(TodoInput {
            title: "A已删除的待办".into(),
            ..Default::default()
        })
        .unwrap();
    ws_a.delete_todo(&todo_a_del.id).unwrap();
    ws_a.sync(&root_old).unwrap();

    let todo_b = ws_b
        .save_todo(TodoInput {
            title: "来自设备B的待办".into(),
            ..Default::default()
        })
        .unwrap();
    ws_b.sync(&root_old).unwrap();

    // 仅由 B 迁移至新同步目录，并强制触发日志压缩
    ws_b.sync(&root_new).unwrap();
    {
        let conn = ws_b.conn.lock().unwrap();
        let b_log = root_new
            .join("devices")
            .join(format!("{}.jsonl", ws_b.device_id()));
        crate::sync::compact(&conn, &b_log).unwrap();
    }

    // 全新空设备 C 从压缩后的新同步目录恢复，必须同时拿到 A 和 B 的记录及删除状态
    ws_c.sync(&root_new).unwrap();
    let c_active: Vec<String> = ws_c.todos().unwrap().into_iter().map(|t| t.id).collect();
    assert!(c_active.contains(&todo_a.id), "设备C应恢复设备A的待办");
    assert!(c_active.contains(&todo_b.id), "设备C应恢复设备B的待办");
    assert!(
        ws_c.todo(&todo_a_del.id).unwrap().unwrap().deleted,
        "设备C应保留设备A的删除墓碑"
    );

    // 验证两台设备各自合法移动知识库页面、合并后成环时能自动破环且不卡死
    let page_1 = ws_b
        .save_doc(DocInput {
            kind: "page".into(),
            title: "页面1".into(),
            ..Default::default()
        })
        .unwrap();
    let page_2 = ws_b
        .save_doc(DocInput {
            kind: "page".into(),
            title: "页面2".into(),
            ..Default::default()
        })
        .unwrap();
    // 直接保存自身为父节点必须报错拦截
    assert!(
        ws_b.save_doc(DocInput {
            id: Some(page_1.id.clone()),
            kind: "page".into(),
            title: "页面1".into(),
            parent_id: Some(page_1.id.clone()),
            ..Default::default()
        })
        .is_err()
    );

    ws_b.sync(&root_new).unwrap();
    ws_c.sync(&root_new).unwrap();

    // B 将 page_1 移入 page_2；C 离线将 page_2 移入 page_1
    ws_b.move_doc(&page_1.id, Some(&page_2.id), 0.0).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    ws_c.move_doc(&page_2.id, Some(&page_1.id), 0.0).unwrap();

    ws_b.sync(&root_new).unwrap();
    let cyc_report = ws_c.sync(&root_new).unwrap();
    assert!(cyc_report.conflicts >= 1, "成环合并应被识别并计入冲突处理");

    // 同步破环后可正常新建和移动其他页面，不会死循环持锁
    let page_3 = ws_c
        .save_doc(DocInput {
            kind: "page".into(),
            title: "页面3".into(),
            ..Default::default()
        })
        .unwrap();
    assert!(ws_c.move_doc(&page_3.id, Some(&page_1.id), 0.0).is_ok());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn task_optimistic_lock_rejects_concurrent_cross_connection_overwrite() {
    let dir = temp_dir("task-cross-proc");
    let db_path = dir.join("workspace.db");
    let ws1 = Workspace::open(&db_path).unwrap();
    let ws2 = Workspace::open(&db_path).unwrap();

    let spec = TaskSpec {
        objective: "初始目标".into(),
        workflow_id: "software-delivery-v1".into(),
        ..Default::default()
    };
    let created = ws1
        .create_task(CreateTaskInput {
            title: Some("跨进程并发测试".into()),
            spec: spec.clone(),
            submit: false,
        })
        .unwrap();
    assert_eq!(created.revision, 1);

    // 两个独立连接均基于 revision=1 提交修改：第一个成功升至 2，第二个必须收到 Conflict
    let ok_res = ws1
        .update_task_draft(
            &created.id,
            CreateTaskInput {
                title: Some("进程1修改".into()),
                spec: spec.clone(),
                submit: false,
            },
            1,
        )
        .unwrap();
    assert_eq!(ok_res.revision, 2);

    let err_res = ws2.update_task_draft(
        &created.id,
        CreateTaskInput {
            title: Some("进程2过期覆盖".into()),
            spec,
            submit: false,
        },
        1,
    );
    assert!(matches!(err_res, Err(Error::Conflict(_))));
    assert_eq!(ws1.get_task(&created.id).unwrap().unwrap().revision, 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn doc_attachments_save_patch_fts_search_and_sync() {
    let dir = temp_dir("doc-attachments");
    let sync_root = dir.join("Seevon").join("v1");
    let ws_a = Workspace::open(&dir.join("a.db")).unwrap();
    let ws_b = Workspace::open(&dir.join("b.db")).unwrap();

    let asset1 = ws_a.save_asset("application/pdf", b"%PDF-spec-v1").unwrap();
    let att1 = FileAttachment {
        id: asset1.id.clone(),
        name: "网关容量压测报告2026.pdf".into(),
        mime: "application/pdf".into(),
        size: 12,
        created_at: asset1.created_at,
    };

    let created = ws_a
        .save_doc(DocInput {
            kind: "page".into(),
            title: "高可用网关方案".into(),
            content: "# 概述\n核心链路限流策略".into(),
            tags: vec!["SRE".into()],
            attachments: Some(vec![att1.clone()]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(created.attachments, vec![att1.clone()]);
    assert_eq!(ws_a.docs("page").unwrap()[0].attachment_count, 1);

    // 搜索文档附件文件名应能通过 FTS5 命中该文档
    let fts_hits = ws_a.search("网关容量压测报告", 10).unwrap();
    assert_eq!(fts_hits.len(), 1);
    assert_eq!(fts_hits[0].id, created.id);
    assert_eq!(fts_hits[0].kind, "page");

    // save_doc 未传 attachments（None）更新已有文档时应保留原附件
    let updated = ws_a
        .save_doc(DocInput {
            id: Some(created.id.clone()),
            kind: "page".into(),
            title: "高可用网关方案 v2".into(),
            content: "# 概述\n更新限流阈值".into(),
            tags: vec!["SRE".into()],
            attachments: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(updated.attachments, vec![att1.clone()]);

    // patch_doc 未传 attachments 保留原附件；传入 Some 则替换并同步刷新 FTS5 索引
    let patched_title = ws_a
        .patch_doc(
            &created.id,
            DocPatch {
                title: Some("高可用网关方案 v3".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(patched_title.attachments, vec![att1]);

    let asset2 = ws_a.save_asset("text/yaml", b"openapi: 3.1.0").unwrap();
    let att2 = FileAttachment {
        id: asset2.id.clone(),
        name: "鉴权服务契约规范.yaml".into(),
        mime: "text/yaml".into(),
        size: 14,
        created_at: asset2.created_at,
    };
    let patched_att = ws_a
        .patch_doc(
            &created.id,
            DocPatch {
                attachments: Some(vec![att2.clone()]),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(patched_att.attachments, vec![att2.clone()]);
    assert!(
        ws_a.search("网关容量压测报告", 10).unwrap().is_empty(),
        "替换掉的旧附件名不应继续命中"
    );
    assert_eq!(
        ws_a.search("鉴权服务契约规范", 10).unwrap()[0].id,
        created.id
    );

    // 验证多设备同步携带文档附件元数据与底层二进制资源，且对端 FTS 同样可搜附件名
    ws_a.sync(&sync_root).unwrap();
    ws_b.sync(&sync_root).unwrap();
    let synced_doc = ws_b.doc(&created.id).unwrap().unwrap();
    assert_eq!(synced_doc.attachments, vec![att2]);
    assert_eq!(
        ws_b.asset(&asset2.id).unwrap().unwrap().1,
        b"openapi: 3.1.0"
    );
    assert_eq!(
        ws_b.search("鉴权服务契约规范", 10).unwrap()[0].id,
        created.id
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn schema_v1_to_v2_auto_backup_upgrade_downgrade_guard_and_backup_restore_roundtrip() {
    let dir = temp_dir("schema-backup-restore");
    let v1_db_path = dir.join("workspace.db");

    // 1. 手工构造真实的旧版 v1 数据库（docs 表无 attachments 列，含 todo、note 与残留 daily）
    {
        let raw = rusqlite::Connection::open(&v1_db_path).unwrap();
        raw.execute_batch(
            r#"
            CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            INSERT INTO meta (key, value) VALUES ('schema_version', '1');
            INSERT INTO meta (key, value) VALUES ('device_id', 'v1-device-001');
            CREATE TABLE todos (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                notes TEXT NOT NULL DEFAULT '',
                markdown_notes INTEGER NOT NULL DEFAULT 0,
                done INTEGER NOT NULL DEFAULT 0,
                completed_at INTEGER,
                due TEXT,
                priority INTEGER NOT NULL DEFAULT 0,
                sort REAL NOT NULL DEFAULT 0,
                ref_system TEXT,
                ref_key TEXT,
                ref_title TEXT,
                source TEXT,
                source_title TEXT,
                source_due TEXT,
                auto_done INTEGER NOT NULL DEFAULT 0,
                remind_at INTEGER,
                repeat TEXT,
                next_id TEXT,
                checklist TEXT NOT NULL DEFAULT '[]',
                attachments TEXT NOT NULL DEFAULT '[]',
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                updated_by TEXT NOT NULL,
                deleted INTEGER NOT NULL DEFAULT 0,
                dirty INTEGER NOT NULL DEFAULT 1
            );
            CREATE TABLE docs (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                title TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL DEFAULT '',
                parent_id TEXT,
                sort REAL NOT NULL DEFAULT 0,
                tags TEXT NOT NULL DEFAULT '[]',
                day TEXT,
                pinned INTEGER NOT NULL DEFAULT 0,
                source_system TEXT,
                source_key TEXT,
                source_url TEXT,
                published_url TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                updated_by TEXT NOT NULL,
                base_at INTEGER NOT NULL DEFAULT 0,
                deleted INTEGER NOT NULL DEFAULT 0,
                dirty INTEGER NOT NULL DEFAULT 1
            );
            CREATE VIRTUAL TABLE search USING fts5(item_type UNINDEXED, item_id UNINDEXED, title, body, tokenize = 'trigram');
            INSERT INTO todos (id, title, created_at, updated_at, updated_by) VALUES ('t-v1', 'v1遗留待办', 1000, 1000, 'v1-device-001');
            INSERT INTO docs (id, kind, title, content, created_at, updated_at, updated_by) VALUES ('n-v1', 'note', 'v1架构笔记', '平滑迁移正文关键字', 1000, 1000, 'v1-device-001');
            INSERT INTO docs (id, kind, title, content, day, created_at, updated_at, updated_by) VALUES ('daily-2026-10-01', 'daily', '2026-10-01', '旧版日记文本', '2026-10-01', 1000, 1000, 'v1-device-001');
            INSERT INTO search (item_type, item_id, title, body) VALUES ('doc', 'daily-2026-10-01', '2026-10-01', '旧版日记文本');
            "#,
        )
        .unwrap();
    }

    // 2. 打开 v1 数据库：应自动生成 workspace-pre-v1-*.db 快照并平滑升级至最新 Schema
    let ws = Workspace::open(&v1_db_path).unwrap();
    assert_eq!(
        ws.get_meta("schema_version").unwrap().as_deref(),
        Some(CURRENT_SCHEMA_VERSION.to_string().as_str())
    );
    assert_eq!(ws.device_id(), "v1-device-001");
    assert_eq!(ws.todos().unwrap().len(), 1);
    assert_eq!(ws.docs("note").unwrap().len(), 1);
    assert!(
        ws.doc("daily-2026-10-01").unwrap().is_none(),
        "升级后残留 daily 应不再可见"
    );
    assert!(
        ws.search("旧版日记文本", 10).unwrap().is_empty(),
        "升级后残留 daily 应从 FTS 清理"
    );
    assert_eq!(
        ws.search("平滑迁移正文关键字", 10).unwrap().len(),
        1,
        "升级后原有笔记 FTS 重建可命中"
    );

    let backups_dir = dir.join("backups");
    let pre_v1_backups: Vec<_> = std::fs::read_dir(&backups_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("workspace-pre-v1-") && n.ends_with(".db"))
        })
        .collect();
    assert_eq!(
        pre_v1_backups.len(),
        1,
        "升级非空 v1 磁盘库前必须自动生成一份 pre-v1 备份"
    );

    // 3. 高版本数据库拒绝降级打开测试
    let future_db_path = dir.join("future-v99.db");
    {
        let raw = rusqlite::Connection::open(&future_db_path).unwrap();
        raw.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE todos (id TEXT PRIMARY KEY);
             CREATE TABLE docs (id TEXT PRIMARY KEY);
             INSERT INTO meta (key, value) VALUES ('schema_version', '99');",
        )
        .unwrap();
    }
    let future_err = match Workspace::open(&future_db_path) {
        Ok(_) => panic!("高于 CURRENT_SCHEMA_VERSION 的数据库必须拒绝打开"),
        Err(e) => e.to_string(),
    };
    assert!(
        future_err.contains("工作空间数据库版本高于当前应用支持版本，请升级 Seevon"),
        "错误提示不符合预期：{future_err}"
    );

    // 4. backup_to 与 restore_from 完整往返（含已存在目标覆盖、高版本/损坏文件拦截、before-restore 快照与 v1 备份直接恢复升级）
    let att_meta = ws.save_asset("text/plain", b"hello-backup").unwrap();
    ws.patch_doc(
        "n-v1",
        DocPatch {
            attachments: Some(vec![FileAttachment {
                id: att_meta.id.clone(),
                name: "恢复验证附件.txt".into(),
                mime: "text/plain".into(),
                size: 12,
                created_at: att_meta.created_at,
            }]),
            ..Default::default()
        },
    )
    .unwrap();
    ws.create_task(CreateTaskInput {
        title: Some("备份前任务".into()),
        spec: TaskSpec {
            objective: "验证任务随备份完整恢复".into(),
            workflow_id: "software-delivery-v1".into(),
            ..Default::default()
        },
        submit: true,
    })
    .unwrap();

    let manual_backup = dir.join("manual").join("snapshot.db");
    let info1 = ws.backup_to(&manual_backup).unwrap();
    assert_eq!(info1.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(info1.todo_count, 1);
    assert_eq!(info1.doc_count, 1);
    assert_eq!(info1.task_count, 1);
    assert!(info1.size_bytes > 0);
    // 目标已存在时再次备份（临时文件校验 + 原子替换）
    let info2 = ws.backup_to(&manual_backup).unwrap();
    assert_eq!(info2.doc_count, 1);

    // 破坏当前库业务数据（删除原笔记、新增干扰待办）
    ws.delete_doc("n-v1").unwrap();
    ws.save_todo(TodoInput {
        title: "误操作新增待办".into(),
        ..Default::default()
    })
    .unwrap();
    assert!(ws.docs("note").unwrap().is_empty());
    assert_eq!(ws.todos().unwrap().len(), 2);

    // 校验非法备份文件与高版本备份文件均被安全拦截且不破坏当前库
    let bad_file = dir.join("corrupt.db");
    std::fs::write(&bad_file, b"not a sqlite file").unwrap();
    assert!(ws.restore_from(&bad_file).is_err());
    assert!(ws.restore_from(&dir.join("missing.db")).is_err());
    assert!(ws.restore_from(&future_db_path).is_err());
    assert_eq!(
        ws.todos().unwrap().len(),
        2,
        "恢复校验失败不得改动当前活跃库"
    );

    // 从 v2 手工备份恢复
    let restored_v2 = ws.restore_from(&manual_backup).unwrap();
    assert_eq!(restored_v2.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(restored_v2.todo_count, 1);
    assert_eq!(restored_v2.doc_count, 1);
    assert_eq!(restored_v2.task_count, 1);
    assert_eq!(ws.doc("n-v1").unwrap().unwrap().attachments.len(), 1);
    assert_eq!(ws.search("恢复验证附件", 10).unwrap().len(), 1);

    let before_restore_backups: Vec<_> = std::fs::read_dir(&backups_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("workspace-before-restore-") && n.ends_with(".db"))
        })
        .collect();
    assert_eq!(
        before_restore_backups.len(),
        1,
        "restore_from 前必须自动生成 before-restore 快照"
    );

    // 直接从旧版 pre-v1 备份恢复并自动平滑迁移到 v2
    let restored_from_v1 = ws.restore_from(&pre_v1_backups[0]).unwrap();
    assert_eq!(restored_from_v1.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(restored_from_v1.todo_count, 1);
    assert_eq!(restored_from_v1.doc_count, 1);
    assert_eq!(restored_from_v1.task_count, 0);
    assert!(ws.doc("daily-2026-10-01").unwrap().is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn task_context_refs_persist_context_for_links_and_search_tasks_matches_case_insensitively() {
    let dir = temp_dir("task-context-search");
    let ws = Workspace::open(&dir.join("workspace.db")).unwrap();

    let src_todo = ws
        .save_todo(TodoInput {
            title: "推进 OAuth2 登录改造".into(),
            ..Default::default()
        })
        .unwrap();
    let ctx_note = ws
        .save_doc(DocInput {
            kind: "note".into(),
            title: "OAuth2 会话设计草稿".into(),
            content: "Refresh Token 轮换细则".into(),
            ..Default::default()
        })
        .unwrap();
    let ctx_page = ws
        .save_doc(DocInput {
            kind: "page".into(),
            title: "安全合规基线".into(),
            content: "Cookie SameSite 要求".into(),
            ..Default::default()
        })
        .unwrap();

    let task_1 = ws
        .create_task(CreateTaskInput {
            title: Some("实现 OAuth2 网关中间件".into()),
            spec: TaskSpec {
                source: TaskSource {
                    kind: TaskSourceKind::TodoDelegation,
                    ref_id: Some(src_todo.id.clone()),
                    ref_title: Some(src_todo.title.clone()),
                },
                objective: "完成 Token 校验与限流保护".into(),
                project_id: Some("gateway".into()),
                workflow_id: "software-delivery-v1".into(),
                acceptance_criteria: vec!["单测全绿".into()],
                context_refs: vec![
                    format!("ws://doc/{}", ctx_note.id),
                    format!("doc:{}", ctx_page.id),
                    "jira:SEC-42".into(),
                ],
                ..Default::default()
            },
            submit: false,
        })
        .unwrap();

    let links = ws.object_links_for("task", &task_1.id).unwrap();
    assert!(links.iter().any(|l| {
        l.source_type == "todo"
            && l.source_id == src_todo.id
            && l.target_type == "task"
            && l.target_id == task_1.id
            && l.relation == "delegated_to"
    }));
    for (expected_kind, expected_id) in [
        ("doc", ctx_note.id.as_str()),
        ("doc", ctx_page.id.as_str()),
        ("jira", "SEC-42"),
    ] {
        assert!(
            links.iter().any(|l| {
                l.source_type == expected_kind
                    && l.source_id == expected_id
                    && l.target_type == "task"
                    && l.target_id == task_1.id
                    && l.relation == "context_for"
            }),
            "缺少期望的 context_for 链接: {expected_kind}:{expected_id}, 实际={links:?}"
        );
    }

    // 反向链接查询应能从文档侧看到 context_for 关联任务，从任务侧看到全部本地上下文对象
    let note_backlinks = ws.backlinks("doc", &ctx_note.id).unwrap();
    assert_eq!(note_backlinks.len(), 1);
    assert_eq!(note_backlinks[0].id, task_1.id);
    assert_eq!(note_backlinks[0].relation, "context_for");
    assert_eq!(ws.backlinks("task", &task_1.id).unwrap().len(), 3);

    std::thread::sleep(std::time::Duration::from_millis(5));
    let task_2 = ws
        .create_task(CreateTaskInput {
            title: Some("数据库备份恢复演练".into()),
            spec: TaskSpec {
                objective: "补齐 SQLite Online Backup 与 oauth2 审计".into(),
                workflow_id: "software-delivery-v1".into(),
                ..Default::default()
            },
            submit: true,
        })
        .unwrap();

    // search_tasks 不区分大小写匹配标题和 objective，按 updated_at DESC 排序并严格遵守 limit
    let hits_all = ws.search_tasks("OAUTH2", 10).unwrap();
    assert_eq!(hits_all.len(), 2);
    assert_eq!(hits_all[0].id, task_2.id, "较新更新的任务应排在前面");
    assert_eq!(hits_all[1].id, task_1.id);

    let hits_limited = ws.search_tasks("oauth2", 1).unwrap();
    assert_eq!(hits_limited.len(), 1);
    assert_eq!(hits_limited[0].id, task_2.id);

    let hits_cn = ws.search_tasks("备份恢复", 10).unwrap();
    assert_eq!(hits_cn.len(), 1);
    assert_eq!(hits_cn[0].id, task_2.id);

    ws.delete_task(&task_2.id).unwrap();
    let hits_after_del = ws.search_tasks("oauth2", 10).unwrap();
    assert_eq!(hits_after_del.len(), 1);
    assert_eq!(hits_after_del[0].id, task_1.id);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v2_to_v3_migration_preserves_legacy_tasks_and_creates_pre_v2_backup() {
    let dir = temp_dir("v2-to-v3");
    let v2_db_path = dir.join("workspace.db");
    {
        let raw = rusqlite::Connection::open(&v2_db_path).unwrap();
        raw.execute_batch(
            r#"
            CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            INSERT INTO meta (key, value) VALUES ('schema_version', '2');
            INSERT INTO meta (key, value) VALUES ('device_id', 'v2-device-01');
            CREATE TABLE todos (
                id TEXT PRIMARY KEY, title TEXT NOT NULL, notes TEXT NOT NULL DEFAULT '',
                markdown_notes INTEGER NOT NULL DEFAULT 0, done INTEGER NOT NULL DEFAULT 0,
                completed_at INTEGER, due TEXT, priority INTEGER NOT NULL DEFAULT 0,
                sort REAL NOT NULL DEFAULT 0, ref_system TEXT, ref_key TEXT, ref_title TEXT,
                source TEXT, source_title TEXT, source_due TEXT, auto_done INTEGER NOT NULL DEFAULT 0,
                remind_at INTEGER, repeat TEXT, next_id TEXT, checklist TEXT NOT NULL DEFAULT '[]',
                attachments TEXT NOT NULL DEFAULT '[]', created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL, updated_by TEXT NOT NULL,
                deleted INTEGER NOT NULL DEFAULT 0, dirty INTEGER NOT NULL DEFAULT 1
            );
            CREATE TABLE docs (
                id TEXT PRIMARY KEY, kind TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL DEFAULT '', parent_id TEXT, sort REAL NOT NULL DEFAULT 0,
                tags TEXT NOT NULL DEFAULT '[]', day TEXT, pinned INTEGER NOT NULL DEFAULT 0,
                source_system TEXT, source_key TEXT, source_url TEXT, published_url TEXT,
                attachments TEXT NOT NULL DEFAULT '[]', created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL, updated_by TEXT NOT NULL,
                base_at INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0,
                dirty INTEGER NOT NULL DEFAULT 1
            );
            CREATE TABLE tasks (
                id TEXT PRIMARY KEY, title TEXT NOT NULL, objective TEXT NOT NULL,
                status TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
                spec_json TEXT NOT NULL, plan_json TEXT,
                created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
            );
            CREATE TABLE approvals (
                id TEXT PRIMARY KEY, task_id TEXT NOT NULL, subject_type TEXT NOT NULL,
                subject_version INTEGER NOT NULL, requested_action TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending', decision_note TEXT,
                created_at INTEGER NOT NULL, decided_at INTEGER
            );
            CREATE TABLE artifacts (
                id TEXT PRIMARY KEY, task_id TEXT NOT NULL, kind TEXT NOT NULL,
                title TEXT NOT NULL, summary TEXT NOT NULL DEFAULT '',
                storage_ref TEXT, external_url TEXT,
                verified INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL
            );
            INSERT INTO tasks VALUES (
                'legacy-t1', '旧版任务', '重构鉴权逻辑', 'DRAFT', 2,
                '{"schemaVersion":1,"source":{"kind":"manual"},"objective":"重构鉴权逻辑","workflowId":"software-delivery-v1"}',
                NULL, 1000, 2000
            );
            INSERT INTO approvals VALUES ('legacy-ap1', 'legacy-t1', 'plan', 1, '批准旧方案', 'pending', NULL, 1500, NULL);
            INSERT INTO artifacts VALUES ('legacy-art1', 'legacy-t1', 'summary', '旧摘要', '说明', NULL, NULL, 0, 1600);
            "#,
        )
        .unwrap();
    }

    let ws = Workspace::open(&v2_db_path).unwrap();
    assert_eq!(
        ws.get_meta("schema_version").unwrap().as_deref(),
        Some(CURRENT_SCHEMA_VERSION.to_string().as_str())
    );

    let backups_dir = dir.join("backups");
    let pre_v2_backups: Vec<_> = std::fs::read_dir(&backups_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("workspace-pre-v2-") && n.ends_with(".db"))
        })
        .collect();
    assert_eq!(
        pre_v2_backups.len(),
        1,
        "升级非空 v2 库前必须自动生成 pre-v2 备份"
    );

    // 存量 v2 任务可直接继续通过 v3 事件溯源命令推进
    let legacy = ws.get_task("legacy-t1").unwrap().unwrap();
    assert_eq!(legacy.revision, 2);
    assert_eq!(ws.list_approvals(Some("legacy-t1")).unwrap().len(), 1);
    assert_eq!(ws.list_artifacts(Some("legacy-t1")).unwrap().len(), 1);

    let queued = ws
        .transition_task_status("legacy-t1", TaskStatus::Queued, Some(2))
        .unwrap();
    assert_eq!(queued.status, TaskStatus::Queued);
    assert_eq!(queued.revision, 3);
    assert_eq!(
        ws.list_task_events(Some("legacy-t1"), 0, 50).unwrap().len(),
        1
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn event_sourced_projector_matches_cursor_replay_and_never_syncs_runtime_tables() {
    use seevon_domain::{
        Artifact, ArtifactKind, CheckoutMode, LineAnnotation, TaskCheckpoint, TaskCommand,
        TaskDomainEvent, ValidationCheckResult, ValidationResult, apply_task_event,
        synthesize_fast_thread_plan,
    };

    let dir = temp_dir("event-sourcing-v3");
    let sync_root = dir.join("Seevon").join("v1");
    let ws = Workspace::open(&dir.join("a.db")).unwrap();
    let peer_ws = Workspace::open(&dir.join("b.db")).unwrap();

    let (task, created_evs) = ws
        .create_task_with_events(CreateTaskInput {
            title: Some("事件溯源与同步投影闭环".into()),
            spec: TaskSpec {
                objective: "实现滑动窗口限流并验证事件重放".into(),
                ..Default::default()
            },
            submit: true,
        })
        .unwrap();
    assert_eq!(created_evs.len(), 1);
    assert_eq!(created_evs[0].seq, 1);

    let tid = task.id.clone();
    ws.execute_task_command(
        &tid,
        Some("run-1"),
        TaskCommand::TransitionStatus {
            expected_revision: None,
            next_status: TaskStatus::Contextualizing,
            reason: None,
        },
    )
    .unwrap();
    ws.execute_task_command(
        &tid,
        Some("run-1"),
        TaskCommand::TransitionStatus {
            expected_revision: None,
            next_status: TaskStatus::Planning,
            reason: None,
        },
    )
    .unwrap();
    ws.execute_task_command(
        &tid,
        Some("run-1"),
        TaskCommand::CreatePlan {
            expected_revision: None,
            plan: synthesize_fast_thread_plan(&task.spec, 1),
            approval_id: None,
        },
    )
    .unwrap();
    ws.execute_task_command(
        &tid,
        Some("run-1"),
        TaskCommand::TransitionStatus {
            expected_revision: None,
            next_status: TaskStatus::Running,
            reason: None,
        },
    )
    .unwrap();
    ws.execute_task_command(
        &tid,
        Some("run-1"),
        TaskCommand::QueueFollowup {
            followup_id: "fq-1".into(),
            message: "限流阈值支持环境变量覆盖".into(),
            line_annotations: vec![LineAnnotation {
                file: "src/limiter.rs".into(),
                old_line: None,
                new_line: Some(42),
                comment: "从配置注入窗口大小".into(),
            }],
        },
    )
    .unwrap();
    ws.execute_task_command(
        &tid,
        Some("run-1"),
        TaskCommand::CaptureCheckpoint {
            checkpoint: TaskCheckpoint {
                task_id: tid.clone(),
                turn_seq: 1,
                git_ref: format!("refs/seevon/checkpoints/{tid}/turn/1"),
                commit_hash: "deadbeef1111".into(),
                tree_hash: "tree-hash-v1".into(),
                summary: "完成限流核心与单元测试".into(),
                files_changed: 2,
                created_at: 2000,
            },
        },
    )
    .unwrap();
    ws.execute_task_command(
        &tid,
        Some("run-1"),
        TaskCommand::TransitionStatus {
            expected_revision: None,
            next_status: TaskStatus::Verifying,
            reason: None,
        },
    )
    .unwrap();
    ws.execute_task_command(
        &tid,
        Some("run-1"),
        TaskCommand::RecordValidationResult {
            expected_revision: None,
            result: ValidationResult {
                contract_version: 1,
                candidate_hash: "tree-hash-v1".into(),
                evidence_hash: "sha256:evidence-1".into(),
                validated_at: 3000,
                checks: vec![ValidationCheckResult {
                    check_id: "cargo-test".into(),
                    passed: true,
                    required: true,
                    summary: "all tests passed".into(),
                    exit_code: Some(0),
                    duration_ms: 350,
                    ..Default::default()
                }],
            },
            require_delivery_approval: false,
            delivery_approval_id: None,
        },
    )
    .unwrap();
    ws.execute_task_command(
        &tid,
        Some("run-1"),
        TaskCommand::ConfirmDelivery {
            expected_revision: None,
            candidate_hash: "tree-hash-v1".into(),
            artifacts: vec![Artifact {
                id: "art-patch-1".into(),
                task_id: tid.clone(),
                kind: ArtifactKind::Patch,
                title: "滑动窗口限流补丁".into(),
                summary: "2 files changed".into(),
                storage_ref: Some("artifacts/patch.diff".into()),
                external_url: None,
                candidate_hash: Some("tree-hash-v1".into()),
                idempotency_key: Some("land-patch-1".into()),
                receipt_json: None,
                verified: true,
                created_at: 4000,
            }],
            complete_task: true,
        },
    )
    .unwrap();

    // 1. 校验游标分页重放与读模型表 100% 一致（AG-03）
    let all_events = ws.list_task_events(Some(&tid), 0, 500).unwrap();
    assert!(all_events.len() >= 10);
    let mid_seq = all_events[4].seq;
    let tail_events = ws.list_task_events(Some(&tid), mid_seq, 500).unwrap();
    assert_eq!(tail_events.len(), all_events.len() - 5);

    let mut replayed = seevon_domain::TaskAggregate::default();
    for env in &all_events {
        let ev: TaskDomainEvent = serde_json::from_value(env.payload.clone()).unwrap();
        apply_task_event(&mut replayed, &ev, env.timestamp);
    }
    let projected_task = ws.get_task(&tid).unwrap().unwrap();
    assert_eq!(replayed.task.as_ref().unwrap(), &projected_task);
    assert_eq!(projected_task.status, TaskStatus::Delivered);
    assert_eq!(
        replayed.checkpoints,
        ws.list_task_checkpoints(&tid).unwrap()
    );
    assert_eq!(
        replayed.queued_followups,
        ws.list_queued_followups(&tid).unwrap()
    );
    assert_eq!(
        replayed.latest_validation,
        ws.latest_validation_result(&tid).unwrap()
    );
    assert_eq!(
        ws.find_artifact_by_idempotency_key(&tid, "land-patch-1")
            .unwrap()
            .unwrap()
            .id,
        "art-patch-1"
    );

    // 2. 校验工作区独占租约与单调递增 fencing_token
    let lease_1 = ws
        .acquire_workspace_lease(
            "/tmp/repo-x",
            &tid,
            "run-1",
            CheckoutMode::InPlaceLocal,
            1234,
            60_000,
        )
        .unwrap();
    assert_eq!(lease_1.fencing_token, 1);
    assert!(
        ws.acquire_workspace_lease(
            "/tmp/repo-x",
            "other-task",
            "run-2",
            CheckoutMode::InPlaceLocal,
            1235,
            60_000
        )
        .is_err(),
        "未过期的原位独占租约必须拒绝其他任务抢占"
    );
    ws.release_workspace_lease("/tmp/repo-x", lease_1.fencing_token)
        .unwrap();
    let lease_2 = ws
        .acquire_workspace_lease(
            "/tmp/repo-x",
            "other-task",
            "run-2",
            CheckoutMode::InPlaceLocal,
            1235,
            60_000,
        )
        .unwrap();
    assert_eq!(lease_2.fencing_token, 2);
    assert!(
        !ws.heartbeat_workspace_lease("/tmp/repo-x", lease_1.fencing_token, 60_000)
            .unwrap(),
        "过期 fencing_token 续租必须被拒绝"
    );

    ws.conn
        .lock()
        .unwrap()
        .execute("UPDATE workspace_leases SET expires_at=0", [])
        .unwrap();
    assert!(
        !ws.heartbeat_workspace_lease("/tmp/repo-x", lease_2.fencing_token, 60_000)
            .unwrap()
    );

    // 3. 校验 Seevon/v1/ 同步严格排除 task_events / checkpoints / followups / leases
    ws.sync(&sync_root).unwrap();
    peer_ws.sync(&sync_root).unwrap();
    assert!(peer_ws.list_tasks().unwrap().is_empty());
    assert!(peer_ws.list_task_events(None, 0, 100).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn webhook_outbox_deduplication_retry_and_sync_exclusion() {
    let dir = temp_dir("webhooks-v4");
    let ws = Workspace::open(&dir.join("a.db")).unwrap();
    let peer_ws = Workspace::open(&dir.join("b.db")).unwrap();
    let sync_root = dir.join("sync");

    let ep = ws
        .save_webhook_endpoint(SaveWebhookEndpointRecordInput {
            name: "Local OpenClaw".into(),
            url: "http://127.0.0.1:18789/hooks/seevon".into(),
            enabled: true,
            payload_format: WebhookPayloadFormat::Json,
            events: vec![
                "jira.issue.assigned".into(),
                "gitlab.mr.review_requested".into(),
            ],
            filters: WebhookFilters {
                projects: vec!["AUTH".into(), "team/".into()],
                keywords: Vec::new(),
                ignore_self_actions: true,
            },
            local_action: WebhookLocalAction {
                auto_create_todo: true,
                ..Default::default()
            },
            proxy_mode: "auto".into(),
            timeout_ms: Some(8_000),
            max_retries: Some(3),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ep.payload_format, WebhookPayloadFormat::Json);

    // 同一 (endpoint_id, dedup_key) 重复入队严格幂等：首次返回 Some，再次返回 None
    let first = ws
        .enqueue_webhook_delivery(EnqueueWebhookDeliveryInput {
            id: Some("deliv-explicit-001".into()),
            endpoint_id: ep.id.clone(),
            dedup_key: "jira:issue:AUTH-12:assigned:100".into(),
            event_type: "jira.issue.assigned".into(),
            object_key: "AUTH-12".into(),
            title: "修复 OAuth 回调超时".into(),
            request_body: r#"{"eventType":"jira.issue.assigned"}"#.into(),
            max_attempts: 4,
            due_at: 1000,
        })
        .unwrap()
        .expect("首次入队应成功");
    assert_eq!(first.id, "deliv-explicit-001");
    let dup = ws
        .enqueue_webhook_delivery(EnqueueWebhookDeliveryInput {
            id: None,
            endpoint_id: ep.id.clone(),
            dedup_key: "jira:issue:AUTH-12:assigned:100".into(),
            event_type: "jira.issue.assigned".into(),
            object_key: "AUTH-12".into(),
            title: "修复 OAuth 回调超时".into(),
            request_body: r#"{"eventType":"jira.issue.assigned"}"#.into(),
            max_attempts: 4,
            due_at: 1000,
        })
        .unwrap();
    assert!(dup.is_none(), "重复 dedup_key 必须被幂等忽略");

    assert_eq!(ws.list_due_webhook_deliveries(2000, 10).unwrap().len(), 1);

    // 首次失败调度重试 -> 连续失败计数 +1
    ws.record_webhook_delivery_failure(
        &first.id,
        Some(502),
        120,
        Some("bad gateway"),
        "HTTP 502",
        Some(5000),
    )
    .unwrap();
    assert_eq!(
        ws.get_webhook_endpoint(&ep.id)
            .unwrap()
            .unwrap()
            .consecutive_failures,
        1
    );
    let second = ws
        .enqueue_webhook_delivery(EnqueueWebhookDeliveryInput {
            id: None,
            endpoint_id: ep.id.clone(),
            dedup_key: "later".into(),
            event_type: "task.delivered".into(),
            object_key: "AUTH-12".into(),
            title: "later".into(),
            request_body: "{}".into(),
            max_attempts: 4,
            due_at: 1500,
        })
        .unwrap()
        .unwrap();
    assert!(ws.reset_webhook_delivery_for_retry(&second.id).is_err());
    assert_eq!(
        ws.list_due_webhook_deliveries(5000, 10).unwrap()[0].id,
        first.id
    );
    assert!(ws.list_due_webhook_deliveries(3000, 10).unwrap().is_empty());
    assert_eq!(ws.list_due_webhook_deliveries(5000, 10).unwrap().len(), 1);

    // 重试投递成功 -> 连续失败计数清零
    ws.complete_webhook_delivery_success(&first.id, 200, 35, r#"{"ok":true}"#)
        .unwrap();
    assert_eq!(
        ws.list_due_webhook_deliveries(5000, 10).unwrap()[0].id,
        second.id
    );
    let refreshed_ep = ws.get_webhook_endpoint(&ep.id).unwrap().unwrap();
    assert_eq!(refreshed_ep.consecutive_failures, 0);
    assert!(refreshed_ep.last_error.is_none());

    // 编辑或启停已有端点不得触发外键级联删除，必须完整保留历史投递记录与 dedup_key 幂等锁
    let updated_ep = ws
        .save_webhook_endpoint(SaveWebhookEndpointRecordInput {
            id: Some(ep.id.clone()),
            name: "Local OpenClaw Updated".into(),
            url: ep.url.clone(),
            enabled: false,
            payload_format: ep.payload_format,
            events: ep.events.clone(),
            filters: ep.filters.clone(),
            local_action: ep.local_action.clone(),
            proxy_mode: ep.proxy_mode.clone(),
            timeout_ms: Some(ep.timeout_ms),
            max_retries: Some(ep.max_retries),
            ..Default::default()
        })
        .unwrap();
    assert!(!updated_ep.enabled);
    assert_eq!(
        ws.list_webhook_deliveries(Some(&ep.id), 20).unwrap().len(),
        2,
        "编辑/禁用端点后必须保留既有投递日志"
    );
    let dup_after_edit = ws
        .enqueue_webhook_delivery(EnqueueWebhookDeliveryInput {
            id: None,
            endpoint_id: ep.id.clone(),
            dedup_key: "jira:issue:AUTH-12:assigned:100".into(),
            event_type: "jira.issue.assigned".into(),
            object_key: "AUTH-12".into(),
            title: "修复 OAuth 回调超时".into(),
            request_body: r#"{"eventType":"jira.issue.assigned"}"#.into(),
            max_attempts: 4,
            due_at: 9000,
        })
        .unwrap();
    assert!(
        dup_after_edit.is_none(),
        "编辑端点后既有 dedup_key 仍须保持幂等拦截"
    );

    // Seevon/v1/ 多设备同步绝不导出 Webhook 配置或投递记录
    ws.sync(&sync_root).unwrap();
    peer_ws.sync(&sync_root).unwrap();
    assert!(peer_ws.list_webhook_endpoints().unwrap().is_empty());
    assert!(
        peer_ws
            .list_webhook_deliveries(None, 20)
            .unwrap()
            .is_empty()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sync_retries_repaired_records_and_unicode_search_preserves_connection() {
    let dir = temp_dir("repair");
    let a = Workspace::open(&dir.join("a.db")).unwrap();
    let b = Workspace::open(&dir.join("b.db")).unwrap();
    a.save_todo(TodoInput {
        title: "test".into(),
        notes: "İ中文测试".into(),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(a.search("中文测试", 10).unwrap()[0].snippet, "İ中文测试");
    a.sync(&dir).unwrap();
    let path = dir.join("devices").join(format!("{}.jsonl", a.device_id()));
    let bytes = std::fs::read(&path).unwrap();
    let mut bad = bytes.clone();
    bad[0] = b'!';
    std::fs::write(&path, bad).unwrap();
    assert!(b.sync(&dir).is_err());
    std::fs::write(&path, bytes).unwrap();
    assert_eq!(b.sync(&dir).unwrap().imported, 1);
    assert_eq!(b.sync(&dir).unwrap().imported, 0);
    assert_eq!(b.todos().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn v4_summary_and_index_migration_preserves_edits() {
    let dir = temp_dir("v4");
    let path = dir.join("test.db");
    let id = {
        let ws = Workspace::open(&path).unwrap();
        let doc = ws
            .save_doc(DocInput {
                kind: "note".into(),
                title: "hello".into(),
                content: "旧内容abc".into(),
                ..Default::default()
            })
            .unwrap();
        ws.conn
            .lock()
            .unwrap()
            .execute_batch(
                "DROP TABLE search_keys;
          ALTER TABLE docs DROP COLUMN excerpt; ALTER TABLE docs DROP COLUMN attachment_count;
          UPDATE meta SET value='4' WHERE key='schema_version';",
            )
            .unwrap();
        doc.id
    };
    let ws = Workspace::open(&path).unwrap();
    assert_eq!(ws.doc_summary(&id).unwrap().excerpt, "旧内容abc");
    ws.patch_doc(
        &id,
        DocPatch {
            content: Some("替换后的正文".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(ws.search("旧内容", 5).unwrap().is_empty());
    assert_eq!(ws.search("替换后", 5).unwrap().len(), 1);
    assert_eq!(ws.docs("note").unwrap()[0].excerpt, "替换后的正文");
    drop(ws);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn outbox_cursor_does_not_advance_on_failed_insert() {
    let ws = Workspace::open(Path::new(":memory:")).unwrap();
    ws.enqueue_task_deliveries(12, vec![]).unwrap();
    let input = EnqueueWebhookDeliveryInput {
        id: None,
        endpoint_id: "missing".into(),
        dedup_key: "k".into(),
        event_type: "task.failed".into(),
        object_key: "t".into(),
        title: "task".into(),
        request_body: "{}".into(),
        max_attempts: 1,
        due_at: 0,
    };
    assert!(ws.enqueue_task_deliveries(13, vec![input]).is_err());
    ws.enqueue_task_deliveries(11, vec![]).unwrap();
    assert_eq!(
        ws.get_meta("webhook_task_seq").unwrap().as_deref(),
        Some("12")
    );
}

#[test]
fn search_keeps_status_and_short_literal_queries_after_reindex() {
    let ws = Workspace::open(Path::new(":memory:")).unwrap();
    let todo = ws
        .save_todo(TodoInput {
            title: "A_100%".into(),
            notes: "共同关键字".into(),
            ..Default::default()
        })
        .unwrap();
    ws.set_todo_done(&todo.id, true).unwrap();
    let doc = ws
        .save_doc(DocInput {
            kind: "note".into(),
            title: "笔记".into(),
            content: "共同关键字".into(),
            ..Default::default()
        })
        .unwrap();
    let hits = ws.search("共同关键字", 10).unwrap();
    assert_eq!(hits.len(), 2);
    assert!(
        hits.iter()
            .any(|hit| hit.id == todo.id && hit.done && hit.kind == "todo")
    );
    assert!(
        hits.iter()
            .any(|hit| hit.id == doc.id && !hit.done && hit.kind == "note")
    );
    assert_eq!(ws.search("笔记", 1).unwrap()[0].id, doc.id);
    for literal in ["%", "_"] {
        assert_eq!(ws.search(literal, 10).unwrap().len(), 1);
    }
    ws.delete_doc(&doc.id).unwrap();
    assert_eq!(ws.search("共同关键字", 10).unwrap().len(), 1);
}

#[test]
fn independent_connections_preserve_disjoint_patches_and_exclude_second_run() {
    use seevon_domain::CheckoutMode;
    let dir = temp_dir("writers");
    let path = dir.join("workspace.db");
    let a = Workspace::open(&path).unwrap();
    let b = Workspace::open(&path).unwrap();
    for _ in 0..16 {
        let doc = a
            .save_doc(DocInput {
                kind: "note".into(),
                ..Default::default()
            })
            .unwrap();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            s.spawn(|| {
                start.wait();
                a.patch_doc(
                    &doc.id,
                    DocPatch {
                        title: Some("new title".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            });
            start.wait();
            b.patch_doc(
                &doc.id,
                DocPatch {
                    content: Some("new body".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        });
        let saved = a.doc(&doc.id).unwrap().unwrap();
        assert_eq!(saved.title, "new title");
        assert_eq!(saved.content, "new body");
    }
    let lease = a
        .acquire_workspace_lease("repo", "task", "run1", CheckoutMode::InPlaceLocal, 1, 60000)
        .unwrap();
    assert!(b.remaining_task_lease_ms("repo", "task").unwrap() > 0);
    for id in ["run1", "run2"] {
        assert!(matches!(
            b.acquire_workspace_lease("repo", "task", id, CheckoutMode::InPlaceLocal, 1, 60000),
            Err(Error::Conflict(_))
        ));
    }
    assert!(
        a.heartbeat_workspace_lease("repo", lease.fencing_token, 60000)
            .unwrap()
    );
    a.release_workspace_lease("repo", lease.fencing_token)
        .unwrap();
    assert!(
        b.acquire_workspace_lease("repo", "task", "run2", CheckoutMode::InPlaceLocal, 1, 60000)
            .unwrap()
            .fencing_token
            > lease.fencing_token
    );
    drop((a, b));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn multi_batch_sync_commits_only_valid_lines_and_resumes_at_the_bad_record() {
    let dir = temp_dir("sync-batches");
    let a = Workspace::open(&dir.join("a.db")).unwrap();
    let b = Workspace::open(&dir.join("b.db")).unwrap();
    for i in 0..580 {
        a.save_doc(DocInput {
            kind: "note".into(),
            title: format!("note {i}"),
            content: "abc ".repeat(512),
            ..Default::default()
        })
        .unwrap();
    }
    assert_eq!(a.sync(&dir).unwrap().exported, 580);
    assert_eq!(a.sync(&dir).unwrap().exported, 0);
    let file = dir.join("devices").join(format!("{}.jsonl", a.device_id()));
    let bytes = std::fs::read(&file).unwrap();
    let offset = bytes
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .nth(519)
        .unwrap()
        .0
        + 1;
    let mut bad = bytes.clone();
    bad[offset] = b'!';
    std::fs::write(&file, bad).unwrap();
    assert!(
        b.sync(&dir)
            .unwrap_err()
            .to_string()
            .contains(&offset.to_string())
    );
    assert_eq!(b.docs("note").unwrap().len(), 520);
    std::fs::write(&file, &bytes[..bytes.len() - 1]).unwrap();
    assert_eq!(b.sync(&dir).unwrap().imported, 59);
    std::fs::write(&file, bytes).unwrap();
    assert_eq!(b.sync(&dir).unwrap().imported, 1);
    assert_eq!(b.sync(&dir).unwrap().imported, 0);
    assert_eq!(b.docs("note").unwrap().len(), 580);
    drop((a, b));
    std::fs::remove_dir_all(dir).unwrap();
}
