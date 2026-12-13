//! 系统剪贴板：复制文件、复制编码后的图片字节，以及识别密码管理器标记的敏感剪贴板内容。

use std::path::Path;
#[cfg(not(target_os = "macos"))]
use std::sync::Mutex;

/// 进程级长生命周期剪贴板句柄：避免 Linux X11/Wayland 下临时 `arboard::Clipboard` 在函数返回时
/// 立即被 drop 导致剪贴板所有权释放、目标应用无法粘贴的问题。
#[cfg(not(target_os = "macos"))]
static CLIPBOARD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

#[cfg(not(target_os = "macos"))]
fn with_clipboard<T>(
    f: impl FnOnce(&mut arboard::Clipboard) -> Result<T, String>,
) -> Result<T, String> {
    let mut guard = CLIPBOARD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.is_none() {
        *guard = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
    }
    f(guard.as_mut().expect("clipboard initialized"))
}

#[cfg(not(target_os = "macos"))]
fn write_decoded_image(cb: &mut arboard::Clipboard, bytes: &[u8]) -> Result<(), String> {
    let rgba = image::load_from_memory(bytes)
        .map_err(|e| format!("无法识别图片内容：{e}"))?
        .into_rgba8();
    let (width, height) = rgba.dimensions();
    cb.set_image(arboard::ImageData {
        width: width as usize,
        height: height as usize,
        bytes: std::borrow::Cow::Owned(rgba.into_raw()),
    })
    .map_err(|e| e.to_string())
}

/// 将文件（若为图片则附带图片表示或回退写入图片像素）写入系统剪贴板。
pub fn copy_file(path: &Path, image_bytes: Option<&[u8]>) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return crate::macos::copy_file_with_image(path, image_bytes);

    #[cfg(not(target_os = "macos"))]
    with_clipboard(|cb| match cb.set().file_list(&[path.to_path_buf()]) {
        Ok(()) => Ok(()),
        Err(_) if image_bytes.is_some() => write_decoded_image(cb, image_bytes.unwrap()),
        Err(e) => Err(e.to_string()),
    })
}

/// 将编码后的图片字节（PNG/JPEG/TIFF/BMP/ICO 等）解码并写入系统剪贴板。
pub fn copy_image_bytes(bytes: &[u8]) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return crate::macos::copy_image_bytes(bytes);

    #[cfg(not(target_os = "macos"))]
    with_clipboard(|cb| write_decoded_image(cb, bytes))
}

/// 当前内容是否被写入方标记为敏感或临时内容（密码管理器复制的密码等）。
///
/// macOS 遵循 nspasteboard.org 的约定；Windows 遵循剪贴板历史的排除格式。
pub fn is_concealed() -> bool {
    #[cfg(target_os = "macos")]
    return crate::macos::is_concealed();
    #[cfg(windows)]
    return crate::windows::is_concealed();
    #[cfg(not(any(target_os = "macos", windows)))]
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_image_bytes() {
        assert!(copy_image_bytes(b"not-an-image").is_err());
    }

    #[test]
    fn concealed_returns_boolean_safely() {
        let _ = is_concealed();
    }
}
