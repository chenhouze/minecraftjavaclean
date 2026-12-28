//! Minecraft Java 版清理与优化工具入口（Tauri 桌面应用，JS 前端）。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use mc_cleaner::{commands, packed_launcher};
use tauri::{WebviewUrl, WebviewWindowBuilder};

fn main() {
    // 以「打包单文件 MC」产物身份运行时：在终端里启动游戏并显示日志，不打开清理界面。
    if packed_launcher::current_payload().is_some() {
        packed_launcher::run_app();
    }

    tauri::Builder::default()
        .manage(commands::SharedState::default())
        .invoke_handler(tauri::generate_handler![
            commands::default_dirs,
            commands::pick_folder,
            commands::pick_file,
            commands::pick_save_file,
            commands::list_versions,
            commands::resolve_paths,
            commands::protected_prefixes,
            commands::default_library_prefixes,
            commands::save_library_prefixes,
            commands::get_whitelist,
            commands::save_whitelist,
            commands::get_java_paths,
            commands::save_java_paths,
            commands::discover_javas,
            commands::scan,
            commands::logs_scan,
            commands::set_checked,
            commands::check_all,
            commands::delete_selected,
            commands::delete_stats,
            commands::export_report,
            commands::restore_candidates,
            commands::restore_download_items,
            commands::restore_clear_history,
            commands::jar_candidates,
            commands::jar_analyze,
            commands::jar_optimize,
            commands::menu_snapshot,
            commands::menu_read_text,
            commands::menu_replace_file,
            commands::menu_replace_text,
            commands::menu_replace_lang,
            commands::menu_replace_pack_desc,
            commands::menu_restore_entry,
            commands::menu_restore_backup,
            commands::entry_png_size,
            commands::file_png_size,
            commands::common_key_label,
            commands::pack_plan,
            commands::pack_build,
            commands::optimize_status,
            commands::optimize_apply,
            commands::optimize_restore,
            commands::optimize_apply_custom,
        ])
        .setup(|app| {
            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Minecraft 清理与优化")
                .inner_size(1240.0, 820.0)
                .min_inner_size(980.0, 640.0)
                .center()
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("mc-cleaner 启动失败");
}
