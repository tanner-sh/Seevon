//! Windows 原生剪贴板敏感排除格式检测。

use windows_sys::Win32::System::DataExchange::{
    IsClipboardFormatAvailable, RegisterClipboardFormatW,
};

/// 写入方用来标记“不要记录”的格式（Windows 剪贴板历史和主流密码管理器的约定）。
const CONCEALED_FORMATS: &[&str] = &[
    "ExcludeClipboardContentFromMonitorProcessing",
    "Clipboard Viewer Ignore",
];

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_concealed() -> bool {
    CONCEALED_FORMATS.iter().any(|name| {
        let name = wide(name);
        // SAFETY: name 是以 0 结尾的 UTF-16 字符串
        unsafe {
            let format = RegisterClipboardFormatW(name.as_ptr());
            format != 0 && IsClipboardFormatAvailable(format) != 0
        }
    })
}
