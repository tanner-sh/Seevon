//! 各外部连接器（Jira、GitLab MR、Confluence）与本机智能任务（`TaskEventBus`）的增量事件采集器。

use std::collections::{BTreeMap, HashSet};

use chrono::Local;
use seevon_core::{Result, Service};
use seevon_gitlab::{MergeRequest, MrQuery, MrScope};
use seevon_jira::ActivityEvent;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::context::AppContext;
use crate::webhook::payload::NormalizedWebhookEvent;

const MAX_SEEN_ACTIVITY_IDS: usize = 600;
const MAX_CLOSED_MR_PROBES_PER_CYCLE: usize = 5;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SeenActivityState {
    initialized: bool,
    seen_ids: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SeenDueState {
    day: String,
    alerted_keys: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TrackedMrSnapshot {
    mr_id: u64,
    project_id: u64,
    project_path: String,
    iid: u64,
    title: String,
    web_url: String,
    state: String,
    source_branch: String,
    target_branch: String,
    author_username: String,
    author_name: String,
    sha: Option<String>,
    user_notes_count: u64,
    upvotes: u64,
    pipeline_id: Option<u64>,
    pipeline_status: Option<String>,
    am_i_reviewer_or_assignee: bool,
    am_i_author: bool,
    updated_at: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TrackedGitlabState {
    initialized: bool,
    mrs: BTreeMap<u64, TrackedMrSnapshot>,
}

fn extract_mr_project_path(base_url: &str, reference: &str, web_url: &str) -> String {
    if let Some((prefix, _)) = reference.trim().rsplit_once('!') {
        let p = prefix.trim().trim_matches('/');
        if !p.is_empty() {
            return p.to_string();
        }
    }
    let base = base_url.trim_end_matches('/');
    if !base.is_empty()
        && let Some(link) = seevon_gitlab::links::parse_link(base, web_url)
        && !link.project_path.is_empty()
    {
        return link.project_path;
    }
    if let Ok(parsed) = url::Url::parse(web_url.trim())
        && let Some((before_sep, _)) = parsed.path().split_once("/-/")
    {
        let clean = before_sep.trim_matches('/');
        if !clean.is_empty() {
            return clean.to_string();
        }
    }
    String::new()
}

/// 采集 Jira 与 Confluence 的新增动态事件（首轮建立静默基线，防止首次开启 Webhook 时重放历史动态）。
pub async fn collect_jira_and_wiki_activity_events(
    ctx: &AppContext,
) -> (Vec<NormalizedWebhookEvent>, Vec<String>) {
    let jira_scope = ctx.cache_scope(Service::Jira);
    let wiki_scope = ctx.cache_scope(Service::Confluence);
    if !jira_scope.is_active() && !wiki_scope.is_active() {
        return (Vec::new(), Vec::new());
    }

    let mut errors = Vec::new();
    if let Err(e) = crate::activity::poll_activity(ctx).await {
        errors.push(e.to_string());
    }

    let stored = crate::activity::stored_events(ctx);
    let mut out = Vec::new();

    if let Some(scope_id) = jira_scope.id().map(str::to_string) {
        let base_url = ctx
            .config()
            .endpoint(Service::Jira)
            .base_url
            .trim_end_matches('/')
            .to_string();
        let me = ctx.jira_username().await.unwrap_or_default();
        let jira_events: Vec<&ActivityEvent> =
            stored.iter().filter(|e| e.system != "wiki").collect();
        match diff_activity_scope(ctx, &format!("webhook:activity:{scope_id}"), &jira_events).await
        {
            Ok(fresh) => {
                for ev in fresh {
                    if let Some(norm) = map_jira_activity_event(ev, &base_url, &me, &scope_id) {
                        out.push(norm);
                    }
                }
            }
            Err(e) => errors.push(format!("读取 Jira 动态游标失败：{e}")),
        }
    }

    if let Some(scope_id) = wiki_scope.id().map(str::to_string) {
        let base_url = ctx
            .config()
            .endpoint(Service::Confluence)
            .base_url
            .trim_end_matches('/')
            .to_string();
        let (me_key, me_name) = ctx.wiki_me().await.unwrap_or_default();
        let wiki_events: Vec<&ActivityEvent> =
            stored.iter().filter(|e| e.system == "wiki").collect();
        match diff_activity_scope(ctx, &format!("webhook:activity:{scope_id}"), &wiki_events).await
        {
            Ok(fresh) => {
                for ev in fresh {
                    if let Some(norm) =
                        map_wiki_activity_event(ev, &base_url, &me_key, &me_name, &scope_id)
                    {
                        out.push(norm);
                    }
                }
            }
            Err(e) => errors.push(format!("读取 Wiki 动态游标失败：{e}")),
        }
    }

    (out, errors)
}

async fn diff_activity_scope<'a>(
    ctx: &AppContext,
    state_key: &str,
    current_desc: &[&'a ActivityEvent],
) -> Result<Vec<&'a ActivityEvent>> {
    let key_lookup = state_key.to_string();
    let raw = ctx
        .run_ws(move |ws| ws.get_webhook_source_state(&key_lookup))
        .await?;
    let mut state: SeenActivityState = raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    if !state.initialized {
        state.initialized = true;
        state.seen_ids = current_desc
            .iter()
            .take(MAX_SEEN_ACTIVITY_IDS)
            .map(|e| e.id.clone())
            .collect();
        let encoded = serde_json::to_string(&state)?;
        let key_save = state_key.to_string();
        ctx.run_ws(move |ws| ws.set_webhook_source_state(&key_save, &encoded))
            .await?;
        return Ok(Vec::new());
    }

    let seen: HashSet<&str> = state.seen_ids.iter().map(String::as_str).collect();
    let mut fresh: Vec<&'a ActivityEvent> = current_desc
        .iter()
        .copied()
        .filter(|e| !seen.contains(e.id.as_str()))
        .collect();
    // current_desc 按时间倒序排列，反转为按时间升序触发
    fresh.reverse();

    if !fresh.is_empty() {
        for ev in &fresh {
            state.seen_ids.push(ev.id.clone());
        }
        if state.seen_ids.len() > MAX_SEEN_ACTIVITY_IDS {
            let excess = state.seen_ids.len() - MAX_SEEN_ACTIVITY_IDS;
            state.seen_ids.drain(0..excess);
        }
        let encoded = serde_json::to_string(&state)?;
        let key_save = state_key.to_string();
        ctx.run_ws(move |ws| ws.set_webhook_source_state(&key_save, &encoded))
            .await?;
    }
    Ok(fresh)
}

fn map_jira_activity_event(
    ev: &ActivityEvent,
    base_url: &str,
    me_username: &str,
    scope_id: &str,
) -> Option<NormalizedWebhookEvent> {
    let event_type = match ev.kind.as_str() {
        "assigned" => "jira.issue.assigned",
        "mention" => "jira.issue.mentioned",
        "comment" => "jira.issue.commented",
        "status" => "jira.issue.status_changed",
        "created" => "jira.issue.created",
        _ => return None,
    };
    let action_verb = match ev.kind.as_str() {
        "assigned" => format!("{} 把问题 {} 指派给你", ev.actor, ev.issue_key),
        "mention" => format!("{} 在 {} 中提到了你", ev.actor, ev.issue_key),
        "comment" => format!("{} 评论了 {}", ev.actor, ev.issue_key),
        "status" => format!("{} 更新了 {} 的状态", ev.actor, ev.issue_key),
        "created" => format!("{} 创建了 {}", ev.actor, ev.issue_key),
        _ => ev.text.clone(),
    };
    let project = ev
        .issue_key
        .split_once('-')
        .map(|(p, _)| p.to_string())
        .unwrap_or_default();
    let is_self = !me_username.is_empty() && ev.actor.eq_ignore_ascii_case(me_username);
    let url = if !base_url.is_empty() && !ev.issue_key.is_empty() {
        format!("{base_url}/browse/{}", ev.issue_key)
    } else {
        String::new()
    };

    Some(NormalizedWebhookEvent {
        task_event_seq: None,
        dedup_key: format!("jira:act:{scope_id}:{}", ev.id),
        event_type: event_type.into(),
        occurred_at: if ev.at.is_empty() {
            Local::now().fixed_offset().to_rfc3339()
        } else {
            ev.at.clone()
        },
        source_system: "jira".into(),
        source_base_url: base_url.to_string(),
        actor_username: ev.actor.clone(),
        actor_display_name: ev.actor.clone(),
        is_self_action: is_self,
        object_kind: "issue".into(),
        object_id: ev.issue_key.clone(),
        object_key: ev.issue_key.clone(),
        object_title: ev.issue_summary.clone(),
        object_url: url,
        project,
        state: String::new(),
        source_branch: None,
        target_branch: None,
        due_date: None,
        untrusted_external: true,
        detail_summary: action_verb,
        detail_text: ev.text.clone(),
        cli_context_command: (!ev.issue_key.is_empty())
            .then(|| format!("seevon jira context {} --json", ev.issue_key)),
        mcp_tool: (!ev.issue_key.is_empty()).then(|| "jira_issue_context".into()),
        mcp_arguments: (!ev.issue_key.is_empty()).then(|| json!({ "key": ev.issue_key })),
    })
}

fn map_wiki_activity_event(
    ev: &ActivityEvent,
    base_url: &str,
    me_key: &str,
    me_name: &str,
    scope_id: &str,
) -> Option<NormalizedWebhookEvent> {
    let event_type = match ev.kind.as_str() {
        "mention" => "wiki.page.mentioned",
        "comment" => "wiki.page.commented",
        "task" => "wiki.page.task_assigned",
        "share" => "wiki.page.shared",
        "edit" => "wiki.page.edited",
        _ => return None,
    };
    let summary = match ev.kind.as_str() {
        "mention" => format!("{} 在 Wiki「{}」中提到了你", ev.actor, ev.issue_summary),
        "comment" => format!("{} 评论了 Wiki「{}」", ev.actor, ev.issue_summary),
        "task" => format!(
            "{} 在 Wiki「{}」中给你分配了任务",
            ev.actor, ev.issue_summary
        ),
        "share" => format!("{} 向你分享了 Wiki「{}」", ev.actor, ev.issue_summary),
        "edit" => format!("{} 更新了关注页面「{}」", ev.actor, ev.issue_summary),
        _ => ev.text.clone(),
    };
    let is_self = (!me_key.is_empty() && ev.actor.eq_ignore_ascii_case(me_key))
        || (!me_name.is_empty() && ev.actor.eq_ignore_ascii_case(me_name));
    let url = if !base_url.is_empty() && !ev.issue_key.is_empty() {
        format!("{base_url}/pages/viewpage.action?pageId={}", ev.issue_key)
    } else {
        base_url.to_string()
    };

    Some(NormalizedWebhookEvent {
        task_event_seq: None,
        dedup_key: format!("wiki:act:{scope_id}:{}", ev.id),
        event_type: event_type.into(),
        occurred_at: if ev.at.is_empty() {
            Local::now().fixed_offset().to_rfc3339()
        } else {
            ev.at.clone()
        },
        source_system: "confluence".into(),
        source_base_url: base_url.to_string(),
        actor_username: ev.actor.clone(),
        actor_display_name: ev.actor.clone(),
        is_self_action: is_self,
        object_kind: "wiki_page".into(),
        object_id: ev.issue_key.clone(),
        object_key: ev.issue_key.clone(),
        object_title: ev.issue_summary.clone(),
        object_url: url,
        project: String::new(),
        state: String::new(),
        source_branch: None,
        target_branch: None,
        due_date: None,
        untrusted_external: true,
        detail_summary: summary,
        detail_text: ev.text.clone(),
        cli_context_command: (!ev.issue_key.is_empty())
            .then(|| format!("seevon wiki get {} --json", ev.issue_key)),
        mcp_tool: (!ev.issue_key.is_empty()).then(|| "wiki_page_read".into()),
        mcp_arguments: (!ev.issue_key.is_empty()).then(|| json!({ "page": ev.issue_key })),
    })
}

/// 采集今天新进入“今天到期”或“已逾期”的 Jira 问题提醒（同一问题同一天仅触发一次）。
pub async fn collect_jira_due_events(
    ctx: &AppContext,
) -> (Vec<NormalizedWebhookEvent>, Vec<String>) {
    let jira_scope = ctx.cache_scope(Service::Jira);
    let Some(scope_id) = jira_scope.id().map(str::to_string) else {
        return (Vec::new(), Vec::new());
    };
    if ctx.jira().is_err() {
        return (Vec::new(), Vec::new());
    }

    let reminders = match crate::jira_ops::jira_reminders(ctx, None).await {
        Ok(r) => r,
        Err(e) => return (Vec::new(), vec![format!("Jira 到期检查失败：{e}")]),
    };

    let today = Local::now().format("%Y-%m-%d").to_string();
    let state_key = format!("webhook:jira_due:{scope_id}");
    let key_lookup = state_key.clone();
    let raw = ctx
        .run_ws(move |ws| ws.get_webhook_source_state(&key_lookup))
        .await
        .ok()
        .flatten();
    let mut state: SeenDueState = raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    if state.day != today {
        state.day = today.clone();
        state.alerted_keys.clear();
    }

    let base_url = ctx
        .config()
        .endpoint(Service::Jira)
        .base_url
        .trim_end_matches('/')
        .to_string();
    let now_rfc = Local::now().fixed_offset().to_rfc3339();
    let mut out = Vec::new();
    let mut changed = false;

    for r in reminders.items {
        if !matches!(r.kind.as_str(), "today" | "overdue") {
            continue;
        }
        let fp = format!("{}:{}", r.issue.key, r.kind);
        if state.alerted_keys.contains(&fp) {
            continue;
        }
        state.alerted_keys.push(fp.clone());
        changed = true;

        let summary = if r.kind == "overdue" {
            format!("Jira 问题 {} 已逾期 {} 天", r.issue.key, r.days.abs())
        } else {
            format!("Jira 问题 {} 今天到期", r.issue.key)
        };
        let project = r
            .issue
            .key
            .split_once('-')
            .map(|(p, _)| p.to_string())
            .unwrap_or_default();
        let url = if !base_url.is_empty() {
            format!("{base_url}/browse/{}", r.issue.key)
        } else {
            String::new()
        };
        out.push(NormalizedWebhookEvent {
            task_event_seq: None,
            dedup_key: format!("jira:due:{scope_id}:{today}:{fp}"),
            event_type: "jira.issue.due_alert".into(),
            occurred_at: now_rfc.clone(),
            source_system: "jira".into(),
            source_base_url: base_url.clone(),
            actor_username: "seevon".into(),
            actor_display_name: "Seevon 到期提醒".into(),
            is_self_action: false,
            object_kind: "issue".into(),
            object_id: r.issue.key.clone(),
            object_key: r.issue.key.clone(),
            object_title: r.issue.summary.clone(),
            object_url: url,
            project,
            state: r.issue.status.name.clone(),
            source_branch: None,
            target_branch: None,
            due_date: r.issue.due_date.clone(),
            untrusted_external: true,
            detail_summary: summary.clone(),
            detail_text: summary,
            cli_context_command: Some(format!("seevon jira context {} --json", r.issue.key)),
            mcp_tool: Some("jira_issue_context".into()),
            mcp_arguments: Some(json!({ "key": r.issue.key })),
        });
    }

    if changed && let Ok(encoded) = serde_json::to_string(&state) {
        let _ = ctx
            .run_ws(move |ws| ws.set_webhook_source_state(&state_key, &encoded))
            .await;
    }

    (out, Vec::new())
}

/// 采集 GitLab MR 增量状态变更事件（首轮静默建立快照基线，后续精准识别新指派审核、新提交、新讨论、批准、流水线失败与合并/关闭）。
pub async fn collect_gitlab_mr_events(
    ctx: &AppContext,
) -> (Vec<NormalizedWebhookEvent>, Vec<String>) {
    let gl_scope = ctx.cache_scope(Service::Gitlab);
    let Some(scope_id) = gl_scope.id().map(str::to_string) else {
        return (Vec::new(), Vec::new());
    };
    let Ok(gl) = ctx.gitlab() else {
        return (Vec::new(), Vec::new());
    };

    let me = match gl.current_user().await {
        Ok(u) => u,
        Err(e) => return (Vec::new(), vec![format!("GitLab 用户鉴权检查失败：{e}")]),
    };

    let opened_q = MrQuery {
        state: Some("opened".into()),
        ..Default::default()
    };
    let (rev_res, ass_res, auth_res) = tokio::join!(
        gl.merge_requests(MrScope::Reviewer, &opened_q),
        gl.merge_requests(MrScope::AssignedToMe, &opened_q),
        gl.merge_requests(MrScope::CreatedByMe, &opened_q),
    );

    let mut errors = Vec::new();
    let reviewer_mrs = match rev_res {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("GitLab 待审 MR 查询失败：{e}"));
            return (Vec::new(), errors);
        }
    };
    let assigned_mrs = match ass_res {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("GitLab 指派 MR 查询失败：{e}"));
            return (Vec::new(), errors);
        }
    };
    let authored_mrs = match auth_res {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("GitLab 我发起的 MR 查询失败：{e}"));
            return (Vec::new(), errors);
        }
    };

    let base_url = gl.base_url().trim_end_matches('/').to_string();
    let mut current_map: BTreeMap<u64, (MergeRequest, bool, bool)> = BTreeMap::new();
    for mr in reviewer_mrs.into_iter().chain(assigned_mrs) {
        let entry = current_map
            .entry(mr.id)
            .or_insert_with(|| (mr, false, false));
        entry.1 = true;
    }
    for mr in authored_mrs {
        let entry = current_map
            .entry(mr.id)
            .or_insert_with(|| (mr, false, false));
        entry.2 = true;
    }

    let state_key = format!("webhook:gitlab_mrs:{scope_id}");
    let key_lookup = state_key.clone();
    let raw = ctx
        .run_ws(move |ws| ws.get_webhook_source_state(&key_lookup))
        .await
        .ok()
        .flatten();
    let mut prev_state: TrackedGitlabState = raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    let mut next_snapshots: BTreeMap<u64, TrackedMrSnapshot> = BTreeMap::new();
    let mut events = Vec::new();

    for (&mr_id, (mr, am_reviewer, am_author)) in &current_map {
        let project_path = extract_mr_project_path(&base_url, &mr.reference, &mr.web_url);
        let project_api_ref = if !project_path.is_empty() {
            project_path.clone()
        } else {
            mr.project_id.to_string()
        };
        let prev = prev_state.mrs.get(&mr_id);

        // 对我发起的 MR，若列表接口未带 head_pipeline 且是首次建基线或 updated_at 发生变化，补查一次详情获取准确 pipeline 状态与 sha
        let mut detail_mr: Option<MergeRequest> = None;
        let need_pipeline_detail = *am_author
            && mr.head_pipeline.is_none()
            && (!prev_state.initialized || prev.is_none_or(|old| old.updated_at != mr.updated_at));
        if need_pipeline_detail && let Ok(full) = gl.merge_request(&project_api_ref, mr.iid).await {
            detail_mr = Some(full);
        }
        let effective = detail_mr.as_ref().unwrap_or(mr);

        let snap = TrackedMrSnapshot {
            mr_id,
            project_id: effective.project_id,
            project_path: project_path.clone(),
            iid: effective.iid,
            title: effective.title.clone(),
            web_url: effective.web_url.clone(),
            state: effective.state.clone(),
            source_branch: effective.source_branch.clone(),
            target_branch: effective.target_branch.clone(),
            author_username: effective.author.username.clone(),
            author_name: effective.author.name.clone(),
            sha: effective.sha.clone(),
            user_notes_count: effective.user_notes_count,
            upvotes: effective.upvotes,
            pipeline_id: effective.head_pipeline.as_ref().map(|p| p.id),
            pipeline_status: effective.head_pipeline.as_ref().map(|p| p.status.clone()),
            am_i_reviewer_or_assignee: *am_reviewer,
            am_i_author: *am_author,
            updated_at: effective.updated_at.clone(),
        };

        if prev_state.initialized {
            let full_key = format_mr_key(&snap);
            match prev {
                None => {
                    // 新进入跟踪范围的待我审核/指派 MR
                    if snap.am_i_reviewer_or_assignee {
                        let is_self = snap.author_username.eq_ignore_ascii_case(&me.username);
                        events.push(build_mr_event(
                            &scope_id,
                            &base_url,
                            &snap,
                            &full_key,
                            "gitlab.mr.review_requested",
                            &format!("rev_req:{}", snap.mr_id),
                            &snap.author_username,
                            &snap.author_name,
                            is_self,
                            format!("{} 请你审核合并请求 {}", snap.author_name, full_key),
                            effective.description.clone(),
                        ));
                    }
                }
                Some(old) => {
                    // 1. 原先不是我审核，现在新把我加入 Reviewer / Assignee
                    if !old.am_i_reviewer_or_assignee && snap.am_i_reviewer_or_assignee {
                        let is_self = snap.author_username.eq_ignore_ascii_case(&me.username);
                        events.push(build_mr_event(
                            &scope_id,
                            &base_url,
                            &snap,
                            &full_key,
                            "gitlab.mr.review_requested",
                            &format!("rev_req:{}:{}", snap.mr_id, snap.updated_at),
                            &snap.author_username,
                            &snap.author_name,
                            is_self,
                            format!("{} 请你审核合并请求 {}", snap.author_name, full_key),
                            effective.description.clone(),
                        ));
                    } else if snap.am_i_reviewer_or_assignee
                        && snap.sha.is_some()
                        && old.sha.is_some()
                        && snap.sha != old.sha
                    {
                        // 2. 待我审核的 MR 推送了新提交
                        let sha_short = snap
                            .sha
                            .as_deref()
                            .unwrap_or_default()
                            .chars()
                            .take(8)
                            .collect::<String>();
                        let is_self = snap.author_username.eq_ignore_ascii_case(&me.username);
                        events.push(build_mr_event(
                            &scope_id,
                            &base_url,
                            &snap,
                            &full_key,
                            "gitlab.mr.updated_commits",
                            &format!("sha:{}:{}", snap.mr_id, snap.sha.as_deref().unwrap_or("")),
                            &snap.author_username,
                            &snap.author_name,
                            is_self,
                            format!("待审合并请求 {} 推送了新提交 ({})", full_key, sha_short),
                            format!(
                                "源分支 `{}` HEAD 已更新至 `{}`。",
                                snap.source_branch, sha_short
                            ),
                        ));
                    }

                    // 3. 评论/讨论计数增加：拉取最新一条非系统评论详情
                    if snap.user_notes_count > old.user_notes_count {
                        let (note_actor_user, note_actor_name, note_body, note_id) =
                            fetch_latest_mr_note(&gl, &project_api_ref, snap.iid)
                                .await
                                .unwrap_or_else(|| {
                                    (
                                        snap.author_username.clone(),
                                        snap.author_name.clone(),
                                        "合并请求中有新的评审讨论".into(),
                                        snap.user_notes_count.to_string(),
                                    )
                                });
                        let is_self = note_actor_user.eq_ignore_ascii_case(&me.username);
                        events.push(build_mr_event(
                            &scope_id,
                            &base_url,
                            &snap,
                            &full_key,
                            "gitlab.mr.commented",
                            &format!("note:{}:{}", snap.mr_id, note_id),
                            &note_actor_user,
                            &note_actor_name,
                            is_self,
                            format!("{} 在合并请求 {} 发表了评论", note_actor_name, full_key),
                            note_body,
                        ));
                    }

                    // 4. 我发起的 MR 获得新批准
                    if snap.am_i_author && snap.upvotes > old.upvotes {
                        let approver = gl
                            .mr_approvals(&project_api_ref, snap.iid)
                            .await
                            .ok()
                            .and_then(|a| a.approved_by.into_iter().last());
                        let (ap_user, ap_name) = match approver {
                            Some(u) => (u.username, u.name),
                            None => ("reviewer".into(), "评审人".into()),
                        };
                        let is_self = ap_user.eq_ignore_ascii_case(&me.username);
                        events.push(build_mr_event(
                            &scope_id,
                            &base_url,
                            &snap,
                            &full_key,
                            "gitlab.mr.approved",
                            &format!("approve:{}:{}", snap.mr_id, snap.upvotes),
                            &ap_user,
                            &ap_name,
                            is_self,
                            format!("{} 批准了你的合并请求 {}", ap_name, full_key),
                            format!("当前已累计 {} 人批准。", snap.upvotes),
                        ));
                    }

                    // 5. 我发起的 MR 最新流水线失败
                    if snap.am_i_author
                        && snap.pipeline_status.as_deref() == Some("failed")
                        && (old.pipeline_status.as_deref() != Some("failed")
                            || old.pipeline_id != snap.pipeline_id)
                    {
                        let pid = snap.pipeline_id.unwrap_or(0);
                        events.push(build_mr_event(
                            &scope_id,
                            &base_url,
                            &snap,
                            &full_key,
                            "gitlab.mr.pipeline_failed",
                            &format!("pipe_fail:{}:{}", snap.mr_id, pid),
                            "gitlab-ci",
                            "GitLab CI",
                            false,
                            format!("合并请求 {} 的流水线 #{} 执行失败", full_key, pid),
                            format!(
                                "分支 `{}` 的最新流水线状态为 failed，可执行 `seevon gitlab jobs {} {}` 排查。",
                                snap.source_branch,
                                if snap.project_path.is_empty() {
                                    snap.project_id.to_string()
                                } else {
                                    snap.project_path.clone()
                                },
                                pid
                            ),
                        ));
                    }
                }
            }
        }

        next_snapshots.insert(mr_id, snap);
    }

    // 6. 检查上一轮仍在 opened 跟踪中、本轮消失的 MR（识别已合并或已关闭；超出单轮探测上限或瞬时报错的快照保留至下一轮继续探测）
    if prev_state.initialized {
        let disappeared: Vec<TrackedMrSnapshot> = prev_state
            .mrs
            .values()
            .filter(|old| !current_map.contains_key(&old.mr_id))
            .cloned()
            .collect();
        let mut probed = 0usize;
        for old in disappeared {
            if probed >= MAX_CLOSED_MR_PROBES_PER_CYCLE {
                next_snapshots.insert(old.mr_id, old);
                continue;
            }
            probed += 1;
            let project_ref = if !old.project_path.is_empty() {
                old.project_path.clone()
            } else {
                old.project_id.to_string()
            };
            match gl.merge_request(&project_ref, old.iid).await {
                Ok(latest) => {
                    if matches!(latest.state.as_str(), "merged" | "closed") {
                        let actor = latest
                            .merged_by
                            .as_ref()
                            .or(latest.closed_by.as_ref())
                            .unwrap_or(&latest.author);
                        let is_self = actor.username.eq_ignore_ascii_case(&me.username);
                        let mut closed_snap = old.clone();
                        closed_snap.state = latest.state.clone();
                        closed_snap.updated_at = latest.updated_at.clone();
                        let full_key = format_mr_key(&closed_snap);
                        let state_cn = if latest.state == "merged" {
                            "已合并"
                        } else {
                            "已关闭"
                        };
                        events.push(build_mr_event(
                            &scope_id,
                            &base_url,
                            &closed_snap,
                            &full_key,
                            "gitlab.mr.state_changed",
                            &format!("state:{}:{}", closed_snap.mr_id, latest.state),
                            &actor.username,
                            &actor.name,
                            is_self,
                            format!("合并请求 {} {}", full_key, state_cn),
                            format!(
                                "目标分支：`{}`，当前状态：`{}`。",
                                closed_snap.target_branch, latest.state
                            ),
                        ));
                    }
                    // 若状态仍为 opened（说明用户已被移出 Reviewer / Assignee），不再保留在跟踪表中
                }
                Err(_) => {
                    // 瞬时网络/服务错误：保留上一轮快照，待下一轮重试探测，避免漏报合并/关闭事件
                    next_snapshots.insert(old.mr_id, old);
                }
            }
        }
    }

    prev_state.initialized = true;
    prev_state.mrs = next_snapshots;
    if let Ok(encoded) = serde_json::to_string(&prev_state) {
        let _ = ctx
            .run_ws(move |ws| ws.set_webhook_source_state(&state_key, &encoded))
            .await;
    }

    (events, errors)
}

fn format_mr_key(snap: &TrackedMrSnapshot) -> String {
    if snap.project_path.is_empty() {
        format!("!{}", snap.iid)
    } else {
        format!("{}!{}", snap.project_path, snap.iid)
    }
}

async fn fetch_latest_mr_note(
    gl: &seevon_gitlab::GitlabClient,
    project_ref: &str,
    iid: u64,
) -> Option<(String, String, String, String)> {
    let discussions = gl.mr_discussions(project_ref, iid).await.ok()?;
    discussions
        .into_iter()
        .flat_map(|d| d.notes.into_iter())
        .filter(|n| !n.system && !n.body.trim().is_empty())
        .max_by_key(|n| n.id)
        .map(|n| (n.author.username, n.author.name, n.body, n.id.to_string()))
}

#[allow(clippy::too_many_arguments)]
fn build_mr_event(
    scope_id: &str,
    base_url: &str,
    snap: &TrackedMrSnapshot,
    full_key: &str,
    event_type: &str,
    sub_key: &str,
    actor_username: &str,
    actor_name: &str,
    is_self: bool,
    detail_summary: String,
    detail_text: String,
) -> NormalizedWebhookEvent {
    let project_arg = if snap.project_path.is_empty() {
        snap.project_id.to_string()
    } else {
        snap.project_path.clone()
    };
    NormalizedWebhookEvent {
        task_event_seq: None,
        dedup_key: format!("gl:{scope_id}:{sub_key}"),
        event_type: event_type.to_string(),
        occurred_at: if snap.updated_at.is_empty() {
            Local::now().fixed_offset().to_rfc3339()
        } else {
            snap.updated_at.clone()
        },
        source_system: "gitlab".into(),
        source_base_url: base_url.to_string(),
        actor_username: actor_username.to_string(),
        actor_display_name: actor_name.to_string(),
        is_self_action: is_self,
        object_kind: "merge_request".into(),
        object_id: format!("{}:{}", snap.project_id, snap.iid),
        object_key: full_key.to_string(),
        object_title: snap.title.clone(),
        object_url: snap.web_url.clone(),
        project: snap.project_path.clone(),
        state: snap.state.clone(),
        source_branch: Some(snap.source_branch.clone()),
        target_branch: Some(snap.target_branch.clone()),
        due_date: None,
        untrusted_external: true,
        detail_summary,
        detail_text,
        cli_context_command: Some(format!(
            "seevon gitlab mr context {} {} --json",
            project_arg, snap.iid
        )),
        mcp_tool: Some("gitlab_mr_context".into()),
        mcp_arguments: Some(json!({
            "mode": "full_context",
            "project": project_arg,
            "iid": snap.iid
        })),
    }
}

/// 将 `TaskEventBus` 流式状态转移事件实时映射为归一化 Webhook 事件（仅 `intelligence` 特性下编译）。
#[cfg(feature = "intelligence")]
pub async fn map_task_event_envelope(
    ctx: &AppContext,
    env: &seevon_domain::TaskEventEnvelope,
) -> Result<Option<NormalizedWebhookEvent>> {
    use seevon_domain::{TaskDomainEvent, TaskStatus};

    if env.event_type != "task.state.changed" {
        return Ok(None);
    }
    let Ok(TaskDomainEvent::TaskStateChanged {
        from,
        to,
        revision,
        reason,
        ..
    }) = serde_json::from_value::<TaskDomainEvent>(env.payload.clone())
    else {
        return Ok(None);
    };
    if from == to {
        return Ok(None);
    }
    let webhook_event_type = match to {
        TaskStatus::AwaitingApproval => "task.awaiting_approval",
        TaskStatus::NeedsInput => "task.needs_input",
        TaskStatus::Verifying => "task.verifying",
        TaskStatus::Delivered => "task.delivered",
        TaskStatus::Failed => "task.failed",
        _ => return Ok(None),
    };

    let tid = env.task_id.clone();
    let Some(agg) = ctx.run_ws(move |ws| ws.load_task_aggregate(&tid)).await? else {
        return Ok(None);
    };
    let Some(task) = agg.task else {
        return Ok(None);
    };
    let summary = match to {
        TaskStatus::AwaitingApproval => format!("任务「{}」正在等待审批", task.title),
        TaskStatus::NeedsInput => format!("任务「{}」需要补充澄清信息", task.title),
        TaskStatus::Verifying => format!("任务「{}」已进入独立验收阶段", task.title),
        TaskStatus::Delivered => format!("任务「{}」已通过独立验收并完成交付", task.title),
        TaskStatus::Failed => format!("任务「{}」执行失败，需要处理", task.title),
        _ => task.title.clone(),
    };

    let mut extra_detail = reason.unwrap_or_default();
    if to == TaskStatus::AwaitingApproval
        && let Some(ap) = agg
            .approvals
            .iter()
            .rev()
            .find(|a| a.status == seevon_domain::ApprovalStatus::Pending)
    {
        extra_detail = ap.requested_action.clone();
    } else if to == TaskStatus::NeedsInput
        && let Some(q) = agg.pending_questions.first()
    {
        extra_detail = q.question.clone();
    }

    let external_url = agg
        .artifacts
        .iter()
        .rev()
        .find_map(|a| a.external_url.clone())
        .unwrap_or_default();
    let occurred_at = chrono::DateTime::from_timestamp_millis(env.timestamp)
        .map(|t| t.with_timezone(&Local).fixed_offset().to_rfc3339())
        .unwrap_or_else(|| Local::now().fixed_offset().to_rfc3339());

    Ok(Some(NormalizedWebhookEvent {
        task_event_seq: Some(env.seq),
        dedup_key: format!("task:{}:{}:rev{}", task.id, webhook_event_type, revision),
        event_type: webhook_event_type.into(),
        occurred_at,
        source_system: "seevon".into(),
        source_base_url: String::new(),
        actor_username: "seevon".into(),
        actor_display_name: "Seevon".into(),
        is_self_action: false,
        object_kind: "task".into(),
        object_id: task.id.clone(),
        object_key: task.id.clone(),
        object_title: task.title,
        object_url: external_url,
        project: task.spec.project_id.unwrap_or_default(),
        state: to.as_str().into(),
        source_branch: None,
        target_branch: task.spec.execution.target_branch,
        due_date: None,
        untrusted_external: false,
        detail_summary: summary,
        detail_text: if extra_detail.is_empty() {
            task.objective
        } else {
            extra_detail
        },
        cli_context_command: Some(format!("seevon task get {} --json", task.id)),
        mcp_tool: None,
        mcp_arguments: None,
    }))
}
