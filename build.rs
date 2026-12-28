//! 构建脚本：EXE 图标使用系统占位图标 `icons/placeholder.ico`
//! （Windows 默认应用程序图标，由 `make-placeholder-icon.ps1` 生成）。

use std::path::Path;

fn main() {
    let icon = Path::new("icons/placeholder.ico");
    if !icon.is_file() {
        println!(
            "cargo:warning=缺少 icons/placeholder.ico，请先运行 pwsh -NoProfile -File make-placeholder-icon.ps1"
        );
    }
    println!("cargo:rerun-if-changed=icons/placeholder.ico");

    tauri_build::build()
}
