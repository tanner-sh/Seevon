use std::path::PathBuf;

fn main() {
    // Tauri externalBin 在 cargo check / cargo test 编译期也会校验 binaries/seevon-<target> 是否存在；
    // 开发与单测未经过 tauri build 时自动补齐空占位文件，正式 tauri build 则由 stage-cli-sidecar.mjs 编译写入真实 CLI。
    if let (Ok(manifest), Ok(target)) =
        (std::env::var("CARGO_MANIFEST_DIR"), std::env::var("TARGET"))
    {
        let ext = if target.contains("windows") {
            ".exe"
        } else {
            ""
        };
        let sidecar = PathBuf::from(manifest)
            .join("binaries")
            .join(format!("seevon-{target}{ext}"));
        if !sidecar.is_file() {
            if let Some(parent) = sidecar.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&sidecar, b"");
        }
    }
    tauri_build::build()
}
