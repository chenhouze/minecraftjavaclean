//! 「打包单文件 MC」打包器。
//!
//! 把游戏目录打包成单个 exe：先复制本程序（运行时即启动器），再在末尾追加
//! `[ZIP 归档（assets / libraries / java25 / versions 等）] + [清单 JSON] + [魔数与两个长度]`。
//! PE 会忽略尾部的附加数据；运行时由 `packed_launcher` 读出尾部数据并在首次运行时解压。
//!
//! 归档内的布局是规范化的「游戏根目录」：
//! `assets/`、`libraries/`（仅所选版本引用到的库）、`versions/<版本>/`、`java25/`。
//! 只内嵌运行游戏必需的这几项；`mods/`、`config/`、`resourcepacks/`、`shaderpacks/`、
//! `options.txt` 等实例内容不打包，解压时沿用源目录名（如 `.minecraft`），玩家自己的
//! 整合包内容放在那个目录里即可。

use crate::launch_script::{self, LaunchOptions};
use crate::models::{plain_path, McPaths};
use crate::path_resolver::resolve_mc_paths;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// 归档尾部魔数（8 字节）。
pub const MAGIC: &[u8; 8] = b"MCPACK01";
/// 清单格式版本。
pub const MANIFEST_VERSION: u32 = 1;
/// 内嵌的 Java 运行时目录名。
pub const JAVA_DIR_NAME: &str = "java25";

/// 运行时自动生成、下次启动会重建的痕迹：只有这些不打包，其余一律原样保留。
const PACK_SKIP: &[&str] = &[
    "logs",
    "crash-reports",
    "crash_reports",
    "debug",
    "data",
    "downloads",
    "natives",
    ".mixin.out",
];

/// 本身已是压缩格式的扩展名：直接 Stored，避免二次压缩的体积与耗时。
const ALREADY_COMPRESSED: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "ogg", "mp3", "m4a", "zip", "jar", "gz", "bz2", "xz",
    "zst", "ico", "ttf", "otf", "woff", "woff2",
];

/// 内嵌在 exe 尾部的清单。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub v: u32,
    /// 负载标识（决定解压目录名，改 exe 名不会改变它）。
    pub id: String,
    /// 解压目录名（相对 exe 所在目录）。
    pub data_dir: String,
    /// 内嵌的版本列表。
    pub versions: Vec<String>,
    /// 默认启动的版本。
    pub default_version: String,
    /// 归档内的 java 可执行文件（相对解压目录）。
    pub java: String,
    pub file_count: u64,
    pub total_bytes: u64,
    /// 源目录是版本隔离实例时也为 `true`：运行时 `--gameDir` 指向 `versions/<版本>`。
    #[serde(default)]
    pub isolated: bool,
}

/// 打包方案预览（界面展示用）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackPlan {
    pub versions: Vec<String>,
    /// 含继承链上的父版本。
    pub chain_versions: Vec<String>,
    pub default_version: String,
    /// 首次运行时在 exe 同级解压出的文件夹名（沿用原游戏目录名，如 `.minecraft`）。
    pub data_dir: String,
    pub java_dir: Option<PathBuf>,
    pub file_count: usize,
    pub total_bytes: u64,
    pub assets_bytes: u64,
    pub libraries_bytes: u64,
    pub versions_bytes: u64,
    pub java_bytes: u64,
    /// `mods/`、`config/`、`saves/` 等原样带上的其它内容。
    pub other_bytes: u64,
    /// 源目录是版本隔离实例（`.minecraft/versions/<版本>`），运行时也按隔离启动。
    pub isolated: bool,
    /// 归档里的空目录数（保证解压后目录结构一致）。
    pub dir_count: usize,
    pub warnings: Vec<String>,
}

/// 打包方案（含文件清单）。
pub struct PackPlanInner {
    pub plan: PackPlan,
    /// 归档内相对路径（`/` 分隔）→ 源文件。
    pub entries: Vec<(String, PathBuf)>,
    /// 归档内的空目录（`/` 分隔，无尾斜杠）。
    pub dirs: Vec<String>,
    pub java_rel: String,
}

/// 打包结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackResult {
    pub path: PathBuf,
    pub size: u64,
    pub data_dir: String,
    pub file_count: u64,
}

fn fnv1a64(data: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in data {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn is_compressed_path(rel: &str) -> bool {
    Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| ALREADY_COMPRESSED.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

fn java_dir_ok(dir: &Path) -> bool {
    dir.is_dir()
        && (dir.join("bin").join("javaw.exe").is_file() || dir.join("bin").join("java.exe").is_file())
}

/// 归档内的 java 相对路径（优先 `java.exe`：输出走管道，不会弹控制台）。
fn java_rel_path(prefix: &str, dir: &Path) -> String {
    if dir.join("bin").join("java.exe").is_file() {
        format!("{prefix}/bin/java.exe")
    } else {
        format!("{prefix}/bin/javaw.exe")
    }
}

/// 在实例目录与 .minecraft 根目录下查找 `java25`。
pub fn find_java_dir(paths: &McPaths) -> Option<PathBuf> {
    for base in [&paths.instance_dir, &paths.mc_root] {
        let dir = base.join(JAVA_DIR_NAME);
        if java_dir_ok(&dir) {
            return Some(dir);
        }
    }
    None
}

/// 版本目录里是否存在「实例数据」——有就说明这个版本被隔离运行过。
///
/// 只看玩家数据（mods / config / 存档 / 资源包 / options.txt 等），
/// 不看 logs、crash-reports 这类运行痕迹，避免误判。
fn has_instance_data(version_dir: &Path) -> bool {
    const MARKERS: &[&str] = &[
        "mods",
        "config",
        "saves",
        "resourcepacks",
        "shaderpacks",
        "options.txt",
        "servers.dat",
        "usercache.json",
    ];
    MARKERS.iter().any(|name| version_dir.join(name).exists())
}

/// `.minecraft/versions` 下现有的版本名（升序）。
fn collect_version_names(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root.join("versions"))
        .map(|it| {
            it.flatten()
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().to_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// 把整个 `.minecraft` 原样收进归档：路径相对根目录，不重排、不改名、不删内容。
///
/// 只跳过下一次启动会自动重建的运行痕迹（`PACK_SKIP`），
/// `mods/`、`config/`、`saves/`、`resourcepacks/`、`shaderpacks/`、`options.txt` 等全部保留。
fn collect_mirror(root: &Path, out: &mut BTreeMap<String, PathBuf>) {
    for entry in WalkDir::new(root).follow_links(false).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let parts: Vec<String> = rel
            .components()
            .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_string()))
            .collect();
        if parts.is_empty() || is_runtime_junk(&parts) {
            continue;
        }
        out.insert(parts.join("/"), entry.path().to_path_buf());
    }
}

fn is_runtime_junk(parts: &[String]) -> bool {
    let hit = |name: &str| PACK_SKIP.iter().any(|s| s.eq_ignore_ascii_case(name));
    if hit(&parts[0]) {
        return true;
    }
    // versions/<版本>/ 下的同名运行痕迹
    parts.len() >= 3 && parts[0].eq_ignore_ascii_case("versions") && hit(&parts[2])
}

/// 归档里没有文件的目录也要带上，否则解压后比原文件夹少空目录。
fn collect_empty_dirs(root: &Path, files: &BTreeMap<String, PathBuf>) -> Vec<String> {
    // 有文件落在下面的目录都记下来，剩下的就是空目录
    let mut filled: BTreeSet<&str> = BTreeSet::new();
    for key in files.keys() {
        let mut cur = key.as_str();
        while let Some(idx) = cur.rfind('/') {
            cur = &cur[..idx];
            filled.insert(cur);
        }
    }

    let mut dirs: Vec<String> = Vec::new();
    for entry in WalkDir::new(root).follow_links(false).into_iter().flatten() {
        if !entry.file_type().is_dir() || entry.path() == root {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let parts: Vec<String> = rel
            .components()
            .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_string()))
            .collect();
        if parts.is_empty() || is_runtime_junk(&parts) {
            continue;
        }
        let rel = parts.join("/");
        if !filled.contains(rel.as_str()) {
            dirs.push(rel);
        }
    }
    dirs
}

fn collect_dir(
    dir: &Path,
    prefix: &str,
    skip_top: &[&str],
    out: &mut BTreeMap<String, PathBuf>,
) {
    for entry in WalkDir::new(dir).follow_links(false).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(dir) else {
            continue;
        };
        let mut parts: Vec<String> = Vec::new();
        for c in rel.components() {
            let Some(s) = c.as_os_str().to_str() else {
                parts.clear();
                break;
            };
            parts.push(s.to_string());
        }
        if parts.is_empty() {
            continue;
        }
        if !skip_top.is_empty()
            && skip_top
                .iter()
                .any(|s| s.eq_ignore_ascii_case(parts[0].as_str()))
        {
            continue;
        }
        out.insert(format!("{prefix}/{}", parts.join("/")), entry.path().to_path_buf());
    }
}

/// 文件在 `.minecraft` 里的原相对路径（`/` 分隔）。
///
/// 归档内路径一律以 `.minecraft` 为根：解压出来就是原来的文件夹结构，不搬动任何文件。
fn rel_to_root(root: &Path, path: &Path) -> Option<String> {
    let root = plain_path(root.to_path_buf());
    let path = plain_path(path.to_path_buf());
    let rel = path.strip_prefix(&root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_string()))
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// 归档内的目录前缀：保留源目录在 `.minecraft` 里的位置，落在根目录外时退回约定位置。
fn dir_prefix(root: &Path, dir: &Path, fallback: &str) -> String {
    rel_to_root(root, dir).unwrap_or_else(|| fallback.to_string())
}

/// 解析打包方案：校验版本可离线启动，收集要内嵌的文件。
pub fn build_plan(
    dir: &Path,
    versions: &[String],
    default_version: &str,
) -> Result<PackPlanInner, String> {
    if !dir.is_dir() {
        return Err(format!("目录不存在：{}", dir.display()));
    }
    let versions: Vec<String> = versions
        .iter()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .collect();
    if versions.is_empty() {
        return Err("请至少选择一个要打包的版本。".to_string());
    }

    let paths = resolve_mc_paths(dir, None, None);
    let roots = launch_script::versions_roots(&paths);
    if roots.is_empty() {
        return Err("未找到 versions 目录，请确认所选目录是 .minecraft 或版本隔离目录。".to_string());
    }

    let default_version = if default_version.trim().is_empty() {
        versions[0].clone()
    } else {
        default_version.trim().to_string()
    };
    if !versions.contains(&default_version) {
        return Err(format!("默认版本 {default_version} 不在所选版本中。"));
    }

    let root = paths.mc_root.clone();
    // 版本隔离判定：选的目录本身就是隔离实例，或者 versions/<默认版本> 里带实例数据
    let isolated = paths.is_version_isolated || has_instance_data(&root.join("versions").join(&default_version));
    let java_dir = find_java_dir(&paths)
        .or_else(|| {
            // 隔离实例常把 java25 放在版本目录里
            isolated
                .then(|| root.join("versions").join(&default_version).join(JAVA_DIR_NAME))
                .filter(|d| java_dir_ok(d))
        })
        .ok_or_else(|| {
            format!(
                "未找到 {JAVA_DIR_NAME} 文件夹：请把 Java 运行时放到 {}、{} 或 versions/{} 下的 {JAVA_DIR_NAME} 目录（需含 bin\\java.exe）。",
                plain_path(paths.instance_dir.clone()).display(),
                plain_path(paths.mc_root.clone()).display(),
                default_version
            )
        })?;
    // Java 也放在它原来的位置（例如版本隔离目录里的 versions/<版本>/java25）
    let java_prefix = dir_prefix(&root, &java_dir, JAVA_DIR_NAME);
    let java_rel = java_rel_path(&java_prefix, &java_dir);
    let java_exe = java_dir
        .join("bin")
        .join(if java_rel.ends_with("java.exe") {
            "java.exe"
        } else {
            "javaw.exe"
        });

    // 解压目录沿用原游戏根目录名（版本隔离时取 .minecraft 那一级）
    let data_dir = paths
        .mc_root
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "." && s != "..")
        .unwrap_or_else(|| ".minecraft".to_string());
    let mut entries: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut chain_versions: Vec<String> = Vec::new();

    for version in &versions {
        for name in launch_script::version_chain(&paths, version)? {
            if !chain_versions.contains(&name) {
                chain_versions.push(name);
            }
        }

        // 只做校验（能否离线启动），不据此裁剪归档内容
        let opts = LaunchOptions {
            java_path: java_exe.display().to_string(),
            ..LaunchOptions::default()
        };
        let plan = launch_script::build_plan(&paths, version, &opts)?;
        if !plan.offline_ready {
            return Err(format!(
                "版本 {version} 无法离线启动：{}",
                plan.offline_blockers.join("；")
            ));
        }
        for w in plan.warnings {
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
    }

    // 归档内容 = 整个 .minecraft 原样镜像：不改文件、不搬位置
    collect_mirror(&root, &mut entries);

    // java 若被放在 .minecraft 之外（特殊整合包结构），单独补进去
    if rel_to_root(&root, &java_dir).is_none() {
        collect_dir(&java_dir, &java_prefix, &[], &mut entries);
    }

    let java_mark = format!("{java_prefix}/");
    let mut total_bytes = 0u64;
    let mut assets_bytes = 0u64;
    let mut libraries_bytes = 0u64;
    let mut versions_bytes = 0u64;
    let mut java_bytes = 0u64;
    let mut other_bytes = 0u64;
    for (rel, src) in &entries {
        let size = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
        total_bytes += size;
        if rel.starts_with(&java_mark) {
            java_bytes += size;
        } else if rel.starts_with("assets/") {
            assets_bytes += size;
        } else if rel.starts_with("libraries/") {
            libraries_bytes += size;
        } else if rel.starts_with("versions/") {
            versions_bytes += size;
        } else {
            other_bytes += size;
        }
    }

    let all_versions = collect_version_names(&root);
    let dirs = collect_empty_dirs(&root, &entries);
    let plan = PackPlan {
        versions: if all_versions.is_empty() {
            versions.clone()
        } else {
            all_versions
        },
        chain_versions,
        default_version,
        data_dir,
        java_dir: Some(plain_path(java_dir.clone())),
        file_count: entries.len(),
        total_bytes,
        assets_bytes,
        libraries_bytes,
        versions_bytes,
        java_bytes,
        other_bytes,
        isolated,
        dir_count: dirs.len(),
        warnings,
    };

    Ok(PackPlanInner {
        plan,
        entries: entries.into_iter().collect(),
        dirs,
        java_rel,
    })
}

/// 生成清单。
pub fn build_manifest(inner: &PackPlanInner) -> Manifest {
    let seed = format!(
        "{}|{}|{}|{}|{}",
        inner.plan.versions.join(","),
        inner.plan.chain_versions.join(","),
        inner.java_rel,
        inner.plan.file_count,
        inner.plan.total_bytes
    );
    let id = format!("{:016x}", fnv1a64(seed.as_bytes()))[..8].to_string();
    Manifest {
        v: MANIFEST_VERSION,
        data_dir: inner.plan.data_dir.clone(),
        id,
        versions: inner.plan.versions.clone(),
        default_version: inner.plan.default_version.clone(),
        java: inner.java_rel.clone(),
        file_count: inner.plan.file_count as u64,
        total_bytes: inner.plan.total_bytes,
        isolated: inner.plan.isolated,
    }
}

/// 打包：复制本程序 + 追加归档与清单。
///
/// `progress(已处理文件数, 文件总数, 已写入字节, 总字节, 当前归档内路径)`。
pub fn pack(
    inner: &PackPlanInner,
    out: &Path,
    progress: &mut dyn FnMut(usize, usize, u64, u64, &str),
) -> Result<PackResult, String> {
    let me = std::env::current_exe().map_err(|e| format!("无法定位本程序：{e}"))?;
    if let (Ok(a), Ok(b)) = (fs::canonicalize(&me), fs::canonicalize(out)) {
        if a == b {
            return Err("输出路径不能是本程序自身。".to_string());
        }
    }
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建输出目录 {}：{e}", parent.display()))?;
        }
    }

    let exe_len = fs::metadata(&me)
        .map_err(|e| format!("无法读取本程序 {}：{e}", me.display()))?
        .len();

    let tmp = PathBuf::from(format!("{}.tmp", out.display()));
    let file = File::create(&tmp).map_err(|e| format!("无法创建 {}：{e}", tmp.display()))?;
    let mut writer = BufWriter::with_capacity(1024 * 1024, file);
    {
        let mut src = File::open(&me).map_err(|e| format!("无法读取本程序：{e}"))?;
        std::io::copy(&mut src, &mut writer).map_err(|e| format!("复制本程序失败：{e}"))?;
    }

    let total_files = inner.entries.len();
    let total_bytes = inner.plan.total_bytes;
    let mut done_bytes = 0u64;
    {
        let mut zip = ZipWriter::new(writer);
        // 先写空目录，解压后目录结构与原文件夹一致
        for rel in &inner.dirs {
            zip.add_directory(format!("{rel}/"), SimpleFileOptions::default())
                .map_err(|e| format!("写入归档目录 {rel} 失败：{e}"))?;
        }
        for (i, (rel, src)) in inner.entries.iter().enumerate() {
            let mut input =
                File::open(src).map_err(|e| format!("无法读取 {}：{e}", src.display()))?;
            let size = input.metadata().map(|m| m.len()).unwrap_or(0);
            let opts = SimpleFileOptions::default()
                .large_file(size > 2 * 1024 * 1024 * 1024)
                .compression_method(if is_compressed_path(rel) {
                    CompressionMethod::Stored
                } else {
                    CompressionMethod::Deflated
                });
            zip.start_file(rel.as_str(), opts)
                .map_err(|e| format!("写入归档条目 {rel} 失败：{e}"))?;
            let copied = std::io::copy(&mut input, &mut zip)
                .map_err(|e| format!("写入归档条目 {rel} 失败：{e}"))?;
            done_bytes += copied;
            progress(i + 1, total_files, done_bytes, total_bytes, rel);
        }
        writer = zip.finish().map_err(|e| format!("归档收尾失败：{e}"))?;
    }

    writer
        .flush()
        .map_err(|e| format!("写入输出文件失败：{e}"))?;
    let archive_len = writer
        .get_ref()
        .metadata()
        .map_err(|e| format!("读取输出文件失败：{e}"))?
        .len()
        .saturating_sub(exe_len);

    let manifest = build_manifest(inner);
    let json = serde_json::to_vec(&manifest).map_err(|e| format!("无法序列化清单：{e}"))?;
    writer
        .write_all(&json)
        .map_err(|e| format!("写入清单失败：{e}"))?;
    writer
        .write_all(MAGIC)
        .map_err(|e| format!("写入清单失败：{e}"))?;
    writer
        .write_all(&archive_len.to_le_bytes())
        .map_err(|e| format!("写入清单失败：{e}"))?;
    writer
        .write_all(&(json.len() as u64).to_le_bytes())
        .map_err(|e| format!("写入清单失败：{e}"))?;
    writer
        .flush()
        .map_err(|e| format!("写入输出文件失败：{e}"))?;
    let file = writer
        .into_inner()
        .map_err(|e| format!("写入输出文件失败：{}", e.error()))?;
    file.sync_all()
        .map_err(|e| format!("写入输出文件失败：{e}"))?;
    drop(file);

    fs::rename(&tmp, out).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("无法生成 {}：{e}", out.display())
    })?;

    let size = fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    Ok(PackResult {
        path: out.to_path_buf(),
        size,
        data_dir: manifest.data_dir,
        file_count: manifest.file_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressed_extensions_are_stored() {
        assert!(is_compressed_path("libraries/a/b.jar"));
        assert!(is_compressed_path("assets/objects/aa/bb.OGG"));
        assert!(!is_compressed_path("versions/1.21.4/1.21.4.json"));
        assert!(!is_compressed_path("java25/bin/javaw.exe"));
    }

    #[test]
    fn archive_paths_keep_original_folder_structure() {
        let root = PathBuf::from(".minecraft");
        // 版本隔离目录里的 java 仍然留在它原来的位置，不会被搬到根目录
        assert_eq!(
            dir_prefix(
                &root,
                &root.join("versions").join("1.20.1").join("java25"),
                JAVA_DIR_NAME
            ),
            "versions/1.20.1/java25"
        );
        assert_eq!(
            dir_prefix(&root, &root.join("assets"), "assets"),
            "assets"
        );
        // 根目录之外（例如 Prism 的公共 assets）才退回约定位置
        assert_eq!(
            dir_prefix(&root, &PathBuf::from("Prism").join("assets"), "assets"),
            "assets"
        );
        assert_eq!(
            rel_to_root(&root, &root.join("libraries").join("a").join("b.jar")),
            Some("libraries/a/b.jar".to_string())
        );
        assert_eq!(rel_to_root(&root, &root), None);
        assert_eq!(
            java_rel_path("versions/1.20.1/java25", &root.join("x")),
            "versions/1.20.1/java25/bin/javaw.exe"
        );
    }

    #[test]
    fn manifest_keeps_original_folder_name() {
        let inner = PackPlanInner {
            plan: PackPlan {
                versions: vec!["1.21.4".to_string()],
                chain_versions: vec!["1.21.4".to_string()],
                default_version: "1.21.4".to_string(),
                data_dir: ".minecraft".to_string(),
                java_dir: None,
                file_count: 3,
                total_bytes: 1024,
                assets_bytes: 0,
                libraries_bytes: 0,
                versions_bytes: 0,
                java_bytes: 0,
                other_bytes: 0,
                isolated: true,
                dir_count: 0,
                warnings: vec![],
            },
            entries: vec![],
            dirs: vec![],
            java_rel: "java25/bin/javaw.exe".to_string(),
        };
        let a = build_manifest(&inner);
        let b = build_manifest(&inner);
        assert_eq!(a.id, b.id);
        assert_eq!(a.id.len(), 8);
        assert_eq!(a.data_dir, ".minecraft");
        assert_eq!(a.java, "java25/bin/javaw.exe");
        assert_eq!(a.default_version, "1.21.4");
    }
}
