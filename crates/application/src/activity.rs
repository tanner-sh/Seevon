//! 动态中心：定期或按需查询 Jira 和 Wiki 上与当前用户有关的变化，保存在本机缓存中并维护已读状态。

use chrono::{DateTime, Duration, FixedOffset, Local};
use seevon_core::{Error, Result, Service};
use seevon_jira::{ActivityEvent, parse_time};
use serde::{Deserialize, Serialize};

use crate::context::AppContext;

const STORE_KEY: &str = "jira:activity";
const KEEP: usize = 300;
const FIRST_LOOKBACK_DAYS: i64 = 3;
const OVERLAP_MINUTES: i64 = 5;

#[derive(Debug, Default, Serialize, Deserialize)]
struct ActivityStore {
    last_check: Option<String>,
    #[serde(default)]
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

impl ActivityStore {
    fn load(ctx: &AppContext) -> Self {
        ctx.cache_get(Service::Jira, STORE_KEY).unwrap_or_default()
    }

    fn save(&self, ctx: &AppContext) {
        ctx.cache_put(Service::Jira, STORE_KEY, self);
    }

    fn feed(&self) -> ActivityFeed {
        ActivityFeed {
            events: self.events.clone(),
            unread: self.events.iter().filter(|e| !e.read).count(),
            last_check: self.last_check.clone(),
        }
    }
}

fn time_of(e: &ActivityEvent) -> Option<DateTime<FixedOffset>> {
    parse_time(&e.at).or_else(|| DateTime::parse_from_rfc3339(&e.at).ok())
}

pub fn stored_events(ctx: &AppContext) -> Vec<ActivityEvent> {
    ActivityStore::load(ctx).events
}

pub fn event_ms(e: &ActivityEvent) -> i64 {
    time_of(e).map_or(0, |t| t.timestamp_millis())
}

pub fn get_activity(ctx: &AppContext) -> ActivityFeed {
    ActivityStore::load(ctx).feed()
}

pub async fn poll_activity(ctx: &AppContext) -> Result<ActivityPoll> {
    let _guard = ctx.activity_lock.lock().await;
    let mut store = ActivityStore::load(ctx);
    let now = Local::now().fixed_offset();
    let mut fresh: Vec<ActivityEvent> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut succeeded = 0;

    if ctx.jira().is_ok() {
        match jira_events(ctx, store.last_check.as_deref(), now).await {
            Ok(found) => {
                fresh.extend(found);
                store.last_check = Some(now.to_rfc3339());
                succeeded += 1;
            }
            Err(e) => errors.push(format!("Jira：{e}")),
        }
    }
    if ctx.confluence().is_ok() && ctx.config().wiki_tools.activity {
        match wiki_events(ctx, store.wiki_last_check.as_deref(), now).await {
            Ok(found) => {
                fresh.extend(found);
                store.wiki_last_check = Some(now.to_rfc3339());
                succeeded += 1;
            }
            Err(e) => errors.push(format!("Wiki：{e}")),
        }
    }
    if succeeded == 0 && !errors.is_empty() {
        return Err(Error::Other(errors.join("；")));
    }

    let fresh: Vec<ActivityEvent> = fresh
        .into_iter()
        .filter(|e| !store.events.iter().any(|x| x.id == e.id))
        .collect();
    store.events.extend(fresh.iter().cloned());
    store.events.sort_by_key(|e| std::cmp::Reverse(time_of(e)));
    store.events.truncate(KEEP);
    store.save(ctx);
    Ok(ActivityPoll {
        feed: store.feed(),
        fresh: fresh.into_iter().filter(|e| !e.read).collect(),
    })
}

pub async fn mark_activity_read(ctx: &AppContext, ids: Option<Vec<String>>) -> Result<ActivityFeed> {
    let _guard = ctx.activity_lock.lock().await;
    let mut store = ActivityStore::load(ctx);
    for e in &mut store.events {
        if ids.as_ref().is_none_or(|ids| ids.contains(&e.id)) {
            e.read = true;
        }
    }
    store.save(ctx);
    Ok(store.feed())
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
    let since = cutoff.with_timezone(&Local).format("%Y/%m/%d %H:%M").to_string();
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
            issue_summary: if n.page_title.is_empty() { n.title.clone() } else { n.page_title.clone() },
            issue_type_icon: None,
            kind,
            actor: n.actor.clone(),
            at,
            text: if n.text.is_empty() { n.title.clone() } else { n.text.clone() },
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
    DateTime::parse_from_rfc3339(s).ok().or_else(|| parse_time(s))
}
