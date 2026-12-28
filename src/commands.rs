//! Tauri 命令层：把既有 Rust 核心模块暴露给 JS 前端。
//!
//! 前端只发 JSON、收 JSON；扫描结果保存在后端状态里，
//! 勾选 / 删除 / 导出都按索引操作，避免大列表在 IPC 里来回搬运。

use crate::models::{CategoryType, CleanOptions, ScanResult};
use crate::{
    assets_scanner, deleter, game_optimizer, jar_editor, jar_optimizer, java_scanner,
    libraries_scanner, packer, path_resolver, restore_download, scanner,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::Emitter;

#[derive(Default)]
pub struct AppInner {
    /// 主扫描结果
    pub scan: Option<ScanResult>,
    /// 主扫描使用的保留语言集合（删除时用于同步清理索引 JSON）
    pub scan_keep_languages: HashSet<String>,
    /// 游戏优化页的日志清理扫描结果（独立于主扫描）
    pub logs: Option<ScanResult>,
}

pub type SharedState = Arc<Mutex<AppInner>>;

fn lock(state: &SharedState) -> std::sync::MutexGuard<'_, AppInner> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn slot<'a>(inner: &'a mut AppInner, scope: &str) -> Result<&'a mut ScanResult, String> {
    let s = if scope == "logs" {
        inner.logs.as_mut()
    } else {
        inner.scan.as_mut()
    };
    s.ok_or_else(|| "请先执行一次扫描。".to_string())
}

// ---------------------------------------------------------------- 请求结构

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScanRequest {
    pub dir: String,
    pub version: Option<String>,
    pub custom_assets_dir: Option<String>,
    pub languages: bool,
    pub audio: bool,
    pub configs: bool,
    pub traces: bool,
    pub libraries: bool,
    pub java: bool,

    pub keep_languages: Vec<String>,
    pub include_resourcepack_langs: bool,
    pub audio_subcategories: Vec<String>,
    pub include_resourcepack_audio: bool,

    pub scan_config_orphaned_saves: bool,
    pub scan_config_orphaned_mods: bool,
    pub scan_config_risk: bool,
    pub treat_disabled_mods_as_installed: bool,
    pub config_whitelist: Vec<String>,

    pub trace_logs: bool,
    pub trace_crash_reports: bool,
    pub trace_mixin_out: bool,
    pub trace_fabric_cache: bool,
    pub trace_downloads: bool,
    pub trace_debug_dir: bool,
    pub trace_data_dir: bool,
    pub trace_lang_json: bool,
    pub trace_save_backups: bool,
    pub trace_error_dumps: bool,
    pub trace_account_files: bool,
    pub trace_windows_recent: bool,
    pub trace_prefetch: bool,

    /// 依赖库保护前缀；为 None 时使用内置默认值。
    pub library_protect_prefixes: Option<Vec<String>>,

    // ---- Java 清理 ----
    pub java_manual_paths: Vec<String>,
    pub java_clean_symbols: bool,
    pub java_clean_sources: bool,
    pub java_clean_docs: bool,
    pub java_clean_jdk_dev: bool,
    pub java_clean_legal: bool,
    pub java_clean_dev_bin: bool,
}

impl Default for ScanRequest {
    fn default() -> Self {
        let d = CleanOptions::default();
        Self {
            dir: String::new(),
            version: None,
            custom_assets_dir: None,
            languages: true,
            audio: true,
            configs: true,
            traces: true,
            libraries: true,
            java: true,
            keep_languages: d.keep_languages.iter().cloned().collect(),
            include_resourcepack_langs: false,
            audio_subcategories: d.audio_subcategories.iter().cloned().collect(),
            include_resourcepack_audio: false,
            scan_config_orphaned_saves: true,
            scan_config_orphaned_mods: true,
            scan_config_risk: true,
            treat_disabled_mods_as_installed: true,
            config_whitelist: Vec::new(),
            trace_logs: true,
            trace_crash_reports: true,
            trace_mixin_out: true,
            trace_fabric_cache: true,
            trace_downloads: true,
            trace_debug_dir: true,
            trace_data_dir: true,
            trace_lang_json: true,
            trace_save_backups: true,
            trace_error_dumps: true,
            trace_account_files: false,
            trace_windows_recent: false,
            trace_prefetch: false,
            library_protect_prefixes: None,
            java_manual_paths: Vec::new(),
            java_clean_symbols: true,
            java_clean_sources: true,
            java_clean_docs: true,
            java_clean_jdk_dev: true,
            java_clean_legal: false,
            java_clean_dev_bin: false,
        }
    }
}

impl ScanRequest {
    fn to_options(&self) -> CleanOptions {
        let mut o = CleanOptions {
            keep_languages: self.keep_languages.iter().cloned().collect::<HashSet<_>>(),
            include_resourcepack_langs: self.include_resourcepack_langs,
            audio_subcategories: self.audio_subcategories.iter().cloned().collect(),
            include_resourcepack_audio: self.include_resourcepack_audio,
            scan_config_orphaned_saves: self.scan_config_orphaned_saves,
            scan_config_orphaned_mods: self.scan_config_orphaned_mods,
            scan_config_risk: self.scan_config_risk,
            treat_disabled_mods_as_installed: self.treat_disabled_mods_as_installed,
            config_whitelist: self.config_whitelist.iter().cloned().collect(),
            trace_logs: self.trace_logs,
            trace_crash_reports: self.trace_crash_reports,
            trace_mixin_out: self.trace_mixin_out,
            trace_fabric_cache: self.trace_fabric_cache,
            trace_downloads: self.trace_downloads,
            trace_debug_dir: self.trace_debug_dir,
            trace_data_dir: self.trace_data_dir,
            trace_lang_json: self.trace_lang_json,
            trace_save_backups: self.trace_save_backups,
            trace_error_dumps: self.trace_error_dumps,
            trace_account_files: self.trace_account_files,
            trace_windows_recent: self.trace_windows_recent,
            trace_prefetch: self.trace_prefetch,
            scan_java: self.java,
            java_manual_paths: self
                .java_manual_paths
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect(),
            java_clean_symbols: self.java_clean_symbols,
            java_clean_sources: self.java_clean_sources,
            java_clean_docs: self.java_clean_docs,
            java_clean_jdk_dev: self.java_clean_jdk_dev,
            java_clean_legal: self.java_clean_legal,
            java_clean_dev_bin: self.java_clean_dev_bin,
            ..CleanOptions::default()
        };
        o.scan_traces = true;
        if let Some(list) = self.library_protect_prefixes.as_ref() {
            o.library_protect_prefixes = list
                .iter()
                .filter_map(|p| libraries_scanner::normalize_prefix(p))
                .collect();
        }
        o
    }

    fn selection(&self) -> scanner::ScanSelection {
        scanner::ScanSelection {
            languages: self.languages,
            audio: self.audio,
            configs: self.configs,
            traces: self.traces,
            libraries: self.libraries,
            java: self.java,
        }
    }
}

// ---------------------------------------------------------------- 视图结构

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryStat {
    pub count: usize,
    pub checked_count: usize,
    pub size: u64,
    pub checked_size: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStats {
    pub total_count: usize,
    pub total_checked: usize,
    pub total_size: u64,
    pub checked_size: u64,
    pub by_category: BTreeMap<String, CategoryStat>,
}

fn stats_of(result: &ScanResult) -> ScanStats {
    let mut by: BTreeMap<String, CategoryStat> = BTreeMap::new();
    for item in &result.items {
        let e = by
            .entry(format!("{:?}", item.category))
            .or_insert(CategoryStat {
                count: 0,
                checked_count: 0,
                size: 0,
                checked_size: 0,
            });
        e.count += 1;
        e.size += item.size;
        if item.checked {
            e.checked_count += 1;
            e.checked_size += item.size;
        }
    }
    ScanStats {
        total_count: result.items.len(),
        total_checked: result.items.iter().filter(|i| i.checked).count(),
        total_size: result.items.iter().map(|i| i.size).sum(),
        checked_size: result.items.iter().filter(|i| i.checked).map(|i| i.size).sum(),
        by_category: by,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteReport {
    pub deleted_count: usize,
    pub freed_bytes: u64,
    pub freed_human: String,
    pub used_recycle_bin: bool,
    pub failed: Vec<FailedItem>,
    pub index_files_updated: usize,
    pub index_entries_removed: usize,
    pub index_warnings: Vec<String>,
    /// 本次清理记录的可联网下载还原条目数（语言/音频资源对象、依赖库）
    pub restore_recorded: usize,
    pub restore_warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FailedItem {
    pub path: String,
    pub error: String,
}


// ---------------------------------------------------------------- 白名单持久化

fn library_prefix_file() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("libraries_protect.txt")))
        .unwrap_or_else(|| PathBuf::from("libraries_protect.txt"))
}

fn whitelist_file_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("mc_cleaner_whitelist.json")))
        .unwrap_or_else(|| PathBuf::from("mc_cleaner_whitelist.json"))
}

fn java_paths_file_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("mc_cleaner_java_paths.json")))
        .unwrap_or_else(|| PathBuf::from("mc_cleaner_java_paths.json"))
}

// ---------------------------------------------------------------- 基础命令

#[tauri::command]
pub fn default_dirs() -> Vec<String> {
    path_resolver::get_default_mc_candidates()
        .into_iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect()
}

#[tauri::command]
pub async fn pick_folder() -> Option<String> {
    tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .pick_folder()
            .map(|p| p.to_string_lossy().to_string())
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
pub async fn pick_file(extensions: Vec<String>, title: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let refs: Vec<&str> = extensions.iter().map(|s| s.as_str()).collect();
        let mut d = rfd::FileDialog::new();
        if !refs.is_empty() {
            d = d.add_filter(&title, &refs);
        }
        d.pick_file().map(|p| p.to_string_lossy().to_string())
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
pub async fn pick_save_file(default_name: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_file_name(&default_name)
            .save_file()
            .map(|p| p.to_string_lossy().to_string())
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
pub fn list_versions(dir: String) -> Vec<String> {
    path_resolver::discover_versions(Path::new(&dir))
}

#[tauri::command]
pub fn resolve_paths(
    dir: String,
    version: Option<String>,
    custom_assets_dir: Option<String>,
) -> Result<crate::models::McPaths, String> {
    if dir.trim().is_empty() {
        return Err("请先选择游戏目录。".to_string());
    }
    let p = Path::new(&dir);
    if !p.is_dir() {
        return Err(format!("目录不存在：{dir}"));
    }
    Ok(path_resolver::resolve_mc_paths(
        p,
        version.as_deref(),
        custom_assets_dir.as_deref().map(Path::new),
    ))
}

#[tauri::command]
pub fn protected_prefixes() -> Vec<String> {
    let p = library_prefix_file();
    match std::fs::read_to_string(&p) {
        Ok(text) => parse_prefix_text(&text),
        Err(_) => libraries_scanner::default_protected_prefixes(),
    }
}

#[tauri::command]
pub fn default_library_prefixes() -> Vec<String> {
    libraries_scanner::default_protected_prefixes()
}

#[tauri::command]
pub fn save_library_prefixes(prefixes: Vec<String>) -> Result<Vec<String>, String> {
    let mut list: Vec<String> = Vec::new();
    for p in &prefixes {
        if let Some(n) = libraries_scanner::normalize_prefix(p) {
            if !list.contains(&n) {
                list.push(n);
            }
        }
    }
    let mut body = String::from("# mc-cleaner 依赖库保护前缀（一行一个，命中即整体保护）\n");
    for p in &list {
        body.push_str(p);
        body.push('\n');
    }
    std::fs::write(library_prefix_file(), body).map_err(|e| e.to_string())?;
    Ok(list)
}

fn parse_prefix_text(text: &str) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some(n) = libraries_scanner::normalize_prefix(t) {
            if !list.contains(&n) {
                list.push(n);
            }
        }
    }
    list
}

#[tauri::command]
pub fn get_whitelist() -> Vec<String> {
    let p = whitelist_file_path();
    std::fs::read_to_string(p)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .unwrap_or_default()
}

#[tauri::command]
pub fn save_whitelist(list: Vec<String>) -> Result<(), String> {
    let content = serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?;
    std::fs::write(whitelist_file_path(), content).map_err(|e| e.to_string())
}


#[tauri::command]
pub fn get_java_paths() -> Vec<String> {
    let p = java_paths_file_path();
    std::fs::read_to_string(p)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .unwrap_or_default()
}

#[tauri::command]
pub fn save_java_paths(list: Vec<String>) -> Result<Vec<String>, String> {
    let mut cleaned: Vec<String> = Vec::new();
    for item in list {
        let t = item.trim().to_string();
        if !t.is_empty() && !cleaned.contains(&t) {
            cleaned.push(t);
        }
    }
    let content = serde_json::to_string_pretty(&cleaned).map_err(|e| e.to_string())?;
    std::fs::write(java_paths_file_path(), content).map_err(|e| e.to_string())?;
    Ok(cleaned)
}

#[tauri::command]
pub async fn discover_javas(
    dir: String,
    version: Option<String>,
    manual_paths: Vec<String>,
) -> Result<java_scanner::JavaDiscoveryResult, String> {
    let manual: Vec<PathBuf> = manual_paths
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    tauri::async_runtime::spawn_blocking(move || {
        let dir_trim = dir.trim().to_string();
        if dir_trim.is_empty() || !Path::new(&dir_trim).is_dir() {
            let dummy = crate::models::McPaths {
                instance_dir: PathBuf::new(),
                mc_root: PathBuf::new(),
                assets_dir: None,
                saves_dir: None,
                mods_dir: None,
                config_dir: None,
                resourcepacks_dir: None,
                is_version_isolated: false,
                version_name: None,
            };
            return java_scanner::discover_java_installations(None, &dummy, &manual);
        }
        let sel = Path::new(&dir_trim);
        let paths = path_resolver::resolve_mc_paths(
            sel,
            version.as_deref().filter(|s| !s.trim().is_empty()),
            None,
        );
        java_scanner::discover_java_installations(Some(sel), &paths, &manual)
    })
    .await
    .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- 扫描 / 删除

#[derive(Debug, Clone, Serialize)]
pub struct ScanProgress {
    /// 当前阶段序号（从 1 开始）
    pub step: usize,
    /// 本次扫描的阶段总数
    pub total: usize,
    /// 阶段名
    pub stage: String,
    /// 已发现条目数
    pub found: usize,
    /// 该阶段是否已完成（false = 正在进行）
    pub done: bool,
}

#[tauri::command]
pub async fn scan(
    app: tauri::AppHandle,
    state: tauri::State<'_, SharedState>,
    req: ScanRequest,
) -> Result<serde_json::Value, String> {
    if req.dir.trim().is_empty() {
        return Err("请先选择游戏目录。".to_string());
    }
    if !Path::new(&req.dir).is_dir() {
        return Err(format!("目录不存在：{}", req.dir));
    }
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let options = req.to_options();
        let result = scanner::run_scan_with_progress(
            Path::new(&req.dir),
            &options,
            req.version.as_deref().filter(|s| !s.trim().is_empty()),
            req.custom_assets_dir.as_deref().map(Path::new),
            req.selection(),
            &mut |step, total, stage, found, done| {
                let _ = app.emit(
                    "scan-progress",
                    ScanProgress {
                        step,
                        total,
                        stage: stage.to_string(),
                        found,
                        done,
                    },
                );
            },
        );
        let stats = stats_of(&result);
        let view = serde_json::json!({ "result": result, "stats": stats });
        let mut inner = lock(&st);
        inner.scan_keep_languages = options.keep_languages;
        inner.scan = Some(result);
        Ok(view)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 游戏优化页：只扫描日志 / 崩溃报告 / Mixin 缓存 / JVM 崩溃转储。
#[tauri::command]
pub async fn logs_scan(
    app: tauri::AppHandle,
    state: tauri::State<'_, SharedState>,
    dir: String,
    version: Option<String>,
) -> Result<serde_json::Value, String> {
    if !Path::new(&dir).is_dir() {
        return Err(format!("目录不存在：{dir}"));
    }
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let options = CleanOptions {
            trace_fabric_cache: false,
            trace_downloads: false,
            trace_save_backups: false,
            ..CleanOptions::default()
        };
        let result = scanner::run_scan_with_progress(
            Path::new(&dir),
            &options,
            version.as_deref().filter(|s| !s.trim().is_empty()),
            None,
            scanner::ScanSelection {
                languages: false,
                audio: false,
                configs: false,
                traces: true,
                libraries: false,
                java: false,
            },
            &mut |step, total, stage, found, done| {
                let _ = app.emit(
                    "scan-progress",
                    ScanProgress {
                        step,
                        total,
                        stage: stage.to_string(),
                        found,
                        done,
                    },
                );
            },
        );
        let stats = stats_of(&result);
        let view = serde_json::json!({ "result": result, "stats": stats });
        lock(&st).logs = Some(result);
        Ok(view)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn set_checked(
    state: tauri::State<'_, SharedState>,
    scope: String,
    indices: Vec<usize>,
    checked: bool,
) -> Result<ScanStats, String> {
    let mut inner = lock(&state);
    let result = slot(&mut inner, &scope)?;
    for i in indices {
        if let Some(item) = result.items.get_mut(i) {
            // 风险内容只能手动勾选，这里由前端控制，不做额外限制
            item.checked = checked;
        }
    }
    Ok(stats_of(result))
}

#[tauri::command]
pub fn check_all(
    state: tauri::State<'_, SharedState>,
    scope: String,
    categories: Option<Vec<CategoryType>>,
    checked: bool,
) -> Result<ScanStats, String> {
    let mut inner = lock(&state);
    let result = slot(&mut inner, &scope)?;
    for item in result.items.iter_mut() {
        let hit = categories
            .as_ref()
            .is_none_or(|cats| cats.contains(&item.category));
        if hit {
            // 全选时不自动勾上风险内容
            if checked && item.category.is_risk() {
                continue;
            }
            item.checked = checked;
        }
    }
    Ok(stats_of(result))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteProgress {
    pub processed: usize,
    pub total: usize,
    pub label: String,
}

#[tauri::command]
pub async fn delete_selected(
    app: tauri::AppHandle,
    state: tauri::State<'_, SharedState>,
    scope: String,
    permanent: bool,
    clean_empty_dirs: bool,
    clean_index_langs: Option<bool>,
) -> Result<serde_json::Value, String> {
    let (items, assets_dir, keep_languages, source_dir) = {
        let mut inner = lock(&state);
        let keep = inner.scan_keep_languages.clone();
        let result = slot(&mut inner, &scope)?;
        (
            result.items.clone(),
            result.paths.assets_dir.clone(),
            keep,
            crate::models::plain_str(&result.paths.instance_dir),
        )
    };
    let should_clean_index = clean_index_langs.unwrap_or(true) && scope == "main";
    let st = state.inner().clone();
    let sc = scope.clone();
    let view = tauri::async_runtime::spawn_blocking(move || {
        let progress_app = app.clone();
        // 删除前先规划「可联网下载还原」的记录（整目录的依赖库条目需要趁删除前展开成文件列表）。
        let planned = restore_download::plan_records(
            &items,
            assets_dir.as_deref(),
            &source_dir,
            restore_download::now_ms(),
        );
        let summary = deleter::delete_items(
            &items,
            permanent,
            clean_empty_dirs,
            64,
            Some(move |processed: usize, total: usize, label: &str| {
                let _ = progress_app.emit(
                    "delete-progress",
                    DeleteProgress {
                        processed,
                        total,
                        label: label.to_string(),
                    },
                );
            }),
        );
        let index_report = if should_clean_index {
            if let Some(dir) = assets_dir.as_deref() {
                assets_scanner::prune_deleted_languages_from_indexes(dir, &items, &keep_languages)
            } else {
                assets_scanner::IndexPruneReport::default()
            }
        } else {
            assets_scanner::IndexPruneReport::default()
        };

        // 记录本次确实被清理掉、且能从官方源重新下载的文件，供「文件还原」页勾选后联网下载。
        let mut restore_recorded = 0usize;
        let mut restore_warnings: Vec<String> = Vec::new();
        if !planned.is_empty() {
            let history_path = restore_download::default_history_path();
            let existing_ids: Vec<String> = restore_download::load_history(&history_path)
                .into_iter()
                .map(|r| r.id)
                .collect();
            let mut records = restore_download::finalize_records(
                planned,
                &existing_ids,
                restore_download::now_ms(),
            );
            restore_download::attach_index_refs(&mut records, &index_report.removed_entries);
            if !records.is_empty() {
                match restore_download::append_history(&history_path, records) {
                    Ok(n) => restore_recorded = n,
                    Err(e) => restore_warnings.push(format!(
                        "写入联网还原记录失败（这些文件不会出现在「文件还原」页）：{e}"
                    )),
                }
            }
        }

        // 删除后把已不存在的条目从结果中移除，并把最新列表回传前端
        let (items, stats) = {
            let mut inner = lock(&st);
            let result = slot(&mut inner, &sc)?;
            result
                .items
                .retain(|i| std::fs::symlink_metadata(&i.path).is_ok());
            (result.items.clone(), stats_of(result))
        };
        let report = DeleteReport {
            deleted_count: summary.deleted_count,
            freed_bytes: summary.freed_bytes,
            freed_human: crate::models::format_size(summary.freed_bytes),
            used_recycle_bin: summary.used_recycle_bin,
            failed: summary
                .failed
                .into_iter()
                .map(|(p, e)| FailedItem {
                    path: p.to_string_lossy().to_string(),
                    error: e,
                })
                .collect(),
            index_files_updated: index_report.files_updated,
            index_entries_removed: index_report.entries_removed,
            index_warnings: index_report.warnings,
            restore_recorded,
            restore_warnings,
        };
        Ok::<serde_json::Value, String>(serde_json::json!({ "report": report, "items": items, "stats": stats }))
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(view)
}

#[tauri::command]
pub fn delete_stats(state: tauri::State<'_, SharedState>, scope: String) -> Result<ScanStats, String> {
    let mut inner = lock(&state);
    let result = slot(&mut inner, &scope)?;
    Ok(stats_of(result))
}

#[tauri::command]
pub fn export_report(
    state: tauri::State<'_, SharedState>,
    scope: String,
    out_path: String,
) -> Result<String, String> {
    let inner = lock(&state);
    let result = if scope == "logs" {
        inner.logs.as_ref()
    } else {
        inner.scan.as_ref()
    }
    .ok_or_else(|| "请先执行一次扫描。".to_string())?;
    deleter::export_scan_report(&result.items, Path::new(&out_path)).map_err(|e| e.to_string())?;
    Ok(out_path)
}

// ---------------------------------------------------------------- 文件还原（联网下载）

/// 列出历史记录中可联网下载还原的已清理文件（语言/音频资源对象、依赖库）。
#[tauri::command]
pub fn restore_candidates() -> Vec<restore_download::RestoreCandidate> {
    restore_download::list_candidates(&restore_download::default_history_path())
}

#[derive(Debug, Clone, Serialize)]
pub struct RestoreProgress {
    pub processed: usize,
    pub total: usize,
    pub label: String,
    pub ok: bool,
    pub message: String,
}

/// 把勾选的条目从官方源重新下载、校验 SHA-1 后放回原路径；
/// 语言资源还会把清理时移除的 `assets/indexes` 条目写回。进度通过 `restore-progress` 事件推送。
#[tauri::command]
pub async fn restore_download_items(
    app: tauri::AppHandle,
    ids: Vec<String>,
) -> Result<restore_download::RestoreOutcome, String> {
    if ids.is_empty() {
        return Err("没有选择要还原的条目。".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let history_path = restore_download::default_history_path();
        restore_download::restore_records(&history_path, &ids, |processed, total, label, ok, message| {
            let _ = app.emit(
                "restore-progress",
                RestoreProgress {
                    processed,
                    total,
                    label: label.to_string(),
                    ok,
                    message: message.to_string(),
                },
            );
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 清除还原记录：`restored_only` 为 true 时只清除已还原的，否则清空全部。返回清除条数。
#[tauri::command]
pub fn restore_clear_history(restored_only: bool) -> Result<usize, String> {
    restore_download::clear_history(&restore_download::default_history_path(), restored_only)
        .map_err(|e| format!("清除还原记录失败：{e}"))
}

// ---------------------------------------------------------------- JAR 优化

#[tauri::command]
pub fn jar_candidates(dir: String, version: Option<String>) -> Result<Vec<jar_optimizer::JarCandidate>, String> {
    let paths = path_resolver::resolve_mc_paths(
        Path::new(&dir),
        version.as_deref().filter(|s| !s.trim().is_empty()),
        None,
    );
    Ok(jar_optimizer::find_game_jars(&paths))
}

#[tauri::command]
pub async fn jar_analyze(path: String) -> Result<jar_optimizer::JarAnalysis, String> {
    tauri::async_runtime::spawn_blocking(move || {
        jar_optimizer::analyze_jar(Path::new(&path)).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn jar_optimize(
    path: String,
    options: jar_optimizer::JarOptimizeOptions,
) -> Result<jar_optimizer::JarOptimizeResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        jar_optimizer::optimize_jar::<fn(usize, usize, &str)>(Path::new(&path), &options, None)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------------------------------------------------------------- 主界面定制

#[tauri::command]
pub async fn menu_snapshot(jar: String) -> Result<jar_editor::MenuSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        jar_editor::load_menu_snapshot(Path::new(&jar)).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn menu_read_text(jar: String, entry: String) -> Result<String, String> {
    let data = jar_editor::read_entry(Path::new(&jar), &entry).map_err(|e| e.to_string())?;
    String::from_utf8(data).map_err(|_| "该条目不是 UTF-8 文本。".to_string())
}

#[tauri::command]
pub async fn menu_replace_file(
    jar: String,
    entry: String,
    src: String,
    keep_backup: bool,
) -> Result<jar_editor::WriteOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let data = std::fs::read(&src).map_err(|e| format!("无法读取 {src}：{e}"))?;
        let rep = jar_editor::EntryReplacement {
            name: entry,
            data,
        };
        jar_editor::write_entries(Path::new(&jar), &[rep], keep_backup).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn menu_replace_text(
    jar: String,
    entry: String,
    text: String,
    keep_backup: bool,
) -> Result<jar_editor::WriteOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let rep = jar_editor::build_text_replacement(&entry, &text);
        jar_editor::write_entries(Path::new(&jar), &[rep], keep_backup).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn menu_replace_lang(
    jar: String,
    entry: String,
    updates: Vec<(String, String)>,
    keep_backup: bool,
) -> Result<jar_editor::WriteOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let rep = jar_editor::build_lang_replacement(Path::new(&jar), &entry, &updates)
            .map_err(|e| e.to_string())?;
        jar_editor::write_entries(Path::new(&jar), &[rep], keep_backup).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn menu_replace_pack_desc(
    jar: String,
    description: String,
    keep_backup: bool,
) -> Result<jar_editor::WriteOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let rep = jar_editor::build_pack_meta_replacement(Path::new(&jar), &description)
            .map_err(|e| e.to_string())?;
        jar_editor::write_entries(Path::new(&jar), &[rep], keep_backup).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn menu_restore_entry(jar: String, entry: String) -> Result<jar_editor::WriteOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let data = jar_editor::load_original(Path::new(&jar), &entry)
            .ok_or_else(|| "没有该条目的原始副本。".to_string())?;
        let rep = jar_editor::EntryReplacement { name: entry, data };
        jar_editor::write_entries(Path::new(&jar), &[rep], false).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn menu_restore_backup(jar: String) -> Result<String, String> {
    jar_editor::restore_from_backup(Path::new(&jar))
        .map(|p| p.to_string_lossy().to_string())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn entry_png_size(jar: String, entry: String) -> Option<(u32, u32)> {
    jar_editor::read_entry(Path::new(&jar), &entry)
        .ok()
        .and_then(|d| jar_editor::png_dimensions(&d))
}

#[tauri::command]
pub fn file_png_size(path: String) -> Option<(u32, u32)> {
    std::fs::read(path)
        .ok()
        .and_then(|d| jar_editor::png_dimensions(&d))
}

#[tauri::command]
pub fn common_key_label(key: String) -> Option<String> {
    jar_editor::common_key_label(&key).map(|s| s.to_string())
}

// ---------------------------------------------------------------- 打包单文件 MC

/// 分析打包方案：校验所选版本可离线启动，统计要内嵌的文件与体积。
#[tauri::command]
pub async fn pack_plan(
    dir: String,
    versions: Vec<String>,
    default_version: String,
) -> Result<packer::PackPlan, String> {
    tauri::async_runtime::spawn_blocking(move || {
        packer::build_plan(Path::new(&dir), &versions, &default_version).map(|inner| inner.plan)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 打包成单个 exe：复制本程序 + 追加内嵌归档与清单，进度通过 `pack-progress` 事件推送。
#[tauri::command]
pub async fn pack_build(
    app: tauri::AppHandle,
    dir: String,
    versions: Vec<String>,
    default_version: String,
    out_path: String,
) -> Result<packer::PackResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if out_path.trim().is_empty() {
            return Err("请先指定输出的 exe 路径。".to_string());
        }
        let inner = packer::build_plan(Path::new(&dir), &versions, &default_version)?;
        let _ = app.emit(
            "pack-progress",
            serde_json::json!({
                "stage": "plan",
                "files": inner.plan.file_count,
                "bytes": inner.plan.total_bytes,
            }),
        );
        let mut last = std::time::Instant::now();
        let handle = app.clone();
        let mut progress = move |done_files: usize,
                                 total_files: usize,
                                 done: u64,
                                 total: u64,
                                 name: &str| {
            if done_files == total_files
                || last.elapsed() >= std::time::Duration::from_millis(100)
            {
                last = std::time::Instant::now();
                let _ = handle.emit(
                    "pack-progress",
                    serde_json::json!({
                        "stage": "write",
                        "files": done_files,
                        "totalFiles": total_files,
                        "bytes": done,
                        "totalBytes": total,
                        "name": name,
                    }),
                );
            }
        };
        packer::pack(&inner, Path::new(&out_path), &mut progress)
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------------------------------------------------------------- 游戏优化

fn instance_dir(dir: &str, version: Option<&str>) -> Result<PathBuf, String> {
    if !Path::new(dir).is_dir() {
        return Err(format!("目录不存在：{dir}"));
    }
    let paths = path_resolver::resolve_mc_paths(
        Path::new(dir),
        version.filter(|s| !s.trim().is_empty()),
        None,
    );
    Ok(paths.instance_dir)
}

#[tauri::command]
pub fn optimize_status(dir: String, version: Option<String>) -> Result<game_optimizer::OptionsStatus, String> {
    let inst = instance_dir(&dir, version.as_deref())?;
    Ok(game_optimizer::read_status(&inst))
}

#[tauri::command]
pub async fn optimize_apply(
    dir: String,
    version: Option<String>,
    preset: game_optimizer::OptimizePreset,
) -> Result<game_optimizer::ApplyOutcome, String> {
    let inst = instance_dir(&dir, version.as_deref())?;
    tauri::async_runtime::spawn_blocking(move || {
        game_optimizer::apply_preset(&inst, preset).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn optimize_restore(dir: String, version: Option<String>) -> Result<String, String> {
    let inst = instance_dir(&dir, version.as_deref())?;
    game_optimizer::restore_backup(&inst)
        .map(|p| p.to_string_lossy().to_string())
        .map_err(|e| e.to_string())
}

/// 自定义优化：只改受支持且文件中已存在的键，写前自动备份。
#[tauri::command]
pub async fn optimize_apply_custom(
    dir: String,
    version: Option<String>,
    edits: Vec<(String, String)>,
) -> Result<game_optimizer::ApplyOutcome, String> {
    let inst = instance_dir(&dir, version.as_deref())?;
    tauri::async_runtime::spawn_blocking(move || {
        game_optimizer::apply_custom(&inst, &edits).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}
