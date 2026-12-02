//! 多设备同步（`Seevon/v1/` 协议）：仅同步个人工作空间记录（`todo`、`doc`、`asset`）。
//!
//! 严禁同步：凭据、自主任务运行状态（`tasks`/`approvals`/`artifacts`）、工作区租约与剪贴板历史。
//! 支持确定性冲突副本保护双端离线并发修改、`safe_id` 防路径穿越、原子落盘与快照一致性 `dirty` 复位。

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use seevon_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::{AssetMeta, Db, Doc, SyncReport, Todo, Workspace, load_doc, load_todo, new_id, now_ms, write_doc, write_todo};

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "row", rename_all = "camelCase")]
enum Record {
    Header { generation: String },
    Todo(Todo),
    Doc(Doc),
    Asset(AssetMeta),
}

pub const COMPACT_THRESHOLD: u64 = 8 * 1024 * 1024;

/// 校验同步资源 ID，阻断目录穿越字符。
pub fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Workspace {
    /// 与 `Seevon/v1/` 同步根目录交换变更日志：先导出本机修改，再按游标合并其他设备。
    pub fn sync(&self, dir: &Path) -> Result<SyncReport> {
        let root_str = dir.to_string_lossy().to_string();
        let devices_dir = dir.join("devices");
        let assets_dir = dir.join("assets");
        fs::create_dir_all(&devices_dir)?;
        fs::create_dir_all(&assets_dir)?;

        let conn = self.conn.lock().unwrap();
        // 切换同步目录时标记所有本地记录重新导出，并清空历史设备游标
        let prev_root: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'sync-root'", [], |r| r.get(0))
            .optional()
            .db()?;
        if prev_root.as_deref() != Some(root_str.as_str()) {
            let tx = conn.unchecked_transaction().db()?;
            tx.execute("UPDATE todos SET dirty = 1", []).db()?;
            tx.execute("UPDATE docs SET dirty = 1", []).db()?;
            tx.execute("UPDATE assets SET dirty = 1 WHERE data IS NOT NULL", []).db()?;
            tx.execute("DELETE FROM sync_cursors", []).db()?;
            tx.execute("INSERT OR REPLACE INTO meta (key, value) VALUES ('sync-root', ?1)", params![root_str]).db()?;
            tx.commit().db()?;
        }

        let mut report = SyncReport {
            exported: export(&conn, &devices_dir.join(format!("{}.jsonl", self.device)), &assets_dir)?,
            ..Default::default()
        };

        let mut peer_files: Vec<_> = fs::read_dir(&devices_dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        peer_files.sort();
        for path in peer_files {
            let Some(device) = path.file_stem().and_then(|s| s.to_str()).map(str::to_string) else { continue };
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") || device == self.device {
                continue;
            }
            report.devices += 1;
            let (imported, conflicts) = import(&conn, &device, &path, &assets_dir, &self.device)?;
            report.imported += imported;
            report.conflicts += conflicts;
        }
        report.conflicts += break_doc_cycles(&conn, &self.device)?;
        fill_assets(&conn, &assets_dir)?;
        report.finished_at = now_ms();
        Ok(report)
    }
}

fn export(conn: &Connection, file: &Path, assets_dir: &Path) -> Result<usize> {
    let todos: Vec<Todo> = {
        let mut stmt = conn.prepare(&format!("SELECT {} FROM todos WHERE dirty = 1", crate::TODO_COLUMNS)).db()?;
        stmt.query_map([], crate::todo_from_row).db()?.collect::<rusqlite::Result<_>>().db()?
    };
    let docs: Vec<Doc> = {
        let mut stmt = conn
            .prepare(&format!("SELECT {} FROM docs WHERE dirty = 1 AND kind != 'daily'", crate::DOC_COLUMNS))
            .db()?;
        stmt.query_map([], crate::doc_from_row).db()?.collect::<rusqlite::Result<_>>().db()?
    };
    let assets: Vec<(AssetMeta, Vec<u8>)> = {
        let mut stmt = conn.prepare("SELECT id, mime, created_at, data FROM assets WHERE dirty = 1 AND data IS NOT NULL").db()?;
        stmt.query_map([], |r| Ok((AssetMeta { id: r.get(0)?, mime: r.get(1)?, created_at: r.get(2)? }, r.get(3)?)))
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?
    };
    if todos.is_empty() && docs.is_empty() && assets.is_empty() {
        return Ok(0);
    }

    for (meta, data) in &assets {
        if !safe_id(&meta.id) {
            return Err(Error::Other(format!("非法的同步资源 ID：{}", meta.id)));
        }
        let path = assets_dir.join(&meta.id);
        if !path.exists() {
            let tmp = assets_dir.join(format!(".{}.{}.tmp", meta.id, new_id()));
            fs::write(&tmp, data)?;
            fs::rename(&tmp, &path)?;
        }
    }

    let mut text = String::new();
    let records = assets
        .iter()
        .map(|(m, _)| Record::Asset(m.clone()))
        .chain(todos.iter().cloned().map(Record::Todo))
        .chain(docs.iter().cloned().map(Record::Doc));
    for record in records {
        text.push_str(&serde_json::to_string(&record)?);
        text.push('\n');
    }

    // 截断上次崩溃可能留下的不完整末尾半行后再追加写入
    let mut out = OpenOptions::new().read(true).write(true).create(true).open(file)?;
    let mut existing = Vec::new();
    out.read_to_end(&mut existing)?;
    let complete = existing.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
    if complete != existing.len() {
        out.set_len(complete as u64)?;
    }
    out.seek(SeekFrom::End(0))?;
    out.write_all(text.as_bytes())?;
    out.sync_all()?;

    if complete as u64 + text.len() as u64 > COMPACT_THRESHOLD {
        compact(conn, file)?;
    }

    // 仅在记录时间戳仍等于导出快照时清除 dirty 标记
    for t in &todos {
        conn.execute("UPDATE todos SET dirty = 0 WHERE id = ?1 AND updated_at = ?2", params![t.id, t.updated_at]).db()?;
    }
    for d in &docs {
        conn.execute("UPDATE docs SET dirty = 0 WHERE id = ?1 AND updated_at = ?2", params![d.id, d.updated_at]).db()?;
    }
    for (meta, _) in &assets {
        conn.execute("UPDATE assets SET dirty = 0 WHERE id = ?1", params![meta.id]).db()?;
    }
    Ok(todos.len() + docs.len() + assets.len())
}

pub(crate) fn compact(conn: &Connection, file: &Path) -> Result<()> {
    let mut text = serde_json::to_string(&Record::Header { generation: new_id() })?;
    text.push('\n');
    {
        let mut stmt = conn.prepare("SELECT id, mime, created_at FROM assets WHERE data IS NOT NULL").db()?;
        for meta in stmt.query_map([], |r| Ok(AssetMeta { id: r.get(0)?, mime: r.get(1)?, created_at: r.get(2)? })).db()? {
            text.push_str(&serde_json::to_string(&Record::Asset(meta.db()?))?);
            text.push('\n');
        }
    }
    // 完整写入本库已知的全部待办与文档快照（含软删除墓碑及自旧同步目录迁移来的其他设备记录），
    // 确保新同步根目录压缩后仍可作为任意新设备的完整基线（导入端按 (updated_at, updated_by) LWW 幂等合并）。
    {
        let mut stmt = conn.prepare(&format!("SELECT {} FROM todos", crate::TODO_COLUMNS)).db()?;
        for todo in stmt.query_map([], crate::todo_from_row).db()? {
            text.push_str(&serde_json::to_string(&Record::Todo(todo.db()?))?);
            text.push('\n');
        }
    }
    {
        let mut stmt = conn
            .prepare(&format!("SELECT {} FROM docs WHERE kind != 'daily'", crate::DOC_COLUMNS))
            .db()?;
        for doc in stmt.query_map([], crate::doc_from_row).db()? {
            text.push_str(&serde_json::to_string(&Record::Doc(doc.db()?))?);
            text.push('\n');
        }
    }
    let tmp = file.with_extension("jsonl.tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, file)?;
    Ok(())
}

/// 检测并拆解多设备各自合法移动页面、合并后形成的 `parent_id` 环路：将成环节点挂回顶层并计入冲突数。
fn break_doc_cycles(conn: &Connection, me: &str) -> Result<usize> {
    let pairs: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT id, parent_id FROM docs WHERE parent_id IS NOT NULL AND kind != 'daily'")
            .db()?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?
    };
    let mut parent_map: std::collections::HashMap<String, String> = pairs.into_iter().collect();
    let mut ids: Vec<String> = parent_map.keys().cloned().collect();
    ids.sort();
    let mut broken = 0usize;
    for start in ids {
        let mut path = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = Some(start);
        while let Some(node) = cur {
            if !seen.insert(node.clone()) {
                // 在环上选取字典序最大的节点断掉父引用，保证多设备收敛一致
                let cycle_pos = path.iter().position(|x| x == &node).unwrap_or(0);
                let detach_id = path[cycle_pos..]
                    .iter()
                    .max()
                    .cloned()
                    .unwrap_or(node);
                parent_map.remove(&detach_id);
                if let Some(old) = load_doc(conn, &detach_id)? {
                    let fixed = Doc {
                        parent_id: None,
                        updated_at: Workspace::stamp(Some(old.updated_at)),
                        updated_by: me.to_string(),
                        base_at: old.updated_at,
                        ..old
                    };
                    write_doc(conn, &fixed, true)?;
                    broken += 1;
                }
                break;
            }
            path.push(node.clone());
            cur = parent_map.get(&node).cloned();
        }
    }
    Ok(broken)
}

fn import(conn: &Connection, device: &str, file: &Path, assets_dir: &Path, me: &str) -> Result<(usize, usize)> {
    let (mut offset, seen_generation): (u64, String) = conn
        .query_row("SELECT offset, generation FROM sync_cursors WHERE device = ?1", params![device], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get(1)?))
        })
        .optional()
        .db()?
        .unwrap_or((0, String::new()));

    let mut f = fs::File::open(file)?;
    let len = f.metadata()?.len();
    let generation = read_generation(&mut f)?;
    if generation != seen_generation || len < offset {
        offset = 0;
    }
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    let Some(last_newline) = buf.iter().rposition(|b| *b == b'\n') else { return Ok((0, 0)) };
    let chunk = &buf[..=last_newline];

    let parsed_records: Vec<Record> = chunk
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .filter_map(|line| serde_json::from_slice::<Record>(line).ok())
        .collect();
    let chunk_doc_ids: HashSet<String> = parsed_records
        .iter()
        .filter_map(|r| match r {
            Record::Doc(d) if !d.id.is_empty() && !d.updated_by.is_empty() && d.kind != "daily" => {
                Some(d.id.clone())
            }
            _ => None,
        })
        .collect();

    let tx = conn.unchecked_transaction().db()?;
    let (mut imported, mut conflicts) = (0, 0);
    for record in parsed_records {
        match record {
            Record::Header { .. } => {}
            Record::Todo(incoming) => {
                if incoming.id.is_empty() || incoming.updated_by.is_empty() {
                    continue;
                }
                let local = load_todo(&tx, &incoming.id)?;
                if local.as_ref().is_none_or(|l| newer(incoming.updated_at, &incoming.updated_by, l.updated_at, &l.updated_by)) {
                    write_todo(&tx, &incoming, false)?;
                    imported += 1;
                }
            }
            Record::Doc(incoming) => {
                if incoming.id.is_empty() || incoming.updated_by.is_empty() || incoming.kind == "daily" {
                    continue;
                }
                let local = load_doc(&tx, &incoming.id)?;
                let wins = local.as_ref().is_none_or(|l| newer(incoming.updated_at, &incoming.updated_by, l.updated_at, &l.updated_by));
                if wins {
                    if let Some(local) = &local {
                        let diverged = !local.deleted
                            && !incoming.deleted
                            && (local.content != incoming.content || local.title != incoming.title);
                        let concurrent = diverged
                            && incoming.base_at != local.updated_at
                            && local.base_at != incoming.updated_at;
                        if (concurrent || (diverged && incoming.base_at != local.updated_at && local.updated_by == me))
                            && save_conflict_copy(&tx, local, me, &chunk_doc_ids)?
                        {
                            conflicts += 1;
                        }
                    }
                    write_doc(&tx, &incoming, false)?;
                    imported += 1;
                } else if let Some(local) = &local {
                    let diverged = !local.deleted
                        && !incoming.deleted
                        && (local.content != incoming.content || local.title != incoming.title);
                    let concurrent = diverged
                        && incoming.base_at != local.updated_at
                        && local.base_at != incoming.updated_at;
                    if concurrent
                        && incoming.updated_by != me
                        && save_conflict_copy(&tx, &incoming, me, &chunk_doc_ids)?
                    {
                        conflicts += 1;
                    }
                }
            }
            Record::Asset(meta) => {
                if !safe_id(&meta.id) {
                    continue;
                }
                let data = fs::read(assets_dir.join(&meta.id)).ok();
                tx.execute(
                    "INSERT OR IGNORE INTO assets (id, mime, data, created_at, dirty) VALUES (?1, ?2, ?3, ?4, 0)",
                    params![meta.id, meta.mime, data, meta.created_at],
                )
                .db()?;
            }
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO sync_cursors (device, offset, generation) VALUES (?1, ?2, ?3)",
        params![device, (offset + chunk.len() as u64) as i64, generation],
    )
    .db()?;
    tx.commit().db()?;
    Ok((imported, conflicts))
}

/// 生成符合 `safe_id` 约束的确定性冲突副本 ID，确保快照重写或重复同步时幂等去重。
pub(crate) fn conflict_doc_id(doc_id: &str, updated_by: &str, updated_at: i64) -> String {
    let sanitize = |s: &str| -> String {
        let out: String = s
            .bytes()
            .map(|b| if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' { b as char } else { '_' })
            .collect();
        if out.is_empty() { "x".into() } else { out }
    };
    let ts = if updated_at < 0 {
        format!("n{}", updated_at.unsigned_abs())
    } else {
        updated_at.to_string()
    };
    let raw = format!("conflict-{}-{}-{ts}", sanitize(doc_id), sanitize(updated_by));
    if raw.len() <= 200 {
        raw
    } else {
        let mut hash: u64 = 0xcbf29ce484222325;
        for &b in doc_id
            .as_bytes()
            .iter()
            .chain(b":")
            .chain(updated_by.as_bytes())
            .chain(b":")
            .chain(ts.as_bytes())
        {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        format!("{}-{hash:016x}", &raw[..180])
    }
}

fn save_conflict_copy(
    tx: &Connection,
    loser: &Doc,
    me: &str,
    chunk_doc_ids: &HashSet<String>,
) -> Result<bool> {
    let conflict_id = conflict_doc_id(&loser.id, &loser.updated_by, loser.updated_at);
    debug_assert!(safe_id(&conflict_id));
    if chunk_doc_ids.contains(&conflict_id) || load_doc(tx, &conflict_id)?.is_some() {
        return Ok(false);
    }
    let now = Workspace::stamp(Some(loser.updated_at));
    let base_title = if loser.title.is_empty() { "无标题" } else { &loser.title };
    let copy = Doc {
        id: conflict_id,
        title: format!("{base_title}（冲突副本）"),
        created_at: now,
        updated_at: now,
        updated_by: me.to_string(),
        base_at: 0,
        deleted: false,
        ..loser.clone()
    };
    write_doc(tx, &copy, true)?;
    Ok(true)
}

fn read_generation(f: &mut fs::File) -> Result<String> {
    let mut head = vec![0u8; 256];
    let n = f.read(&mut head)?;
    head.truncate(n);
    let first = head.split(|b| *b == b'\n').next().unwrap_or_default();
    Ok(match serde_json::from_slice::<Record>(first) {
        Ok(Record::Header { generation }) => generation,
        _ => String::new(),
    })
}

fn fill_assets(conn: &Connection, assets_dir: &Path) -> Result<()> {
    let missing: Vec<String> = {
        let mut stmt = conn.prepare("SELECT id FROM assets WHERE data IS NULL").db()?;
        stmt.query_map([], |r| r.get(0)).db()?.collect::<rusqlite::Result<_>>().db()?
    };
    for id in missing {
        if safe_id(&id)
            && let Ok(data) = fs::read(assets_dir.join(&id))
        {
            conn.execute("UPDATE assets SET data = ?1 WHERE id = ?2", params![data, id]).db()?;
        }
    }
    Ok(())
}

fn newer(a_time: i64, a_device: &str, b_time: i64, b_device: &str) -> bool {
    (a_time, a_device) > (b_time, b_device)
}
