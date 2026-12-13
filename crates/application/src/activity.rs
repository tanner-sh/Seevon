//! 动态中心：定期或按需查询 Jira 和 Wiki 上与当前用户有关的变化，保存在本机缓存中并维护已读状态。

use chrono::{DateTime, Duration, FixedOffset, Local};
use seevon_core::{Error, Result, Service};
use seevon_jira::{ActivityEvent, parse_time};
use serde::{Deserialize, Serialize};

use crate::context::{ACTIVITY_CHANGED_EVENT, ATTENTION_EVENT, AppContext};

const JIRA_STORE_KEY: &str = "jira:activity";
const WIKI_STORE_KEY: &str = "wiki:activity";
const KEEP: usize = 300;
const FIRST_LOOKBACK_DAYS: i64 = 3;
const OVERLAP_MINUTES: i64 = 5;

#[derive(Debug, Default, Serialize, Deserialize)]
struct ServiceActivityStore {
    last_check: Option<String>,
    /// 兼容旧版单文件结构中曾包含的 `wiki_last_check` 字段
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wiki_last_check: Option<String>,
    events: Vec<ActivityEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityFeed {
    pub events: Vec<ActivityEvent>,
    pub unread: usize,
    pub last_check: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityPoll {
    pub feed: ActivityFeed,
    pub fresh: Vec<ActivityEvent>,
}

fn load_combined_events(ctx: &AppContext) -> (Vec<ActivityEvent>, Option<String>) {
    let jira_scope = ctx.cache_scope(Service::Jira);
    let wiki_scope = ctx.cache_scope(Service::Confluence);

    let jira_store: ServiceActivityStore = jira_scope
        .get(&ctx.cache, JIRA_STORE_KEY)
        .unwrap_or_default();
    let wiki_store: ServiceActivityStore = wiki_scope
        .get(&ctx.cache, WIKI_STORE_KEY)
        .unwrap_or_default();

    let mut merged: Vec<ActivityEvent> = jira_store
        .events
        .into_iter()
        .filter(|e| e.system != "wiki")
        .collect();
    for ev in wiki_store.events {
        if !merged.iter().any(|x| x.id == ev.id) {
            merged.push(ev);
        }
    }
    merged.sort_by_key(|e| std::cmp::Reverse(time_of(e)));
    merged.truncate(KEEP);

    let last_check = match (jira_store.last_check, wiki_store.last_check) {
        (Some(a), Some(b)) => Some(if a >= b { a } else { b }),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    (merged, last_check)
}

fn build_feed(events: Vec<ActivityEvent>, last_check: Option<String>) -> ActivityFeed {
    let unread = events.iter().filter(|e| !e.read).count();
    ActivityFeed {
        events,
        unread,
        last_check,
    }
}

fn time_of(e: &ActivityEvent) -> Option<DateTime<FixedOffset>> {
    parse_time(&e.at).or_else(|| DateTime::parse_from_rfc3339(&e.at).ok())
}

pub fn stored_events(ctx: &AppContext) -> Vec<ActivityEvent> {
    load_combined_events(ctx).0
}

pub fn event_ms(e: &ActivityEvent) -> i64 {
    time_of(e).map_or(0, |t| t.timestamp_millis())
}

pub fn get_activity(ctx: &AppContext) -> ActivityFeed {
    let (events, last_check) = load_combined_events(ctx);
    build_feed(events, last_check)
}

pub async fn poll_activity(ctx: &AppContext) -> Result<ActivityPoll> {
    let _poll = ctx.activity_poll_lock.lock().await;
    // 在发起网络请求前固定 Jira 与 Wiki 各自的缓存身份分区
    let jira_scope = ctx.cache_scope(Service::Jira);
    let wiki_scope = ctx.cache_scope(Service::Confluence);

    let mut jira_store: ServiceActivityStore = jira_scope
        .get(&ctx.cache, JIRA_STORE_KEY)
        .unwrap_or_default();
    let mut wiki_store: ServiceActivityStore = wiki_scope
        .get(&ctx.cache, WIKI_STORE_KEY)
        .unwrap_or_default();
    // 兼容旧版：若新 Wiki 分区尚未初始化但 Jira 分区里残留了历史 wiki 事件与游标，平滑拆分迁移一次
    if wiki_store.last_check.is_none()
        && wiki_store.events.is_empty()
        && jira_store.wiki_last_check.is_some()
    {
        wiki_store.last_check = jira_store.wiki_last_check.take();
    }
    jira_store.events.retain(|e| e.system != "wiki");

    let now = Local::now().fixed_offset();
    let mut fresh: Vec<ActivityEvent> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut succeeded = 0;

    let (jira_result, wiki_result) = tokio::join!(
        async {
            if jira_scope.is_active() && ctx.jira().is_ok() {
                Some(jira_events(ctx, jira_store.last_check.as_deref(), now).await)
            } else {
                None
            }
        },
        async {
            if wiki_scope.is_active()
                && ctx.confluence().is_ok()
                && ctx.config().wiki_tools.activity
            {
                Some(wiki_events(ctx, wiki_store.last_check.as_deref(), now).await)
            } else {
                None
            }
        }
    );
    let _guard = ctx.activity_lock.lock().await;
    if let Some(result) = jira_result
        && jira_scope == ctx.cache_scope(Service::Jira)
    {
        // 网络等待期间可能已标记已读，合并到最新缓存。
        jira_store = jira_scope
            .get(&ctx.cache, JIRA_STORE_KEY)
            .unwrap_or(jira_store);
        jira_store.events.retain(|event| event.system != "wiki");
        match result {
            Ok(found) => {
                let added: Vec<ActivityEvent> = found
                    .into_iter()
                    .filter(|e| !jira_store.events.iter().any(|x| x.id == e.id))
                    .collect();
                jira_store.events.extend(added.iter().cloned());
                jira_store
                    .events
                    .sort_by_key(|e| std::cmp::Reverse(time_of(e)));
                jira_store.events.truncate(KEEP);
                jira_store.last_check = Some(now.to_rfc3339());
                jira_scope.put(&ctx.cache, JIRA_STORE_KEY, &jira_store);
                fresh.extend(added);
                succeeded += 1;
            }
            Err(e) => errors.push(format!("Jira：{e}")),
        }
    }
    if let Some(result) = wiki_result
        && wiki_scope == ctx.cache_scope(Service::Confluence)
    {
        wiki_store = wiki_scope
            .get(&ctx.cache, WIKI_STORE_KEY)
            .unwrap_or(wiki_store);
        match result {
            Ok(found) => {
                let added: Vec<ActivityEvent> = found
                    .into_iter()
                    .filter(|e| !wiki_store.events.iter().any(|x| x.id == e.id))
                    .collect();
                wiki_store.events.extend(added.iter().cloned());
                wiki_store
                    .events
                    .sort_by_key(|e| std::cmp::Reverse(time_of(e)));
                wiki_store.events.truncate(KEEP);
                wiki_store.last_check = Some(now.to_rfc3339());
                wiki_scope.put(&ctx.cache, WIKI_STORE_KEY, &wiki_store);
                fresh.extend(added);
                succeeded += 1;
            }
            Err(e) => errors.push(format!("Wiki：{e}")),
        }
    }
    if succeeded == 0 && !errors.is_empty() {
        return Err(Error::Other(errors.join("；")));
    }

    let has_updates = !fresh.is_empty();
    let (events, last_check) = load_combined_events(ctx);
    drop(_guard);
    if has_updates {
        ctx.emit_empty(ACTIVITY_CHANGED_EVENT);
        ctx.emit_empty(ATTENTION_EVENT);
    }
    Ok(ActivityPoll {
        feed: build_feed(events, last_check),
        fresh: fresh.into_iter().filter(|e| !e.read).collect(),
    })
}

pub async fn mark_activity_read(
    ctx: &AppContext,
    ids: Option<Vec<String>>,
) -> Result<ActivityFeed> {
    let _guard = ctx.activity_lock.lock().await;
    let jira_scope = ctx.cache_scope(Service::Jira);
    let wiki_scope = ctx.cache_scope(Service::Confluence);

    if jira_scope.is_active() {
        let mut jira_store: ServiceActivityStore = jira_scope
            .get(&ctx.cache, JIRA_STORE_KEY)
            .unwrap_or_default();
        for e in &mut jira_store.events {
            if ids.as_ref().is_none_or(|list| list.contains(&e.id)) {
                e.read = true;
            }
        }
        jira_scope.put(&ctx.cache, JIRA_STORE_KEY, &jira_store);
    }
    if wiki_scope.is_active() {
        let mut wiki_store: ServiceActivityStore = wiki_scope
            .get(&ctx.cache, WIKI_STORE_KEY)
            .unwrap_or_default();
        for e in &mut wiki_store.events {
            if ids.as_ref().is_none_or(|list| list.contains(&e.id)) {
                e.read = true;
            }
        }
        wiki_scope.put(&ctx.cache, WIKI_STORE_KEY, &wiki_store);
    }

    let (events, last_check) = load_combined_events(ctx);
    drop(_guard);
    ctx.emit_empty(ACTIVITY_CHANGED_EVENT);
    ctx.emit_empty(ATTENTION_EVENT);
    Ok(build_feed(events, last_check))
}

fn cutoff(last: Option<&str>, now: DateTime<FixedOffset>) -> (DateTime<FixedOffset>, bool) {
    match last.and_then(|s| DateTime::parse_from_rfc3339(s).ok()) {
        Some(t) => (t - Duration::minutes(OVERLAP_MINUTES), false),
        None => (now - Duration::days(FIRST_LOOKBACK_DAYS), true),
    }
}

async fn jira_events(
    ctx: &AppContext,
    last: Option<&str>,
    now: DateTime<FixedOffset>,
) -> Result<Vec<ActivityEvent>> {
    let me = ctx.jira_username().await?;
    let (cutoff, first) = cutoff(last, now);
    let since = cutoff
        .with_timezone(&Local)
        .format("%Y/%m/%d %H:%M")
        .to_string();
    let mut found = ctx.jira()?.activity(&me, &since, cutoff).await?;
    if first {
        found.iter_mut().for_each(|e| e.read = true);
    }
    Ok(found)
}

async fn wiki_events(
    ctx: &AppContext,
    last: Option<&str>,
    now: DateTime<FixedOffset>,
) -> Result<Vec<ActivityEvent>> {
    let confluence = ctx.confluence()?;
    let (me, _) = ctx.wiki_me().await?;
    let (cutoff, first) = cutoff(last, now);
    let config = ctx.config();
    let muted: Vec<String> = config
        .wiki_tools
        .muted_pages
        .iter()
        .cloned()
        .chain(Some(config.weekly.page_id.clone()).filter(|p| !p.is_empty()))
        .collect();
    let mut found = Vec::new();

    for n in confluence.notifications().await? {
        if n.updated <= cutoff.timestamp_millis() {
            continue;
        }
        let at = chrono::DateTime::from_timestamp_millis(n.updated)
            .map(|t| t.with_timezone(&Local).fixed_offset().to_rfc3339())
            .unwrap_or_default();
        let kind = match n.action.as_str() {
            "mention" | "comment" | "share" | "task" | "like" => n.action.clone(),
            _ => "other".into(),
        };
        found.push(ActivityEvent {
            id: format!("wiki:n:{}", n.id),
            issue_key: n.page_id.clone().unwrap_or_default(),
            issue_summary: if n.page_title.is_empty() {
                n.title.clone()
            } else {
                n.page_title.clone()
            },
            issue_type_icon: None,
            kind,
            actor: n.actor.clone(),
            at,
            text: if n.text.is_empty() {
                n.title.clone()
            } else {
                n.text.clone()
            },
            read: first,
            system: "wiki".into(),
        });
    }

    let minutes = (now - cutoff).num_minutes().max(1);
    for change in confluence.watched_changes(minutes).await? {
        if change.by_key == me || muted.contains(&change.id) {
            continue;
        }
        if parse_time_any(&change.when).is_some_and(|t| t <= cutoff) {
            continue;
        }
        found.push(ActivityEvent {
            id: format!("wiki:{}:v{}", change.id, change.version),
            issue_key: change.id.clone(),
            issue_summary: change.title.clone(),
            issue_type_icon: None,
            kind: "edit".into(),
            actor: change.by.clone(),
            at: change.when.clone(),
            text: if change.message.is_empty() {
                format!("第 {} 版", change.version)
            } else {
                format!("第 {} 版：{}", change.version, change.message)
            },
            read: first,
            system: "wiki".into(),
        });
    }
    Ok(found)
}

fn parse_time_any(s: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .or_else(|| parse_time(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::NoopEventSink;
    use seevon_core::AppPaths;
    use seevon_core::secrets::{Secret, Store};
    use std::sync::Arc;

    #[tokio::test]
    async fn persists_wiki_activity_and_read_state_when_jira_is_unconfigured() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_home(dir.path());
        let ctx = AppContext::open(
            paths.clone(),
            Store::File(paths.dev_credentials_file()),
            Arc::new(NoopEventSink),
            false,
        )
        .unwrap();

        // 仅配置 Confluence，不配置 Jira
        let mut cfg = ctx.config();
        cfg.confluence.base_url = "https://wiki.example.com".into();
        ctx.update_config(cfg).unwrap();
        ctx.set_secret(Service::Confluence, Secret::Token, "wiki-token-1")
            .unwrap();

        let scope = ctx.cache_scope(Service::Confluence);
        assert!(scope.is_active());
        assert!(!ctx.cache_scope(Service::Jira).is_active());

        let seed = ServiceActivityStore {
            last_check: Some("2026-12-01T20:00:00+08:00".into()),
            wiki_last_check: None,
            events: vec![ActivityEvent {
                id: "wiki:99:v2".into(),
                issue_key: "99".into(),
                issue_summary: "设计评审记录".into(),
                issue_type_icon: None,
                kind: "edit".into(),
                actor: "Alice".into(),
                at: "2026-12-01T19:50:00+08:00".into(),
                text: "第 2 版".into(),
                read: false,
                system: "wiki".into(),
            }],
        };
        scope.put(&ctx.cache, WIKI_STORE_KEY, &seed);

        let feed = get_activity(&ctx);
        assert_eq!(feed.events.len(), 1);
        assert_eq!(feed.unread, 1);

        let marked = mark_activity_read(&ctx, Some(vec!["wiki:99:v2".into()]))
            .await
            .unwrap();
        assert_eq!(marked.unread, 0);
        assert!(get_activity(&ctx).events[0].read);

        // 切换 Wiki 账号后，不得混入上一账号的动态记录
        ctx.set_secret(Service::Confluence, Secret::Token, "wiki-token-2")
            .unwrap();
        assert!(get_activity(&ctx).events.is_empty());
    }
}
