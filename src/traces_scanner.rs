//! 游戏使用痕迹与冗余目录扫描模块。
//!
//! 收集运行痕迹（logs / crash-reports / .mixin.out / JVM 崩溃转储）、加载器缓存（.fabric）、
//! 下载缓存（downloads）、调试与数据缓存（debug / data / lang.json）以及存档备份文件夹（backups / simplebackups 等）。
//! 绝不触碰 saves 中的真实存档、mods、config、assets、versions 等核心用户数据。
//! 系统级痕迹（Windows 最近项目、Prefetch）默认关闭，需用户显式勾选。

use crate::models::{CategoryType, CleanOptions, McPaths, ScanItem};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// 常见存档备份目录名（位于实例根目录或全局 .minecraft 根目录，小写匹配）。
const SAVE_BACKUP_DIR_NAMES: &[&str] = &[
    "backups",
    "backup",
    "simplebackups",
    "ftbbackups",
    "aromabackup",
    "world_backups",
    "world-backups",
    "save_backups",
    "save-backups",
    "saves_backup",
    "saves_backups",
    "存档备份",
];

/// 位于 saves/ 目录内、用于存放存档备份的常见子目录名（需额外校验非真实存档）。
const SAVES_SUBDIR_BACKUP_NAMES: &[&str] = &["backups", "backup", "存档备份"];

/// 统计目录体积与文件数（忽略符号链接与无法访问的条目）。
fn dir_stats(path: &Path) -> (u64, usize) {
    let mut bytes = 0u64;
    let mut count = 0usize;
    for entry in WalkDir::new(path).follow_links(false).into_iter().flatten() {
        if entry.file_type().is_file() {
            bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            count += 1;
        }
    }
    (bytes, count)
}

fn rel_label(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn push_dir_item_with_label(
    items: &mut Vec<ScanItem>,
    seen_dirs: &mut BTreeSet<PathBuf>,
    dir: &Path,
    relative_label: String,
    sub_category: &str,
    reason: &str,
    checked: bool,
) {
    if !dir.is_dir() {
        return;
    }
    let canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !seen_dirs.insert(canon) {
        return;
    }
    let (size, file_count) = dir_stats(dir);
    items.push(ScanItem {
        path: dir.to_path_buf(),
        category: CategoryType::Trace,
        sub_category: sub_category.to_string(),
        size,
        reason: reason.to_string(),
        relative_label,
        checked,
        is_dir: true,
        file_count,
        meta: BTreeMap::new(),
    });
}

fn push_dir_item(
    items: &mut Vec<ScanItem>,
    seen_dirs: &mut BTreeSet<PathBuf>,
    base: &Path,
    dir: &Path,
    sub_category: &str,
    reason: &str,
    checked: bool,
) {
    push_dir_item_with_label(
        items,
        seen_dirs,
        dir,
        rel_label(base, dir),
        sub_category,
        reason,
        checked,
    );
}

fn find_matching_subdirs(parent: &Path, names_lower: &[&str]) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut matched: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            let p = entry.path();
            if !p.is_dir() {
                return None;
            }
            let name = p.file_name()?.to_str()?.to_lowercase();
            names_lower.contains(&name.as_str()).then_some(p)
        })
        .collect();
    matched.sort();
    matched
}

/// 判断目录是否包含 Minecraft 真实存档特征，避免误伤名为 backup 的真实世界。
fn is_world_dir(dir: &Path) -> bool {
    dir.join("level.dat").exists()
        || dir.join("level.dat_old").exists()
        || dir.join("session.lock").exists()
}

fn push_file_item_with_label(
    items: &mut Vec<ScanItem>,
    seen_files: &mut BTreeSet<PathBuf>,
    file: &Path,
    relative_label: String,
    sub_category: &str,
    reason: &str,
    checked: bool,
) {
    let Ok(md) = fs::metadata(file) else { return };
    if !md.is_file() {
        return;
    }
    let canon = fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    if !seen_files.insert(canon) {
        return;
    }
    items.push(ScanItem {
        path: file.to_path_buf(),
        category: CategoryType::Trace,
        sub_category: sub_category.to_string(),
        size: md.len(),
        reason: reason.to_string(),
        relative_label,
        checked,
        is_dir: false,
        file_count: 1,
        meta: BTreeMap::new(),
    });
}

fn push_file_item(
    items: &mut Vec<ScanItem>,
    seen_files: &mut BTreeSet<PathBuf>,
    base: &Path,
    file: &Path,
    sub_category: &str,
    reason: &str,
    checked: bool,
) {
    push_file_item_with_label(
        items,
        seen_files,
        file,
        rel_label(base, file),
        sub_category,
        reason,
        checked,
    );
}

fn is_error_dump(name_lower: &str) -> bool {
    let is_jvm_err = (name_lower.starts_with("hs_err_pid")
        || name_lower.starts_with("replay_pid"))
        && (name_lower.ends_with(".log") || name_lower.ends_with(".mdmp"));
    let is_heap_dump = name_lower.ends_with(".hprof")
        && (name_lower.starts_with("java_pid") || name_lower.starts_with("heapdump"));
    let is_launcher_log = name_lower == "launcher_log.txt"
        || name_lower == "launcher_cef_log.txt"
        || (name_lower.starts_with("nativedump") && name_lower.ends_with(".txt"));
    is_jvm_err || is_heap_dump || is_launcher_log
}

fn is_extracted_natives_dir(name_lower: &str) -> bool {
    if let Some((_, suffix)) = name_lower.split_once("-natives-") {
        !suffix.is_empty()
            && suffix
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == '-')
    } else {
        false
    }
}

fn scan_base_traces(
    base: &Path,
    label_root: &Path,
    options: &CleanOptions,
    items: &mut Vec<ScanItem>,
    seen_dirs: &mut BTreeSet<PathBuf>,
    seen_files: &mut BTreeSet<PathBuf>,
) {
    if options.trace_logs {
        for dir in find_matching_subdirs(base, &["logs"]) {
            push_dir_item(
                items,
                seen_dirs,
                label_root,
                &dir,
                "运行日志",
                "logs/ 为每次启动生成的运行日志，删除后不影响游戏",
                true,
            );
        }
    }
    if options.trace_crash_reports {
        for dir in find_matching_subdirs(base, &["crash-reports", "crash_reports"]) {
            push_dir_item(
                items,
                seen_dirs,
                label_root,
                &dir,
                "崩溃报告",
                "crash-reports/ 为崩溃时自动生成的诊断报告",
                true,
            );
        }
    }
    if options.trace_mixin_out {
        for dir in find_matching_subdirs(base, &[".mixin.out"]) {
            push_dir_item(
                items,
                seen_dirs,
                label_root,
                &dir,
                "Mixin 缓存",
                ".mixin.out/ 为 Mixin 运行时缓存，可随时重建",
                true,
            );
        }
    }
    if options.trace_fabric_cache {
        for dir in find_matching_subdirs(base, &[".fabric", ".quilt"]) {
            let name = dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(".fabric");
            push_dir_item(
                items,
                seen_dirs,
                label_root,
                &dir,
                "加载器缓存",
                &format!("{name}/ 为加载器生成的运行与重映射缓存，删除后可自动重建"),
                true,
            );
        }
    }
    if options.trace_downloads {
        for dir in find_matching_subdirs(
            base,
            &["downloads", "download", ".downloads", "webcache", "webcache2", "gpucache"],
        ) {
            let name = dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("downloads");
            let (sub, reason) = if name.to_lowercase().contains("cache") {
                (
                    "启动器网页缓存",
                    format!("{name}/ 为启动器内置浏览器缓存，删除后可自动重建"),
                )
            } else {
                (
                    "下载缓存",
                    format!("{name}/ 为启动器或模组下载产生的临时下载文件夹"),
                )
            };
            push_dir_item(items, seen_dirs, label_root, &dir, sub, &reason, true);
        }
    }
    if options.trace_debug_dir {
        for dir in find_matching_subdirs(base, &["debug"]) {
            push_dir_item(
                items,
                seen_dirs,
                label_root,
                &dir,
                "调试目录",
                "debug/ 为调试时生成的诊断文件，删除后不影响游戏",
                true,
            );
        }
    }
    if options.trace_data_dir {
        for dir in find_matching_subdirs(base, &["data"]) {
            push_dir_item(
                items,
                seen_dirs,
                label_root,
                &dir,
                "数据缓存目录",
                "data/ 为运行时生成的缓存数据目录，删除后会自动重建",
                true,
            );
        }
    }
    if options.trace_lang_json {
        let p = base.join("lang.json");
        if p.is_dir() {
            push_dir_item(
                items,
                seen_dirs,
                label_root,
                &p,
                "语言缓存",
                "lang.json 为启动器生成的语言缓存，删除后会自动重建",
                true,
            );
        } else {
            push_file_item(
                items,
                seen_files,
                label_root,
                &p,
                "语言缓存",
                "lang.json 为启动器生成的语言缓存，删除后会自动重建",
                true,
            );
        }
    }
    if options.trace_save_backups {
        for dir in find_matching_subdirs(base, SAVE_BACKUP_DIR_NAMES) {
            push_dir_item(
                items,
                seen_dirs,
                label_root,
                &dir,
                "存档备份",
                "存档备份文件夹，包含历史世界备份，确认无需回档后可清理以释放空间",
                true,
            );
        }
    }

    if options.trace_error_dumps {
        if let Ok(entries) = fs::read_dir(base) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                if is_error_dump(&name) {
                    push_file_item(
                        items,
                        seen_files,
                        label_root,
                        &p,
                        "JVM 崩溃转储/日志",
                        "JVM 崩溃转储（hs_err_pid / replay_pid / hprof）或启动器残留日志",
                        true,
                    );
                }
            }
        }
    }
}

/// 扫描游戏使用痕迹，返回 (items, warnings)。
pub fn scan_traces(paths: &McPaths, options: &CleanOptions) -> (Vec<ScanItem>, Vec<String>) {
    let mut items: Vec<ScanItem> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    if !options.scan_traces {
        return (items, warnings);
    }

    // 版本隔离模式下，实例目录仅对应所选版本，避免误扫 .minecraft 根目录中其它版本的日志。
    let instance_canon =
        fs::canonicalize(&paths.instance_dir).unwrap_or_else(|_| paths.instance_dir.clone());
    let root_canon = fs::canonicalize(&paths.mc_root).unwrap_or_else(|_| paths.mc_root.clone());

    let mut bases: Vec<PathBuf> = vec![instance_canon.clone()];
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut seen_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut seen_files: BTreeSet<PathBuf> = BTreeSet::new();
    seen.insert(instance_canon.clone());
    if !paths.is_version_isolated && seen.insert(root_canon.clone()) {
        bases.push(root_canon.clone());
    }

    for base in &bases {
        scan_base_traces(base, base, options, &mut items, &mut seen_dirs, &mut seen_files);

        // ---- 账号与联机缓存（默认不勾选）----
        if options.trace_account_files {
            for name in [
                "usercache.json",
                "usernamecache.json",
                "realms_persistence.json",
                "launcher_accounts.json",
                "launcher_msa_credentials.bin",
            ] {
                let p = base.join(name);
                if p.is_file() {
                    push_file_item(
                        &mut items,
                        &mut seen_files,
                        base,
                        &p,
                        "账号与联机缓存",
                        "记录登录过的玩家名 / 会话信息，删除后需重新登录（不影响存档）",
                        false,
                    );
                }
            }
        }
    }

    // 实例目录若存在临时解压的 natives 目录（<ver>-natives-<timestamp>）也一并清理
    if let Ok(entries) = fs::read_dir(&instance_canon) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let name_l = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                if is_extracted_natives_dir(&name_l) {
                    push_dir_item(
                        &mut items,
                        &mut seen_dirs,
                        &instance_canon,
                        &p,
                        "临时 Natives 目录",
                        "启动器运行时解压的临时本地库文件夹，下次启动会自动重新解压",
                        true,
                    );
                }
            }
        }
    }

    // 全局模式下彻底扫描 versions/<版本>/ 内的各自隔离运行痕迹与临时 natives
    if !paths.is_version_isolated {
        let versions_dir = root_canon.join("versions");
        if versions_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&versions_dir) {
                let mut ver_dirs: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                ver_dirs.sort();
                for ver_dir in ver_dirs {
                    scan_base_traces(
                        &ver_dir,
                        &root_canon,
                        options,
                        &mut items,
                        &mut seen_dirs,
                        &mut seen_files,
                    );

                    if options.trace_fabric_cache {
                        let mods_dir = ver_dir.join("mods");
                        for dir in find_matching_subdirs(&mods_dir, &[".fabric", ".quilt"]) {
                            push_dir_item(
                                &mut items,
                                &mut seen_dirs,
                                &root_canon,
                                &dir,
                                "加载器缓存",
                                "mods/ 内加载器运行缓存，删除后可自动重建",
                                true,
                            );
                        }
                    }

                    if options.trace_save_backups {
                        let saves_dir = ver_dir.join("saves");
                        for dir in find_matching_subdirs(&saves_dir, SAVES_SUBDIR_BACKUP_NAMES) {
                            if !is_world_dir(&dir) {
                                push_dir_item(
                                    &mut items,
                                    &mut seen_dirs,
                                    &root_canon,
                                    &dir,
                                    "存档备份",
                                    "位于版本 saves/ 内的存档备份文件夹（非真实存档）",
                                    true,
                                );
                            }
                        }
                    }

                    if let Ok(ver_children) = fs::read_dir(&ver_dir) {
                        for child in ver_children.flatten() {
                            let p = child.path();
                            if p.is_dir() {
                                let name_l = p
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("")
                                    .to_lowercase();
                                if is_extracted_natives_dir(&name_l) {
                                    push_dir_item(
                                        &mut items,
                                        &mut seen_dirs,
                                        &root_canon,
                                        &p,
                                        "临时 Natives 目录",
                                        "启动器解压的临时本地库文件夹，下次启动可自动重建",
                                        true,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        // 检查同级 PCL 启动器目录中的缓存与日志（仅限明确的 Cache 与 Log*.txt）
        let mut pcl_roots = vec![root_canon.join("PCL")];
        if let Some(parent) = root_canon.parent() {
            pcl_roots.push(parent.join("PCL"));
        }
        for pcl_dir in pcl_roots {
            if !pcl_dir.is_dir() {
                continue;
            }
            if options.trace_downloads {
                for dir in find_matching_subdirs(&pcl_dir, &["cache"]) {
                    push_dir_item_with_label(
                        &mut items,
                        &mut seen_dirs,
                        &dir,
                        "PCL/Cache".to_string(),
                        "启动器缓存",
                        "PCL2 临时缓存目录，删除后可自动重建",
                        true,
                    );
                }
            }
            if options.trace_logs {
                if let Ok(entries) = fs::read_dir(&pcl_dir) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if !p.is_file() {
                            continue;
                        }
                        let name = p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("")
                            .to_string();
                        let name_l = name.to_lowercase();
                        if name_l.starts_with("log") && name_l.ends_with(".txt") {
                            push_file_item_with_label(
                                &mut items,
                                &mut seen_files,
                                &p,
                                format!("PCL/{name}"),
                                "启动器日志",
                                "PCL2 运行日志文件",
                                true,
                            );
                        }
                    }
                }
            }
        }
    }

    // mods/ 内若存在 .fabric / .quilt 缓存目录也一并清理
    if options.trace_fabric_cache {
        if let Some(mods_dir) = &paths.mods_dir {
            for dir in find_matching_subdirs(mods_dir, &[".fabric", ".quilt"]) {
                push_dir_item(
                    &mut items,
                    &mut seen_dirs,
                    &instance_canon,
                    &dir,
                    "加载器缓存",
                    "mods/ 内加载器生成的运行缓存，删除后可自动重建",
                    true,
                );
            }
        }
    }

    // saves/ 内的纯备份子目录（跳过包含 level.dat 等存档特征的真实世界）
    if options.trace_save_backups {
        if let Some(saves_dir) = &paths.saves_dir {
            for dir in find_matching_subdirs(saves_dir, SAVES_SUBDIR_BACKUP_NAMES) {
                if !is_world_dir(&dir) {
                    push_dir_item(
                        &mut items,
                        &mut seen_dirs,
                        &instance_canon,
                        &dir,
                        "存档备份",
                        "位于 saves/ 内的存档备份文件夹（非真实存档），确认无需回档后可清理",
                        true,
                    );
                }
            }
        }
    }

    // 版本隔离模式下，全局 .minecraft 根目录可能存在下载缓存、存档备份或启动器凭据
    if paths.is_version_isolated && root_canon != instance_canon {
        if options.trace_downloads {
            for dir in find_matching_subdirs(&root_canon, &["downloads"]) {
                let name = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("downloads");
                push_dir_item_with_label(
                    &mut items,
                    &mut seen_dirs,
                    &dir,
                    format!("[全局根目录] {name}"),
                    "下载缓存",
                    "位于全局根目录的 downloads/ 下载缓存文件夹",
                    true,
                );
            }
        }
        if options.trace_save_backups {
            for dir in find_matching_subdirs(&root_canon, SAVE_BACKUP_DIR_NAMES) {
                let name = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("backups");
                push_dir_item_with_label(
                    &mut items,
                    &mut seen_dirs,
                    &dir,
                    format!("[全局根目录] {name}"),
                    "存档备份",
                    "位于全局根目录的存档备份文件夹（当前为版本隔离模式，请确认不再需要后勾选）",
                    false,
                );
            }
        }
    }

    // 版本隔离模式下，启动器级凭据文件可能位于 .minecraft 根目录
    if paths.is_version_isolated && options.trace_account_files && root_canon != instance_canon {
        for name in ["launcher_accounts.json", "launcher_msa_credentials.bin"] {
            let p = root_canon.join(name);
            if p.is_file() {
                if let Ok(md) = fs::metadata(&p) {
                    if md.is_file() {
                        items.push(ScanItem {
                            path: p,
                            category: CategoryType::Trace,
                            sub_category: "账号与联机缓存".to_string(),
                            size: md.len(),
                            reason: "位于全局根目录的启动器登录凭据，删除后需重新登录（不影响存档）"
                                .to_string(),
                            relative_label: format!("[全局根目录] {name}"),
                            checked: false,
                            is_dir: false,
                            file_count: 1,
                            meta: BTreeMap::new(),
                        });
                    }
                }
            }
        }
    }

    // ---- 系统级痕迹：Windows 最近使用的项目 ----
    if options.trace_windows_recent {
        if let Ok(appdata) = env::var("APPDATA") {
            let recent = PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Recent");
            if recent.is_dir() {
                match fs::read_dir(&recent) {
                    Ok(entries) => {
                        for entry in entries.flatten() {
                            let p = entry.path();
                            if !p.is_file() {
                                continue;
                            }
                            let name = p
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("")
                                .to_lowercase();
                            let hit = name.contains("minecraft")
                                || name.contains(".jar")
                                || name.contains(".minecraft")
                                || name.contains("litematic")
                                || name.contains("mcmod")
                                || name.contains(".mcworld")
                                || name.contains(".mrpack")
                                || name.contains(".mcpack");
                            if hit {
                                push_file_item(
                                    &mut items,
                                    &mut seen_files,
                                    &recent,
                                    &p,
                                    "Windows 最近项目",
                                    "「最近使用的项目」中与 Minecraft 相关的快捷方式记录",
                                    false,
                                );
                            }
                        }
                    }
                    Err(e) => warnings.push(format!("读取 Windows 最近项目失败: {e}")),
                }
            }
        }
    }

    // ---- 系统级痕迹：Prefetch 预读取 ----
    if options.trace_prefetch {
        let prefetch = PathBuf::from(r"C:\Windows\Prefetch");
        if prefetch.is_dir() {
            match fs::read_dir(&prefetch) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if !p.is_file() {
                            continue;
                        }
                        let name = p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("")
                            .to_uppercase();
                        let hit = name.starts_with("JAVA.EXE-")
                            || name.starts_with("JAVAW.EXE-")
                            || name.starts_with("MINECRAFT");
                        if hit {
                            push_file_item(
                                &mut items,
                                &mut seen_files,
                                &prefetch,
                                &p,
                                "Prefetch 预读取",
                                "Windows 预读取缓存（删除通常需要管理员权限）",
                                false,
                            );
                        }
                    }
                }
                Err(e) => warnings.push(format!("读取 Prefetch 失败（可能需要管理员权限）: {e}")),
            }
        }
    }

    (items, warnings)
}
