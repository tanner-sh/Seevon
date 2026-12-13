//! 简单的 JSON 文件缓存：界面先展示上次结果，再在后台刷新。

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use serde::Serialize;
use serde::de::DeserializeOwned;

static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn key_hash(key: &str) -> u64 {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        hasher.finish()
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{:016x}.json", Self::key_hash(key)))
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let text = fs::read_to_string(self.path(key)).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// 读取原始缓存 JSON 字符串及其最后修改时间（毫秒级 Unix 时间戳），供上层查询缓存新鲜度。
    pub fn get_with_modified(&self, key: &str) -> Option<(String, i64)> {
        let mut file = fs::File::open(self.path(key)).ok()?;
        let modified = file.metadata().ok()?.modified().ok()?;
        let modified_ms = modified
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .unwrap_or(0);
        let mut text = String::new();
        file.read_to_string(&mut text).ok()?;
        Some((text, modified_ms))
    }

    pub fn put<T: Serialize>(&self, key: &str, value: &T) {
        let Ok(text) = serde_json::to_string(value) else {
            return;
        };
        if fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let hash = Self::key_hash(key);
        let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = self
            .dir
            .join(format!("{hash:016x}.{}.{seq}.tmp", std::process::id()));
        if fs::write(&tmp, text).is_ok() && fs::rename(&tmp, self.path(key)).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }

    pub fn clear(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("json" | "tmp")
            ) && path.is_file()
            {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_put_and_get_with_modified() {
        let dir = std::env::temp_dir().join(format!(
            "seevon-cache-test-{}-{}",
            std::process::id(),
            NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let cache = Cache::new(dir.clone());
        assert_eq!(cache.get::<Vec<String>>("issues"), None);
        assert_eq!(cache.get_with_modified("issues"), None);

        cache.put("issues", &vec!["PROJ-1", "PROJ-2"]);
        let val: Vec<String> = cache.get("issues").unwrap();
        assert_eq!(val, vec!["PROJ-1", "PROJ-2"]);

        let (raw, modified_ms) = cache.get_with_modified("issues").unwrap();
        assert_eq!(raw, r#"["PROJ-1","PROJ-2"]"#);
        assert!(
            modified_ms > 1_700_000_000_000,
            "unexpected modified_ms: {modified_ms}"
        );

        // 覆盖写入后不残留 .tmp 临时文件
        cache.put("issues", &vec!["PROJ-3"]);
        let has_tmp = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| e.path().extension().and_then(|x| x.to_str()) == Some("tmp"));
        assert!(!has_tmp);
        assert_eq!(cache.get::<Vec<String>>("issues").unwrap(), vec!["PROJ-3"]);

        cache.clear();
        assert_eq!(cache.get::<Vec<String>>("issues"), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
