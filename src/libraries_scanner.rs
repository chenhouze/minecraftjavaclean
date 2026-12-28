//! 依赖库（`libraries/`）无用文件扫描模块。
//!
//! 判定依据：遍历所有已安装版本的 JSON（含 `inheritsFrom` 继承链），
//! 收集它们引用的依赖库文件；`libraries/` 下未被任何版本引用的 `.jar` 即视为无用。
//!
//! 安全边界：
//! - **保护前缀白名单**：启动器运行时动态注入的库（如 PCL2 的 `-javaagent`
//!   `org/glavo/lwjgl-unsafe-agent/`）不会出现在版本 JSON 里，删掉会导致启动失败，
//!   因此按前缀整体保护，绝不列出、绝不删除；
//! - 找不到任何版本 JSON、或所有版本 JSON 都没提取到依赖库引用时，不产生任何条目；
//! - 存在无法读取 / 解析的版本 JSON、或继承链断裂时，所有条目默认不勾选，需人工确认；
//! - 非 JAR 的附属文件（`.pom` / `.sha1` / `.json` 等）默认不勾选；
//! - 只扫描 `libraries/`，绝不触碰 `versions/`、`mods/`、`saves/`、`assets/`。

use crate::launch_script::{library_dirs, maven_to_path, versions_roots};
use crate::models::{CategoryType, McPaths, ScanItem};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// 默认保护前缀（相对于 `libraries/`，`/` 分隔，大小写不敏感）。
///
/// 这些库由启动器在运行时动态注入，不会出现在版本 JSON 的 `libraries` 列表里，
/// 一旦被删会导致启动失败。遇到新的误删项，只需在界面里追加一条前缀。
pub const DEFAULT_PROTECTED_PREFIXES: &[&str] = &["org/glavo/lwjgl-unsafe-agent/"];

/// 下载残留扩展名：可以直接删除。
const JUNK_EXTS: &[&str] = &[
    "part",
    "lastupdated",
    "tmp",
    "temp",
    "download",
    "crdownload",
    "partial",
];

fn normalize(rel: &str) -> String {
    rel.replace('\\', "/")
        .trim_start_matches('/')
        .to_lowercase()
}

/// 规范化保护前缀：统一分隔符、去掉前导分隔符、补尾斜杠、转小写。
pub fn normalize_prefix(prefix: &str) -> Option<String> {
    let p = prefix.trim().replace('\\', "/");
    let p = p.trim_start_matches('/');
    if p.is_empty() {
        return None;
    }
    let mut out = p.to_lowercase();
    if !out.ends_with('/') {
        out.push('/');
    }
    Some(out)
}

/// 默认保护前缀（已规范化）。
pub fn default_protected_prefixes() -> Vec<String> {
    DEFAULT_PROTECTED_PREFIXES
        .iter()
        .filter_map(|p| normalize_prefix(p))
        .collect()
}

/// 该相对路径是否落在保护前缀内。
pub fn is_protected(rel: &str, prefixes: &[String]) -> bool {
    let n = normalize(rel);
    prefixes
        .iter()
        .filter_map(|p| normalize_prefix(p))
        .any(|p| n.starts_with(&p))
}

fn rel_label(base: &Path, path: &Path) -> String {
    let rel = path
        .strip_prefix(base)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    format!("libraries/{rel}")
}

fn ext_lower(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase()
}

/// 该文件是否默认勾选（附属文件保守处理，默认不勾选）。
fn deletable_by_default(path: &Path) -> bool {
    let ext = ext_lower(path);
    ext == "jar" || JUNK_EXTS.contains(&ext.as_str())
}

/// 深度收集 JSON 中所有 `path` 字段的字符串值（宁可多保护，不可漏判）。
fn collect_path_values(value: &Value, out: &mut HashSet<String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if k == "path" {
                    if let Some(s) = v.as_str() {
                        out.insert(normalize(s));
                    }
                }
                collect_path_values(v, out);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_path_values(v, out);
            }
        }
        _ => {}
    }
}

/// 收集一个库条目可能对应的所有相对路径。
fn library_candidates(lib: &Value, out: &mut HashSet<String>) {
    collect_path_values(lib, out);

    let Some(name) = lib.get("name").and_then(|n| n.as_str()) else {
        return;
    };
    if let Some(p) = maven_to_path(name, None) {
        out.insert(normalize(&p));
    }

    // 旧式 natives：{ "natives": { "windows": "natives-windows-${arch}" } }
    if let Some(natives) = lib.get("natives").and_then(|n| n.as_object()) {
        for cls in natives.values() {
            if let Some(cls) = cls.as_str() {
                for arch in ["64", "32"] {
                    let c = cls.replace("${arch}", arch);
                    if let Some(p) = maven_to_path(name, Some(&c)) {
                        out.insert(normalize(&p));
                    }
                }
            }
        }
    }

    // downloads.classifiers 里的每个分类器
    if let Some(classifiers) = lib
        .get("downloads")
        .and_then(|d| d.get("classifiers"))
        .and_then(|c| c.as_object())
    {
        for cls in classifiers.keys() {
            if let Some(p) = maven_to_path(name, Some(cls)) {
                out.insert(normalize(&p));
            }
        }
    }
}

/// 读取一个版本 JSON 及其继承链，把引用的依赖库路径写入 `referenced`。
///
/// 返回 `false` 表示继承链断裂（父版本 JSON 缺失），调用方应转为保守模式。
fn collect_version_refs(
    roots: &[PathBuf],
    version: &str,
    referenced: &mut HashSet<String>,
    warnings: &mut Vec<String>,
    failed: &mut usize,
    broken_chains: &mut HashSet<String>,
) {
    let mut current = Some(version.to_string());
    let mut seen: HashSet<String> = HashSet::new();

    while let Some(ver) = current {
        if !seen.insert(ver.to_lowercase()) {
            break;
        }
        let json_path = roots
            .iter()
            .map(|r| r.join(&ver).join(format!("{ver}.json")))
            .find(|p| p.is_file());
        let Some(json_path) = json_path else {
            // 与参考实现一致：父版本 JSON 缺失时明确告警，并转保守模式
            if ver != version {
                warnings.push(format!(
                    "版本 {version} 的父版本 {ver} 缺少 JSON，依赖库判定可能不准确。"
                ));
                broken_chains.insert(version.to_string());
            } else {
                warnings.push(format!("继承链中断：未找到版本 {ver} 的 JSON"));
            }
            break;
        };
        let Ok(raw) = fs::read_to_string(&json_path) else {
            *failed += 1;
            warnings.push(format!("无法读取版本 JSON：{}", json_path.display()));
            break;
        };
        let Ok(json) = serde_json::from_str::<Value>(&raw) else {
            *failed += 1;
            warnings.push(format!("版本 JSON 解析失败：{}", json_path.display()));
            break;
        };

        // 整个文档里的 path 字段都视为被引用（保守）
        collect_path_values(&json, referenced);
        if let Some(libs) = json.get("libraries").and_then(|l| l.as_array()) {
            for lib in libs {
                library_candidates(lib, referenced);
            }
        }

        current = json
            .get("inheritsFrom")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
    }
}

/// 扫描 `libraries/` 下未被任何已安装版本引用的文件，返回 (items, warnings)。
///
/// `protected` 为保护前缀列表（相对 `libraries/`），命中者绝不列出。
pub fn scan_libraries(paths: &McPaths, protected: &[String]) -> (Vec<ScanItem>, Vec<String>) {
    let mut warnings: Vec<String> = Vec::new();
    let roots = versions_roots(paths);
    let lib_dirs = library_dirs(paths, &roots);
    let protected: Vec<String> = protected.to_vec();

    if lib_dirs.is_empty() {
        warnings.push("未找到 libraries 目录，已跳过依赖库扫描。".to_string());
        return (Vec::new(), warnings);
    }

    // ---- 收集所有版本引用的依赖库 ----
    let mut referenced: HashSet<String> = HashSet::new();
    let mut version_count = 0usize;
    let mut failed = 0usize;
    let mut broken_chains: HashSet<String> = HashSet::new();

    for root in &roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !dir.join(format!("{name}.json")).is_file() {
                continue;
            }
            version_count += 1;
            collect_version_refs(
                &roots,
                name,
                &mut referenced,
                &mut warnings,
                &mut failed,
                &mut broken_chains,
            );
        }
    }

    if version_count == 0 {
        warnings.push(
            "未找到任何版本 JSON，无法判断依赖库是否被引用，已跳过依赖库扫描。".to_string(),
        );
        return (Vec::new(), warnings);
    }
    if referenced.is_empty() {
        warnings.push(
            "未能从任何版本 JSON 中提取到依赖库引用，为避免误删已跳过依赖库清理。".to_string(),
        );
        return (Vec::new(), warnings);
    }

    // 只有「所有版本都完整解析且继承链完整」时才允许默认勾选
    let conservative = failed > 0 || !broken_chains.is_empty();
    if failed > 0 {
        warnings.push(format!(
            "有 {failed} 个版本 JSON 无法读取或解析：依赖库条目默认不勾选，请人工确认后再删除。"
        ));
    }
    if !broken_chains.is_empty() {
        warnings.push(format!(
            "有 {} 个版本的继承链不完整：依赖库条目默认不勾选，请人工确认后再删除。",
            broken_chains.len()
        ));
    }

    // ---- 找出未被引用的文件 ----
    let mut items: Vec<ScanItem> = Vec::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut protected_count = 0usize;

    for lib_dir in &lib_dirs {
        // 按父目录分组：整目录都未被引用时合并成一个目录条目
        let mut groups: BTreeMap<PathBuf, Vec<(PathBuf, bool, u64)>> = BTreeMap::new();
        for entry in WalkDir::new(lib_dir)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path().to_path_buf();
            let Ok(rel) = path.strip_prefix(lib_dir) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");

            // 白名单保护：整体跳过，既不算引用也不算候选
            if is_protected(&rel_str, &protected) {
                protected_count += 1;
                continue;
            }

            let is_referenced = referenced.contains(&normalize(&rel_str));
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let parent = path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| lib_dir.clone());
            groups.entry(parent).or_default().push((path, is_referenced, size));
        }

        for (dir, files) in groups {
            let orphans: Vec<&(PathBuf, bool, u64)> =
                files.iter().filter(|(_, is_ref, _)| !*is_ref).collect();
            if orphans.is_empty() {
                continue;
            }

            let all_orphan = orphans.len() == files.len();
            if all_orphan && files.len() > 1 {
                if !seen_paths.insert(dir.clone()) {
                    continue;
                }
                let size: u64 = files.iter().map(|(_, _, s)| *s).sum();
                let all_default = files.iter().all(|(p, _, _)| deletable_by_default(p));
                items.push(ScanItem {
                    path: dir.clone(),
                    category: CategoryType::Library,
                    sub_category: "未被引用的依赖目录".to_string(),
                    size,
                    reason: format!(
                        "该目录下 {} 个文件均未被任何已安装版本引用",
                        files.len()
                    ),
                    relative_label: rel_label(lib_dir, &dir),
                    checked: !conservative && all_default,
                    is_dir: true,
                    file_count: files.len(),
                    meta: BTreeMap::new(),
                });
                continue;
            }

            for (path, _, size) in orphans {
                if !seen_paths.insert(path.clone()) {
                    continue;
                }
                let ext = ext_lower(path);
                let (sub_category, reason, default_checked) = if JUNK_EXTS.contains(&ext.as_str()) {
                    (
                        "下载残留".to_string(),
                        format!("未完成的下载残留（.{ext}）"),
                        true,
                    )
                } else if ext == "jar" {
                    (
                        "未被引用的依赖库".to_string(),
                        "未被任何已安装版本的 JSON 引用".to_string(),
                        true,
                    )
                } else {
                    (
                        "非 JAR 附属文件".to_string(),
                        format!("未被引用的附属文件（.{ext}），删除后启动器可能需要重新下载"),
                        false,
                    )
                };

                items.push(ScanItem {
                    path: path.clone(),
                    category: CategoryType::Library,
                    sub_category,
                    size: *size,
                    reason,
                    relative_label: rel_label(lib_dir, path),
                    checked: !conservative && default_checked,
                    is_dir: false,
                    file_count: 1,
                    meta: BTreeMap::new(),
                });
            }
        }
    }

    items.sort_by(|a, b| a.relative_label.cmp(&b.relative_label));
    if protected_count > 0 {
        warnings.push(format!(
            "已按保护白名单跳过 {protected_count} 个依赖库文件（启动器注入的 agent 等，删除会导致启动失败）。"
        ));
    }
    (items, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_paths(root: &Path) -> McPaths {
        McPaths {
            instance_dir: root.to_path_buf(),
            mc_root: root.to_path_buf(),
            assets_dir: None,
            saves_dir: None,
            mods_dir: None,
            config_dir: None,
            resourcepacks_dir: None,
            is_version_isolated: false,
            version_name: None,
        }
    }

    #[test]
    fn candidates_cover_maven_natives_and_classifiers() {
        let mut out = HashSet::new();
        let lib = json!({
            "name": "org.lwjgl:lwjgl:3.3.1",
            "downloads": {
                "artifact": { "path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar" },
                "classifiers": {
                    "natives-windows": { "path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-windows.jar" }
                }
            },
            "natives": { "windows": "natives-windows-${arch}" }
        });
        library_candidates(&lib, &mut out);
        assert!(out.contains("org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar"));
        assert!(out.contains("org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-windows.jar"));
        assert!(out.contains("org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-windows-64.jar"));
    }

    #[test]
    fn junk_and_jar_default_checked_but_sidecars_not() {
        assert!(deletable_by_default(Path::new("a.jar")));
        assert!(deletable_by_default(Path::new("a.jar.part")));
        assert!(!deletable_by_default(Path::new("a.pom")));
        assert!(!deletable_by_default(Path::new("a.sha1")));
    }

    #[test]
    fn no_version_json_means_no_items() {
        let dir = tempfile::tempdir().unwrap();
        let libs = dir.path().join("libraries").join("org/example/lib/1.0");
        fs::create_dir_all(&libs).unwrap();
        fs::write(libs.join("lib-1.0.jar"), b"x").unwrap();

        let (items, warnings) = scan_libraries(&temp_paths(dir.path()), &default_protected_prefixes());
        assert!(items.is_empty());
        assert!(warnings.iter().any(|w| w.contains("未找到任何版本 JSON")));
    }

    #[test]
    fn protected_prefix_matching() {
        let prefixes = default_protected_prefixes();
        assert!(is_protected(
            "org/glavo/lwjgl-unsafe-agent/1.0/agent.jar",
            &prefixes
        ));
        // 大小写与反斜杠都能匹配
        assert!(is_protected(
            "ORG\\Glavo\\lwjgl-unsafe-agent\\1.0\\agent.jar",
            &prefixes
        ));
        assert!(!is_protected("org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar", &prefixes));

        // 前缀会被规范化：无尾斜杠、多余分隔符
        let custom = vec!["com/example/agent".to_string()];
        assert!(is_protected("com/example/agent/1.0/a.jar", &custom));
        assert!(!is_protected("com/example/agentx/1.0/a.jar", &custom));
        assert_eq!(normalize_prefix("  /Com\\Example/ ").unwrap(), "com/example/");
        assert!(normalize_prefix("   ").is_none());
    }

    #[test]
    fn protected_files_are_never_listed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let versions = root.join("versions").join("1.20.1");
        fs::create_dir_all(&versions).unwrap();
        fs::write(versions.join("1.20.1.jar"), b"v").unwrap();
        fs::write(
            versions.join("1.20.1.json"),
            serde_json::to_vec(&json!({
                "id": "1.20.1",
                "libraries": [
                    { "name": "org.lwjgl:lwjgl:3.3.1",
                      "downloads": { "artifact": { "path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar" } } }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let used = root.join("libraries/org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar");
        fs::create_dir_all(used.parent().unwrap()).unwrap();
        fs::write(&used, b"used").unwrap();

        // 启动器注入的 agent（版本 JSON 里没有，但绝不能删）
        let agent = root.join("libraries/org/glavo/lwjgl-unsafe-agent/1.0/agent.jar");
        fs::create_dir_all(agent.parent().unwrap()).unwrap();
        fs::write(&agent, b"agent").unwrap();
        // 真正的无用 jar
        let orphan = root.join("libraries/org/old/lib/1.0/lib-1.0.jar");
        fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        fs::write(&orphan, b"orphan").unwrap();

        let (items, warnings) = scan_libraries(&temp_paths(root), &default_protected_prefixes());
        assert!(
            items.iter().all(|i| !i.path.ends_with("agent.jar")),
            "受保护的 agent 不应出现在条目里"
        );
        assert!(items.iter().any(|i| i.relative_label.contains("org/old/lib")));
        assert!(warnings.iter().any(|w| w.contains("保护白名单")));
    }

    #[test]
    fn empty_references_skip_cleaning_entirely() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let versions = root.join("versions").join("1.20.1");
        fs::create_dir_all(&versions).unwrap();
        // 版本 JSON 里没有 libraries 字段
        fs::write(
            versions.join("1.20.1.json"),
            serde_json::to_vec(&json!({ "id": "1.20.1" })).unwrap(),
        )
        .unwrap();
        let orphan = root.join("libraries/a/b/1.0/b-1.0.jar");
        fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        fs::write(&orphan, b"x").unwrap();

        let (items, warnings) = scan_libraries(&temp_paths(root), &default_protected_prefixes());
        assert!(items.is_empty(), "没有任何引用时必须完全跳过，避免误删");
        assert!(warnings.iter().any(|w| w.contains("跳过依赖库清理")));
    }

    #[test]
    fn broken_inheritance_falls_back_to_conservative() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let versions = root.join("versions");
        let child = versions.join("fabric-1.20.1");
        fs::create_dir_all(&child).unwrap();
        // 父版本 1.20.1 的 JSON 不存在
        fs::write(
            child.join("fabric-1.20.1.json"),
            serde_json::to_vec(&json!({
                "id": "fabric-1.20.1",
                "inheritsFrom": "1.20.1",
                "libraries": [
                    { "name": "net.fabricmc:fabric-loader:0.16.0",
                      "downloads": { "artifact": { "path": "net/fabricmc/fabric-loader/0.16.0/fabric-loader-0.16.0.jar" } } }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let orphan = root.join("libraries/org/old/lib/1.0/lib-1.0.jar");
        fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        fs::write(&orphan, b"x").unwrap();

        let (items, warnings) = scan_libraries(&temp_paths(root), &default_protected_prefixes());
        assert!(items.iter().all(|i| !i.checked), "继承链断裂时不应默认勾选");
        assert!(warnings.iter().any(|w| w.contains("继承链不完整")));
    }
}
