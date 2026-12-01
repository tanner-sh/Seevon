use std::collections::HashMap;

use seevon_domain::{ProviderType, TaskSource, TaskSourceKind, TaskSpec, TaskStatus};

use super::*;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("seevon-ws-{tag}-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn schema_has_zero_inbox_table() {
    let dir = temp_dir("no-inbox");
    let ws = Workspace::open(&dir.join("workspace.db")).unwrap();
    let conn = ws.conn.lock().unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM sqlite_master WHERE lower(name) LIKE '%inbox%'", [], |r| r.get(0))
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
fn sync_merges_daily_journal_lines_and_excludes_tasks() {
    let dir = temp_dir("sync-daily");
    let sync_root = dir.join("Seevon").join("v1");
    let ws_a = Workspace::open(&dir.join("a.db")).unwrap();
    let ws_b = Workspace::open(&dir.join("b.db")).unwrap();

    // 设备 A 创建初始日记并同步给设备 B
    ws_a.save_doc(DocInput {
        id: Some(daily_id("2026-11-29")),
        kind: "daily".into(),
        title: "2026-11-29".into(),
        content: "第一行\n共同行".into(),
        ..Default::default()
    })
    .unwrap();
    // 设备 A 创建一个自主任务（不得出现在同步目录中）
    ws_a.create_task(CreateTaskInput {
        title: Some("私密本地自主任务".into()),
        spec: TaskSpec {
            schema_version: 1,
            source: TaskSource::default(),
            objective: "给登录接口增加限流".into(),
            project_id: None,
            workflow_id: "software-delivery-v1".into(),
            role_profiles: HashMap::new(),
            acceptance_criteria: vec![],
            context_refs: vec![],
            approval: Default::default(),
            execution: Default::default(),
            deliverables: vec![],
        },
        submit: true,
    })
    .unwrap();

    ws_a.sync(&sync_root).unwrap();
    ws_b.sync(&sync_root).unwrap();
    assert!(ws_b.list_tasks().unwrap().is_empty(), "自主任务不得通过同步文件夹同步");

    // A、B 并发修改同一天日记
    ws_a.save_doc(DocInput {
        id: Some(daily_id("2026-11-29")),
        kind: "daily".into(),
        title: "2026-11-29".into(),
        content: "第一行\n设备A补充\n共同行".into(),
        ..Default::default()
    })
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    ws_b.save_doc(DocInput {
        id: Some(daily_id("2026-11-29")),
        kind: "daily".into(),
        title: "2026-11-29".into(),
        content: "第一行\n共同行\n设备B补充".into(),
        ..Default::default()
    })
    .unwrap();

    ws_b.sync(&sync_root).unwrap();
    let report = ws_a.sync(&sync_root).unwrap();
    assert_eq!(report.conflicts, 0, "同日日记并发编辑应按行合并，而非产生冲突副本");
    let merged = ws_a.daily("2026-11-29").unwrap();
    assert!(merged.content.contains("设备A补充"), "{}", merged.content);
    assert!(merged.content.contains("设备B补充"), "{}", merged.content);
    assert!(merged.content.contains("共同行"), "{}", merged.content);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn task_delegation_creates_typed_link_and_enforces_state_machine() {
    let dir = temp_dir("task-domain");
    let ws = Workspace::open(&dir.join("workspace.db")).unwrap();

    let todo = ws.save_todo(TodoInput { title: "优化鉴权中间件".into(), ..Default::default() }).unwrap();
    let task = ws
        .create_task(CreateTaskInput {
            title: None,
            spec: TaskSpec {
                schema_version: 1,
                source: TaskSource {
                    kind: TaskSourceKind::TodoDelegation,
                    ref_id: Some(todo.id.clone()),
                    ref_title: Some(todo.title.clone()),
                },
                objective: "为鉴权中间件增加限流并补充单元测试".into(),
                project_id: Some("auth-service".into()),
                workflow_id: "software-delivery-v1".into(),
                role_profiles: HashMap::new(),
                acceptance_criteria: vec!["cargo test 通过".into()],
                context_refs: vec![],
                approval: Default::default(),
                execution: Default::default(),
                deliverables: vec![],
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
    assert!(ws.transition_task_status(&task.id, TaskStatus::Delivered, Some(1)).is_err());

    let mut edit = CreateTaskInput { title: Some("修改后的目标".into()), spec: task.spec.clone(), submit: false };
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
    assert_eq!(ws.backlinks("todo", &todo.id).unwrap()[0].title, edited.title);
    assert!(ws.update_task_draft(&task.id, edit.clone(), 1).is_err());

    edit.submit = true;
    let queued = ws.update_task_draft(&task.id, edit.clone(), 2).unwrap();
    assert_eq!(queued.revision, 3);
    assert_eq!(queued.status, TaskStatus::Queued);
    assert_eq!(ws.get_task(&task.id).unwrap().unwrap().status, TaskStatus::Queued);
    assert!(ws.update_task_draft(&task.id, edit.clone(), 3).is_err());
    assert!(ws.transition_task_status(&task.id, TaskStatus::Contextualizing, Some(1)).is_err());

    let cancelled = ws.cancel_task(&task.id, queued.revision).unwrap();
    assert_eq!(cancelled.status, TaskStatus::Cancelled);
    let mut active = cancelled;
    for status in [TaskStatus::Queued, TaskStatus::Contextualizing, TaskStatus::Planning, TaskStatus::AwaitingApproval, TaskStatus::Running] {
        active = ws.transition_task_status(&active.id, status, Some(active.revision)).unwrap();
    }
    let cancelling = ws.cancel_task(&active.id, active.revision).unwrap();
    assert_eq!(cancelling.status, TaskStatus::Cancelling);
    assert!(ws.cancel_task(&active.id, cancelling.revision).is_err());

    // AgentProfile CRUD
    let prof = ws
        .save_agent_profile(SaveAgentProfileInput {
            id: None,
            name: "Codex Dev".into(),
            provider_type: ProviderType::CodexCli,
            role_default: Some("developer".into()),
            model: Some("gpt-5-codex".into()),
            executable_path: None,
            enabled: true,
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

    let parent = ws.save_doc(DocInput { kind: "page".into(), title: "父页面".into(), ..Default::default() }).unwrap();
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
    assert_eq!(ws.doc(&child.id).unwrap().unwrap().parent_id.as_deref(), Some(parent.id.as_str()));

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
            published_url: Some("https://wiki.example.com/pages/viewpage.action?pageId=1&pageVersion=1".into()),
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
    assert!(ws.doc(&doc.id).unwrap().unwrap().deleted, "文档必须仍在回收站");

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
    let todo_a = ws_a.save_todo(TodoInput { title: "来自设备A的待办".into(), ..Default::default() }).unwrap();
    let todo_a_del = ws_a.save_todo(TodoInput { title: "A已删除的待办".into(), ..Default::default() }).unwrap();
    ws_a.delete_todo(&todo_a_del.id).unwrap();
    ws_a.sync(&root_old).unwrap();

    let todo_b = ws_b.save_todo(TodoInput { title: "来自设备B的待办".into(), ..Default::default() }).unwrap();
    ws_b.sync(&root_old).unwrap();

    // 仅由 B 迁移至新同步目录，并强制触发日志压缩
    ws_b.sync(&root_new).unwrap();
    {
        let conn = ws_b.conn.lock().unwrap();
        let b_log = root_new.join("devices").join(format!("{}.jsonl", ws_b.device_id()));
        crate::sync::compact(&conn, &b_log).unwrap();
    }

    // 全新空设备 C 从压缩后的新同步目录恢复，必须同时拿到 A 和 B 的记录及删除状态
    ws_c.sync(&root_new).unwrap();
    let c_active: Vec<String> = ws_c.todos().unwrap().into_iter().map(|t| t.id).collect();
    assert!(c_active.contains(&todo_a.id), "设备C应恢复设备A的待办");
    assert!(c_active.contains(&todo_b.id), "设备C应恢复设备B的待办");
    assert!(ws_c.todo(&todo_a_del.id).unwrap().unwrap().deleted, "设备C应保留设备A的删除墓碑");

    // 验证两台设备各自合法移动知识库页面、合并后成环时能自动破环且不卡死
    let page_1 = ws_b.save_doc(DocInput { kind: "page".into(), title: "页面1".into(), ..Default::default() }).unwrap();
    let page_2 = ws_b.save_doc(DocInput { kind: "page".into(), title: "页面2".into(), ..Default::default() }).unwrap();
    // 直接保存自身为父节点必须报错拦截
    assert!(ws_b.save_doc(DocInput {
        id: Some(page_1.id.clone()),
        kind: "page".into(),
        title: "页面1".into(),
        parent_id: Some(page_1.id.clone()),
        ..Default::default()
    }).is_err());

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
    let page_3 = ws_c.save_doc(DocInput { kind: "page".into(), title: "页面3".into(), ..Default::default() }).unwrap();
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
        schema_version: 1,
        source: TaskSource::default(),
        objective: "初始目标".into(),
        project_id: None,
        workflow_id: "software-delivery-v1".into(),
        role_profiles: HashMap::new(),
        acceptance_criteria: vec![],
        context_refs: vec![],
        approval: Default::default(),
        execution: Default::default(),
        deliverables: vec![],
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
