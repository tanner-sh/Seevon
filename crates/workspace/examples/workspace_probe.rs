// 仅供本地审查，在新建目录中使用合成数据。运行方式见docs/reviews 复测说明。
use seevon_workspace::*;
use std::{fs, path::Path, time::Instant};
fn time(mut f: impl FnMut()) -> u128 {
    let mut v = Vec::new();
    for _ in 0..100 {
        let t = Instant::now();
        f();
        v.push(t.elapsed().as_micros());
    }
    v.sort();
    println!("p50={}us p95={}us", v[v.len() / 2], v[v.len() * 95 / 100]);
    v[v.len() / 2]
}
fn main() {
    let root = std::env::args().nth(1).unwrap();
    let p = Path::new(&root);
    fs::create_dir(p).expect("必须提供不存在的临时目录");
    let ws = Workspace::open(&p.join("bench.db")).unwrap();
    let mut count = 0;
    for n in [100, 1000, 3000, 10_000] {
        for i in count..n {
            ws.save_doc(DocInput {
                title: format!("note {i}"),
                kind: "note".into(),
                content: "benchmark abcde ".repeat(32),
                ..Default::default()
            })
            .unwrap();
        }
        count = n;
        let id = ws.docs("note").unwrap()[0].id.clone();
        let write = time(|| {
            ws.save_doc(DocInput {
                id: Some(id.clone()),
                title: "edit".into(),
                kind: "note".into(),
                content: "benchmark abcde ".repeat(32),
                ..Default::default()
            })
            .unwrap();
        });
        let list = time(|| {
            assert_eq!(ws.docs("note").unwrap().len(), n);
        });
        let search = time(|| {
            assert_eq!(ws.search("benchmark", 50).unwrap().len(), 50);
        });
        println!("{n}: save/list/search_us {write} {list} {search}");
    }
    let file = || {
        p.join("bulk/devices")
            .join(format!("{}.jsonl", ws.device_id()))
    };
    let bulk = p.join("bulk");
    ws.sync(&bulk).unwrap();
    let id = ws.docs("note").unwrap()[0].id.clone();
    let mut times = vec![];
    let mut size = 0;
    for i in 0..103 {
        ws.save_doc(DocInput {
            id: Some(id.clone()),
            title: format!("edit{i}"),
            kind: "note".into(),
            content: "benchmark abcde ".repeat(32),
            ..Default::default()
        })
        .unwrap();
        let t = Instant::now();
        ws.sync(&bulk).unwrap();
        let elapsed = t.elapsed().as_micros();
        if i >= 3 {
            times.push(elapsed);
            let next = fs::metadata(file()).unwrap().len();
            assert!(
                next > size && (size == 0 || next - size < 2048),
                "小改动不应重写完整快照"
            );
            size = next;
        }
        if i == 3 || i == 102 {
            println!("sync bytes {}", fs::metadata(file()).unwrap().len());
        }
        if i == 2 {
            let db = rusqlite::Connection::open(p.join("bench.db")).unwrap();
            // 仅扩大临时库的同步快照，绕过 FTS 更新。此后不再对 bench.db 测量搜索。
            db.execute(
                "UPDATE docs SET content=content || ?1, dirty=1",
                ["a".repeat(125)],
            )
            .unwrap();
            ws.sync(&bulk).unwrap();
        }
    }
    times.sort();
    println!("10k sync p50={}us p95={}us", times[50], times[95]);
    let a = Workspace::open(&p.join("a.db")).unwrap();
    let b = Workspace::open(&p.join("b.db")).unwrap();
    let sync = p.join("sync");
    a.save_todo(TodoInput {
        title: "test".into(),
        notes: "İ中文测试".into(),
        ..Default::default()
    })
    .unwrap();
    a.sync(&sync).unwrap();
    let path = sync
        .join("devices")
        .join(format!("{}.jsonl", a.device_id()));
    let bytes = fs::read(&path).unwrap();
    let mut corrupt = bytes.clone();
    corrupt[0] = b'!';
    fs::write(&path, corrupt).unwrap();
    assert!(b.sync(&sync).is_err());
    fs::write(&path, bytes).unwrap();
    assert_eq!(b.sync(&sync).unwrap().imported, 1);
    assert_eq!(b.todos().unwrap().len(), 1);
    assert_eq!(a.search("中文测试", 10).unwrap().len(), 1);
    println!("sync and Unicode checks passed");
}
