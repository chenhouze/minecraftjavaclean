//! 启动方案解析模块。
//!
//! 直接读取 `versions/<版本>/<版本>.json`（含 `inheritsFrom` 继承链），
//! 自行拼接 classpath / JVM 参数 / 游戏参数，交给「打包单文件 MC」的启动器直接调用 java。
//!
//! 因为完全不经过启动器，官方启动器的「游戏文件校验 / 自动修复 / 重新下载」不会触发，
//! 被本工具优化过（去签名、重压缩）或定制过（主界面资源替换）的游戏本体 JAR 会原样加载。
//!
//! 账号固定为离线模式：不携带正版令牌，无法加入需要正版验证的服务器。

use crate::models::McPaths;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use zip::ZipArchive;

/// 解析启动方案所需的选项。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LaunchOptions {
    /// java 可执行文件路径；留空则使用 PATH 中的 `java`。
    pub java_path: String,
    /// 离线玩家名。
    pub username: String,
    /// 玩家 UUID；留空则按离线规则由玩家名推导。
    pub uuid: String,
    /// 最大堆内存，例如 `2G`、`4096M`；设为 `auto`（或 `自动`）时自动计算；留空则不添加 `-Xmx`。
    pub max_memory: String,
    /// 额外 JVM 参数（空格分隔）。
    pub extra_jvm_args: String,
    /// 是否解压 natives（老版本 / LWJGL 需要）。
    pub extract_natives: bool,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            java_path: String::new(),
            username: "Player".to_string(),
            uuid: String::new(),
            max_memory: "auto".to_string(),
            extra_jvm_args: String::new(),
            extract_natives: true,
        }
    }
}

/// 解析后的启动方案（尚未解压 natives，参数仍保留 `${...}` 占位符）。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct LaunchPlan {
    pub version_name: String,
    pub version_dir: PathBuf,
    pub jar_path: Option<PathBuf>,
    pub main_class: String,
    pub classpath: Vec<PathBuf>,
    pub native_jars: Vec<PathBuf>,
    pub game_dir: PathBuf,
    pub assets_dir: Option<PathBuf>,
    pub asset_index: String,
    pub library_dir: Option<PathBuf>,
    pub jvm_args: Vec<String>,
    pub game_args: Vec<String>,
    pub modern_args: bool,
    pub version_type: String,
    pub required_java: Option<u32>,
    pub java_command: String,
    pub java_source: String,
    pub missing_libraries: Vec<PathBuf>,
    /// 内存模式：`auto` / `fixed` / `none`。
    pub memory_mode: String,
    /// 实际解析出的最大堆内存（如 `4096M` / `4G`）。
    pub resolved_memory: String,
    /// 内存分配说明（用于界面展示）。
    pub memory_reason: String,
    /// 自动内存模式下的建议上限（MB），供运行时脚本动态适配使用。
    pub auto_memory_cap_mb: u64,
    /// 自动内存模式下的生成期回退值（MB）。
    pub auto_memory_fallback_mb: u64,
    /// 检测到的启用模组数量。
    pub mod_count: usize,
    /// 是否可以离线启动（依赖齐全、无需联网下载）。
    pub offline_ready: bool,
    /// 无法离线启动的原因。
    pub offline_blockers: Vec<String>,
    pub warnings: Vec<String>,
}


// ---------------------------------------------------------------- MD5 / 离线 UUID

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

/// 标准 MD5（仅用于推导离线 UUID，不用于安全场景）。
pub fn md5(data: &[u8]) -> [u8; 16] {
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;

    for chunk in msg.chunks(64) {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            let o = i * 4;
            *word = u32::from_le_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = f
                .wrapping_add(a)
                .wrapping_add(MD5_K[i])
                .wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(tmp.rotate_left(MD5_S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

/// 按离线规则（`OfflinePlayer:<名字>` 的 UUID v3）推导玩家 UUID。
pub fn offline_uuid(name: &str) -> String {
    let mut h = md5(format!("OfflinePlayer:{name}").as_bytes());
    h[6] = (h[6] & 0x0f) | 0x30; // version 3
    h[8] = (h[8] & 0x3f) | 0x80; // RFC 4122 variant
    let hex: String = h.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

// ---------------------------------------------------------------- Java 版本探测

/// 从 `java -version` 输出中解析主版本号（`1.8.0_412` → 8，`21.0.1` → 21）。
pub fn parse_java_major(text: &str) -> Option<u32> {
    let idx = text.find("version \"")? + "version \"".len();
    let rest = &text[idx..];
    let end = rest.find('"')?;
    let ver = &rest[..end];
    let mut parts = ver.split(['.', '-', '+', '_']);
    let first: u32 = parts.next()?.trim().parse().ok()?;
    if first == 1 {
        parts.next()?.trim().parse().ok()
    } else {
        Some(first)
    }
}

/// 运行 `java -version` 探测主版本号；失败返回 `None`。
pub fn probe_java_major(java: &str) -> Option<u32> {
    let cmd = if java.trim().is_empty() {
        "java"
    } else {
        java.trim()
    };
    let out = Command::new(cmd).arg("-version").output().ok()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    parse_java_major(&text)
}

// ---------------------------------------------------------------- Java 定位

/// Java 可执行文件解析结果。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct JavaResolution {
    /// 实际使用的 java 完整路径；为空表示交给脚本在运行时使用 PATH 中的 `java`。
    pub command: String,
    /// 解析来源说明（用于界面展示）。
    pub source: String,
    /// 是否在当前目录中找到。
    pub found_in_dir: bool,
}

fn java_exe_name() -> &'static str {
    if cfg!(windows) {
        "java.exe"
    } else {
        "java"
    }
}

/// 定位 java：手动指定（支持相对路径 / 目录）→ 游戏目录内文件夹搜索。
///
/// 刻意不看 `JAVA_HOME` / `PATH`：默认只认游戏目录里的 `java`、`jre`、`runtime` 等文件夹，
/// 避免玩家机器上装的其它 JDK 抢先生效导致版本不匹配。目录里一个都找不到时返回空命令，
/// 生成的脚本会用系统 `PATH` 里的 `java` 兜底。
pub fn resolve_java(search_dirs: &[PathBuf], explicit: &str) -> JavaResolution {
    resolve_java_for_major(search_dirs, explicit, None)
}

/// 把用户输入的 Java 路径规范化：
/// - 相对路径按游戏目录（`search_dirs[0]`）解析，找不到再按本程序所在目录；
/// - 输入是目录时，自动补 `bin\java.exe` 或目录下的 `java.exe`；
/// - 输入是文件时原样使用。
fn normalize_java_input(search_dirs: &[PathBuf], raw: &str) -> Option<String> {
    let t = raw.trim().trim_matches('"');
    if t.is_empty() {
        return None;
    }
    let p = Path::new(t);
    let path = if p.is_absolute() {
        p.to_path_buf()
    } else {
        let mut cand = search_dirs
            .first()
            .map(|d| d.join(p))
            .unwrap_or_else(|| p.to_path_buf());
        if !cand.exists() {
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    let alt = dir.join(p);
                    if alt.exists() {
                        cand = alt;
                    }
                }
            }
        }
        cand
    };

    if path.is_dir() {
        for c in [path.join("bin").join(java_exe_name()), path.join(java_exe_name())] {
            if c.is_file() {
                return Some(c.display().to_string());
            }
        }
        // 目录里没直接找到时，交给后面的目录搜索
        return None;
    }
    Some(path.display().to_string())
}

pub fn resolve_java_for_major(
    search_dirs: &[PathBuf],
    explicit: &str,
    required_major: Option<u32>,
) -> JavaResolution {
    if let Some(path) = normalize_java_input(search_dirs, explicit) {
        return JavaResolution {
            command: path,
            source: "手动指定".to_string(),
            found_in_dir: false,
        };
    }

    if let Some((exe, source)) = crate::java_scanner::find_best_java_in_dirs(search_dirs, required_major) {
        return JavaResolution {
            command: exe.display().to_string(),
            source,
            found_in_dir: true,
        };
    }

    JavaResolution {
        command: String::new(),
        source: "游戏目录内未找到 java / jre / runtime 文件夹，将直接使用系统 PATH 中的 java".to_string(),
        found_in_dir: false,
    }
}

// ---------------------------------------------------------------- 规则与占位符

/// 本启动方案固定使用的特性集合：全部关闭（不启用 demo、自定义分辨率、快速进入等）。
fn default_features() -> HashMap<String, bool> {
    [
        "is_demo_user",
        "has_custom_resolution",
        "has_quick_plays_support",
        "quickPlaySingleplayer",
        "quickPlayMultiplayer",
        "quickPlayRealms",
    ]
    .iter()
    .map(|k| (k.to_string(), false))
    .collect()
}

fn rule_applies(rule: &Value, features: &HashMap<String, bool>) -> bool {
    if let Some(os) = rule.get("os") {
        if let Some(name) = os.get("name").and_then(|n| n.as_str()) {
            if !name.eq_ignore_ascii_case("windows") {
                return false;
            }
        }
        if let Some(arch) = os.get("arch").and_then(|n| n.as_str()) {
            if !arch.eq_ignore_ascii_case("x86_64") && !arch.eq_ignore_ascii_case("amd64") {
                return false;
            }
        }
    }
    if let Some(feats) = rule.get("features").and_then(|f| f.as_object()) {
        for (k, v) in feats {
            let want = v.as_bool().unwrap_or(false);
            match features.get(k) {
                Some(have) if *have == want => {}
                _ => return false,
            }
        }
    }
    true
}

/// 计算 rules 是否允许（存在 rules 时默认不允许，由命中的规则决定）。
fn rules_allow(rules: Option<&Value>, features: &HashMap<String, bool>) -> bool {
    let Some(list) = rules.and_then(|r| r.as_array()) else {
        return true;
    };
    let mut allowed = false;
    for rule in list {
        if !rule_applies(rule, features) {
            continue;
        }
        match rule.get("action").and_then(|a| a.as_str()) {
            Some("allow") => allowed = true,
            Some("disallow") => allowed = false,
            _ => {}
        }
    }
    allowed
}

/// 展开 `arguments.game` / `arguments.jvm` 数组（元素可以是字符串或带 rules 的对象）。
fn collect_args(list: Option<&Value>, features: &HashMap<String, bool>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(arr) = list.and_then(|l| l.as_array()) else {
        return out;
    };
    for item in arr {
        match item {
            Value::String(s) => out.push(s.clone()),
            Value::Object(_) => {
                if !rules_allow(item.get("rules"), features) {
                    continue;
                }
                match item.get("value") {
                    Some(Value::String(s)) => out.push(s.clone()),
                    Some(Value::Array(vals)) => {
                        for v in vals {
                            if let Some(s) = v.as_str() {
                                out.push(s.to_string());
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    out
}

/// 替换 `${name}` 占位符；存在未知占位符时返回 `None`。
fn substitute(arg: &str, map: &HashMap<&str, String>) -> Option<String> {
    let mut out = String::with_capacity(arg.len());
    let mut rest = arg;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find('}')?;
        let key = &after[..end];
        match map.get(key) {
            Some(v) => out.push_str(v),
            None => return None,
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

// ---------------------------------------------------------------- 依赖库路径

/// Maven 坐标 → 相对路径（`group:artifact:version[:classifier][@ext]`）。
pub fn maven_to_path(name: &str, classifier: Option<&str>) -> Option<String> {
    let (coords, ext) = match name.split_once('@') {
        Some((c, e)) => (c, e),
        None => (name, "jar"),
    };
    let parts: Vec<&str> = coords.split(':').collect();
    if parts.len() < 3 {
        return None;
    }
    let group = parts[0].replace('.', "/");
    let artifact = parts[1];
    let version = parts[2];
    let cls = classifier.or_else(|| parts.get(3).copied()).filter(|c| !c.is_empty());
    let file = match cls {
        Some(c) => format!("{artifact}-{version}-{c}.{ext}"),
        None => format!("{artifact}-{version}.{ext}"),
    };
    Some(format!("{group}/{artifact}/{version}/{file}"))
}

/// 依赖库在 libraries 目录下的相对路径。
fn library_relative_path(lib: &Value, classifier: Option<&str>) -> Option<String> {
    let downloads = lib.get("downloads");
    if let Some(cls) = classifier {
        if let Some(p) = downloads
            .and_then(|d| d.get("classifiers"))
            .and_then(|c| c.get(cls))
            .and_then(|c| c.get("path"))
            .and_then(|p| p.as_str())
        {
            return Some(p.replace('\\', "/"));
        }
    } else if let Some(p) = downloads
        .and_then(|d| d.get("artifact"))
        .and_then(|a| a.get("path"))
        .and_then(|p| p.as_str())
    {
        return Some(p.replace('\\', "/"));
    }
    let name = lib.get("name").and_then(|n| n.as_str())?;
    maven_to_path(name, classifier)
}

fn is_native_jar(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.to_lowercase().contains("natives-windows"))
        .unwrap_or(false)
}

fn push_unique(list: &mut Vec<PathBuf>, value: PathBuf) {
    if !list.contains(&value) {
        list.push(value);
    }
}

/// 收集所有可能存在 `libraries/` 的目录。
pub fn library_dirs(paths: &McPaths, versions_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut bases: Vec<PathBuf> = Vec::new();
    for base in [&paths.instance_dir, &paths.mc_root] {
        push_unique(&mut bases, base.clone());
        if let Some(p1) = base.parent() {
            push_unique(&mut bases, p1.to_path_buf());
            if let Some(p2) = p1.parent() {
                push_unique(&mut bases, p2.to_path_buf());
            }
        }
    }
    for root in versions_roots {
        if let Some(p) = root.parent() {
            push_unique(&mut bases, p.to_path_buf());
        }
    }

    let mut dirs = Vec::new();
    for base in bases {
        let lib = base.join("libraries");
        if lib.is_dir() {
            push_unique(&mut dirs, lib);
        }
    }
    dirs
}

/// 收集所有可能的 `versions/` 根目录。
pub fn versions_roots(paths: &McPaths) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if paths
        .instance_dir
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("versions"))
    {
        if let Some(p) = paths.instance_dir.parent() {
            roots.push(p.to_path_buf());
        }
    }
    for base in [&paths.instance_dir, &paths.mc_root] {
        let v = base.join("versions");
        if v.is_dir() {
            push_unique(&mut roots, v);
        }
    }
    roots
}

fn find_version_dir(roots: &[PathBuf], name: &str) -> Option<PathBuf> {
    for root in roots {
        let dir = root.join(name);
        if dir.is_dir() {
            return Some(dir);
        }
    }
    None
}

/// 查找版本目录（依次在实例目录与 .minecraft 根目录的 `versions/` 下找）。
pub fn version_dir(paths: &McPaths, name: &str) -> Option<PathBuf> {
    find_version_dir(&versions_roots(paths), name)
}

/// 读取版本 JSON 及其 `inheritsFrom` 继承链（自身在前，父版本在后）。
fn load_chain(
    roots: &[PathBuf],
    name: &str,
    warnings: &mut Vec<String>,
) -> Vec<(String, Value)> {
    let mut chain: Vec<(String, Value)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut current = Some(name.to_string());

    while let Some(ver) = current {
        if chain.len() >= 16 || !seen.insert(ver.to_lowercase()) {
            break;
        }
        let Some(dir) = find_version_dir(roots, &ver) else {
            warnings.push(format!("未找到版本目录：{ver}（继承链中断）"));
            break;
        };
        let json_path = dir.join(format!("{ver}.json"));
        let Ok(raw) = fs::read_to_string(&json_path) else {
            warnings.push(format!("无法读取版本 JSON：{}", json_path.display()));
            break;
        };
        let Ok(value) = serde_json::from_str::<Value>(&raw) else {
            warnings.push(format!("版本 JSON 解析失败：{}", json_path.display()));
            break;
        };
        let parent = value
            .get("inheritsFrom")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        chain.push((ver, value));
        current = parent;
    }

    chain
}

/// 返回指定版本的继承链版本名（自身在前，父版本在后）。
pub fn version_chain(paths: &McPaths, name: &str) -> Result<Vec<String>, String> {
    let roots = versions_roots(paths);
    if roots.is_empty() {
        return Err("未找到 versions 目录，请确认所选目录是 .minecraft 或版本隔离目录。".to_string());
    }
    let mut warnings: Vec<String> = Vec::new();
    let chain = load_chain(&roots, name, &mut warnings);
    if chain.is_empty() {
        return Err(format!("无法读取版本 JSON：versions/{name}/{name}.json"));
    }
    Ok(chain.into_iter().map(|(v, _)| v).collect())
}

fn first_str<'a>(chain: &'a [(String, Value)], key: &str) -> Option<&'a str> {
    chain
        .iter()
        .find_map(|(_, json)| json.get(key).and_then(|v| v.as_str()))
}

fn first_u64(chain: &[(String, Value)], path: &[&str]) -> Option<u64> {
    chain.iter().find_map(|(_, json)| {
        let mut cur = json;
        for key in path {
            cur = cur.get(key)?;
        }
        cur.as_u64()
    })
}

// ---------------------------------------------------------------- 自动内存探测与计算

/// 判断是否为自动内存模式。
pub fn is_auto_memory(mem: &str) -> bool {
    let t = mem.trim();
    t.eq_ignore_ascii_case("auto") || t == "自动"
}

/// 读取当前系统的物理内存 `(总内存 MB, 当前可用内存 MB)`。
#[cfg(windows)]
pub fn system_memory_mb() -> Option<(u64, u64)> {
    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }
    extern "system" {
        fn GlobalMemoryStatusEx(lpBuffer: *mut MemoryStatusEx) -> i32;
    }
    // SAFETY: MemoryStatusEx matches Win32 MEMORYSTATUSEX and dw_length is initialized before call.
    unsafe {
        let mut status: MemoryStatusEx = std::mem::zeroed();
        status.dw_length = std::mem::size_of::<MemoryStatusEx>() as u32;
        if GlobalMemoryStatusEx(&mut status) != 0 {
            let total_mb = status.ull_total_phys / (1024 * 1024);
            let avail_mb = status.ull_avail_phys / (1024 * 1024);
            return Some((total_mb, avail_mb));
        }
    }
    None
}

#[cfg(not(windows))]
pub fn system_memory_mb() -> Option<(u64, u64)> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let mut total_kb = None;
    let mut avail_kb = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next()?.parse::<u64>().ok();
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next()?.parse::<u64>().ok();
        }
    }
    let t = total_kb? / 1024;
    let a = avail_kb.map(|v| v / 1024).unwrap_or(t / 2);
    Some((t, a))
}

/// 统计实例内启用的模组 JAR 数量（不含 `.disabled`）。
pub fn count_mods(paths: &McPaths) -> usize {
    let dir = paths
        .mods_dir
        .clone()
        .unwrap_or_else(|| paths.instance_dir.join("mods"));
    let Ok(rd) = fs::read_dir(&dir) else {
        return 0;
    };
    rd.flatten()
        .filter(|e| {
            let p = e.path();
            p.is_file()
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
        })
        .count()
}

/// 根据模组数量、加载器特征和 Java 版本估算合理的最大内存上限（MB）。
pub fn recommended_memory_cap_mb(
    mod_count: usize,
    required_java: Option<u32>,
    is_modded: bool,
) -> u64 {
    if mod_count > 200 {
        12288
    } else if mod_count > 100 {
        8192
    } else if mod_count > 30 {
        6144
    } else if mod_count > 0 || is_modded {
        4096
    } else if required_java.is_some_and(|j| j <= 8) {
        2048
    } else {
        4096
    }
}

/// 根据系统总内存、可用内存与实例目标上限计算最终 `-Xmx`（MB，按 256MB 对齐）。
pub fn calculate_auto_memory_mb(total_mb: u64, avail_mb: u64, cap_mb: u64) -> u64 {
    if total_mb == 0 {
        return cap_mb.clamp(1024, 4096);
    }
    let os_reserve = if total_mb >= 6144 {
        2048
    } else if total_mb >= 3072 {
        1536
    } else {
        total_mb / 2
    };
    let total_budget = total_mb
        .saturating_sub(os_reserve)
        .min((total_mb.saturating_mul(60)) / 100);
    let avail_budget = if avail_mb > 2048 {
        avail_mb - 1024
    } else if avail_mb > 0 {
        (avail_mb.saturating_mul(65)) / 100
    } else {
        total_budget
    };
    let raw = cap_mb.min(total_budget).min(avail_budget);
    let rounded = (raw / 256) * 256;
    let floor = if total_mb >= 3072 { 1024 } else { 512 };
    let max_safe = (total_budget / 256) * 256;
    rounded.max(floor).min(max_safe.max(512))
}

fn format_memory_mb(mb: u64) -> String {
    if mb >= 1024 && mb % 1024 == 0 {
        format!("{}G", mb / 1024)
    } else {
        format!("{mb}M")
    }
}

fn has_explicit_xmx(opts: &LaunchOptions) -> bool {
    opts.extra_jvm_args
        .split_whitespace()
        .any(|a| a.starts_with("-Xmx"))
}

// ---------------------------------------------------------------- 方案构建

/// 解析指定版本并构建启动方案。`version` 留空时自动推断（版本隔离目录）。
pub fn build_plan(
    paths: &McPaths,
    version: &str,
    opts: &LaunchOptions,
) -> Result<LaunchPlan, String> {
    let roots = versions_roots(paths);
    if roots.is_empty() {
        return Err("未找到 versions 目录，请确认所选目录是 .minecraft 或版本隔离目录。".to_string());
    }

    let name = if !version.trim().is_empty() {
        version.trim().to_string()
    } else if let Some(v) = paths.version_name.as_ref() {
        v.clone()
    } else {
        return Err("请先在顶部选择要启动的版本。".to_string());
    };

    let Some(version_dir) = find_version_dir(&roots, &name) else {
        return Err(format!("未找到版本目录：versions/{name}"));
    };

    let mut warnings: Vec<String> = Vec::new();
    let chain = load_chain(&roots, &name, &mut warnings);
    if chain.is_empty() {
        return Err(format!("无法读取版本 JSON：versions/{name}/{name}.json"));
    }

    let features = default_features();
    let lib_dirs = library_dirs(paths, &roots);
    if lib_dirs.is_empty() {
        warnings.push("未找到 libraries 目录，依赖库可能缺失。".to_string());
    }

    let mut plan = LaunchPlan {
        version_name: name.clone(),
        version_dir: version_dir.clone(),
        game_dir: paths.instance_dir.clone(),
        library_dir: lib_dirs.first().cloned(),
        version_type: first_str(&chain, "type").unwrap_or("release").to_string(),
        required_java: first_u64(&chain, &["javaVersion", "majorVersion"]).map(|v| v as u32),
        ..LaunchPlan::default()
    };

    // ---- Java：手动指定 → 游戏目录深度搜索 → 环境变量 ----
    let java = resolve_java_for_major(
        &[paths.instance_dir.clone(), paths.mc_root.clone()],
        &opts.java_path,
        plan.required_java,
    );
    plan.java_command = java.command;
    plan.java_source = java.source;

    // ---- 游戏本体 JAR：沿继承链找第一个存在的 <版本>.jar ----
    for (ver, _) in &chain {
        if let Some(dir) = find_version_dir(&roots, ver) {
            let jar = dir.join(format!("{ver}.jar"));
            if jar.is_file() {
                plan.jar_path = Some(jar);
                break;
            }
        }
    }
    if plan.jar_path.is_none() {
        // 兜底：版本目录里只有一个 JAR 时直接使用
        let mut jars: Vec<PathBuf> = fs::read_dir(&version_dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("jar"))
            })
            .collect();
        jars.sort();
        if jars.len() == 1 {
            warnings.push(format!(
                "未找到 {name}.jar，改用目录中唯一的 JAR：{}",
                jars[0].display()
            ));
            plan.jar_path = Some(jars[0].clone());
        } else {
            return Err(format!(
                "未找到游戏本体 JAR：versions/{name}/{name}.jar（该版本可能未下载完整）"
            ));
        }
    }
    if let Some(jar) = plan.jar_path.clone() {
        plan.classpath.push(jar);
    }

    // ---- 依赖库（父版本在前，自身在后，去重）----
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for (_, json) in chain.iter().rev() {
        let Some(libs) = json.get("libraries").and_then(|l| l.as_array()) else {
            continue;
        };
        for lib in libs {
            if !rules_allow(lib.get("rules"), &features) {
                continue;
            }
            let lib_name = lib.get("name").and_then(|n| n.as_str()).unwrap_or("(未命名)");

            // 旧式 natives：{ "natives": { "windows": "natives-windows-${arch}" } }
            let native_classifier = lib
                .get("natives")
                .and_then(|n| n.get("windows"))
                .and_then(|v| v.as_str())
                .map(|s| s.replace("${arch}", "64"));

            if let Some(cls) = native_classifier {
                let Some(rel) = library_relative_path(lib, Some(&cls)) else {
                    warnings.push(format!("无法解析 natives 依赖：{lib_name}"));
                    continue;
                };
                match resolve_in_dirs(&lib_dirs, &rel) {
                    Some(p) => {
                        if seen.insert(p.clone()) {
                            plan.native_jars.push(p);
                        }
                    }
                    None => plan.missing_libraries.push(lib_dirs[0].join(&rel)),
                }
                continue;
            }

            let Some(rel) = library_relative_path(lib, None) else {
                warnings.push(format!("无法解析依赖库：{lib_name}"));
                continue;
            };
            match resolve_in_dirs(&lib_dirs, &rel) {
                Some(p) => {
                    if seen.insert(p.clone()) {
                        if is_native_jar(&p) {
                            plan.native_jars.push(p.clone());
                        }
                        plan.classpath.push(p);
                    }
                }
                None => {
                    let expected = lib_dirs
                        .first()
                        .map(|d| d.join(&rel))
                        .unwrap_or_else(|| PathBuf::from(&rel));
                    plan.missing_libraries.push(expected);
                }
            }
        }
    }
    if !plan.missing_libraries.is_empty() {
        warnings.push(format!(
            "有 {} 个依赖库文件缺失，启动可能失败（建议先用启动器补全一次依赖）。",
            plan.missing_libraries.len()
        ));
    }

    // ---- 资源 ----
    plan.assets_dir = paths
        .assets_dir
        .clone()
        .filter(|p| p.is_dir())
        .or_else(|| {
            [paths.instance_dir.join("assets"), paths.mc_root.join("assets")]
                .into_iter()
                .find(|p| p.is_dir())
        });
    plan.asset_index = chain
        .iter()
        .find_map(|(_, json)| {
            json.get("assetIndex")
                .and_then(|a| a.get("id"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .or_else(|| first_str(&chain, "assets").map(|s| s.to_string()))
        .unwrap_or_else(|| "legacy".to_string());
    if plan.assets_dir.is_none() {
        warnings.push("未找到 assets 目录，游戏可能缺少资源（会显示黑屏或报错）。".to_string());
    }

    // ---- 主类与参数 ----
    plan.main_class = first_str(&chain, "mainClass")
        .unwrap_or("net.minecraft.client.main.Main")
        .to_string();

    let mut jvm_args: Vec<String> = Vec::new();
    let mut game_args: Vec<String> = Vec::new();
    let mut modern = false;
    for (_, json) in chain.iter().rev() {
        if let Some(args) = json.get("arguments") {
            modern = true;
            jvm_args.extend(collect_args(args.get("jvm"), &features));
            game_args.extend(collect_args(args.get("game"), &features));
        }
        if let Some(legacy) = json.get("minecraftArguments").and_then(|v| v.as_str()) {
            game_args.extend(legacy.split_whitespace().map(|s| s.to_string()));
        }
    }
    plan.modern_args = modern;
    plan.jvm_args = jvm_args;
    plan.game_args = game_args;

    if plan
        .jvm_args
        .iter()
        .any(|a| a == "-p" || a == "--module-path" || a.contains("bootstraplauncher"))
        || plan.main_class.contains("bootstraplauncher")
    {
        warnings.push(
            "该版本使用模块化启动（Forge 1.17+ 等），直接启动可能失败，建议仍使用启动器。".to_string(),
        );
    }

    // ---- 离线启动判定 ----
    let mut blockers: Vec<String> = Vec::new();
    if !plan.missing_libraries.is_empty() {
        blockers.push(format!(
            "缺少 {} 个依赖库文件，需要联网用启动器补全一次",
            plan.missing_libraries.len()
        ));
    }
    if plan.assets_dir.is_none() {
        blockers.push("缺少 assets 资源目录，游戏无法加载资源".to_string());
    }
    if !plan.native_jars.is_empty() && !opts.extract_natives {
        blockers.push("未解压 natives，本地库缺失会导致启动报错（请勾选「解压 natives」）".to_string());
    }
    if plan
        .jvm_args
        .iter()
        .any(|a| a == "-p" || a == "--module-path" || a.contains("bootstraplauncher"))
        || plan.main_class.contains("bootstraplauncher")
    {
        blockers.push("该版本使用模块化启动（Forge 1.17+ 等），脚本方式无法保证启动".to_string());
    }
    if let Some(req) = plan.required_java {
        match probe_java_major(&plan.java_command) {
            Some(v) if v < req => blockers.push(format!(
                "当前 Java {v} 低于该版本要求的 Java {req}（{}）",
                plan.java_source
            )),
            Some(_) => {}
            None => warnings.push(format!(
                "无法探测 Java 版本（{}），请确认已安装 Java {req} 或更高版本。",
                plan.java_source
            )),
        }
    }
    plan.offline_blockers = blockers;
    plan.offline_ready = plan.offline_blockers.is_empty();

    // ---- 内存方案解析（支持自动） ----
    let mod_count = count_mods(paths);
    plan.mod_count = mod_count;
    let lower_main = plan.main_class.to_lowercase();
    let lower_ver = plan.version_name.to_lowercase();
    let is_modded = mod_count > 0
        || lower_main.contains("fabric")
        || lower_main.contains("quilt")
        || lower_main.contains("forge")
        || lower_main.contains("launchwrapper")
        || lower_ver.contains("forge")
        || lower_ver.contains("fabric")
        || lower_ver.contains("quilt");

    if has_explicit_xmx(opts) {
        plan.memory_mode = "extra".to_string();
        plan.resolved_memory = opts
            .extra_jvm_args
            .split_whitespace()
            .find(|a| a.starts_with("-Xmx"))
            .unwrap_or("")
            .trim_start_matches("-Xmx")
            .to_string();
        plan.memory_reason = format!("使用额外 JVM 参数中的 -Xmx{}", plan.resolved_memory);
    } else if is_auto_memory(&opts.max_memory) {
        let cap_mb = recommended_memory_cap_mb(mod_count, plan.required_java, is_modded);
        let sys = system_memory_mb();
        let fallback_mb = match sys {
            Some((total, avail)) => calculate_auto_memory_mb(total, avail, cap_mb),
            None => cap_mb.min(4096),
        };
        let resolved = format_memory_mb(fallback_mb);
        plan.memory_mode = "auto".to_string();
        plan.auto_memory_cap_mb = cap_mb;
        plan.auto_memory_fallback_mb = fallback_mb;
        plan.resolved_memory = resolved.clone();
        plan.memory_reason = match sys {
            Some((total, avail)) => format!(
                "自动（当前建议 {resolved}，本机可用 {:.1} / 总计 {:.1} GB，模组 {mod_count} 个；启动时也会按实时内存动态适配）",
                avail as f64 / 1024.0,
                total as f64 / 1024.0,
            ),
            None => format!(
                "自动（默认回退 {resolved}，模组 {mod_count} 个；启动时将按实时系统内存动态计算）"
            ),
        };
    } else if opts.max_memory.trim().is_empty() {
        plan.memory_mode = "none".to_string();
        plan.resolved_memory = String::new();
        plan.memory_reason = "不指定 -Xmx（使用 JVM 默认上限）".to_string();
    } else {
        let mem = opts.max_memory.trim().to_string();
        plan.memory_mode = "fixed".to_string();
        plan.resolved_memory = mem.clone();
        plan.memory_reason = format!("固定 {mem}");
    }

    // 统一剥掉 Windows `\\?\` 前缀：这些路径最终会作为参数或环境变量交给 java，
    // 带前缀时程序调用会报「系统找不到指定的路径。」
    plan.version_dir = plain(plan.version_dir);
    plan.jar_path = plan.jar_path.map(plain);
    plan.game_dir = plain(plan.game_dir);
    plan.assets_dir = plan.assets_dir.map(plain);
    plan.library_dir = plan.library_dir.map(plain);
    plan.classpath = plan.classpath.into_iter().map(plain).collect();
    plan.native_jars = plan.native_jars.into_iter().map(plain).collect();
    plan.missing_libraries = plan.missing_libraries.into_iter().map(plain).collect();
    plan.java_command = plain(PathBuf::from(plan.java_command)).display().to_string();

    Ok(plan)
}

fn plain(p: PathBuf) -> PathBuf {
    crate::models::plain_path(p)
}

fn resolve_in_dirs(dirs: &[PathBuf], rel: &str) -> Option<PathBuf> {
    for dir in dirs {
        let p = dir.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// `-javaagent` 的 JAR 搜索目录：实例目录及其上级、版本目录、libraries 目录及其上级。
fn agent_search_dirs(plan: &LaunchPlan) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    push(plan.game_dir.clone());
    let mut cur = plan.game_dir.parent();
    let mut depth = 0;
    while let Some(p) = cur {
        push(p.to_path_buf());
        depth += 1;
        if depth >= 4 {
            break;
        }
        cur = p.parent();
    }
    if let Some(lib) = plan.library_dir.as_ref() {
        push(lib.clone());
        if let Some(p) = lib.parent() {
            push(p.to_path_buf());
        }
    }
    push(plan.version_dir.clone());
    dirs
}

/// 把版本 JSON 里的 `-javaagent` JAR 路径解析为绝对路径。
///
/// 启动器（如 PCL2）写入的往往是相对路径（例如 `.minecraft\libraries\org\glavo\...`），
/// 相对于启动器所在目录而不是游戏目录，直接照搬会因为工作目录不同而找不到文件。
fn resolve_agent_jar(plan: &LaunchPlan, raw: &str) -> Option<PathBuf> {
    let norm = raw.trim().trim_matches('"').replace('\\', "/");
    if norm.is_empty() {
        return None;
    }
    let abs = Path::new(&norm);
    if abs.is_absolute() {
        return abs.is_file().then(|| abs.to_path_buf());
    }

    let dirs = agent_search_dirs(plan);
    // 1) 直接拼到各候选目录
    if let Some(found) = resolve_in_dirs(&dirs, &norm) {
        return Some(found);
    }
    // 2) 去掉前导 .minecraft/ 或 minecraft/ 再拼
    for prefix in [".minecraft/", "minecraft/"] {
        if let Some(rest) = norm.strip_prefix(prefix) {
            if let Some(found) = resolve_in_dirs(&dirs, rest) {
                return Some(found);
            }
        }
    }
    // 3) 取 libraries/ 之后的相对路径拼到 libraries 目录
    if let Some(idx) = norm.find("libraries/") {
        let rest = &norm[idx + "libraries/".len()..];
        if let Some(lib) = plan.library_dir.as_ref() {
            let cand = lib.join(rest);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// 代理 JAR 是否可用：必须是可读 ZIP，且清单含 `Premain-Class` / `Agent-Class`。
/// 缺失或损坏的代理会让 JVM 在初始化阶段直接退出（`agent library failed Agent_OnLoad`）。
fn agent_jar_usable(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let Ok(mut zip) = ZipArchive::new(std::io::BufReader::new(file)) else {
        return false;
    };
    let Ok(mut entry) = zip.by_name("META-INF/MANIFEST.MF") else {
        return false;
    };
    let mut text = String::new();
    if entry.read_to_string(&mut text).is_err() {
        return false;
    }
    // 清单值可能折行，这里做宽松匹配
    let flat: String = text
        .lines()
        .map(|l| l.trim())
        .collect::<Vec<_>>()
        .join(" ");
    flat.contains("Premain-Class") || flat.contains("Agent-Class")
}

/// 处理一条 `-javaagent:` 参数：能定位且可用则改写为绝对路径，否则丢弃。
fn sanitize_javaagent(plan: &LaunchPlan, arg: &str) -> Option<String> {
    let rest = arg.strip_prefix("-javaagent:")?;
    let (jar_raw, options) = match rest.split_once('=') {
        Some((j, o)) => (j, Some(o)),
        None => (rest, None),
    };
    let jar = resolve_agent_jar(plan, jar_raw)?;
    if !agent_jar_usable(&jar) {
        return None;
    }
    let mut out = format!("-javaagent:{}", jar.display());
    if let Some(o) = options {
        out.push('=');
        out.push_str(o);
    }
    Some(out)
}

fn render_jvm_args(plan: &LaunchPlan, natives_dir: Option<&Path>) -> (Vec<String>, Vec<String>) {
    let mut map: HashMap<&str, String> = HashMap::new();
    map.insert("launcher_name", "mc-cleaner".to_string());
    map.insert("launcher_version", "1.0.0".to_string());
    map.insert("classpath_separator", ";".to_string());
    map.insert("version_name", plan.version_name.clone());
    if let Some(dir) = natives_dir {
        map.insert("natives_directory", dir.display().to_string());
    }
    if let Some(dir) = plan.library_dir.as_ref() {
        map.insert("library_directory", dir.display().to_string());
    }

    let mut out = Vec::new();
    let mut dropped = Vec::new();
    let mut skip_next = false;

    for arg in &plan.jvm_args {
        if skip_next {
            skip_next = false;
            continue;
        }
        // classpath 统一改用 CLASSPATH 环境变量，避免命令行长度超限
        if arg == "-cp" || arg == "-classpath" {
            skip_next = true;
            continue;
        }
        if arg.contains("${classpath}") {
            continue;
        }
        if arg.contains("${natives_directory}") && natives_dir.is_none() {
            dropped.push(arg.clone());
            continue;
        }
        // 启动器注入的 -javaagent：路径多为相对路径且可能已缺失，改写或丢弃
        if arg.starts_with("-javaagent:") {
            match sanitize_javaagent(plan, arg) {
                Some(v) => out.push(v),
                None => dropped.push(arg.clone()),
            }
            continue;
        }
        match substitute(arg, &map) {
            Some(v) => out.push(v),
            None => dropped.push(arg.clone()),
        }
    }

    (out, dropped)
}

fn render_game_args(plan: &LaunchPlan, opts: &LaunchOptions) -> (Vec<String>, Vec<String>) {
    let username = {
        let t = opts.username.trim();
        if t.is_empty() {
            "Player".to_string()
        } else {
            t.to_string()
        }
    };
    let uuid = {
        let t = opts.uuid.trim();
        if t.is_empty() {
            offline_uuid(&username)
        } else {
            t.to_string()
        }
    };

    let mut map: HashMap<&str, String> = HashMap::new();
    map.insert("auth_player_name", username);
    map.insert("auth_uuid", uuid);
    map.insert("auth_access_token", "0".to_string());
    map.insert("auth_session", "0".to_string());
    map.insert("auth_xuid", String::new());
    map.insert("clientid", String::new());
    map.insert("user_type", "legacy".to_string());
    map.insert("version_name", plan.version_name.clone());
    map.insert("version_type", plan.version_type.clone());
    map.insert("game_directory", plan.game_dir.display().to_string());
    map.insert("assets_index_name", plan.asset_index.clone());
    if let Some(dir) = plan.assets_dir.as_ref() {
        map.insert("assets_root", dir.display().to_string());
    }

    let mut out = Vec::new();
    let mut dropped = Vec::new();
    for arg in &plan.game_args {
        match substitute(arg, &map) {
            Some(v) => out.push(v),
            None => dropped.push(arg.clone()),
        }
    }

    // 新版参数里若缺少 --gameDir，则显式补上（脚本同时也会 cd 到游戏目录）
    if plan.modern_args && !out.iter().any(|a| a == "--gameDir" || a.starts_with("--gameDir=")) {
        out.push("--gameDir".to_string());
        out.push(plan.game_dir.display().to_string());
    }

    (out, dropped)
}

/// 解析后的启动命令：打包版启动器直接把它交给 java，不经过 cmd、不生成任何脚本。
#[derive(Debug, Clone)]
pub struct LaunchCommand {
    /// java 可执行文件。
    pub java: String,
    /// 完整参数（JVM 参数 + 主类 + 游戏参数）。
    pub args: Vec<String>,
    /// 通过 `CLASSPATH` 环境变量传递的 classpath（`;` 分隔）。
    pub classpath: String,
    /// 游戏运行目录。
    pub game_dir: PathBuf,
    /// 被忽略的参数与其它提示。
    pub warnings: Vec<String>,
}

/// 把解析结果拼成可直接执行的命令（JVM 参数 + 主类 + 游戏参数）。
///
/// 自动内存模式下在调用时按本机实时内存计算 `-Xmx`；classpath 走环境变量，
/// 避免命令行长度超限。
pub fn build_command(
    plan: &LaunchPlan,
    opts: &LaunchOptions,
    natives_dir: Option<&Path>,
) -> LaunchCommand {
    let (jvm_args, dropped_jvm) = render_jvm_args(plan, natives_dir);
    let (game_args, dropped_game) = render_game_args(plan, opts);

    let mut args: Vec<String> = Vec::new();
    let explicit_xmx = has_explicit_xmx(opts);
    let mem = opts.max_memory.trim();
    if !explicit_xmx && !mem.is_empty() {
        if is_auto_memory(mem) {
            let mb = system_memory_mb()
                .map(|(total, avail)| {
                    calculate_auto_memory_mb(total, avail, plan.auto_memory_cap_mb)
                })
                .filter(|mb| *mb > 0)
                .unwrap_or(plan.auto_memory_fallback_mb);
            if mb > 0 {
                args.push(format!("-Xmx{mb}M"));
            }
        } else {
            args.push(format!("-Xmx{mem}"));
        }
    }
    args.extend(jvm_args);
    args.push(plan.main_class.clone());
    args.extend(game_args);

    let mut warnings = plan.warnings.clone();
    for a in dropped_jvm.iter().chain(dropped_game.iter()) {
        warnings.push(format!("已忽略参数：{a}"));
    }

    LaunchCommand {
        java: plan.java_command.trim().to_string(),
        args,
        classpath: plan
            .classpath
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(";"),
        game_dir: plan.game_dir.clone(),
        warnings,
    }
}

// ---------------------------------------------------------------- natives 解压
/// 把 natives JAR 内的库文件解压到目标目录（只取文件名，避免路径穿越）。
pub fn extract_native_jars(jars: &[PathBuf], target: &Path) -> Result<usize, String> {
    fs::create_dir_all(target)
        .map_err(|e| format!("无法创建 natives 目录 {}：{e}", target.display()))?;

    let mut count = 0usize;
    for jar in jars {
        let file = File::open(jar).map_err(|e| format!("无法打开 {}：{e}", jar.display()))?;
        let mut zip =
            ZipArchive::new(file).map_err(|e| format!("无法读取 {}：{e}", jar.display()))?;
        for i in 0..zip.len() {
            let mut entry = match zip.by_index(i) {
                Ok(e) => e,
                Err(_) => continue,
            };
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().to_string();
            if name.to_lowercase().starts_with("meta-inf/") {
                continue;
            }
            let Some(file_name) = Path::new(&name).file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if file_name.is_empty() {
                continue;
            }
            let mut buf = Vec::new();
            if entry.read_to_end(&mut buf).is_err() {
                continue;
            }
            if fs::write(target.join(file_name), &buf).is_ok() {
                count += 1;
            }
        }
    }
    Ok(count)
}

// ---------------------------------------------------------------- 单元测试

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn md5_matches_known_vectors() {
        assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hex(&md5(b"The quick brown fox jumps over the lazy dog")),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
    }

    #[test]
    fn offline_uuid_is_deterministic_v3() {
        let a = offline_uuid("Player");
        let b = offline_uuid("Player");
        assert_eq!(a, b);
        assert_ne!(a, offline_uuid("Player2"));
        assert_eq!(a.len(), 36);
        assert_eq!(a.as_bytes()[14], b'3');
        let variant = u8::from_str_radix(&a[19..20], 16).unwrap();
        assert!(variant >= 8);
    }

    #[test]
    fn java_major_parsing() {
        assert_eq!(
            parse_java_major("openjdk version \"1.8.0_412\"\n"),
            Some(8)
        );
        assert_eq!(parse_java_major("openjdk version \"21.0.1\" 2023"), Some(21));
        assert_eq!(parse_java_major("no version here"), None);
    }

    #[test]
    fn maven_path_derivation() {
        assert_eq!(
            maven_to_path("org.lwjgl:lwjgl:3.3.3", None).unwrap(),
            "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar"
        );
        assert_eq!(
            maven_to_path("net.java.dev.jna:jna:5.14.0", Some("natives-windows")).unwrap(),
            "net/java/dev/jna/jna/5.14.0/jna-5.14.0-natives-windows.jar"
        );
        assert_eq!(
            maven_to_path("com.example:lib:1.0:extra@zip", None).unwrap(),
            "com/example/lib/1.0/lib-1.0-extra.zip"
        );
        assert!(maven_to_path("bad-name", None).is_none());
    }

    #[test]
    fn rules_evaluation() {
        let features = default_features();
        let allow_all = serde_json::json!([{"action":"allow"}]);
        assert!(rules_allow(Some(&allow_all), &features));

        let osx_only = serde_json::json!([{"os":{"name":"osx"},"action":"allow"}]);
        assert!(!rules_allow(Some(&osx_only), &features));

        let win_only = serde_json::json!([{"os":{"name":"windows"},"action":"allow"}]);
        assert!(rules_allow(Some(&win_only), &features));

        let demo_only =
            serde_json::json!([{"features":{"is_demo_user":true},"action":"allow"}]);
        assert!(!rules_allow(Some(&demo_only), &features));

        let not_demo =
            serde_json::json!([{"features":{"is_demo_user":false},"action":"allow"}]);
        assert!(rules_allow(Some(&not_demo), &features));

        assert!(rules_allow(None, &features));
    }

    #[test]
    fn substitution_reports_unknown_placeholders() {
        let mut map: HashMap<&str, String> = HashMap::new();
        map.insert("a", "1".to_string());
        assert_eq!(substitute("--x=${a}", &map).unwrap(), "--x=1");
        assert!(substitute("--x=${b}", &map).is_none());
        assert_eq!(substitute("plain", &map).unwrap(), "plain");
    }

    #[test]
    fn java_input_supports_relative_and_folder() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().to_path_buf();

        // 相对路径：按游戏目录解析
        let jre_bin = base.join("runtime").join("bin");
        fs::create_dir_all(&jre_bin).unwrap();
        fs::write(jre_bin.join(java_exe_name()), b"stub").unwrap();

        let rel = resolve_java(&[base.clone()], "runtime");
        assert!(!rel.command.is_empty(), "目录应被解析成 java 可执行文件");
        assert!(rel.command.ends_with(java_exe_name()));
        assert!(rel.command.contains("runtime"));

        let rel_file = resolve_java(&[base.clone()], r"runtime\bin\java.exe");
        assert_eq!(rel_file.command, jre_bin.join(java_exe_name()).display().to_string());

        // 绝对路径保持原样
        let abs = jre_bin.join(java_exe_name()).display().to_string();
        assert_eq!(resolve_java(&[base.clone()], &abs).command, abs);

        // 默认（留空）只认游戏目录内的文件夹，不读环境变量
        let empty = tempfile::tempdir().unwrap();
        let none = resolve_java(&[empty.path().to_path_buf()], "");
        assert!(none.command.is_empty());
        assert!(!none.found_in_dir);
    }

    #[test]
    fn java_search_prefers_current_dir() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join(java_exe_name()), b"stub").unwrap();

        let found = resolve_java(&[dir.path().to_path_buf()], "");
        assert!(found.found_in_dir);
        assert!(found.command.ends_with(java_exe_name()));

        let explicit = resolve_java(&[dir.path().to_path_buf()], "D:\\jdk\\bin\\java.exe");
        assert_eq!(explicit.command, "D:\\jdk\\bin\\java.exe");
        assert!(!explicit.found_in_dir);

        let empty = tempfile::tempdir().unwrap();
        let fallback = resolve_java(&[empty.path().to_path_buf()], "");
        assert!(!fallback.found_in_dir);
    }

    /// 构造一个带清单的假代理 JAR。
    fn write_agent_jar(path: &Path, with_premain: bool) {
        use std::io::Write;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let file = File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let manifest = if with_premain {
            "Manifest-Version: 1.0\r\nPremain-Class: com.example.Agent\r\n\r\n"
        } else {
            "Manifest-Version: 1.0\r\nMain-Class: com.example.App\r\n\r\n"
        };
        zip.start_file("META-INF/MANIFEST.MF", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.finish().unwrap();
    }

    fn plan_with_dirs(game_dir: &Path, library_dir: &Path) -> LaunchPlan {
        LaunchPlan {
            game_dir: game_dir.to_path_buf(),
            version_dir: game_dir.join("versions").join("1.21.1"),
            library_dir: Some(library_dir.to_path_buf()),
            ..LaunchPlan::default()
        }
    }

    #[test]
    fn javaagent_relative_path_is_resolved_to_absolute() {
        let root = tempfile::tempdir().unwrap();
        let game_dir = root.path().join(".minecraft");
        let lib_dir = game_dir.join("libraries");
        fs::create_dir_all(&game_dir).unwrap();
        let jar = lib_dir.join("org/glavo/lwjgl-unsafe-agent/2.0/lwjgl-unsafe-agent-2.0.jar");
        write_agent_jar(&jar, true);

        let plan = plan_with_dirs(&game_dir, &lib_dir);

        // 启动器写法：相对启动器目录的 .minecraft\libraries\...
        let arg = "-javaagent:.minecraft\\libraries\\org\\glavo\\lwjgl-unsafe-agent\\2.0\\lwjgl-unsafe-agent-2.0.jar";
        let fixed = sanitize_javaagent(&plan, arg).expect("应能定位到代理 JAR");
        assert!(fixed.starts_with("-javaagent:"));
        let path_part = &fixed["-javaagent:".len()..];
        assert!(Path::new(path_part).is_absolute());
        assert!(Path::new(path_part).is_file());

        // 带参数的形式
        let with_opt = "-javaagent:.minecraft\\libraries\\org\\glavo\\lwjgl-unsafe-agent\\2.0\\lwjgl-unsafe-agent-2.0.jar=foo";
        let fixed2 = sanitize_javaagent(&plan, with_opt).unwrap();
        assert!(fixed2.ends_with("=foo"));
    }

    #[test]
    fn missing_or_broken_javaagent_is_dropped() {
        let root = tempfile::tempdir().unwrap();
        let game_dir = root.path().join(".minecraft");
        let lib_dir = game_dir.join("libraries");
        fs::create_dir_all(&game_dir).unwrap();
        let plan = plan_with_dirs(&game_dir, &lib_dir);

        // 文件不存在
        assert!(sanitize_javaagent(&plan, "-javaagent:.minecraft\\libraries\\org\\x\\a.jar").is_none());

        // 文件存在但清单没有 Premain-Class / Agent-Class
        let broken = lib_dir.join("org/x/a.jar");
        write_agent_jar(&broken, false);
        assert!(sanitize_javaagent(&plan, "-javaagent:.minecraft\\libraries\\org\\x\\a.jar").is_none());

        // 完全不是 ZIP
        let garbage = lib_dir.join("org/y/b.jar");
        fs::create_dir_all(garbage.parent().unwrap()).unwrap();
        fs::write(&garbage, b"not a zip").unwrap();
        assert!(sanitize_javaagent(&plan, "-javaagent:.minecraft\\libraries\\org\\y\\b.jar").is_none());
    }

    #[test]
    fn auto_memory_calculation_respects_budget() {
        // 16G 机器、可用 10G、上限 12G → 预留 2G 后取 min(14G, 9.6G) 与可用预算
        let mb = calculate_auto_memory_mb(16384, 10240, 12288);
        assert!(mb <= 12288 && mb >= 1024);
        assert_eq!(mb % 256, 0);

        // 小内存机器不会给超过总量的一半预算
        let small = calculate_auto_memory_mb(2048, 512, 8192);
        assert!(small <= 1024);

        // 探测失败时回退到上限并夹在合理范围
        assert_eq!(calculate_auto_memory_mb(0, 0, 8192), 4096);
    }

    #[test]
    fn auto_memory_keywords_are_recognized() {
        assert!(is_auto_memory("auto"));
        assert!(is_auto_memory("AUTO"));
        assert!(is_auto_memory(" 自动 "));
        assert!(!is_auto_memory("4G"));
        assert!(!is_auto_memory(""));
    }

    #[test]
    fn build_command_drops_broken_javaagent_and_uses_env_classpath() {
        let root = tempfile::tempdir().unwrap();
        let game_dir = root.path().join(".minecraft");
        let lib_dir = game_dir.join("libraries");
        fs::create_dir_all(&game_dir).unwrap();
        let mut plan = plan_with_dirs(&game_dir, &lib_dir);
        plan.version_name = "1.21.1".to_string();
        plan.main_class = "net.minecraft.client.main.Main".to_string();
        plan.classpath = vec![lib_dir.join("a.jar"), lib_dir.join("b.jar")];
        plan.jvm_args = vec![
            "-javaagent:.minecraft\\libraries\\org\\x\\a.jar".to_string(),
            "-cp".to_string(),
            "${classpath}".to_string(),
            "-Xms1G".to_string(),
        ];
        plan.game_args = vec!["--username".to_string(), "${auth_player_name}".to_string()];
        plan.java_command = r"C:\Java\bin\java.exe".to_string();
        plan.auto_memory_cap_mb = 8192;
        plan.auto_memory_fallback_mb = 4096;

        let opts = LaunchOptions {
            username: "Steve".to_string(),
            max_memory: "4G".to_string(),
            ..LaunchOptions::default()
        };
        let cmd = build_command(&plan, &opts, None);

        assert_eq!(cmd.java, r"C:\Java\bin\java.exe");
        assert!(!cmd.args.iter().any(|a| a.starts_with("-javaagent:")));
        assert!(cmd.args.iter().any(|a| a == "-Xms1G"));
        assert!(!cmd
            .args
            .iter()
            .any(|a| a == "-cp" || a.contains("${classpath}")));
        assert!(cmd.args.iter().any(|a| a == "-Xmx4G"));
        assert_eq!(
            cmd.classpath,
            format!(
                "{};{}",
                lib_dir.join("a.jar").display(),
                lib_dir.join("b.jar").display()
            )
        );
        assert!(cmd
            .args
            .contains(&"net.minecraft.client.main.Main".to_string()));
        assert!(cmd.args.contains(&"Steve".to_string()));
        assert!(cmd.warnings.iter().any(|w| w.contains("已忽略参数")));
    }
}
