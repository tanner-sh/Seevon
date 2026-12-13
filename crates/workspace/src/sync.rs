//! 多设备同步（`Seevon/v1/` 协议）：仅同步个人工作空间记录（`todo`、`doc`、`asset`）。
//!
//! 严禁同步：凭据、自主任务运行状态（`tasks`/`approvals`/`artifacts`）、工作区租约与剪贴板历史。
//! 支持确定性冲突副本保护双端离线并发修改、`safe_id` 防路径穿越、原子落盘与快照一致性 `dirty` 复位。

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use seevon_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::{
    AssetMeta, Db, Doc, SyncReport, Todo, Workspace, load_doc, load_todo, new_id, now_ms,
    write_doc, write_todo,
};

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
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Workspace {
    // 同一数据库的桌面、CLI 和守护进程不能交错追加日志或边恢复边导出。
    pub(crate) fn sync_guard(&self) -> Result<Option<fs::File>> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(crate::sidecar_path(path, ".sync-lock"))?;
        lock.lock()?;
        Ok(Some(lock))
    }

    /// 与 `Seevon/v1/` 同步根目录交换变更日志：先导出本机修改，再按游标合并其他设备。
    pub fn sync(&self, dir: &Path) -> Result<SyncReport> {
        let _guard = self.sync_guard()?;
        let root_str = dir.to_string_lossy().to_string();
        let devices_dir = dir.join("devices");
        let assets_dir = dir.join("assets");
        fs::create_dir_all(&devices_dir)?;
        fs::create_dir_all(&assets_dir)?;

        let conn = self.conn.lock().unwrap();
        // 切换同步目录时标记所有本地记录重新导出，并清空历史设备游标
        let prev_root: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'sync-root'", [], |r| {
                r.get(0)
            })
            .optional()
            .db()?;
        if prev_root.as_deref() != Some(root_str.as_str()) {
            let tx = conn.unchecked_transaction().db()?;
            tx.execute("UPDATE todos SET dirty = 1", []).db()?;
            tx.execute("UPDATE docs SET dirty = 1", []).db()?;
            tx.execute("UPDATE assets SET dirty = 1 WHERE data IS NOT NULL", [])
                .db()?;
            tx.execute("DELETE FROM sync_cursors", []).db()?;
            tx.execute("DELETE FROM meta WHERE key='sync_snapshot_size'", [])
                .db()?;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('sync-root', ?1)",
                params![root_str],
            )
            .db()?;
            tx.commit().db()?;
        }

        drop(conn);
        let log = devices_dir.join(format!("{}.jsonl", self.device));
        // 独立 WAL 连接避免大日志解析、磁盘刷新和批次间等待占用前台连接。
        if let Some(path) = &self.path {
            let disk =
                Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
                    .db()?;
            disk.execute_batch(
                "PRAGMA busy_timeout=5000; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;",
            )
            .db()?;
            self.exchange(&disk, &log, &devices_dir, &assets_dir)
        } else {
            self.exchange(&self.conn.lock().unwrap(), &log, &devices_dir, &assets_dir)
        }
    }

    fn exchange(
        &self,
        conn: &Connection,
        log: &Path,
        devices_dir: &Path,
        assets_dir: &Path,
    ) -> Result<SyncReport> {
        let exported = export(conn, log, assets_dir)?;
        let mut report = SyncReport {
            exported,
            ..Default::default()
        };

        let mut peer_files: Vec<_> = fs::read_dir(devices_dir)?
            .map(|e| e.map(|v| v.path()))
            .collect::<std::io::Result<_>>()?;
        peer_files.sort();
        let mut errors = Vec::new();
        for path in peer_files {
            let Some(device) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") || device == self.device {
                continue;
            }
            report.devices += 1;
            let (imported, conflicts) = match import(conn, &device, &path, assets_dir, &self.device)
            {
                Ok(result) => result,
                Err(e) => {
                    errors.push(format!("{device}: {e}"));
                    continue;
                }
            };
            report.imported += imported;
            report.conflicts += conflicts;
        }
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
                .db()?;
        report.conflicts += break_doc_cycles(&tx, &self.device)?;
        tx.commit().db()?;
        fill_assets(conn, assets_dir)?;
        if !errors.is_empty() {
            return Err(Error::Other(format!("同步未完成：{}", errors.join("；"))));
        }
        report.finished_at = now_ms();
        Ok(report)
    }
}

fn export(db: &Connection, file: &Path, assets_dir: &Path) -> Result<usize> {
    let snapshot = db.unchecked_transaction().db()?;
    let conn = &*snapshot;
    let has_changes: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM todos WHERE dirty=1)
        OR EXISTS(SELECT 1 FROM docs WHERE dirty=1 AND kind!='daily')
        OR EXISTS(SELECT 1 FROM assets WHERE dirty=1 AND data IS NOT NULL)",
            [],
            |r| r.get(0),
        )
        .db()?;
    if !has_changes {
        return Ok(0);
    }
    let assets: Vec<AssetMeta> = {
        let mut stmt = conn
            .prepare("SELECT id, mime, created_at FROM assets WHERE dirty = 1 AND data IS NOT NULL")
            .db()?;
        stmt.query_map([], |r| {
            Ok(AssetMeta {
                id: r.get(0)?,
                mime: r.get(1)?,
                created_at: r.get(2)?,
            })
        })
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()?
    };

    for meta in &assets {
        if !safe_id(&meta.id) {
            return Err(Error::Other(format!("非法的同步资源 ID：{}", meta.id)));
        }
        let path = assets_dir.join(&meta.id);
        if !path.exists() {
            let tmp = assets_dir.join(format!(".{}.{}.tmp", meta.id, new_id()));
            let data: Vec<u8> = conn
                .query_row("SELECT data FROM assets WHERE id=?1", [&meta.id], |r| {
                    r.get(0)
                })
                .db()?;
            fs::write(&tmp, data)?;
            fs::rename(&tmp, &path)?;
        }
    }

    let mut out = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(file)?;
    let mut end = out.metadata()?.len();
    let mut buf = [0u8; 8192];
    while end > 0 {
        let start = end.saturating_sub(buf.len() as u64);
        out.seek(SeekFrom::Start(start))?;
        let bytes = &mut buf[..(end - start) as usize];
        out.read_exact(bytes)?;
        if let Some(pos) = bytes.iter().rposition(|&b| b == b'\n') {
            end = start + pos as u64 + 1;
            break;
        }
        end = start;
    }
    out.set_len(end)?;
    out.seek(SeekFrom::Start(end))?;
    let mut writer = std::io::BufWriter::new(out);
    // 正文逐行序列化。快照结束后只需主键和版本号即可安全确认。
    for asset in &assets {
        write_record(&mut writer, &Record::Asset(asset.clone()))?;
    }
    let mut versions = Vec::new();
    {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {} FROM todos WHERE dirty=1",
                crate::TODO_COLUMNS
            ))
            .db()?;
        for row in stmt.query_map([], crate::todo_from_row).db()? {
            let todo = row.db()?;
            versions.push(("todos", todo.id.clone(), todo.updated_at));
            write_record(&mut writer, &Record::Todo(todo))?;
        }
    }
    {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {} FROM docs WHERE dirty=1 AND kind!='daily'",
                crate::DOC_COLUMNS
            ))
            .db()?;
        for row in stmt.query_map([], crate::doc_from_row).db()? {
            let doc = row.db()?;
            versions.push(("docs", doc.id.clone(), doc.updated_at));
            write_record(&mut writer, &Record::Doc(doc))?;
        }
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    let size = writer.get_ref().metadata()?.len();
    drop(writer);
    let baseline = conn
        .query_row(
            "SELECT CAST(value AS INTEGER) FROM meta WHERE key='sync_snapshot_size'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .db()?
        .unwrap_or(0) as u64;
    snapshot.commit().db()?;
    let conn = db;
    if size.saturating_sub(baseline) > COMPACT_THRESHOLD || size < baseline {
        compact(conn, file)?;
    }
    for batch in versions.chunks(512) {
        let tx = conn.unchecked_transaction().db()?;
        for (table, id, stamp) in batch {
            let sql = if *table == "docs" {
                "UPDATE docs SET dirty=0 WHERE id=?1 AND updated_at=?2"
            } else {
                "UPDATE todos SET dirty=0 WHERE id=?1 AND updated_at=?2"
            };
            tx.prepare_cached(sql)
                .db()?
                .execute(params![id, stamp])
                .db()?;
        }
        tx.commit().db()?;
    }
    for batch in assets.chunks(512) {
        let tx = conn.unchecked_transaction().db()?;
        for meta in batch {
            tx.prepare_cached("UPDATE assets SET dirty=0 WHERE id=?1")
                .db()?
                .execute([&meta.id])
                .db()?;
        }
        tx.commit().db()?;
    }
    Ok(versions.len() + assets.len())
}

fn write_record(writer: &mut impl Write, record: &Record) -> Result<()> {
    serde_json::to_writer(&mut *writer, record)?;
    writer.write_all(b"\n")?;
    Ok(())
}

pub(crate) fn compact(db: &Connection, file: &Path) -> Result<()> {
    let snapshot = db.unchecked_transaction().db()?;
    let conn = &*snapshot;
    let tmp = file.with_extension(format!("{}.tmp", new_id()));
    let mut writer = std::io::BufWriter::new(fs::File::create(&tmp)?);
    write_record(
        &mut writer,
        &Record::Header {
            generation: new_id(),
        },
    )?;
    {
        let mut stmt = conn
            .prepare("SELECT id, mime, created_at FROM assets WHERE data IS NOT NULL")
            .db()?;
        for meta in stmt
            .query_map([], |r| {
                Ok(AssetMeta {
                    id: r.get(0)?,
                    mime: r.get(1)?,
                    created_at: r.get(2)?,
                })
            })
            .db()?
        {
            write_record(&mut writer, &Record::Asset(meta.db()?))?;
        }
    }
    // 完整写入本库已知的全部待办与文档快照（含软删除墓碑及自旧同步目录迁移来的其他设备记录），
    // 确保新同步根目录压缩后仍可作为任意新设备的完整基线（导入端按 (updated_at, updated_by) LWW 幂等合并）。
    {
        let mut stmt = conn
            .prepare(&format!("SELECT {} FROM todos", crate::TODO_COLUMNS))
            .db()?;
        for todo in stmt.query_map([], crate::todo_from_row).db()? {
            write_record(&mut writer, &Record::Todo(todo.db()?))?;
        }
    }
    {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {} FROM docs WHERE kind != 'daily'",
                crate::DOC_COLUMNS
            ))
            .db()?;
        for doc in stmt.query_map([], crate::doc_from_row).db()? {
            write_record(&mut writer, &Record::Doc(doc.db()?))?;
        }
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    let size = writer.get_ref().metadata()?.len();
    drop(writer);
    snapshot.commit().db()?;
    let conn = db;
    fs::rename(&tmp, file)?;
    conn.execute(
        "INSERT OR REPLACE INTO meta(key,value) VALUES ('sync_snapshot_size',?1)",
        [size.to_string()],
    )
    .db()?;
    Ok(())
}

/// 检测并拆解多设备各自合法移动页面、合并后形成的 `parent_id` 环路：将成环节点挂回顶层并计入冲突数。
fn break_doc_cycles(conn: &Connection, me: &str) -> Result<usize> {
    let pairs: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT id, parent_id FROM docs WHERE parent_id IS NOT NULL AND kind != 'daily'",
            )
            .db()?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?
    };
    let mut parent_map: std::collections::HashMap<String, String> = pairs.into_iter().collect();
    let mut ids: Vec<String> = parent_map.keys().cloned().collect();
    ids.sort();
    let mut finished = HashSet::new();
    let mut broken = 0usize;
    for start in ids {
        let mut path = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = Some(start);
        while let Some(node) = cur {
            if finished.contains(&node) {
                break;
            }
            if !seen.insert(node.clone()) {
                // 在环上选取字典序最大的节点断掉父引用，保证多设备收敛一致
                let cycle_pos = path.iter().position(|x| x == &node).unwrap_or(0);
                let detach_id = path[cycle_pos..].iter().max().cloned().unwrap_or(node);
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
        finished.extend(path);
    }
    Ok(broken)
}

fn import(
    conn: &Connection,
    device: &str,
    file: &Path,
    assets_dir: &Path,
    me: &str,
) -> Result<(usize, usize)> {
    let (mut offset, seen_generation): (u64, String) = conn
        .query_row(
            "SELECT offset, generation FROM sync_cursors WHERE device = ?1",
            params![device],
            |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?)),
        )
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
    if len == offset {
        return Ok((0, 0));
    }
    // 首次扫描仅保留冲突副本 ID，避免后续批次已有的冲突副本被提前创建。
    // 小增量直接复用第一批；大日志重新顺序读取有效前缀，内存不随正文总量增长。
    let mut reader = BufReader::new((&mut f).take(len - offset));
    let mut copies = HashSet::new();
    let mut end = offset;
    let mut first = None;
    let invalid = loop {
        let batch = read_batch(&mut reader, end)?;
        for record in &batch.records {
            if let Record::Doc(doc) = record
                && doc.kind != "daily"
                && doc.id.starts_with("conflict-")
            {
                copies.insert(doc.id.clone());
            }
        }
        let done = batch.end == end || batch.end == len || batch.invalid.is_some();
        let invalid = batch.invalid;
        if end == offset && done {
            first = Some(batch.records);
        }
        end = batch.end;
        if done {
            break invalid;
        }
    };
    let mut imported = 0;
    let mut conflicts = 0;
    if first.is_none() {
        f.seek(SeekFrom::Start(offset))?;
    }
    let mut reader = BufReader::new(f.take(end - offset));
    while offset < end {
        let (records, next) = if let Some(rows) = first.take() {
            (rows, end)
        } else {
            let batch = read_batch(&mut reader, offset)?;
            if let Some(e) = batch.invalid {
                return Err(e);
            }
            if batch.end <= offset {
                return Err(Error::Other("同步日志在读取时发生变化".into()));
            }
            (batch.records, batch.end)
        };
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
                .db()?;
        let (added, collisions) = apply_batch(&tx, records, assets_dir, me, &copies)?;
        imported += added;
        conflicts += collisions;
        tx.execute(
            "INSERT OR REPLACE INTO sync_cursors (device, offset, generation) VALUES (?1, ?2, ?3)",
            params![device, next as i64, generation],
        )
        .db()?;
        tx.commit().db()?;
        offset = next;
    }
    if let Some(e) = invalid {
        return Err(e);
    }
    Ok((imported, conflicts))
}

struct ImportBatch {
    records: Vec<Record>,
    end: u64,
    invalid: Option<Error>,
}

fn read_batch(reader: &mut impl BufRead, start: u64) -> Result<ImportBatch> {
    let mut batch = ImportBatch {
        records: Vec::new(),
        end: start,
        invalid: None,
    };
    let mut line = Vec::new();
    while batch.records.len() < 256 && batch.end - start < 1024 * 1024 {
        line.clear();
        reader.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            break;
        }
        if line.len() > 1 {
            let record = match serde_json::from_slice::<Record>(&line) {
                Ok(record) => record,
                Err(e) => {
                    batch.invalid = Some(Error::Other(format!(
                        "偏移 {} 的同步记录无效：{e}",
                        batch.end
                    )));
                    break;
                }
            };
            let valid = match &record {
                Record::Doc(d) => !d.id.is_empty() && !d.updated_by.is_empty(),
                Record::Todo(t) => !t.id.is_empty() && !t.updated_by.is_empty(),
                Record::Asset(a) => safe_id(&a.id),
                Record::Header { generation } => !generation.is_empty(),
            };
            if !valid {
                batch.invalid = Some(Error::Other(format!(
                    "偏移 {} 的同步记录缺少有效标识",
                    batch.end
                )));
                break;
            }
            batch.records.push(record);
        }
        batch.end += line.len() as u64;
    }
    Ok(batch)
}

fn apply_batch(
    tx: &Connection,
    parsed_records: Vec<Record>,
    assets_dir: &Path,
    me: &str,
    chunk_doc_ids: &HashSet<String>,
) -> Result<(usize, usize)> {
    let (mut imported, mut conflicts) = (0, 0);
    for record in parsed_records {
        match record {
            Record::Header { .. } => {}
            Record::Todo(incoming) => {
                if incoming.id.is_empty() || incoming.updated_by.is_empty() {
                    continue;
                }
                let local = load_todo(tx, &incoming.id)?;
                if local.as_ref().is_none_or(|l| {
                    newer(
                        incoming.updated_at,
                        &incoming.updated_by,
                        l.updated_at,
                        &l.updated_by,
                    )
                }) {
                    write_todo(tx, &incoming, false)?;
                    imported += 1;
                }
            }
            Record::Doc(incoming) => {
                if incoming.id.is_empty()
                    || incoming.updated_by.is_empty()
                    || incoming.kind == "daily"
                {
                    continue;
                }
                let local = load_doc(tx, &incoming.id)?;
                let wins = local.as_ref().is_none_or(|l| {
                    newer(
                        incoming.updated_at,
                        &incoming.updated_by,
                        l.updated_at,
                        &l.updated_by,
                    )
                });
                if wins {
                    if let Some(local) = &local {
                        let diverged = !local.deleted
                            && !incoming.deleted
                            && (local.content != incoming.content || local.title != incoming.title);
                        let concurrent = diverged
                            && incoming.base_at != local.updated_at
                            && local.base_at != incoming.updated_at;
                        if (concurrent
                            || (diverged
                                && incoming.base_at != local.updated_at
                                && local.updated_by == me))
                            && save_conflict_copy(tx, local, me, chunk_doc_ids)?
                        {
                            conflicts += 1;
                        }
                    }
                    write_doc(tx, &incoming, false)?;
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
                        && save_conflict_copy(tx, &incoming, me, chunk_doc_ids)?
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
    Ok((imported, conflicts))
}

/// 生成符合 `safe_id` 约束的确定性冲突副本 ID，确保快照重写或重复同步时幂等去重。
pub(crate) fn conflict_doc_id(doc_id: &str, updated_by: &str, updated_at: i64) -> String {
    let sanitize = |s: &str| -> String {
        let out: String = s
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
                    b as char
                } else {
                    '_'
                }
            })
            .collect();
        if out.is_empty() { "x".into() } else { out }
    };
    let ts = if updated_at < 0 {
        format!("n{}", updated_at.unsigned_abs())
    } else {
        updated_at.to_string()
    };
    let raw = format!(
        "conflict-{}-{}-{ts}",
        sanitize(doc_id),
        sanitize(updated_by)
    );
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
    let base_title = if loser.title.is_empty() {
        "无标题"
    } else {
        &loser.title
    };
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
        let mut stmt = conn
            .prepare("SELECT id FROM assets WHERE data IS NULL")
            .db()?;
        stmt.query_map([], |r| r.get(0))
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?
    };
    for id in missing {
        if safe_id(&id)
            && let Ok(data) = fs::read(assets_dir.join(&id))
        {
            conn.execute(
                "UPDATE assets SET data = ?1 WHERE id = ?2",
                params![data, id],
            )
            .db()?;
        }
    }
    Ok(())
}

fn newer(a_time: i64, a_device: &str, b_time: i64, b_device: &str) -> bool {
    (a_time, a_device) > (b_time, b_device)
}
