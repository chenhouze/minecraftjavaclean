//! 模组 config/ 目录扫描模块。
//!
//! 支持三类规则：
//! 1. ConfigSave：与 saves/ 现存存档不匹配的按存档生成的残留配置或数据文件
//! 2. ConfigMod ：mods/ 中已卸载模组的残留配置文件
//! 3. ConfigRisk：无法安全判断、误删可能造成数据丢失的「风险内容」。
//!    这类条目**只识别并列出，默认不勾选**，必须由用户手动勾选后才会被删除。

use crate::mod_inspector::{inspect_mods_dir, strip_jar_version};
use crate::models::{CategoryType, CleanOptions, McPaths, ModInfo, ScanItem};
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use walkdir::WalkDir;

const BUILTIN_LOADER_CONFIGS: &[&str] = &[
    "fml",
    "forge",
    "forge-client",
    "forge-common",
    "forge-server",
    "forgechunkloading",
    "neoforge",
    "neoforge-client",
    "neoforge-common",
    "neoforge-server",
    "fabric",
    "fabric_loader_dependencies",
    "quilt",
    "sponge",
    "mixin",
    "mixins",
    "splash",
    "minecraft",
    "defaultconfigs",
    "readme",
];

const KNOWN_SAVE_CONTAINER_NAMES: &[&str] = &[
    "sp",
    "singleplayer",
    "single_player",
    "single-player",
    "saves",
    "worlds",
    "world_data",
    "worlddata",
    "local_worlds",
    "save_data",
    "savedata",
    "per_world",
    "per-world",
    "perworld",
];

const RESERVED_NON_SAVE_NAMES: &[&str] = &[
    "default",
    "defaults",
    "global",
    "common",
    "client",
    "server",
    "mp",
    "multiplayer",
    "template",
    "templates",
    "backup",
    "backups",
    "cache",
    "temp",
    "tmp",
    "shared",
    "local",
    "data",
    "config",
    "readme",
];

/// 常见的通用模组子目录名：即便与某个存档恰好同名（如存档叫 "world"），
/// 也不能仅凭这一个目录把普通模组目录推断为「按存档划分的容器」。
const GENERIC_MOD_SUBDIR_NAMES: &[&str] = &[
    "world",
    "worlds",
    "nether",
    "the_nether",
    "end",
    "the_end",
    "overworld",
    "dimension",
    "dimensions",
    "datapacks",
    "resourcepacks",
    "structures",
    "schematics",
    "scripts",
    "lang",
    "assets",
    "textures",
    "models",
    "recipes",
    "loot_tables",
    "advancements",
    "tags",
    "biomes",
    "entities",
    "items",
    "blocks",
    "quests",
    "chapters",
    "groups",
    "profiles",
    "presets",
    "modules",
    "plugins",
    "addons",
    "logs",
    "debug",
    "screenshots",
    "custom",
    "general",
    "misc",
    "other",
    "test",
];

/// 目录/文件名中出现即视为「疑似存档数据」的标志。
const WORLD_MARKER_NAMES: &[&str] = &[
    "level.dat",
    "level.dat_old",
    "level.dat_mcr",
    "session.lock",
    "raids.dat",
    "region",
    "entities",
    "playerdata",
    "dimensions",
    "datapacks",
    "dim1",
    "dim-1",
];

/// 名称中包含这些关键字时视为「疑似与存档相关」。
const SAVE_KEYWORDS: &[&str] = &["save", "world", "level", "存档", "世界"];

/// 体积达到该阈值且归属不明的条目列为风险内容（20 MB）。
const LARGE_UNKNOWN_BYTES: u64 = 20 * 1024 * 1024;

/// 风险内容扫描的最大相对深度（config/ 往下 3 层）。
const RISK_MAX_DEPTH: usize = 3;

fn config_suffix_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:[-_.](?:client|common|server|startup|config|cfg|options|option|settings|setting|mixins|mixin|keybinds|keybind|compat|whitelist|blacklist|worldgen|hud|forge|fabric|neoforge|quilt|v?\d+(?:\.\d+)+))+$",
        )
        .unwrap()
    })
}

fn display_tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(?:\s*(?:\[[^\]]+\]|\([^)]+\)))+\s*$").unwrap())
}

fn clean_display_name(name: &str) -> String {
    display_tag_regex()
        .replace(name.trim(), "")
        .trim()
        .to_string()
}

fn norm_token(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn split_segments(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(['-', '_', '.', ' '])
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

fn entry_base_name(entry_name: &str, is_dir: bool) -> &str {
    if !is_dir && entry_name.contains('.') {
        Path::new(entry_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(entry_name)
    } else {
        entry_name
    }
}

fn dir_size_and_count(path: &Path) -> (u64, usize) {
    let mut total_size = 0u64;
    let mut count = 0usize;
    for entry in WalkDir::new(path).into_iter().flatten() {
        if entry.path().is_file() {
            count += 1;
            if let Ok(meta) = entry.metadata() {
                total_size += meta.len();
            }
        }
    }
    (total_size, count)
}

fn entry_size_and_count(path: &Path, is_dir: bool) -> (u64, usize) {
    if is_dir {
        dir_size_and_count(path)
    } else {
        (fs::metadata(path).map(|m| m.len()).unwrap_or(0), 1)
    }
}

fn jar_stem_of(source_file: &Path) -> String {
    let mut stem = source_file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    for sfx in [".jar.disabled", ".jar.bak", ".jar"] {
        if stem.to_lowercase().ends_with(sfx) {
            stem.truncate(stem.len() - sfx.len());
            break;
        }
    }
    stem
}

fn build_mod_match_tokens(mods: &[ModInfo]) -> HashSet<String> {
    let mut exact_norms = HashSet::new();

    for m in mods {
        let mod_id_l = m.mod_id.trim().to_lowercase();
        if !mod_id_l.is_empty() {
            exact_norms.insert(norm_token(&mod_id_l));
        }

        let disp_l = m.display_name.trim().to_lowercase();
        if !disp_l.is_empty() {
            exact_norms.insert(norm_token(&disp_l));
            let cleaned_disp = clean_display_name(&disp_l);
            if !cleaned_disp.is_empty() {
                exact_norms.insert(norm_token(&cleaned_disp));
            }
        }

        for alias in &m.aliases {
            let norm_alias = norm_token(alias);
            if !norm_alias.is_empty() {
                exact_norms.insert(norm_alias);
            }
        }

        let jar_stem = jar_stem_of(&m.source_file);
        let cleaned_stem = strip_jar_version(&jar_stem);
        exact_norms.insert(norm_token(&jar_stem));
        exact_norms.insert(norm_token(&cleaned_stem));
    }

    exact_norms.remove("");
    exact_norms
}

fn matches_installed_mod(entry_name: &str, is_dir: bool, exact_norms: &HashSet<String>) -> bool {
    let base = entry_base_name(entry_name, is_dir);
    let lower_base = base.to_lowercase();
    let stripped = config_suffix_regex().replace(&lower_base, "").to_string();

    for cand in [lower_base, stripped] {
        if cand.is_empty() {
            continue;
        }
        let norm = norm_token(&cand);
        if exact_norms.contains(&norm) {
            return true;
        }
    }

    false
}

/// 弱匹配：名称与某个已安装模组存在包含或分词命中关系，但没达到强匹配标准。
/// 这类条目可能是该模组的配置或衍生扩展配置，删除有风险，因此列为风险内容。
fn weak_mod_match(entry_name: &str, is_dir: bool, mods: &[ModInfo]) -> Option<String> {
    let base = entry_base_name(entry_name, is_dir);
    let norm = norm_token(base);
    if norm.len() < 4 {
        return None;
    }
    let entry_segs: HashSet<String> = split_segments(base).into_iter().collect();

    for m in mods {
        let label = || {
            if m.display_name.trim().is_empty() {
                m.mod_id.clone()
            } else {
                format!("{} ({})", m.display_name.trim(), m.mod_id.trim())
            }
        };

        // 对 3 字符及以上 mod_id / alias 做完整词段命中（如 jei_old_data 命中 jei，避免 chemistry 误命中 emi）
        for id_like in std::iter::once(m.mod_id.as_str())
            .chain(m.aliases.iter().map(String::as_str))
        {
            let id_l = id_like.trim().to_lowercase();
            if id_l.len() >= 3 && entry_segs.contains(&id_l) {
                return Some(label());
            }
        }

        let stem = jar_stem_of(&m.source_file);
        let mut cands = vec![
            m.mod_id.clone(),
            m.display_name.clone(),
            clean_display_name(&m.display_name),
            strip_jar_version(&stem),
        ];
        cands.extend(m.aliases.iter().cloned());

        for c in cands {
            let cn = norm_token(&c);
            if cn.len() < 4 || cn == norm {
                continue;
            }
            if norm.contains(&cn) || cn.contains(&norm) {
                return Some(label());
            }
        }
    }
    None
}

/// 存档扫描模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveScanMode {
    /// saves/ 存在且有存档：按存档名精确比对，命中即视为残留
    Match,
    /// saves/ 存在但一个存档都没有：按存档划分的数据全部无主，可直接删除
    NoSaves,
    /// saves/ 目录不存在：无法确认归属，列为风险内容，需手动确认
    SavesMissing,
}

fn is_generic_or_reserved_subdir(name_lower: &str) -> bool {
    RESERVED_NON_SAVE_NAMES.contains(&name_lower)
        || GENERIC_MOD_SUBDIR_NAMES.contains(&name_lower)
}

fn scan_orphaned_save_entries(
    config_dir: &Path,
    existing_saves: &HashSet<String>,
    whitelist_norms: &HashSet<String>,
    mode: SaveScanMode,
) -> (Vec<ScanItem>, HashSet<PathBuf>) {
    let mut items = Vec::new();
    let mut covered_paths = HashSet::new();
    let existing_saves_lower: HashSet<String> =
        existing_saves.iter().map(|s| s.to_lowercase()).collect();

    let mut candidate_containers: BTreeMap<PathBuf, String> = BTreeMap::new();

    if let Ok(root_entries) = fs::read_dir(config_dir) {
        for root_entry in root_entries.flatten() {
            let root_child = root_entry.path();
            if !root_child.is_dir() {
                continue;
            }

            let mut dirs_to_check = vec![root_child.clone()];
            for sub in WalkDir::new(&root_child).max_depth(4).into_iter().flatten() {
                let p = sub.path();
                if p.is_dir() && p != root_child {
                    if let Ok(rel) = p.strip_prefix(config_dir) {
                        if rel.components().count() <= 4 {
                            dirs_to_check.push(p.to_path_buf());
                        }
                    }
                }
            }

            for d in dirs_to_check {
                let d_name = d
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();
                let d_name_l = d_name.to_lowercase();
                if KNOWN_SAVE_CONTAINER_NAMES.contains(&d_name_l.as_str()) {
                    candidate_containers
                        .insert(d, format!("目录 '{d_name}' 为按存档划分的存储目录"));
                    continue;
                }

                if !existing_saves_lower.is_empty() {
                    if let Ok(children) = fs::read_dir(&d) {
                        let matched_children: Vec<(PathBuf, String)> = children
                            .flatten()
                            .filter(|c| c.path().is_dir())
                            .filter_map(|c| {
                                let name = c.file_name().to_str()?.to_string();
                                existing_saves_lower
                                    .contains(&name.to_lowercase())
                                    .then(|| (c.path(), name))
                            })
                            .collect();

                        if !matched_children.is_empty() {
                            let has_strong_match = matched_children.iter().any(|(cp, name)| {
                                !is_generic_or_reserved_subdir(&name.to_lowercase())
                                    || world_marker(cp).is_some()
                            });
                            let parent_looks_save_related = has_save_keyword(&d_name_l);

                            if has_strong_match
                                || matched_children.len() >= 2
                                || parent_looks_save_related
                            {
                                let matched_name = &matched_children[0].1;
                                candidate_containers.insert(
                                    d,
                                    format!("同级存在现存存档 '{matched_name}'"),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    let mut sorted_containers: Vec<(PathBuf, String)> = candidate_containers.into_iter().collect();
    sorted_containers.sort_by_key(|(p, _)| p.components().count());

    let container_set: HashSet<PathBuf> =
        sorted_containers.iter().map(|(p, _)| p.clone()).collect();
    let mut visited_entries: HashSet<PathBuf> = HashSet::new();
    let config_parent = config_dir.parent().unwrap_or(config_dir);

    for (container, reason_prefix) in sorted_containers {
        let container_name_l = container
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();
        let Ok(children_iter) = fs::read_dir(&container) else {
            continue;
        };
        let mut children: Vec<PathBuf> = children_iter.flatten().map(|e| e.path()).collect();
        children.sort();

        for child in children {
            if visited_entries.contains(&child) || container_set.contains(&child) {
                continue;
            }
            let is_dir = child.is_dir();
            let child_name = child
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            let stem_or_name = if is_dir {
                child_name.clone()
            } else {
                child
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&child_name)
                    .to_string()
            };
            let lower_key = stem_or_name.to_lowercase();

            if RESERVED_NON_SAVE_NAMES.contains(&lower_key.as_str()) {
                continue;
            }
            if whitelist_norms.contains(&norm_token(&child_name))
                || whitelist_norms.contains(&norm_token(&stem_or_name))
            {
                continue;
            }
            if existing_saves_lower.contains(&lower_key) {
                continue;
            }
            if !is_dir && !KNOWN_SAVE_CONTAINER_NAMES.contains(&container_name_l.as_str()) {
                continue;
            }

            visited_entries.insert(child.clone());
            let (size, fcount) = entry_size_and_count(&child, is_dir);
            let rel = child
                .strip_prefix(config_parent)
                .unwrap_or(&child)
                .to_string_lossy()
                .to_string();

            let (category, sub_category, checked, reason) = match mode {
                SaveScanMode::Match => {
                    if let Some(near_save) = near_save_match(&stem_or_name, existing_saves) {
                        (
                            CategoryType::ConfigRisk,
                            "风险：与现存存档同名近似".to_string(),
                            false,
                            format!(
                                "与现存存档 '{near_save}' 名称高度相似，可能就是该存档的数据，删除前请手动确认"
                            ),
                        )
                    } else {
                        (
                            CategoryType::ConfigSave,
                            "非现存存档配置/数据".to_string(),
                            true,
                            format!("{reason_prefix}，但 '{stem_or_name}' 不在 saves/ 中"),
                        )
                    }
                }
                SaveScanMode::NoSaves => (
                    CategoryType::ConfigSave,
                    "无存档时的存档数据残留".to_string(),
                    true,
                    format!(
                        "saves/ 中没有任何存档，config 中按存档划分的数据 '{stem_or_name}' 已无主"
                    ),
                ),
                SaveScanMode::SavesMissing => (
                    CategoryType::ConfigRisk,
                    "风险：saves/ 目录缺失".to_string(),
                    false,
                    format!(
                        "未找到 saves/ 目录，无法确认 '{stem_or_name}' 是否属于现存存档，请手动确认后再删除"
                    ),
                ),
            };

            let mut meta = BTreeMap::new();
            meta.insert("save_name".to_string(), stem_or_name.clone());

            items.push(ScanItem {
                path: child.clone(),
                category,
                sub_category,
                size,
                reason,
                relative_label: rel,
                checked,
                is_dir,
                file_count: fcount,
                meta,
            });
            covered_paths.insert(child);
        }
    }

    (items, covered_paths)
}

/// 判断条目内部是否带有存档数据特征（level.dat / region / *.mca 等）。
fn world_marker(path: &Path) -> Option<String> {
    if path.is_file() {
        let name = path.file_name()?.to_str()?.to_lowercase();
        if matches!(
            name.as_str(),
            "level.dat" | "level.dat_old" | "level.dat_mcr" | "session.lock"
        ) {
            return Some(name);
        }
        return None;
    }

    if let Ok(rd) = fs::read_dir(path) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if WORLD_MARKER_NAMES.contains(&name.as_str()) {
                return Some(name);
            }
            if e.path().is_file() && name.ends_with(".mca") {
                return Some(name);
            }
        }
    }

    // 再往下一层找一次（常见结构：<容器>/<存档名>/level.dat）
    for e in WalkDir::new(path).max_depth(2).into_iter().flatten() {
        if e.path().is_file() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if matches!(
                name.as_str(),
                "level.dat" | "level.dat_old" | "level.dat_mcr" | "session.lock"
            ) || name.ends_with(".mca")
            {
                return Some(name);
            }
        }
    }
    None
}

/// 与现存存档名称近似（忽略大小写与分隔符后相同），但字面不同。
fn near_save_match(stem: &str, existing_saves: &HashSet<String>) -> Option<String> {
    let norm = norm_token(stem);
    if norm.is_empty() {
        return None;
    }
    for s in existing_saves {
        if s.eq_ignore_ascii_case(stem) {
            continue;
        }
        if norm_token(s) == norm {
            return Some(s.clone());
        }
    }
    None
}

fn has_save_keyword(name: &str) -> bool {
    let l = name.to_lowercase();
    SAVE_KEYWORDS.iter().any(|k| l.contains(k))
}

/// 判定一个 config 条目是否属于「风险内容」，返回 (分类, 判定依据)。
/// 风险内容只识别列出，必须由用户手动勾选后才会删除。
fn classify_risk(
    path: &Path,
    name: &str,
    stem: &str,
    is_dir: bool,
    existing_saves: &HashSet<String>,
    mods: &[ModInfo],
) -> Option<(String, String)> {
    // 规则 1：内部带存档数据特征
    if let Some(marker) = world_marker(path) {
        return Some((
            "风险：疑似存档数据".to_string(),
            format!("内部包含存档特征 '{marker}'，可能是被移动/备份的存档数据，删除前请手动确认"),
        ));
    }

    // 规则 2：与现存存档名称近似
    if let Some(save) = near_save_match(stem, existing_saves) {
        return Some((
            "风险：与现存存档同名近似".to_string(),
            format!("与现存存档 '{save}' 名称高度相似，可能就是该存档的数据，删除前请手动确认"),
        ));
    }

    // 规则 3：与已安装模组弱匹配
    if let Some(m) = weak_mod_match(name, is_dir, mods) {
        return Some((
            "风险：可能属于已安装模组".to_string(),
            format!("名称与已安装模组 {m} 相关，删除可能导致该模组恢复默认配置"),
        ));
    }

    // 规则 4：名称疑似存档相关
    if has_save_keyword(name) {
        return Some((
            "风险：名称疑似存档相关".to_string(),
            "名称包含 save/world/level 等关键字，但不在已识别的存档容器内，删除前请手动确认"
                .to_string(),
        ));
    }

    // 规则 5：体积较大且归属不明
    if is_dir {
        let (size, _) = dir_size_and_count(path);
        if size >= LARGE_UNKNOWN_BYTES {
            return Some((
                "风险：大体积未知数据".to_string(),
                format!(
                    "体积 {} 且无法确认归属（既不匹配已安装模组也不是已知存档容器），删除前请手动确认",
                    crate::models::format_size(size)
                ),
            ));
        }
    }

    None
}

fn is_covered(path: &Path, covered: &HashSet<PathBuf>) -> bool {
    covered
        .iter()
        .any(|c| c == path || c.starts_with(path) || path.starts_with(c))
}

/// 扫描 config/ 中的风险内容：只列出，默认不勾选。
fn scan_risk_entries(
    config_dir: &Path,
    existing_saves: &HashSet<String>,
    mods: &[ModInfo],
    whitelist_norms: &HashSet<String>,
    builtin_norms: &HashSet<String>,
    covered: &HashSet<PathBuf>,
    mods_dir_missing: bool,
) -> Vec<ScanItem> {
    let config_parent = config_dir.parent().unwrap_or(config_dir);
    let exact_norms = build_mod_match_tokens(mods);

    // 顶层条目若属于内置加载器 / 白名单 / 已安装模组，则整棵子树都不算风险
    let mut kept_top_level: HashSet<PathBuf> = HashSet::new();
    if let Ok(rd) = fs::read_dir(config_dir) {
        for e in rd.flatten() {
            let p = e.path();
            let is_dir = p.is_dir();
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            if name.starts_with('.') || name.eq_ignore_ascii_case("desktop.ini") {
                kept_top_level.insert(p);
                continue;
            }
            let base = entry_base_name(&name, is_dir);
            let base_norm = norm_token(base);
            let full_norm = norm_token(&name);
            if builtin_norms.contains(&base_norm)
                || builtin_norms.contains(&full_norm)
                || whitelist_norms.contains(&base_norm)
                || whitelist_norms.contains(&full_norm)
            {
                kept_top_level.insert(p);
                continue;
            }
            if matches_installed_mod(&name, is_dir, &exact_norms) {
                kept_top_level.insert(p);
            }
        }
    }

    let mut hits: BTreeMap<PathBuf, (String, String)> = BTreeMap::new();

    for entry in WalkDir::new(config_dir)
        .min_depth(1)
        .max_depth(RISK_MAX_DEPTH)
        .into_iter()
        .flatten()
    {
        let path = entry.path().to_path_buf();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if name.starts_with('.') || name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        if kept_top_level.iter().any(|k| path.starts_with(k)) {
            continue;
        }
        if is_covered(&path, covered) {
            continue;
        }
        // 按存档划分的容器目录本身由存档扫描负责
        if KNOWN_SAVE_CONTAINER_NAMES.contains(&name.to_lowercase().as_str()) {
            continue;
        }

        let is_dir = path.is_dir();
        let stem = entry_base_name(&name, is_dir).to_string();

        if let Some(hit) = classify_risk(&path, &name, &stem, is_dir, existing_saves, mods) {
            hits.insert(path.clone(), hit);
            continue;
        }

        // 规则 6：mods/ 缺失时，顶层条目归属完全无法判断
        if mods_dir_missing && path.parent() == Some(config_dir) {
            hits.insert(
                path.clone(),
                (
                    "风险：mods/ 目录缺失".to_string(),
                    "未找到 mods/ 目录，无法判断该配置属于哪个模组，删除前请手动确认".to_string(),
                ),
            );
        }
    }

    // 去掉被已命中的上级目录覆盖的子条目，避免重复与嵌套删除
    let hit_paths: Vec<PathBuf> = hits.keys().cloned().collect();
    let mut items = Vec::new();
    for (path, (sub, reason)) in hits {
        if hit_paths.iter().any(|p| p != &path && path.starts_with(p)) {
            continue;
        }
        let is_dir = path.is_dir();
        let (size, fcount) = entry_size_and_count(&path, is_dir);
        let rel = path
            .strip_prefix(config_parent)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();

        let mut meta = BTreeMap::new();
        meta.insert(
            "config_entry".to_string(),
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string(),
        );

        items.push(ScanItem {
            path,
            category: CategoryType::ConfigRisk,
            sub_category: sub,
            size,
            reason,
            relative_label: rel,
            checked: false, // 风险内容：必须手动勾选
            is_dir,
            file_count: fcount,
            meta,
        });
    }

    items
}

/// 扫描模组 config/ 目录下的非存档列表文件、已卸载模组残留配置与风险内容。
pub fn scan_configs(
    paths: &McPaths,
    options: &CleanOptions,
) -> (Vec<ScanItem>, Vec<String>, Vec<ModInfo>, Vec<String>) {
    let mut items = Vec::new();
    let mut warnings = Vec::new();

    // 1. 收集现存存档列表
    let mut detected_saves = Vec::new();
    let saves_dir_exists = paths.saves_dir.as_ref().is_some_and(|d| d.is_dir());
    if saves_dir_exists {
        if let Some(saves_dir) = paths.saves_dir.as_ref() {
            if let Ok(entries) = fs::read_dir(saves_dir) {
                for entry in entries.flatten() {
                    if entry.path().is_dir() {
                        if let Some(name) = entry.file_name().to_str() {
                            if !name.starts_with('.') {
                                detected_saves.push(name.to_string());
                            }
                        }
                    }
                }
            }
        }
        detected_saves.sort_by_key(|s| s.to_lowercase());
    } else if options.scan_config_orphaned_saves {
        warnings.push(
            "未找到 saves/ 目录：config 中按存档划分的数据已列为「风险内容」，需手动确认后再删除。"
                .to_string(),
        );
    }
    if saves_dir_exists && detected_saves.is_empty() && options.scan_config_orphaned_saves {
        warnings.push(
            "saves/ 目录中没有任何存档：config 中按存档划分的数据将被视为无主残留并默认勾选。"
                .to_string(),
        );
    }

    // 2. 收集已安装模组列表
    let mut detected_mods = Vec::new();
    let mods_dir_exists = paths.mods_dir.as_ref().is_some_and(|d| d.is_dir());
    if mods_dir_exists {
        if let Some(mods_dir) = paths.mods_dir.as_ref() {
            let (mods, mod_warnings) =
                inspect_mods_dir(mods_dir, options.treat_disabled_mods_as_installed);
            detected_mods = mods;
            warnings.extend(mod_warnings);
        }
    } else if options.scan_config_orphaned_mods {
        warnings.push("未找到 mods/ 目录，已跳过已卸载模组配置扫描。".to_string());
    }

    let Some(config_dir) = paths.config_dir.as_ref().filter(|d| d.is_dir()) else {
        return (items, detected_saves, detected_mods, warnings);
    };

    let whitelist_norms: HashSet<String> = options
        .config_whitelist
        .iter()
        .map(|w| norm_token(w))
        .filter(|w| !w.is_empty())
        .collect();
    let builtin_norms: HashSet<String> = BUILTIN_LOADER_CONFIGS
        .iter()
        .map(|b| norm_token(b))
        .collect();

    let mut covered_paths: HashSet<PathBuf> = HashSet::new();

    // 3. 扫描非现存存档的 config 数据
    if options.scan_config_orphaned_saves {
        let mode = if !saves_dir_exists {
            SaveScanMode::SavesMissing
        } else if detected_saves.is_empty() {
            SaveScanMode::NoSaves
        } else {
            SaveScanMode::Match
        };

        if mode != SaveScanMode::SavesMissing || options.scan_config_risk {
            let saves_set: HashSet<String> = detected_saves.iter().cloned().collect();
            let (save_items, covered) =
                scan_orphaned_save_entries(config_dir, &saves_set, &whitelist_norms, mode);
            items.extend(save_items);
            covered_paths.extend(covered);
        }
    }

    // 4. 扫描已卸载模组的残留 config（顶层条目）
    if options.scan_config_orphaned_mods && mods_dir_exists {
        if detected_mods.is_empty() {
            warnings
                .push("mods/ 目录中未检测到任何模组 JAR，请谨慎确认 config/ 清理项。".to_string());
        }

        let exact_norms = build_mod_match_tokens(&detected_mods);
        let config_parent = config_dir.parent().unwrap_or(config_dir);

        if let Ok(entries_iter) = fs::read_dir(config_dir) {
            let mut entries: Vec<PathBuf> = entries_iter.flatten().map(|e| e.path()).collect();
            entries.sort();

            for entry in entries {
                let entry_name = entry
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();
                if entry_name.starts_with('.') || entry_name.eq_ignore_ascii_case("desktop.ini") {
                    continue;
                }

                let is_dir = entry.is_dir();
                let base = entry_base_name(&entry_name, is_dir);
                let base_norm = norm_token(base);
                let full_norm = norm_token(&entry_name);

                if builtin_norms.contains(&base_norm) || builtin_norms.contains(&full_norm) {
                    continue;
                }
                if whitelist_norms.contains(&base_norm) || whitelist_norms.contains(&full_norm) {
                    continue;
                }
                if matches_installed_mod(&entry_name, is_dir, &exact_norms) {
                    continue;
                }

                if covered_paths
                    .iter()
                    .any(|p| *p == entry || p.starts_with(&entry))
                {
                    continue;
                }

                // 风险内容：不自动删除，只列出，必须由用户手动勾选
                if options.scan_config_risk {
                    let saves_set: HashSet<String> = detected_saves.iter().cloned().collect();
                    if let Some((sub, reason)) = classify_risk(
                        &entry,
                        &entry_name,
                        base,
                        is_dir,
                        &saves_set,
                        &detected_mods,
                    ) {
                        let (size, fcount) = entry_size_and_count(&entry, is_dir);
                        let rel = entry
                            .strip_prefix(config_parent)
                            .unwrap_or(&entry)
                            .to_string_lossy()
                            .to_string();
                        let mut meta = BTreeMap::new();
                        meta.insert("config_entry".to_string(), entry_name.clone());
                        items.push(ScanItem {
                            path: entry.clone(),
                            category: CategoryType::ConfigRisk,
                            sub_category: sub,
                            size,
                            reason,
                            relative_label: rel,
                            checked: false,
                            is_dir,
                            file_count: fcount,
                            meta,
                        });
                        covered_paths.insert(entry);
                        continue;
                    }
                }

                let (size, fcount) = entry_size_and_count(&entry, is_dir);
                let rel = entry
                    .strip_prefix(config_parent)
                    .unwrap_or(&entry)
                    .to_string_lossy()
                    .to_string();

                let mut meta = BTreeMap::new();
                meta.insert("config_entry".to_string(), entry_name.clone());

                items.push(ScanItem {
                    path: entry.clone(),
                    category: CategoryType::ConfigMod,
                    sub_category: "已卸载模组残留配置".to_string(),
                    size,
                    reason: format!("mods/ 中未找到与 '{entry_name}' 匹配的已安装模组"),
                    relative_label: rel,
                    checked: true,
                    is_dir,
                    file_count: fcount,
                    meta,
                });
                covered_paths.insert(entry);
            }
        }
    }

    // 5. 扫描风险内容（只列出，默认不勾选）
    if options.scan_config_risk {
        let saves_set: HashSet<String> = detected_saves.iter().cloned().collect();
        let risk_items = scan_risk_entries(
            config_dir,
            &saves_set,
            &detected_mods,
            &whitelist_norms,
            &builtin_norms,
            &covered_paths,
            !mods_dir_exists,
        );
        items.extend(risk_items);
    }

    (items, detected_saves, detected_mods, warnings)
}
