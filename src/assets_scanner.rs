//! Minecraft Java 版语言与音频资产扫描模块。

use crate::models::{CategoryType, CleanOptions, McPaths, ScanItem};
use regex::Regex;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;
use walkdir::WalkDir;

const AUDIO_EXTS: &[&str] = &["ogg", "wav", "mp3", "mus"];

#[derive(Deserialize)]
struct AssetIndexFile {
    objects: Option<HashMap<String, AssetObjectMeta>>,
}

#[derive(Deserialize)]
struct AssetObjectMeta {
    hash: Option<String>,
    size: Option<u64>,
}

fn lang_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(?:assets/)?(?:[^/]+/)?lang/([^/]+)\.(json|lang)$").unwrap())
}

/// Minecraft 资产索引使用 SHA-1。严格校验可避免异常索引造成路径越界或字符串切片崩溃。
fn is_valid_asset_hash(hash: &str) -> bool {
    hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn audio_subcategory_label(sub: &str) -> &'static str {
    match sub {
        "music" => "背景音乐 (music)",
        "records" => "唱片音乐 (records)",
        "ambient" => "环境音效 (ambient)",
        "other" => "其他音效 (sounds)",
        "resourcepack" => "资源包松散音频",
        _ => "其他音频",
    }
}

fn classify_audio_virtual_path(vpath: &str) -> Option<&'static str> {
    let lower_raw = vpath.replace('\\', "/").to_lowercase();
    let lower = lower_raw.strip_prefix("assets/").unwrap_or(&lower_raw);
    if lower.ends_with("/sounds.json") || lower == "sounds.json" {
        return None;
    }
    let parts: Vec<&str> = lower.split('/').collect();
    let ext = Path::new(lower)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    if !AUDIO_EXTS.contains(&ext) {
        return None;
    }

    let is_in_sounds = parts.len() >= 3 && parts[1] == "sounds";
    let is_legacy_sound = parts.len() >= 2
        && matches!(
            parts[0],
            "sound" | "sound3" | "sounds" | "music" | "newmusic" | "records" | "streaming"
        );
    if !is_in_sounds && !is_legacy_sound {
        return None;
    }

    if lower.contains("/sounds/music/")
        || lower.starts_with("music/")
        || lower.starts_with("newmusic/")
        || lower.contains("/music/")
    {
        Some("music")
    } else if lower.contains("/sounds/records/")
        || lower.starts_with("records/")
        || lower.starts_with("streaming/")
        || lower.contains("/records/")
    {
        Some("records")
    } else if lower.contains("/sounds/ambient/") || lower.contains("/ambient/") {
        Some("ambient")
    } else {
        Some("other")
    }
}

fn normalize_keep_langs(raw_langs: &HashSet<String>) -> HashSet<String> {
    let mut keep_langs: HashSet<String> = HashSet::new();
    for raw in raw_langs {
        let norm = raw.trim().to_lowercase();
        if !norm.is_empty() {
            keep_langs.insert(norm.replace('-', "_"));
            keep_langs.insert(norm);
        }
    }
    keep_langs
}

/// 扫描语言与音频资产，返回 (items, detected_languages, warnings)。
pub fn scan_assets(
    paths: &McPaths,
    options: &CleanOptions,
) -> (Vec<ScanItem>, Vec<String>, Vec<String>) {
    scan_assets_with_mode(paths, options, true, true)
}

/// 按需扫描语言和/或音频资产（未启用的类别对应的 Hash 会受到保护，防止共享空文件等被误删）。
pub fn scan_assets_with_mode(
    paths: &McPaths,
    options: &CleanOptions,
    scan_languages: bool,
    scan_audio: bool,
) -> (Vec<ScanItem>, Vec<String>, Vec<String>) {
    let mut items = Vec::new();
    let mut warnings = Vec::new();
    let mut detected_langs_set = BTreeSet::new();

    let keep_langs = normalize_keep_langs(&options.keep_languages);

    if let Some(assets_dir) = paths.assets_dir.as_ref().filter(|d| d.is_dir()) {
        let indexes_dir = assets_dir.join("indexes");
        let objects_dir = assets_dir.join("objects");

        if indexes_dir.is_dir() && objects_dir.is_dir() {
            // 只保存可能清理的候选引用；其它引用仅记录受保护 Hash，避免为全部资源建立索引。
            // hash -> Vec<(index_name, virtual_path, size)>
            let mut hash_refs: BTreeMap<String, Vec<(String, String, u64)>> = BTreeMap::new();
            let mut protected_hashes: HashSet<String> = HashSet::new();

            let mut index_files: Vec<_> = fs::read_dir(&indexes_dir)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
                })
                .collect();
            index_files.sort();

            for index_file in index_files {
                let index_name = index_file
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("unknown.json")
                    .to_string();
                let raw = match fs::read_to_string(&index_file) {
                    Ok(s) => s,
                    Err(e) => {
                        warnings.push(format!("读取索引失败 {index_name}: {e}"));
                        continue;
                    }
                };
                let parsed: AssetIndexFile = match serde_json::from_str(&raw) {
                    Ok(v) => v,
                    Err(e) => {
                        warnings.push(format!("解析索引失败 {index_name}: {e}"));
                        continue;
                    }
                };

                let Some(objects) = parsed.objects else {
                    continue;
                };

                for (vpath, meta) in objects {
                    let obj_hash = meta.hash.unwrap_or_default().trim().to_lowercase();
                    if !is_valid_asset_hash(&obj_hash) {
                        continue;
                    }
                    let size = meta.size.unwrap_or(0);

                    if let Some(caps) = lang_regex().captures(&vpath) {
                        let lang_code = caps[1].to_lowercase();
                        detected_langs_set.insert(lang_code.clone());
                        if !scan_languages || keep_langs.contains(&lang_code) {
                            protected_hashes.insert(obj_hash);
                            continue;
                        }
                    } else if let Some(audio_cat) = classify_audio_virtual_path(&vpath) {
                        if !scan_audio || !options.audio_subcategories.contains(audio_cat) {
                            protected_hashes.insert(obj_hash);
                            continue;
                        }
                    } else {
                        // 普通资源会保护同一个物理对象，防止跨索引共享引用被误删。
                        protected_hashes.insert(obj_hash);
                        continue;
                    }

                    if !protected_hashes.contains(&obj_hash) {
                        hash_refs.entry(obj_hash).or_default().push((
                            index_name.clone(),
                            vpath,
                            size,
                        ));
                    }
                }
            }

            for (obj_hash, refs) in hash_refs {
                if protected_hashes.contains(&obj_hash) {
                    continue;
                }
                let obj_file = objects_dir.join(&obj_hash[..2]).join(&obj_hash);
                if !obj_file.is_file() {
                    continue;
                }

                let mut ref_classifications: Vec<(CategoryType, String, String)> = Vec::new();
                let mut all_deletable = true;

                for (index_name, vpath, _) in &refs {
                    if let Some(caps) = lang_regex().captures(vpath) {
                        let lang_code = caps[1].to_lowercase();
                        if !scan_languages || keep_langs.contains(&lang_code) {
                            all_deletable = false;
                            break;
                        }
                        ref_classifications.push((
                            CategoryType::Language,
                            lang_code,
                            format!("{index_name}: {vpath}"),
                        ));
                        continue;
                    }

                    if let Some(audio_cat) = classify_audio_virtual_path(vpath) {
                        if scan_audio && options.audio_subcategories.contains(audio_cat) {
                            ref_classifications.push((
                                CategoryType::Audio,
                                audio_cat.to_string(),
                                format!("{index_name}: {vpath}"),
                            ));
                            continue;
                        }
                    }

                    all_deletable = false;
                    break;
                }

                if !all_deletable || ref_classifications.is_empty() {
                    continue;
                }

                let actual_size = fs::metadata(&obj_file)
                    .map(|m| m.len())
                    .unwrap_or(refs[0].2);
                let (primary_kind, primary_sub, sample_ref) = &ref_classifications[0];
                let suffix_more = if ref_classifications.len() > 1 {
                    format!(" 等 {} 处", ref_classifications.len())
                } else {
                    String::new()
                };

                let mut meta = BTreeMap::new();
                meta.insert("hash".to_string(), obj_hash.clone());

                match primary_kind {
                    CategoryType::Language => {
                        let lang_codes: BTreeSet<String> = ref_classifications
                            .iter()
                            .filter(|(k, _, _)| *k == CategoryType::Language)
                            .map(|(_, s, _)| s.clone())
                            .collect();
                        let joined: Vec<String> = lang_codes.into_iter().collect();
                        let lang_str = joined.join(", ");
                        meta.insert("lang_codes".to_string(), lang_str.clone());

                        items.push(ScanItem {
                            path: obj_file,
                            category: CategoryType::Language,
                            sub_category: format!("语言 ({lang_str})"),
                            size: actual_size,
                            reason: format!("索引引用: {sample_ref}{suffix_more}"),
                            relative_label: format!(
                                "assets/objects/{}/{}...",
                                &obj_hash[..2],
                                &obj_hash[..12.min(obj_hash.len())]
                            ),
                            checked: true,
                            is_dir: false,
                            file_count: 1,
                            meta,
                        });
                    }
                    CategoryType::Audio => {
                        meta.insert("audio_sub".to_string(), primary_sub.clone());
                        items.push(ScanItem {
                            path: obj_file,
                            category: CategoryType::Audio,
                            sub_category: audio_subcategory_label(primary_sub).to_string(),
                            size: actual_size,
                            reason: format!("索引引用: {sample_ref}{suffix_more}"),
                            relative_label: format!(
                                "assets/objects/{}/{}...",
                                &obj_hash[..2],
                                &obj_hash[..12.min(obj_hash.len())]
                            ),
                            checked: true,
                            is_dir: false,
                            file_count: 1,
                            meta,
                        });
                    }
                    _ => {}
                }
            }
        } else {
            warnings.push(format!(
                "assets 目录缺少 indexes 或 objects 子目录: {}",
                assets_dir.display()
            ));
        }
    }

    if let Some(rp_dir) = paths.resourcepacks_dir.as_ref().filter(|d| d.is_dir()) {
        if (scan_languages && options.include_resourcepack_langs)
            || (scan_audio && options.include_resourcepack_audio)
        {
            scan_resourcepacks_dir(
                rp_dir,
                &keep_langs,
                options,
                scan_languages,
                scan_audio,
                &mut items,
                &mut detected_langs_set,
            );
        }
    }

    (items, detected_langs_set.into_iter().collect(), warnings)
}

/// 清理 `assets/indexes/*.json` 时被移除的单条记录（供备份还原时写回索引）。
#[derive(Debug, Clone)]
pub struct RemovedIndexEntry {
    /// 被修改的索引文件绝对路径
    pub index_file: String,
    /// 索引内的虚拟路径，例如 `minecraft/lang/fr_fr.json`
    pub vpath: String,
    pub hash: String,
    pub size: u64,
}

/// 清理 `assets/indexes/*.json` 中对应已删除语言对象的结果汇总。
#[derive(Debug, Clone, Default)]
pub struct IndexPruneReport {
    pub files_updated: usize,
    pub entries_removed: usize,
    pub warnings: Vec<String>,
    /// 本次被移除的具体条目（仅记录成功写入的索引文件中的条目）
    pub removed_entries: Vec<RemovedIndexEntry>,
}

/// 在物理语言对象文件被删除后，同步移除 `assets/indexes/*.json` 中对应的非保留语言条目。
///
/// 安全条件：仅移除同时满足以下条件的 `objects` 条目：
/// 1. 虚拟路径匹配语言文件正则，且语言代码不在 `keep_languages` 中；
/// 2. 对应的 Hash 属于本次已勾选且确实已从磁盘删除的 `Language` 条目；
/// 3. 物理对象文件 `assets/objects/<hh>/<hash>` 已不存在。
pub fn prune_deleted_languages_from_indexes(
    assets_dir: &Path,
    items: &[ScanItem],
    keep_languages: &HashSet<String>,
) -> IndexPruneReport {
    let mut report = IndexPruneReport::default();
    if !assets_dir.is_dir() {
        return report;
    }
    let indexes_dir = assets_dir.join("indexes");
    let objects_dir = assets_dir.join("objects");
    if !indexes_dir.is_dir() {
        return report;
    }

    let mut deleted_hashes: HashSet<String> = HashSet::new();
    for item in items {
        if !item.checked || item.category != CategoryType::Language {
            continue;
        }
        let Some(hash) = item.meta.get("hash") else {
            continue;
        };
        let obj_hash = hash.trim().to_lowercase();
        if !is_valid_asset_hash(&obj_hash) {
            continue;
        }
        // 只同步清理确实已从磁盘删除的语言对象（失败或跳过的文件仍保留索引条目）。
        if fs::symlink_metadata(&item.path).is_err() {
            deleted_hashes.insert(obj_hash);
        }
    }
    if deleted_hashes.is_empty() {
        return report;
    }

    let keep_langs = normalize_keep_langs(keep_languages);
    let mut index_files: Vec<_> = fs::read_dir(&indexes_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        })
        .collect();
    index_files.sort();

    for index_file in index_files {
        let index_name = index_file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown.json")
            .to_string();
        let raw = match fs::read_to_string(&index_file) {
            Ok(s) => s,
            Err(e) => {
                report.warnings.push(format!("读取索引失败 {index_name}: {e}"));
                continue;
            }
        };
        let mut root: serde_json::Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                report.warnings.push(format!("解析索引失败 {index_name}: {e}"));
                continue;
            }
        };
        let Some(objects) = root.get_mut("objects").and_then(|v| v.as_object_mut()) else {
            continue;
        };

        let mut removed_here = 0usize;
        let mut removed_here_entries: Vec<(String, String, u64)> = Vec::new();
        objects.retain(|vpath, meta| {
            let Some(caps) = lang_regex().captures(vpath) else {
                return true;
            };
            let lang_code = caps[1].to_lowercase();
            if keep_langs.contains(&lang_code) {
                return true;
            }
            let obj_hash = meta
                .get("hash")
                .and_then(|h| h.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if !is_valid_asset_hash(&obj_hash) || !deleted_hashes.contains(&obj_hash) {
                return true;
            }
            let obj_file = objects_dir.join(&obj_hash[..2]).join(&obj_hash);
            if obj_file.is_file() {
                return true;
            }
            let obj_size = meta.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
            removed_here += 1;
            removed_here_entries.push((vpath.clone(), obj_hash.clone(), obj_size));
            false
        });

        if removed_here == 0 {
            continue;
        }

        let serialized = match serde_json::to_string(&root) {
            Ok(s) => s,
            Err(e) => {
                report.warnings.push(format!("序列化索引失败 {index_name}: {e}"));
                continue;
            }
        };
        let tmp_path = index_file.with_file_name(format!("{index_name}.mc-cleaner.tmp"));
        if let Err(e) = fs::write(&tmp_path, serialized) {
            report
                .warnings
                .push(format!("写入临时索引失败 {index_name}: {e}"));
            continue;
        }
        if let Err(e) = fs::rename(&tmp_path, &index_file) {
            let _ = fs::remove_file(&tmp_path);
            report
                .warnings
                .push(format!("更新索引文件失败 {index_name}: {e}"));
            continue;
        }
        report.files_updated += 1;
        report.entries_removed += removed_here;
        let index_file_str = crate::models::plain_str(&index_file);
        for (vpath, hash, size) in removed_here_entries {
            report.removed_entries.push(RemovedIndexEntry {
                index_file: index_file_str.clone(),
                vpath,
                hash,
                size,
            });
        }
    }

    report
}

fn scan_resourcepacks_dir(
    resourcepacks_dir: &Path,
    keep_langs: &HashSet<String>,
    options: &CleanOptions,
    scan_languages: bool,
    scan_audio: bool,
    items: &mut Vec<ScanItem>,
    detected_langs_set: &mut BTreeSet<String>,
) {
    let Ok(packs) = fs::read_dir(resourcepacks_dir) else {
        return;
    };
    let rp_parent = resourcepacks_dir.parent().unwrap_or(resourcepacks_dir);

    for pack_entry in packs.flatten() {
        let pack_dir = pack_entry.path();
        if !pack_dir.is_dir() {
            continue;
        }
        let pack_name = pack_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown");
        let assets_sub = pack_dir.join("assets");
        if !assets_sub.is_dir() {
            continue;
        }
        let Ok(namespaces) = fs::read_dir(&assets_sub) else {
            continue;
        };

        for ns_entry in namespaces.flatten() {
            let ns_dir = ns_entry.path();
            if !ns_dir.is_dir() {
                continue;
            }
            let ns_name = ns_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("minecraft");

            if scan_languages && options.include_resourcepack_langs {
                let lang_dir = ns_dir.join("lang");
                if let Ok(files) = fs::read_dir(&lang_dir) {
                    for file_entry in files.flatten() {
                        let file = file_entry.path();
                        if !file.is_file() {
                            continue;
                        }
                        let ext = file
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_lowercase())
                            .unwrap_or_default();
                        if ext != "json" && ext != "lang" {
                            continue;
                        }
                        let lang_code = file
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                            .to_lowercase();
                        if lang_code.is_empty() {
                            continue;
                        }
                        detected_langs_set.insert(lang_code.clone());
                        if !keep_langs.contains(&lang_code) {
                            let size = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                            let rel = file
                                .strip_prefix(rp_parent)
                                .unwrap_or(&file)
                                .to_string_lossy()
                                .to_string();
                            let mut meta = BTreeMap::new();
                            meta.insert("lang_codes".to_string(), lang_code);
                            items.push(ScanItem {
                                path: file,
                                category: CategoryType::Language,
                                sub_category: "资源包语言".to_string(),
                                size,
                                reason: format!("资源包 {pack_name} ({ns_name}) 语言文件"),
                                relative_label: rel,
                                checked: true,
                                is_dir: false,
                                file_count: 1,
                                meta,
                            });
                        }
                    }
                }
            }

            if scan_audio && options.include_resourcepack_audio {
                let sounds_dir = ns_dir.join("sounds");
                if sounds_dir.is_dir() {
                    for entry in WalkDir::new(&sounds_dir).into_iter().flatten() {
                        let file = entry.path();
                        if !file.is_file() {
                            continue;
                        }
                        let ext = file
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_lowercase())
                            .unwrap_or_default();
                        if !AUDIO_EXTS.contains(&ext.as_str()) {
                            continue;
                        }
                        let size = fs::metadata(file).map(|m| m.len()).unwrap_or(0);
                        let rel = file
                            .strip_prefix(rp_parent)
                            .unwrap_or(file)
                            .to_string_lossy()
                            .to_string();
                        let mut meta = BTreeMap::new();
                        meta.insert("audio_sub".to_string(), "resourcepack".to_string());
                        items.push(ScanItem {
                            path: file.to_path_buf(),
                            category: CategoryType::Audio,
                            sub_category: audio_subcategory_label("resourcepack").to_string(),
                            size,
                            reason: format!("资源包 {pack_name} ({ns_name}) 音频文件"),
                            relative_label: rel,
                            checked: true,
                            is_dir: false,
                            file_count: 1,
                            meta,
                        });
                    }
                }
            }
        }
    }
}
