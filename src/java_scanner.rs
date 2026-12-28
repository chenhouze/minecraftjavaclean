//! Java 运行环境自动搜索与无用内容清理模块。
//!
//! 默认全面搜索游戏目录（及同级启动器目录、runtime/、Java/、versions/ 等）中
//! 携带的 Java（JRE/JDK）；若未找到，支持用户手动添加路径（支持根目录或 `java.exe`）。
//!
//! 清理内容严格避开核心运行时（`bin/java.exe`、`bin/*.dll`、`lib/modules`、`lib/rt.jar`、
//! `conf/`、`release`、`lib/security/` 等），仅清理游戏运行不需要的冗余文件：
//! - 调试符号与崩溃转储（`*.pdb`、`*.diz`、`*.debuginfo`、`*.map`、`hs_err_pid*`、`*.hprof`）
//! - 源码包与示例（`src.zip`、`lib/src.zip`、`javafx-src.zip`、`demo/`、`sample/`）
//! - 文档与附带独立工具（`man/`、`docs/`、`missioncontrol/`、`visualvm/`、`db/`）
//! - JDK 开发组件（`jmods/`、`include/`、`lib/ct.sym` 等，仅编译/打包需要，不影响游戏运行）
//! - 可选：`legal/` 许可声明与 `javac` 等编译工具可执行文件（默认关闭）

use crate::models::{CategoryType, CleanOptions, McPaths, ScanItem};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::{DirEntry, WalkDir};

/// 在游戏目录内递归找 Java 时跳过的非 Java 巨型目录名（小写）。
const SKIP_SCAN_DIRS: &[&str] = &[
    "assets",
    "libraries",
    "saves",
    "mods",
    "resourcepacks",
    "shaderpacks",
    "logs",
    "crash-reports",
    "crash_reports",
    "screenshots",
    "schematics",
    "datapacks",
    "config",
    "defaultconfigs",
    ".git",
    "node_modules",
    ".mixin.out",
    ".fabric",
    ".quilt",
    "backups",
    "backup",
    "simplebackups",
    "ftbbackups",
    ".mc-cleaner-originals",
    "target",
    // Java 自身内部无需再往下搜嵌套 Java 的大目录
    "jmods",
    "include",
    "demo",
    "sample",
    "samples",
    "man",
    "docs",
    "doc",
    "legal",
    "missioncontrol",
    "visualvm",
    "db",
];

/// 启动器父目录中允许主动探测的 Java/启动器子目录关键词。
const PARENT_JAVA_DIR_PREFIXES: &[&str] = &[
    "java",
    "jre",
    "jdk",
    "runtime",
    "jvm",
    "pcl",
    "hmcl",
    "bakaxl",
    "prism",
    "multimc",
    "zulu",
    "temurin",
    "corretto",
    "bellsoft",
    "liberica",
    "dragonwell",
    "graal",
    "openjdk",
    "adopt",
    "azul",
    "bin",
    "env",
];

/// 纯 JDK 开发与编译工具名（不含后缀，小写）。绝对不包含 `java` / `javaw` / `keytool` / `jcmd` 等运行时/基础工具。
const JDK_DEV_BIN_NAMES: &[&str] = &[
    "javac",
    "javadoc",
    "javap",
    "javah",
    "jshell",
    "jlink",
    "jmod",
    "jpackage",
    "jdb",
    "jdeps",
    "jdeprscan",
    "jhsdb",
    "jconsole",
    "jmc",
    "jvisualvm",
    "jarsigner",
    "jar",
    "rmic",
    "wsgen",
    "wsimport",
    "xjc",
    "schemagen",
    "idlj",
    "orbd",
    "policytool",
    "tnameserv",
    "servertool",
    "extcheck",
    "native2ascii",
    "serialver",
    "appletviewer",
    "kinit",
    "klist",
    "ktab",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaInstallation {
    pub root: PathBuf,
    pub java_exe: PathBuf,
    pub version: Option<String>,
    pub major_version: Option<u32>,
    pub vendor: Option<String>,
    pub source: String,
    pub is_manual: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaDiscoveryResult {
    pub found_in_game: bool,
    pub installations: Vec<JavaInstallation>,
    pub invalid_manual_paths: Vec<String>,
}

pub fn java_exe_name() -> &'static str {
    if cfg!(windows) {
        "java.exe"
    } else {
        "java"
    }
}

fn is_java_executable_name(name: &str) -> bool {
    let l = name.to_lowercase();
    if cfg!(windows) {
        l == "java.exe" || l == "javaw.exe"
    } else {
        l == "java" || l == "javaw"
    }
}

fn find_exe_in_root(root: &Path) -> Option<PathBuf> {
    let bin_java = root.join("bin").join(java_exe_name());
    if bin_java.is_file() {
        return Some(bin_java);
    }
    let direct_java = root.join(java_exe_name());
    if direct_java.is_file() {
        return Some(direct_java);
    }
    if cfg!(windows) {
        let bin_javaw = root.join("bin").join("javaw.exe");
        if bin_javaw.is_file() {
            return Some(bin_javaw);
        }
        let direct_javaw = root.join("javaw.exe");
        if direct_javaw.is_file() {
            return Some(direct_javaw);
        }
    }
    let jre_bin = root.join("jre").join("bin").join(java_exe_name());
    if jre_bin.is_file() {
        return Some(jre_bin);
    }
    None
}

fn parse_major_from_version_str(ver: &str) -> Option<u32> {
    let mut parts = ver.trim().split(['.', '-', '+', '_']);
    let first: u32 = parts.next()?.trim().parse().ok()?;
    if first == 1 {
        parts.next()?.trim().parse().ok()
    } else {
        Some(first)
    }
}

fn parse_release_file(root: &Path) -> (Option<String>, Option<u32>, Option<String>) {
    let release_path = root.join("release");
    let Ok(raw) = fs::read_to_string(&release_path) else {
        return (None, None, None);
    };
    let mut version = None;
    let mut major = None;
    let mut vendor = None;
    for line in raw.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim().trim_matches('"').trim();
        if val.is_empty() {
            continue;
        }
        if key == "JAVA_VERSION" {
            version = Some(val.to_string());
            major = parse_major_from_version_str(val);
        } else if key == "IMPLEMENTOR" {
            vendor = Some(val.to_string());
        }
    }
    (version, major, vendor)
}

fn build_installation(root: PathBuf, source: &str, is_manual: bool) -> Option<JavaInstallation> {
    let canon_root = fs::canonicalize(&root).unwrap_or(root);
    let java_exe = find_exe_in_root(&canon_root)?;
    let (version, major_version, vendor) = parse_release_file(&canon_root);
    Some(JavaInstallation {
        root: canon_root,
        java_exe,
        version,
        major_version,
        vendor,
        source: source.to_string(),
        is_manual,
    })
}

/// 若路径指向 `java.exe`、`bin/`、Java 根目录或 `<jdk>/jre/`，规范化为 Java 根目录。
pub fn normalize_java_home(input: &Path) -> Option<PathBuf> {
    if !input.exists() {
        return None;
    }
    let candidate = if input.is_file() {
        let fname = input.file_name().and_then(|n| n.to_str())?;
        if !is_java_executable_name(fname) {
            return None;
        }
        let parent = input.parent()?;
        if parent
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
        {
            parent.parent()?.to_path_buf()
        } else {
            parent.to_path_buf()
        }
    } else if input.is_dir() {
        if input
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
            && (input.join(java_exe_name()).is_file() || input.join("javaw.exe").is_file())
        {
            input.parent()?.to_path_buf()
        } else if find_exe_in_root(input).is_some() {
            input.to_path_buf()
        } else {
            return None;
        }
    } else {
        return None;
    };

    // 若命中 `<jdk>/jre`，且外层 `<jdk>` 本身也是有效 JDK 根目录，则折叠为外层 `<jdk>`
    if candidate
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("jre"))
    {
        if let Some(outer) = candidate.parent() {
            if outer.join("bin").join(java_exe_name()).is_file() || outer.join("release").is_file() {
                return Some(fs::canonicalize(outer).unwrap_or_else(|_| outer.to_path_buf()));
            }
        }
    }

    Some(fs::canonicalize(&candidate).unwrap_or(candidate))
}

fn should_descend(entry: &DirEntry, root: &Path) -> bool {
    if entry.path() == root {
        return true;
    }
    if !entry.file_type().is_dir() {
        return true;
    }
    let name_l = entry
        .file_name()
        .to_str()
        .unwrap_or("")
        .to_lowercase();
    if SKIP_SCAN_DIRS.contains(&name_l.as_str()) {
        return false;
    }
    // 已进入有效 Java 根目录的 `lib/` 子目录时无需再往下找嵌套 Java
    if name_l == "lib" {
        if let Some(parent) = entry.path().parent() {
            if parent.join("bin").join(java_exe_name()).is_file() || parent.join("release").is_file()
            {
                return false;
            }
        }
    }
    true
}

/// 在给定目录树内递归查找所有 Java 安装（跳过 MC 数据大目录以保证速度）。
pub fn discover_java_in_tree(
    base: &Path,
    max_depth: usize,
    source_label: &str,
    is_manual: bool,
) -> Vec<JavaInstallation> {
    if !base.is_dir() {
        return Vec::new();
    }
    let mut found_roots: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    // 先检查 base 本身
    if let Some(home) = normalize_java_home(base) {
        if seen.insert(home.clone()) {
            found_roots.push(home);
        }
    }

    for entry in WalkDir::new(base)
        .follow_links(false)
        .max_depth(max_depth)
        .into_iter()
        .filter_entry(|e| should_descend(e, base))
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let fname = entry.file_name().to_str().unwrap_or("");
        if !is_java_executable_name(fname) {
            continue;
        }
        if let Some(home) = normalize_java_home(entry.path()) {
            if seen.insert(home.clone()) {
                found_roots.push(home);
            }
        }
    }

    let mut out = Vec::new();
    for root in found_roots {
        if let Some(inst) = build_installation(root, source_label, is_manual) {
            out.push(inst);
        }
    }
    out
}

fn looks_like_java_or_launcher_dir(name_lower: &str) -> bool {
    PARENT_JAVA_DIR_PREFIXES
        .iter()
        .any(|p| name_lower == *p || name_lower.starts_with(p))
}

fn merge_unique(dst: &mut Vec<JavaInstallation>, seen: &mut HashSet<PathBuf>, items: Vec<JavaInstallation>) {
    for inst in items {
        if seen.insert(inst.root.clone()) {
            dst.push(inst);
        }
    }
}

/// 全面搜索游戏文件夹及其相邻启动器目录中的 Java 安装。
pub fn discover_game_javas(selected_dir: Option<&Path>, paths: &McPaths) -> Vec<JavaInstallation> {
    let mut result: Vec<JavaInstallation> = Vec::new();
    let mut seen_roots: HashSet<PathBuf> = HashSet::new();
    let mut scanned_bases: HashSet<PathBuf> = HashSet::new();

    let mut primary_dirs: Vec<(PathBuf, &str)> = Vec::new();
    if let Some(sel) = selected_dir.filter(|p| p.is_dir()) {
        primary_dirs.push((sel.to_path_buf(), "游戏目录"));
    }
    primary_dirs.push((paths.instance_dir.clone(), "游戏目录"));
    primary_dirs.push((paths.mc_root.clone(), "游戏目录"));

    for (dir, label) in primary_dirs {
        let canon = fs::canonicalize(&dir).unwrap_or(dir);
        if !canon.is_dir() || !scanned_bases.insert(canon.clone()) {
            continue;
        }
        let items = discover_java_in_tree(&canon, 8, label, false);
        merge_unique(&mut result, &mut seen_roots, items);
    }

    // 搜索启动器同级目录（如 <Launcher>/.minecraft 旁的 Java/、runtime/、PCL/ 等）
    let mut parent_candidates: Vec<PathBuf> = Vec::new();
    if let Some(p1) = paths.mc_root.parent() {
        parent_candidates.push(p1.to_path_buf());
        if let Some(p2) = p1.parent() {
            // Prism / MultiMC: <Root>/instances/<实例>/.minecraft
            if p1
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("instances"))
            {
                parent_candidates.push(p2.to_path_buf());
            } else if let Some(p3) = p2.parent() {
                if p2
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case("instances"))
                {
                    parent_candidates.push(p3.to_path_buf());
                }
            }
        }
    }

    for parent in parent_candidates {
        let canon_parent = fs::canonicalize(&parent).unwrap_or(parent);
        if !canon_parent.is_dir() || scanned_bases.contains(&canon_parent) {
            continue;
        }
        // 先检查父目录自身是否直接放着 java.exe / bin\java.exe
        if let Some(home) = normalize_java_home(&canon_parent) {
            if seen_roots.insert(home.clone()) {
                if let Some(inst) = build_installation(home, "启动器目录", false) {
                    result.push(inst);
                }
            }
        }
        // 只检查父目录里名称像 Java/启动器的子目录，避免扫描 C:\Users\xxx 整个用户目录
        let Ok(entries) = fs::read_dir(&canon_parent) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        subdirs.sort();
        for sub in subdirs {
            let name_l = sub
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();
            if !looks_like_java_or_launcher_dir(&name_l) {
                continue;
            }
            let canon_sub = fs::canonicalize(&sub).unwrap_or(sub);
            if !scanned_bases.insert(canon_sub.clone()) {
                continue;
            }
            let items = discover_java_in_tree(&canon_sub, 6, "启动器目录", false);
            merge_unique(&mut result, &mut seen_roots, items);
        }
    }

    result.sort_by(|a, b| a.root.cmp(&b.root));
    result
}

/// 搜索游戏目录 Java 并合并用户手动添加的 Java 路径。
pub fn discover_java_installations(
    selected_dir: Option<&Path>,
    paths: &McPaths,
    manual_paths: &[PathBuf],
) -> JavaDiscoveryResult {
    let game_javas = discover_game_javas(selected_dir, paths);
    let found_in_game = !game_javas.is_empty();

    let mut installations = game_javas;
    let mut seen_roots: HashSet<PathBuf> = installations.iter().map(|j| j.root.clone()).collect();
    let mut invalid_manual_paths = Vec::new();

    for raw in manual_paths {
        let trimmed = raw.to_string_lossy().trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        let p = Path::new(&trimmed);
        if let Some(home) = normalize_java_home(p) {
            if seen_roots.insert(home.clone()) {
                if let Some(inst) = build_installation(home, "手动添加", true) {
                    installations.push(inst);
                }
            }
            continue;
        }
        if p.is_dir() {
            let found = discover_java_in_tree(p, 4, "手动添加", true);
            if found.is_empty() {
                invalid_manual_paths.push(trimmed);
            } else {
                merge_unique(&mut installations, &mut seen_roots, found);
            }
        } else {
            invalid_manual_paths.push(trimmed);
        }
    }

    JavaDiscoveryResult {
        found_in_game,
        installations,
        invalid_manual_paths,
    }
}

/// 为启动脚本选择最匹配目标主版本的游戏目录 Java。
pub fn find_best_java_in_dirs(
    search_dirs: &[PathBuf],
    required_major: Option<u32>,
) -> Option<(PathBuf, String)> {
    let mut candidates: Vec<(JavaInstallation, PathBuf)> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    for dir in search_dirs {
        if !dir.is_dir() {
            continue;
        }
        let found = discover_java_in_tree(dir, 6, "", false);
        for inst in found {
            if seen.insert(inst.root.clone()) {
                candidates.push((inst, dir.clone()));
            }
        }
    }

    if candidates.is_empty() {
        return None;
    }

    if let Some(req) = required_major {
        // 优先选主版本精确匹配，其次选主版本 >= req 中最接近的一个
        if let Some((inst, base)) = candidates
            .iter()
            .find(|(inst, _)| inst.major_version == Some(req))
        {
            return Some((
                inst.java_exe.clone(),
                format!("游戏目录（{}）", base.display()),
            ));
        }
        if let Some((inst, base)) = candidates
            .iter()
            .filter(|(inst, _)| inst.major_version.is_some_and(|m| m >= req))
            .min_by_key(|(inst, _)| inst.major_version.unwrap_or(u32::MAX))
        {
            return Some((
                inst.java_exe.clone(),
                format!("游戏目录（{}）", base.display()),
            ));
        }
    }

    let (inst, base) = &candidates[0];
    Some((
        inst.java_exe.clone(),
        format!("游戏目录（{}）", base.display()),
    ))
}

// ---------------------------------------------------------------- Java 无用内容扫描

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

fn inst_tag(inst: &JavaInstallation) -> String {
    let dir_name = inst
        .root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Java");
    match inst.major_version {
        Some(m) => format!("[Java {m} | {dir_name}]"),
        None => format!("[{dir_name}]"),
    }
}

fn is_java_crash_or_dump(name_lower: &str) -> bool {
    let is_err = (name_lower.starts_with("hs_err_pid") || name_lower.starts_with("replay_pid"))
        && (name_lower.ends_with(".log") || name_lower.ends_with(".mdmp"));
    let is_dump = name_lower.ends_with(".hprof")
        || name_lower.ends_with(".mdmp")
        || (name_lower.starts_with("javacore.") && name_lower.ends_with(".txt"))
        || (name_lower.starts_with("core.") && name_lower.ends_with(".dmp"));
    is_err || is_dump
}

fn is_jdk_dev_executable(rel_lower: &str) -> bool {
    let Some(fname) = rel_lower.strip_prefix("bin/") else {
        return false;
    };
    if fname.contains('/') {
        return false;
    }
    let stem = fname.strip_suffix(".exe").unwrap_or(fname);
    JDK_DEV_BIN_NAMES.contains(&stem)
}

fn classify_java_dir(
    rel_lower: &str,
    options: &CleanOptions,
) -> Option<(&'static str, &'static str, bool)> {
    if matches!(
        rel_lower,
        "demo" | "sample" | "samples" | "jre/demo" | "jre/sample" | "jre/samples"
    ) {
        return options.java_clean_sources.then_some((
            "Java 示例程序",
            "官方示例与演示代码，运行游戏完全不需要",
            true,
        ));
    }
    if matches!(rel_lower, "man" | "docs" | "doc" | "jre/man") {
        return options.java_clean_docs.then_some((
            "Java 文档手册",
            "命令行帮助手册与离线文档，删除不影响运行",
            true,
        ));
    }
    if matches!(
        rel_lower,
        "missioncontrol"
            | "lib/missioncontrol"
            | "jre/lib/missioncontrol"
            | "visualvm"
            | "lib/visualvm"
            | "jre/lib/visualvm"
            | "db"
    ) {
        return options.java_clean_docs.then_some((
            "JDK 附带独立工具",
            "JDK 自带的 Mission Control / VisualVM / Derby 数据库等独立工具，游戏用不到",
            true,
        ));
    }
    if matches!(rel_lower, "jmods" | "jre/jmods") {
        return options.java_clean_jdk_dev.then_some((
            "JDK 模块包 (jmods)",
            "仅 jlink 制作自定义运行时使用，Java 运行时实际读取 lib/modules，删除不影响游戏",
            true,
        ));
    }
    if matches!(rel_lower, "include" | "jre/include") {
        return options.java_clean_jdk_dev.then_some((
            "JDK C/C++ 头文件",
            "仅用于编译 JNI 本地库，运行游戏完全不需要",
            true,
        ));
    }
    if matches!(rel_lower, "legal" | "jre/legal") {
        return options.java_clean_legal.then_some((
            "许可与法律声明",
            "开源许可证文本目录，运行游戏不需要",
            true,
        ));
    }
    None
}

fn classify_java_file(
    rel_lower: &str,
    name_lower: &str,
    options: &CleanOptions,
) -> Option<(&'static str, String, bool)> {
    if matches!(
        rel_lower,
        "src.zip" | "lib/src.zip" | "javafx-src.zip" | "jre/src.zip" | "jre/lib/src.zip"
    ) {
        return options.java_clean_sources.then(|| {
            (
                "Java 源码压缩包",
                "JDK 源代码归档（仅 IDE 查看源码使用），删除不影响游戏运行".to_string(),
                true,
            )
        });
    }

    if matches!(
        rel_lower,
        "lib/ct.sym" | "lib/ant-javafx.jar" | "lib/javafx-mx.jar"
    ) {
        return options.java_clean_jdk_dev.then(|| {
            (
                "JDK 开发辅助库",
                "仅跨版本编译或 JavaFX 打包工具使用，删除不影响游戏运行".to_string(),
                true,
            )
        });
    }

    if options.java_clean_symbols {
        let ext = Path::new(name_lower)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        if matches!(ext, "pdb" | "diz" | "debuginfo" | "map") {
            return Some((
                "调试符号文件",
                format!("原生调试符号（.{ext}），仅调试 JVM 自身使用，游戏运行不需要"),
                true,
            ));
        }
        if is_java_crash_or_dump(name_lower) {
            return Some((
                "JVM 崩溃转储",
                "Java 目录内残留的崩溃日志或内存转储文件".to_string(),
                true,
            ));
        }
    }

    if options.java_clean_dev_bin
        && (matches!(
            rel_lower,
            "lib/tools.jar" | "lib/dt.jar" | "lib/jconsole.jar" | "lib/sa-jdi.jar"
        ) || is_jdk_dev_executable(rel_lower))
    {
        return Some((
            "JDK 编译与开发工具",
            "仅用于编译/打包/调试 Java 代码，删除后仍可正常启动游戏".to_string(),
            true,
        ));
    }

    None
}

/// 扫描游戏目录与手动路径下所有 Java 安装的无用内容。
pub fn scan_java(
    selected_dir: Option<&Path>,
    paths: &McPaths,
    options: &CleanOptions,
) -> (Vec<ScanItem>, JavaDiscoveryResult, Vec<String>) {
    let discovery =
        discover_java_installations(selected_dir, paths, &options.java_manual_paths);
    let mut items = Vec::new();
    let mut warnings = Vec::new();

    if !options.scan_java {
        return (items, discovery, warnings);
    }

    for bad in &discovery.invalid_manual_paths {
        warnings.push(format!("手动添加的 Java 路径无效或未找到 java.exe：{bad}"));
    }

    if discovery.installations.is_empty() {
        warnings.push(
            "未在游戏文件夹中找到 Java；如需清理，请在「Java 清理」页手动添加 Java 路径。"
                .to_string(),
        );
        return (items, discovery, warnings);
    }

    let mut seen_paths: HashSet<PathBuf> = HashSet::new();

    for inst in &discovery.installations {
        let tag = inst_tag(inst);
        let mut it = WalkDir::new(&inst.root).follow_links(false).into_iter();
        while let Some(entry_res) = it.next() {
            let Ok(entry) = entry_res else {
                continue;
            };
            let path = entry.path().to_path_buf();
            if path == inst.root {
                continue;
            }
            let Ok(rel) = path.strip_prefix(&inst.root) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let rel_lower = rel_str.to_lowercase();

            if entry.file_type().is_dir() {
                if let Some((sub_category, reason, checked)) =
                    classify_java_dir(&rel_lower, options)
                {
                    if seen_paths.insert(path.clone()) {
                        let (size, file_count) = dir_stats(&path);
                        let mut meta = BTreeMap::new();
                        meta.insert("java_root".to_string(), inst.root.display().to_string());
                        meta.insert("java_rel".to_string(), rel_str.clone());
                        items.push(ScanItem {
                            path,
                            category: CategoryType::Java,
                            sub_category: sub_category.to_string(),
                            size,
                            reason: format!("{reason}（来源：{}）", inst.source),
                            relative_label: format!("{tag} {rel_str}"),
                            checked,
                            is_dir: true,
                            file_count,
                            meta,
                        });
                    }
                    it.skip_current_dir();
                }
                continue;
            }

            if !entry.file_type().is_file() {
                continue;
            }
            let name_lower = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();

            if let Some((sub_category, reason, checked)) =
                classify_java_file(&rel_lower, &name_lower, options)
            {
                if !seen_paths.insert(path.clone()) {
                    continue;
                }
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                let mut meta = BTreeMap::new();
                meta.insert("java_root".to_string(), inst.root.display().to_string());
                meta.insert("java_rel".to_string(), rel_str.clone());
                items.push(ScanItem {
                    path,
                    category: CategoryType::Java,
                    sub_category: sub_category.to_string(),
                    size,
                    reason: format!("{reason}（来源：{}）", inst.source),
                    relative_label: format!("{tag} {rel_str}"),
                    checked,
                    is_dir: false,
                    file_count: 1,
                    meta,
                });
            }
        }
    }

    items.sort_by(|a, b| a.relative_label.cmp(&b.relative_label));
    (items, discovery, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deleter::delete_items;

    fn create_mock_jdk(root: &Path, version: &str) {
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("lib")).unwrap();
        fs::create_dir_all(root.join("conf")).unwrap();
        fs::write(root.join("bin").join(java_exe_name()), b"java-bin").unwrap();
        fs::write(root.join("bin").join("server.dll"), b"jvm-dll").unwrap();
        fs::write(root.join("bin").join("java.pdb"), b"pdb-symbols").unwrap();
        fs::write(root.join("bin").join("javac.exe"), b"javac-bin").unwrap();
        fs::write(root.join("lib").join("modules"), b"jimage").unwrap();
        fs::write(root.join("lib").join("src.zip"), b"source-zip-data").unwrap();
        fs::write(root.join("lib").join("ct.sym"), b"ct-sym-data").unwrap();
        fs::write(
            root.join("release"),
            format!("JAVA_VERSION=\"{version}\"\nIMPLEMENTOR=\"Eclipse Adoptium\"\n"),
        )
        .unwrap();

        for (dir, file, data) in [
            ("jmods", "java.base.jmod", b"jmod-data".as_slice()),
            ("include", "jni.h", b"jni-header".as_slice()),
            ("demo", "app.jar", b"demo-jar".as_slice()),
            ("sample", "hello.java", b"sample".as_slice()),
            ("man/man1", "java.1", b"manpage".as_slice()),
            ("legal/java.base", "LICENSE", b"gpl".as_slice()),
        ] {
            let p = root.join(dir).join(file);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, data).unwrap();
        }
        fs::write(root.join("hs_err_pid4321.log"), b"crash").unwrap();
    }

    fn simple_paths(mc_root: &Path) -> McPaths {
        McPaths {
            instance_dir: mc_root.to_path_buf(),
            mc_root: mc_root.to_path_buf(),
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
    fn discovers_deep_runtime_java_in_game_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let mc_root = tmp.path().join(".minecraft");
        let deep_jdk = mc_root
            .join("runtime")
            .join("java-runtime-gamma")
            .join("windows-x64")
            .join("java-runtime-gamma");
        create_mock_jdk(&deep_jdk, "17.0.9");
        // 非 Java 的游戏大目录内即使有混淆文件也不会拖慢/误判
        fs::create_dir_all(mc_root.join("saves").join("MyWorld")).unwrap();

        let res = discover_java_installations(Some(&mc_root), &simple_paths(&mc_root), &[]);
        assert!(res.found_in_game);
        assert_eq!(res.installations.len(), 1);
        assert_eq!(res.installations[0].major_version, Some(17));
        assert_eq!(res.installations[0].source, "游戏目录");
    }

    #[test]
    fn falls_back_to_manual_path_when_missing_in_game_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let mc_root = tmp.path().join(".minecraft");
        fs::create_dir_all(&mc_root).unwrap();

        let empty = discover_java_installations(Some(&mc_root), &simple_paths(&mc_root), &[]);
        assert!(!empty.found_in_game);
        assert!(empty.installations.is_empty());

        let external_jdk = tmp.path().join("CustomJava").join("jdk-21");
        create_mock_jdk(&external_jdk, "21.0.2");
        let exe_path = external_jdk.join("bin").join(java_exe_name());

        let with_manual =
            discover_java_installations(Some(&mc_root), &simple_paths(&mc_root), &[exe_path]);
        assert!(!with_manual.found_in_game);
        assert_eq!(with_manual.installations.len(), 1);
        assert!(with_manual.installations[0].is_manual);
        assert_eq!(with_manual.installations[0].major_version, Some(21));
    }

    #[test]
    fn scans_and_deletes_useless_java_files_while_keeping_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let mc_root = tmp.path().join(".minecraft");
        let jdk = mc_root.join("java").join("jdk-17");
        create_mock_jdk(&jdk, "17.0.9");

        let opts = CleanOptions::default();
        let (items, discovery, warnings) = scan_java(Some(&mc_root), &simple_paths(&mc_root), &opts);
        assert!(warnings.is_empty());
        assert!(discovery.found_in_game);
        assert!(items.iter().all(|i| i.category == CategoryType::Java));

        let rels: HashSet<String> = items
            .iter()
            .filter_map(|i| i.meta.get("java_rel").cloned())
            .collect();
        for expect in [
            "bin/java.pdb",
            "lib/src.zip",
            "lib/ct.sym",
            "jmods",
            "include",
            "demo",
            "sample",
            "man",
            "hs_err_pid4321.log",
        ] {
            assert!(rels.contains(expect), "应扫出 {expect}，实际: {rels:?}");
        }
        // 默认不清理 legal 和 javac
        assert!(!rels.contains("legal"));
        assert!(!rels.contains("bin/javac.exe"));
        // 绝不能列出核心运行时
        assert!(!rels.contains("bin/java.exe"));
        assert!(!rels.contains("bin/java"));
        assert!(!rels.contains("bin/server.dll"));
        assert!(!rels.contains("lib/modules"));
        assert!(!rels.contains("release"));

        let summary = delete_items::<fn(usize, usize, &str)>(&items, true, true, 64, None);
        assert!(summary.failed.is_empty());
        assert!(!jdk.join("jmods").exists());
        assert!(!jdk.join("lib").join("src.zip").exists());
        assert!(!jdk.join("bin").join("java.pdb").exists());
        // 核心运行时文件必须完好无损
        assert!(jdk.join("bin").join(java_exe_name()).is_file());
        assert!(jdk.join("bin").join("server.dll").is_file());
        assert!(jdk.join("lib").join("modules").is_file());
        assert!(jdk.join("release").is_file());
    }
}
