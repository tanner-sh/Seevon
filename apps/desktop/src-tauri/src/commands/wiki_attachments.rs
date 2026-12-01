use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use base64::Engine;
use seevon_confluence::ConfluenceClient;
use seevon_core::{Error, Result, http::validate_multipart_filename};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime, State};
use tokio::fs;
use uuid::Uuid;

use crate::state::AppState;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AttachmentSource {
    File { path: String },
    Clipboard { data: String, mime_type: String },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedAttachment {
    id: String,
    filename: String,
    original_name: String,
    mime_type: String,
}

fn draft_file_dir<R: Runtime>(app: &AppHandle<R>, id: &str) -> Result<PathBuf> {
    let id = Uuid::parse_str(id).map_err(|_| Error::Other("无法识别草稿附件".into()))?;
    let dir = app.path().app_data_dir().map_err(std::io::Error::other)?;
    Ok(dir.join("wiki-draft-files").join(id.simple().to_string()))
}

fn file_name(path: &Path) -> Result<String> {
    let name = path.file_name().ok_or_else(|| Error::Other("请选择文件".into()))?.to_string_lossy();
    validate_multipart_filename(&name)?;
    Ok(name.into_owned())
}

fn image_extension(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/bmp" => Some("bmp"),
        "image/tiff" => Some("tiff"),
        "image/avif" => Some("avif"),
        _ => None,
    }
}

// 草稿附件在页面内有稳定的唯一名称，保存重试时可复用已上传的文件。
fn staged_filename(name: &str, id: &str) -> String {
    let (stem, ext) = name.rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && ext.len() <= 16)
        .unwrap_or((name, ""));
    let suffix = format!("-{}", &id[..12]);
    let ext = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    let stem = stem.chars().scan(255 - suffix.len() - ext.len(), |remaining, ch| {
        *remaining = remaining.checked_sub(ch.len_utf8())?;
        Some(ch)
    }).collect::<String>();
    format!("{stem}{suffix}{ext}")
}

async fn write_staged(dir: &Path, file: &StagedAttachment, source: AttachmentSource) -> Result<()> {
    match source {
        AttachmentSource::File { path } => {
            if !fs::metadata(&path).await?.is_file() {
                return Err(Error::Other("请选择文件".into()));
            }
            fs::copy(path, dir.join("content")).await?;
        }
        AttachmentSource::Clipboard { data, .. } => {
            let bytes = tauri::async_runtime::spawn_blocking(move || base64::engine::general_purpose::STANDARD.decode(data))
                .await.map_err(|e| Error::Other(e.to_string()))?
                .map_err(|_| Error::Other("剪贴板中的图片无法读取".into()))?;
            fs::write(dir.join("content"), bytes).await?;
        }
    }
    fs::write(dir.join("metadata.json"), serde_json::to_vec(file)?).await?;
    Ok(())
}

#[tauri::command]
pub async fn wiki_stage_attachment(app: AppHandle, source: AttachmentSource) -> Result<StagedAttachment> {
    let (original_name, mime_type) = match &source {
        AttachmentSource::File { path } => {
            let path = Path::new(path);
            (file_name(path)?, mime_guess::from_path(path).first_or_octet_stream().to_string())
        }
        AttachmentSource::Clipboard { mime_type, .. } => {
            let ext = image_extension(mime_type).ok_or_else(|| Error::Other("无法识别剪贴板中的图片格式".into()))?;
            (format!("截图.{ext}"), mime_type.clone())
        }
    };
    let id = Uuid::new_v4().simple().to_string();
    let filename = staged_filename(&original_name, &id);
    let dir = draft_file_dir(&app, &id)?;
    let file = StagedAttachment { id, filename, original_name, mime_type };
    fs::create_dir_all(dir.parent().expect("草稿附件目录有上级目录")).await?;
    fs::create_dir(&dir).await?;
    if let Err(error) = write_staged(&dir, &file, source).await {
        let _ = fs::remove_dir_all(&dir).await;
        return Err(error);
    }
    Ok(file)
}

async fn staged<R: Runtime>(app: &AppHandle<R>, id: &str) -> Result<(PathBuf, StagedAttachment)> {
    let dir = draft_file_dir(app, id)?;
    let meta = fs::read(dir.join("metadata.json")).await
        .map_err(|e| if e.kind() == ErrorKind::NotFound { Error::Other("本机草稿附件已找不到，请重新插入文件".into()) } else { e.into() })?;
    Ok((dir.join("content"), serde_json::from_slice(&meta)?))
}

pub async fn preview<R: Runtime>(app: &AppHandle<R>, id: &str) -> Result<(Vec<u8>, Option<String>)> {
    let (path, file) = staged(app, id).await?;
    if image_extension(&file.mime_type).is_none() {
        return Err(Error::Other("此附件不能作为图片预览".into()));
    }
    Ok((fs::read(path).await?, Some(file.mime_type)))
}

#[tauri::command]
pub async fn wiki_discard_attachments(app: AppHandle, ids: Vec<String>) -> Result<()> {
    for id in ids {
        let path = draft_file_dir(&app, &id)?;
        if let Err(error) = fs::remove_dir_all(path).await
            && error.kind() != ErrorKind::NotFound
        {
            return Err(error.into());
        }
    }
    Ok(())
}

pub async fn upload_staged(
    app: &AppHandle, client: &ConfluenceClient, page: &str, base_version: u64, ids: &[String],
) -> Result<()> {
    client.page_at_version(page, base_version).await?;
    let mut pending = Vec::with_capacity(ids.len());
    for id in ids {
        pending.push(staged(app, id).await?);
    }
    let mut existing: HashSet<_> = client.attachment_names(page).await?.into_iter().collect();
    for (path, file) in pending {
        if existing.insert(file.filename.clone()) {
            client.attach_file(page, &file.filename, &file.mime_type, &path).await
                .map_err(|error| Error::Other(format!("上传「{}」失败：{error}", file.original_name)))?;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn wiki_upload_attachment(state: State<'_, AppState>, page: String, path: String) -> Result<()> {
    if page.is_empty() || !page.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::Other("无法识别附件所属页面".into()));
    }
    let path = Path::new(&path);
    let name = file_name(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    state.confluence_transfer()?.attach_file(&page, &name, mime.essence_str(), path).await
}
