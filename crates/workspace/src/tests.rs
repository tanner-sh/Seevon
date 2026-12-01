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
