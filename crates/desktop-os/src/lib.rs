//! 与操作系统打交道的桌面宿主基础能力：系统剪贴板文件/图片复制、敏感内容标记检测与原生窗口材质控制。

pub mod clipboard;
pub mod window;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
