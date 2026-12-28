//! Minecraft Java 版目录与版本隔离路径探测模块。

use crate::models::McPaths;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const MC_MARKER_DIRS: &[&str] = &[
    "saves",
    "mods",
    "config",
    "assets",
    "versions",
    "resourcepacks",
    "logs",
];

fn has_mc_markers(dir: &Path) -> bool {
    dir.is_dir() && MC_MARKER_DIRS.iter().any(|sub| dir.join(sub).is_dir())
}

fn push_unique_candidate(candidates: &mut Vec<PathBuf>, p: PathBuf) {
    if !p.is_dir() {
        return;
    }
    let canon = fs::canonicalize(&p).unwrap_or(p);
    if !candidates.contains(&canon) {
        candidates.push(canon);
    }
}

/// 返回常见的默认 .minecraft 候选路径（系统目录 + 程序所在目录 / 当前目录）。
pub fn get_default_mc_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(appdata) = env::var("APPDATA") {
        let p = PathBuf::from(appdata).join(".minecraft");
        if p.exists() {
            push_unique_candidate(&mut candidates, p);
        }
    }
    if let Ok(profile) = env::var("USERPROFILE") {
        let p = PathBuf::from(profile).join(".minecraft");
        if p.exists() {
            push_unique_candidate(&mut candidates, p);
        }
    }
    let mut local_roots = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            local_roots.push(dir.to_path_buf());
        }
    }
    if let Ok(cwd) = env::current_dir() {
        local_roots.push(cwd);
    }
    for base in local_roots {
        for child_name in [".minecraft", "minecraft"] {
            let child = base.join(child_name);
            if has_mc_markers(&child) {
                push_unique_candidate(&mut candidates, child);
            }
        }
        if has_mc_markers(&base) {
            push_unique_candidate(&mut candidates, base);
        }
    }
    candidates
}

fn find_mc_root(selected_dir: &Path) -> PathBuf {
    let selected = fs::canonicalize(selected_dir).unwrap_or_else(|_| selected_dir.to_path_buf());

    for child_name in ["minecraft", ".minecraft"] {
        let child = selected.join(child_name);
        if has_mc_markers(&child) {
            return child;
        }
    }

    if let Some(parent) = selected.parent() {
        if parent
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("versions"))
        {
            if let Some(grandparent) = parent.parent() {
                if grandparent.is_dir() {
                    return grandparent.to_path_buf();
                }
            }
        }
    }

    if selected
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("versions"))
    {
        if let Some(parent) = selected.parent() {
            if parent.is_dir() {
                return parent.to_path_buf();
            }
        }
    }

    // 若所选目录本身不是 MC 根目录，继续向下一级查找嵌套整合包/启动器中的 .minecraft
    if !has_mc_markers(&selected) {
        if let Ok(entries) = fs::read_dir(&selected) {
            let mut subdirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();
            for sub in subdirs {
                for child_name in ["minecraft", ".minecraft"] {
                    let child = sub.join(child_name);
                    if has_mc_markers(&child) {
                        return child;
                    }
                }
            }
        }
    }

    selected
}

/// 发现指定 .minecraft 目录下存在实例数据的版本目录名。
pub fn discover_versions(base_dir: &Path) -> Vec<String> {
    let versions_dir = find_mc_root(base_dir).join("versions");
    if !versions_dir.is_dir() {
        return Vec::new();
    }

    let Ok(entries) = fs::read_dir(&versions_dir) else {
        return Vec::new();
    };

    let mut result = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let has_instance_data = [
            "mods",
            "config",
            "saves",
            "resourcepacks",
            "shaderpacks",
            "logs",
            "crash-reports",
        ]
        .iter()
        .any(|sub| path.join(sub).is_dir())
            || path.join("options.txt").is_file();
        let has_json_or_jar = fs::read_dir(&path)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|f| {
                f.path()
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| {
                        e.eq_ignore_ascii_case("json") || e.eq_ignore_ascii_case("jar")
                    })
            });

        if has_instance_data || has_json_or_jar {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                result.push(name.to_string());
            }
        }
    }

    result.sort_by_key(|s| s.to_lowercase());
    result
}

/// 解析 Minecraft Java 版目录结构（支持标准目录、版本隔离与 Prism/MultiMC 实例）。
pub fn resolve_mc_paths(
    selected_dir: &Path,
    version_name: Option<&str>,
    custom_assets_dir: Option<&Path>,
) -> McPaths {
    let selected = fs::canonicalize(selected_dir).unwrap_or_else(|_| selected_dir.to_path_buf());
    let mc_root = find_mc_root(&selected);

    let mut is_isolated = false;
    let mut resolved_version = None;
    let instance_dir: PathBuf;

    if let Some(ver) = version_name.filter(|v| !v.trim().is_empty()) {
        let candidate = mc_root.join("versions").join(ver);
        if candidate.is_dir() {
            instance_dir = candidate;
            is_isolated = true;
            resolved_version = Some(ver.to_string());
        } else {
            instance_dir = selected.clone();
        }
    } else if selected
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("versions"))
    {
        instance_dir = selected.clone();
        is_isolated = true;
        resolved_version = selected
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string());
    } else {
        instance_dir = mc_root.clone();
    }

    let mut assets_dir = None;
    if let Some(custom) = custom_assets_dir.filter(|p| p.is_dir()) {
        assets_dir = Some(fs::canonicalize(custom).unwrap_or_else(|_| custom.to_path_buf()));
    } else {
        let mut asset_candidates = vec![instance_dir.join("assets"), mc_root.join("assets")];
        if let Some(p1) = mc_root.parent() {
            if let Some(p2) = p1.parent() {
                asset_candidates.push(p2.join("assets"));
                // Prism Launcher / MultiMC 结构：<Root>/instances/<实例名>/.minecraft
                if let Some(p3) = p2.parent() {
                    let prism_assets = p3.join("assets");
                    if prism_assets.join("indexes").is_dir() && prism_assets.join("objects").is_dir()
                    {
                        asset_candidates.push(prism_assets);
                    }
                }
            }
        }

        for cand in &asset_candidates {
            if cand.is_dir() && (cand.join("indexes").is_dir() || cand.join("objects").is_dir()) {
                assets_dir = Some(cand.clone());
                break;
            }
        }
        if assets_dir.is_none() {
            for cand in &asset_candidates {
                if cand.is_dir() {
                    assets_dir = Some(cand.clone());
                    break;
                }
            }
        }
    }

    let opt_dir = |name: &str| -> Option<PathBuf> {
        let p = instance_dir.join(name);
        if p.is_dir() {
            return Some(p);
        }
        if is_isolated {
            return None;
        }
        let fallback = mc_root.join(name);
        fallback.is_dir().then_some(fallback)
    };

    McPaths {
        instance_dir: instance_dir.clone(),
        mc_root: mc_root.clone(),
        assets_dir,
        saves_dir: opt_dir("saves"),
        mods_dir: opt_dir("mods"),
        config_dir: opt_dir("config"),
        resourcepacks_dir: opt_dir("resourcepacks"),
        is_version_isolated: is_isolated,
        version_name: resolved_version,
    }
}
