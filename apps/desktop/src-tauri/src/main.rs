// 发布版本在 Windows 上不弹出额外的控制台窗口。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    seevon_desktop_lib::run()
}
