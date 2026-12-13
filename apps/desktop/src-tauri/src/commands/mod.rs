pub mod activity;
pub mod attention;
pub mod code_refs;
pub mod gitlab;
pub mod jira;
pub mod jira_index;
pub mod jira_tools;
pub mod search;
pub mod session;
pub mod settings;
#[cfg(feature = "intelligence")]
pub mod tasks;
pub mod webhooks;
pub mod weekly;
pub mod wiki;
pub mod wiki_attachments;
pub mod worklog;
pub mod workspace;

use std::path::{Path, PathBuf};

use seevon_core::{Error, Result};
use tokio::io::AsyncWriteExt;

#[cfg(unix)]
fn current_uid() -> u32 {
    unsafe extern "C" {
        fn getuid() -> u32;
    }
    // SAFETY: POSIX `getuid()` 无参数、无内存副作用且始终安全返回当前进程真实 UID。
    unsafe { getuid() }
}

/// 创建并校验当前用户专属的私有临时子目录（Unix 下强制 `/tmp/Seevon-<uid>` 及子目录为 `0o700` 权限且拒绝符号链接）。
pub(crate) fn private_temp_dir(segments: &[&str]) -> Result<PathBuf> {
    #[cfg(unix)]
    let root = {
        let uid = current_uid();
        let base = if Path::new("/tmp").is_dir() {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        base.join(format!("Seevon-{uid}"))
    };

    #[cfg(not(unix))]
    let root = std::env::temp_dir().join("Seevon");

    ensure_private_dir(&root)?;
    let mut current = root;
    for seg in segments.iter().filter(|s| !s.is_empty()) {
        current = current.join(seg);
        ensure_private_dir(&current)?;
    }
    Ok(current)
}

pub(crate) fn ensure_private_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let meta = std::fs::symlink_metadata(dir)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(Error::Other(format!(
                "不安全的临时目录路径（拒绝符号链接或非目录）：{}",
                dir.display()
            )));
        }
        let uid = current_uid();
        if meta.uid() != uid {
            return Err(Error::Other(format!(
                "临时目录所有者不匹配：{}",
                dir.display()
            )));
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }

    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)?;
    }

    Ok(())
}

/// 清洗外部传入的附件/资产文件名，缺失扩展名时按 MIME 补齐。
pub(crate) fn sanitize_asset_filename(
    filename: &str,
    mime: Option<&str>,
    fallback: &str,
) -> String {
    let raw = filename
        .rsplit(['/', '\\'])
        .next()
        .map(|n| n.replace(['/', '\\', '\0'], "_"))
        .map(|n| n.trim().to_string())
        .filter(|n| !matches!(n.as_str(), "" | "." | ".."))
        .unwrap_or_else(|| fallback.to_string());

    if Path::new(&raw).extension().is_none()
        && let Some(ext) = mime
            .and_then(mime_guess::get_mime_extensions_str)
            .and_then(|exts| exts.first())
    {
        format!("{raw}.{ext}")
    } else {
        raw
    }
}

/// 将字节写入目标目录，若同名文件已存在则自动追加 ` (1)`、` (2)` 避免覆盖。
pub(crate) async fn write_unique_file(
    dir: &Path,
    filename: &str,
    mime: Option<&str>,
    bytes: &[u8],
) -> Result<PathBuf> {
    tokio::fs::create_dir_all(dir).await?;
    let name = sanitize_asset_filename(filename, mime, "attachment");
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name.as_str(), ""),
    };
    for index in 0.. {
        let path = if index == 0 {
            dir.join(&name)
        } else {
            dir.join(format!("{stem} ({index}){ext}"))
        };
        let mut file = match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        };
        if let Err(error) = file.write_all(bytes).await {
            drop(file);
            let _ = tokio::fs::remove_file(&path).await;
            return Err(error.into());
        }
        return Ok(path);
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_temp_dir_enforces_owner_only_permissions() {
        let sub = format!("unit-test-{}", uuid::Uuid::new_v4());
        let dir = private_temp_dir(&["test", &sub]).unwrap();
        assert!(dir.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let root = dir.parent().unwrap().parent().unwrap();
            assert!(
                root.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("Seevon-")
            );
            assert_eq!(
                std::fs::metadata(root).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[tokio::test]
    async fn write_unique_file_appends_numbered_suffix_without_overwriting() {
        let dir = private_temp_dir(&["downloads-test", &uuid::Uuid::new_v4().to_string()]).unwrap();
        let p0 = write_unique_file(&dir, "report.pdf", Some("application/pdf"), b"v0")
            .await
            .unwrap();
        let p1 = write_unique_file(&dir, "report.pdf", Some("application/pdf"), b"v1")
            .await
            .unwrap();
        let p2 = write_unique_file(&dir, "../diagram", Some("image/png"), b"png")
            .await
            .unwrap();

        assert_eq!(p0.file_name().unwrap().to_string_lossy(), "report.pdf");
        assert_eq!(p1.file_name().unwrap().to_string_lossy(), "report (1).pdf");
        assert_eq!(p2.file_name().unwrap().to_string_lossy(), "diagram.png");
        assert_eq!(std::fs::read(&p0).unwrap(), b"v0");
        assert_eq!(std::fs::read(&p1).unwrap(), b"v1");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
