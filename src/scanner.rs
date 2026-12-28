//! 统一扫描调度入口。

use crate::assets_scanner::scan_assets_with_mode;
use crate::config_scanner::scan_configs;
use crate::java_scanner::scan_java;
use crate::libraries_scanner::scan_libraries;
use crate::models::{CategoryType, CleanOptions, ScanResult};
use crate::path_resolver::resolve_mc_paths;
use crate::traces_scanner::scan_traces;
use std::path::Path;

/// 本次扫描启用的模块，避免调度入口堆积多个布尔参数。
#[derive(Debug, Clone, Copy)]
pub struct ScanSelection {
    pub languages: bool,
    pub audio: bool,
    pub configs: bool,
    pub traces: bool,
    pub libraries: bool,
    pub java: bool,
}

pub fn run_scan(
    mc_dir: &Path,
    options: &CleanOptions,
    version_name: Option<&str>,
    custom_assets_dir: Option<&Path>,
    selection: ScanSelection,
) -> ScanResult {
    run_scan_with_progress(
        mc_dir,
        options,
        version_name,
        custom_assets_dir,
        selection,
        &mut |_, _, _, _, _| {},
    )
}

/// 带进度回调的扫描：`progress(阶段序号, 阶段总数, 阶段名, 已发现条目数, 阶段是否已完成)`。
/// 阶段序号从 1 开始；阶段开始时调用一次（`done=false`），阶段结束后再调用一次（`done=true`）。
pub fn run_scan_with_progress(
    mc_dir: &Path,
    options: &CleanOptions,
    version_name: Option<&str>,
    custom_assets_dir: Option<&Path>,
    selection: ScanSelection,
    progress: &mut dyn FnMut(usize, usize, &str, usize, bool),
) -> ScanResult {
    let paths = resolve_mc_paths(mc_dir, version_name, custom_assets_dir);
    let mut result = ScanResult {
        paths: paths.clone(),
        items: Vec::new(),
        detected_languages: Vec::new(),
        detected_saves: Vec::new(),
        detected_mods: Vec::new(),
        warnings: Vec::new(),
    };

    // 先统计本次真正会执行的阶段数，让进度条从一开始就有准确分母。
    let mut stages: Vec<&str> = Vec::new();
    if selection.languages || selection.audio {
        stages.push(match (selection.languages, selection.audio) {
            (true, true) => "语言与音频文件",
            (true, false) => "语言文件",
            _ => "音频文件",
        });
    }
    if selection.configs
        && (options.scan_config_orphaned_saves
            || options.scan_config_orphaned_mods
            || options.scan_config_risk)
    {
        stages.push("模组 Config");
    }
    if selection.traces && options.scan_traces {
        stages.push("使用痕迹");
    }
    if selection.libraries {
        stages.push("依赖库");
    }
    if selection.java && options.scan_java {
        stages.push("Java 运行时");
    }
    let total = stages.len().max(1);
    let mut step = 0usize;

    if selection.languages || selection.audio {
        step += 1;
        let label = stages[step - 1];
        progress(step, total, label, result.items.len(), false);
        let (asset_items, detected_langs, asset_warnings) =
            scan_assets_with_mode(&paths, options, selection.languages, selection.audio);
        for item in asset_items {
            if (item.category == CategoryType::Language && selection.languages)
                || (item.category == CategoryType::Audio && selection.audio)
            {
                result.items.push(item);
            }
        }
        result.detected_languages = detected_langs;
        result.warnings.extend(asset_warnings);
        progress(step, total, label, result.items.len(), true);
    }

    if selection.configs
        && (options.scan_config_orphaned_saves
            || options.scan_config_orphaned_mods
            || options.scan_config_risk)
    {
        step += 1;
        let label = stages[step - 1];
        progress(step, total, label, result.items.len(), false);
        let (cfg_items, detected_saves, detected_mods, cfg_warnings) =
            scan_configs(&paths, options);
        result.items.extend(cfg_items);
        result.detected_saves = detected_saves;
        result.detected_mods = detected_mods;
        result.warnings.extend(cfg_warnings);
        progress(step, total, label, result.items.len(), true);
    }

    if selection.traces && options.scan_traces {
        step += 1;
        let label = stages[step - 1];
        progress(step, total, label, result.items.len(), false);
        let (trace_items, trace_warnings) = scan_traces(&paths, options);
        result.items.extend(trace_items);
        result.warnings.extend(trace_warnings);
        progress(step, total, label, result.items.len(), true);
    }

    if selection.libraries {
        step += 1;
        let label = stages[step - 1];
        progress(step, total, label, result.items.len(), false);
        let (lib_items, lib_warnings) =
            scan_libraries(&paths, &options.library_protect_prefixes);
        result.items.extend(lib_items);
        result.warnings.extend(lib_warnings);
        progress(step, total, label, result.items.len(), true);
    }

    if selection.java && options.scan_java {
        step += 1;
        let label = stages[step - 1];
        progress(step, total, label, result.items.len(), false);
        let (java_items, _, java_warnings) = scan_java(Some(mc_dir), &paths, options);
        result.items.extend(java_items);
        result.warnings.extend(java_warnings);
        progress(step, total, label, result.items.len(), true);
    }

    result
}
