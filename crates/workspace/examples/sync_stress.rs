//! 两个临时库之间的首次同步及重复同步。仅接受不存在的测试目录。
use seevon_workspace::{DocInput, Workspace};
use std::{path::PathBuf, time::Instant};

fn main() {
    let mut args = std::env::args_os().skip(1);
    let dir = PathBuf::from(args.next().expect("需要新目录"));
    let count: usize = args
        .next()
        .expect("需要文档数")
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    std::fs::create_dir(&dir).unwrap();
    let sync = dir.join("sync");
    let from = Workspace::open(&dir.join("a.db")).unwrap();
    let to = Workspace::open(&dir.join("b.db")).unwrap();
    let body = "benchmark abcde ".repeat(32);
    for i in 0..count {
        from.save_doc(DocInput {
            title: format!("note {i}"),
            kind: "note".into(),
            content: body.clone(),
            ..Default::default()
        })
        .unwrap();
    }
    let t = Instant::now();
    assert_eq!(from.sync(&sync).unwrap().exported, count);
    println!("{count} docs, export {:?}", t.elapsed());
    let t = Instant::now();
    assert_eq!(to.sync(&sync).unwrap().imported, count);
    println!("import {:?}", t.elapsed());
    assert_eq!(to.sync(&sync).unwrap().imported, 0);
    assert_eq!(from.sync(&sync).unwrap().exported, 0);
    let db = rusqlite::Connection::open(dir.join("b.db")).unwrap();
    let total: i64 = db
        .query_row("SELECT count(*) FROM docs WHERE content=?1", [body], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(total, count as i64);
    println!("verified {total} bodies and empty replay");
}
