//! 游戏主界面（标题画面）资源编辑模块。
//!
//! 通过重打包的方式替换 `.jar` 内的主界面相关条目：
//! - Logo / 副标题 / 全景背景 / 菜单背景 / 按钮贴图 / 窗口图标 / 字体贴图（PNG）
//! - 标题下方随机标语（`texts/splashes.txt`）、制作人员名单（`texts/credits.json`）
//! - 语言文件中的任意文字键（菜单、按钮名称、物品名等）
//! - `pack.mcmeta` 描述
//!
//! 安全策略与 JAR 优化一致：写临时文件 → 完整校验 → 备份 `.bak` → 替换；
//! 首次修改某条目时会把原始字节另存到 `.mc-cleaner-originals/`，可随时单条目还原。

use crate::jar_optimizer::is_signature_entry;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// 主界面条目类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum MenuEntryKind {
    Logo,
    Edition,
    Panorama,
    Background,
    Widget,
    Icon,
    Font,
    Splash,
    Credits,
    Lang,
    PackMeta,
    Other,
}

impl MenuEntryKind {
    pub fn label(self) -> &'static str {
        match self {
            MenuEntryKind::Logo => "主 Logo / 标识",
            MenuEntryKind::Edition => "副标题",
            MenuEntryKind::Panorama => "全景背景",
            MenuEntryKind::Background => "菜单背景",
            MenuEntryKind::Widget => "按钮 / 控件贴图",
            MenuEntryKind::Icon => "游戏图标",
            MenuEntryKind::Font => "字体贴图",
            MenuEntryKind::Splash => "随机标语",
            MenuEntryKind::Credits => "制作人员名单",
            MenuEntryKind::Lang => "语言文字",
            MenuEntryKind::PackMeta => "资源包描述",
            MenuEntryKind::Other => "其它",
        }
    }
}

/// JAR 内一个可编辑的主界面条目。
#[derive(Debug, Clone, serde::Serialize)]
pub struct MenuEntry {
    pub name: String,
    pub size: u64,
    pub kind: MenuEntryKind,
    /// 是否已保存原始副本（可还原）
    pub has_original: bool,
}

/// 语言文件里的一条主界面文字。
#[derive(Debug, Clone, serde::Serialize)]
pub struct LangMenuItem {
    pub key: String,
    pub value: String,
}

/// 一个可编辑的语言文件。
#[derive(Debug, Clone, serde::Serialize)]
pub struct LangMenuFile {
    pub entry_name: String,
    /// 语言代码，例如 `zh_cn`。
    pub lang_code: String,
    pub items: Vec<LangMenuItem>,
}

/// 主界面快照。
#[derive(Debug, Clone, serde::Serialize)]
pub struct MenuSnapshot {
    pub jar: PathBuf,
    pub entries: Vec<MenuEntry>,
    pub splash: Option<String>,
    pub langs: Vec<LangMenuFile>,
    /// 制作人员名单：(条目名, 文本内容)
    pub credits: Option<(String, String)>,
    /// `pack.mcmeta` 原始描述文本
    pub pack_description: Option<String>,
}

/// 优先解析的语言（按顺序），最多 6 个，避免模组包里几十种语言拖慢读取。
const PREFERRED_LANGS: &[&str] = &["zh_cn", "zh_tw", "zh_hk", "en_us", "en_gb", "ja_jp"];

/// 常用主界面 / 按钮名称键与中文说明，用于界面快速定位。
const COMMON_KEYS: &[(&str, &str)] = &[
    ("menu.singleplayer", "按钮：单人游戏"),
    ("menu.multiplayer", "按钮：多人游戏"),
    ("menu.online", "按钮：Minecraft Realms"),
    ("menu.mods", "按钮：模组"),
    ("menu.options", "按钮：选项"),
    ("menu.quit", "按钮：退出游戏"),
    ("menu.returnToGame", "按钮：回到游戏"),
    ("menu.returnToMenu", "按钮：保存并退到标题画面"),
    ("menu.disconnect", "按钮：断开连接"),
    ("menu.shareToLan", "按钮：对局域网开放"),
    ("menu.playerReporting", "按钮：玩家举报"),
    ("menu.sendFeedback", "按钮：提供反馈"),
    ("menu.reportBugs", "按钮：报告漏洞"),
    ("menu.game", "按钮：游戏菜单"),
    ("menu.title", "标题：游戏菜单"),
    ("menu.saveAndQuit", "按钮：保存并退出"),
    ("title.singleplayer", "标题：单人游戏"),
    ("title.multiplayer", "标题：多人游戏"),
    ("title.credits", "按钮：制作人员名单"),
    ("title.credits.screen", "标题：制作人员名单"),
    ("selectWorld.title", "标题：选择世界"),
    ("selectWorld.select", "按钮：进入选中的世界"),
    ("selectWorld.create", "按钮：创建新的世界"),
    ("selectWorld.edit", "按钮：编辑"),
    ("selectWorld.delete", "按钮：删除"),
    ("selectWorld.recreate", "按钮：重建"),
    ("multiplayer.title", "标题：多人游戏"),
    ("multiplayer.connect", "按钮：连接服务器"),
    ("options.title", "标题：选项"),
    ("options.done", "按钮：完成"),
    ("gui.done", "按钮：完成"),
    ("gui.cancel", "按钮：取消"),
    ("gui.back", "按钮：返回"),
    ("gui.toTitle", "按钮：返回标题画面"),
    ("gui.toMenu", "按钮：返回菜单"),
    ("gui.yes", "按钮：是"),
    ("gui.no", "按钮：否"),
    ("menu.custom_options", "按钮：自定义选项"),
];

/// 返回常用键的中文说明。
pub fn common_key_label(key: &str) -> Option<&'static str> {
    COMMON_KEYS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, label)| *label)
}

/// 一次写入请求。
#[derive(Debug, Clone, serde::Serialize)]
pub struct EntryReplacement {
    pub name: String,
    pub data: Vec<u8>,
}

/// 写入结果。
#[derive(Debug, Clone, serde::Serialize)]
pub struct WriteOutcome {
    pub before_size: u64,
    pub after_size: u64,
    pub backup_path: Option<PathBuf>,
    pub replaced: Vec<String>,
}

fn norm(name: &str) -> String {
    name.replace('\\', "/")
}

/// 判断条目是否属于主界面资源，并给出分类。
pub fn classify_entry(name: &str) -> Option<MenuEntryKind> {
    let n = norm(name).to_lowercase();
    // JAR 根目录的 pack.mcmeta：资源包 / 数据包描述
    if n == "pack.mcmeta" {
        return Some(MenuEntryKind::PackMeta);
    }
    // 只处理游戏本体资源，跳过其它命名空间
    if !n.starts_with("assets/minecraft/") {
        return None;
    }
    let rel = &n["assets/minecraft/".len()..];

    if rel == "texts/splashes.txt" {
        return Some(MenuEntryKind::Splash);
    }
    if rel == "texts/credits.json" || rel == "texts/credits.txt" {
        return Some(MenuEntryKind::Credits);
    }
    if rel == "icon.png" || rel == "pack.png" || rel.starts_with("icons/") {
        return Some(MenuEntryKind::Icon);
    }
    if rel.starts_with("textures/font/") && rel.ends_with(".png") {
        return Some(MenuEntryKind::Font);
    }
    if matches!(
        rel,
        "textures/gui/options_background.png"
            | "textures/gui/menu_background.png"
            | "textures/gui/menu_list_background.png"
    ) {
        return Some(MenuEntryKind::Background);
    }
    // 按钮与其它界面控件贴图
    if rel == "textures/gui/widgets.png" || rel.starts_with("textures/gui/widgets/") {
        return Some(MenuEntryKind::Widget);
    }
    if rel.starts_with("textures/gui/title/") && rel.ends_with(".png") {
        if rel.ends_with("title/minecraft.png") || rel.ends_with("title/minceraft.png") {
            return Some(MenuEntryKind::Logo);
        }
        if rel.ends_with("title/edition.png") {
            return Some(MenuEntryKind::Edition);
        }
        if rel.contains("panorama") {
            return Some(MenuEntryKind::Panorama);
        }
        if rel.contains("/background/") {
            return Some(MenuEntryKind::Background);
        }
        if rel.contains("mojangstudios") || rel.contains("mojang") {
            return Some(MenuEntryKind::Logo);
        }
        return Some(MenuEntryKind::Other);
    }
    if rel.starts_with("lang/") && rel.ends_with(".json") {
        return Some(MenuEntryKind::Lang);
    }
    None
}

/// 可直接编辑文本内容的条目类型。
pub fn is_text_entry(kind: MenuEntryKind) -> bool {
    matches!(
        kind,
        MenuEntryKind::Splash | MenuEntryKind::Credits | MenuEntryKind::Lang | MenuEntryKind::PackMeta
    )
}

fn is_menu_text_key(key: &str) -> bool {
    key.starts_with("menu.") || key.starts_with("titleScreen.")
}

/// 原始副本存放目录：`<jar 所在目录>/.mc-cleaner-originals/<jar 文件名>/`
pub fn original_store_dir(jar: &Path) -> PathBuf {
    let dir = jar.parent().unwrap_or_else(|| Path::new("."));
    let stem = jar
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown.jar");
    dir.join(".mc-cleaner-originals").join(stem)
}

fn original_store_file(jar: &Path, entry_name: &str) -> PathBuf {
    original_store_dir(jar).join(norm(entry_name).replace('/', "__"))
}

/// 是否已保存该条目的原始副本。
pub fn has_original(jar: &Path, entry_name: &str) -> bool {
    original_store_file(jar, entry_name).is_file()
}

/// 读取已保存的原始副本。
pub fn load_original(jar: &Path, entry_name: &str) -> Option<Vec<u8>> {
    fs::read(original_store_file(jar, entry_name)).ok()
}

fn stash_original(jar: &Path, entry_name: &str, data: &[u8]) -> io::Result<()> {
    let target = original_store_file(jar, entry_name);
    if target.is_file() {
        return Ok(()); // 只保留最早的一份原始数据
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(target, data)
}

/// 读取 JAR 内某个条目的全部字节。
pub fn read_entry(jar: &Path, entry_name: &str) -> io::Result<Vec<u8>> {
    let file = File::open(jar)?;
    let mut archive = ZipArchive::new(BufReader::new(file))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("无法打开 JAR: {e}")))?;
    let mut entry = archive.by_name(entry_name).map_err(|_| {
        io::Error::new(io::ErrorKind::NotFound, format!("条目不存在: {entry_name}"))
    })?;
    let mut buf = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut buf)?;
    Ok(buf)
}

/// 读取主界面快照（资源清单 + 标语文本 + 制作人员名单 + 语言文字 + 资源包描述）。
pub fn load_menu_snapshot(jar: &Path) -> io::Result<MenuSnapshot> {
    let file = File::open(jar)?;
    let mut archive = ZipArchive::new(BufReader::new(file))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("无法打开 JAR: {e}")))?;

    let mut entries: Vec<MenuEntry> = Vec::new();
    let mut lang_entries: Vec<(String, String)> = Vec::new(); // (条目名, 语言代码)

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("读取条目失败: {e}")))?;
        if entry.is_dir() {
            continue;
        }
        let name = norm(entry.name());
        let Some(kind) = classify_entry(&name) else {
            continue;
        };
        let size = entry.size();
        if kind == MenuEntryKind::Lang {
            let lower = name.to_lowercase();
            let code = lower
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .trim_end_matches(".json")
                .to_string();
            lang_entries.push((name.clone(), code));
        }
        entries.push(MenuEntry {
            name: name.clone(),
            size,
            kind,
            has_original: has_original(jar, &name),
        });
    }

    // ---- 选择要解析的语言：优先常用语言，最多 6 个 ----
    let mut chosen: Vec<(String, String)> = Vec::new();
    for code in PREFERRED_LANGS {
        if let Some(hit) = lang_entries.iter().find(|(_, c)| c == code) {
            chosen.push(hit.clone());
        }
    }
    if chosen.is_empty() {
        let mut all = lang_entries.clone();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        chosen.extend(all.into_iter().take(2));
    }

    let mut langs: Vec<LangMenuFile> = Vec::new();
    for (entry_name, code) in chosen {
        let mut raw = Vec::new();
        {
            let Ok(mut entry) = archive.by_name(&entry_name) else {
                continue;
            };
            if entry.read_to_end(&mut raw).is_err() {
                continue;
            }
        }
        let Ok(text) = String::from_utf8(raw) else {
            continue;
        };
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&text)
        else {
            continue;
        };
        let mut items: Vec<LangMenuItem> = map
            .iter()
            .filter_map(|(k, v)| {
                v.as_str().map(|s| LangMenuItem {
                    key: k.clone(),
                    value: s.to_string(),
                })
            })
            .collect();
        items.sort_by(|a, b| a.key.cmp(&b.key));
        langs.push(LangMenuFile {
            entry_name,
            lang_code: code,
            items,
        });
    }
    langs.sort_by(|a, b| {
        let rank = |c: &str| {
            PREFERRED_LANGS
                .iter()
                .position(|p| *p == c)
                .unwrap_or(usize::MAX)
        };
        rank(&a.lang_code).cmp(&rank(&b.lang_code))
    });

    // ---- 标语 ----
    let splash = read_text_entry(&mut archive, "assets/minecraft/texts/splashes.txt").ok();

    // ---- 制作人员名单 ----
    let credits = ["assets/minecraft/texts/credits.json", "assets/minecraft/texts/credits.txt"]
        .iter()
        .find_map(|n| read_text_entry(&mut archive, n).ok().map(|t| (n.to_string(), t)));

    // ---- pack.mcmeta 描述 ----
    let pack_description =
        read_text_entry(&mut archive, "pack.mcmeta").ok().and_then(|t| {
            serde_json::from_str::<serde_json::Value>(&t)
                .ok()
                .and_then(|v| {
                    v.get("pack")
                        .and_then(|p| p.get("description"))
                        .and_then(|d| d.as_str())
                        .map(|s| s.to_string())
                })
        });

    entries.sort_by(|a, b| a.name.cmp(&b.name));

    Ok(MenuSnapshot {
        jar: jar.to_path_buf(),
        entries,
        splash,
        langs,
        credits,
        pack_description,
    })
}

fn read_text_entry<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> io::Result<String> {
    let mut entry = archive
        .by_name(name)
        .map_err(|_| io::Error::new(io::ErrorKind::NotFound, format!("条目不存在: {name}")))?;
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).to_string())
}

/// 生成任意文本条目的直接替换数据。
pub fn build_text_replacement(entry_name: &str, text: &str) -> EntryReplacement {
    EntryReplacement {
        name: norm(entry_name),
        data: text.replace("\r\n", "\n").into_bytes(),
    }
}

/// 生成 `pack.mcmeta` 替换数据：只改 `pack.description`，其余字段保持原样。
pub fn build_pack_meta_replacement(jar: &Path, description: &str) -> io::Result<EntryReplacement> {
    let raw = read_entry(jar, "pack.mcmeta")?;
    let text = String::from_utf8(raw)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "pack.mcmeta 不是 UTF-8"))?;
    let mut value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("解析 pack.mcmeta 失败: {e}")))?;
    let Some(root) = value.as_object_mut() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pack.mcmeta 不是 JSON 对象",
        ));
    };
    let pack = root
        .entry("pack".to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    let Some(pack) = pack.as_object_mut() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pack.mcmeta 的 pack 字段不是对象",
        ));
    };
    pack.insert(
        "description".to_string(),
        serde_json::Value::String(description.to_string()),
    );
    let out = serde_json::to_string(&value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("序列化失败: {e}")))?;
    Ok(EntryReplacement {
        name: "pack.mcmeta".to_string(),
        data: out.into_bytes(),
    })
}

/// 生成「语言文字」写回数据：替换文件中已存在的键，`menu.*` / `titleScreen.*` 允许新增。
pub fn build_lang_replacement(
    jar: &Path,
    entry_name: &str,
    updates: &[(String, String)],
) -> io::Result<EntryReplacement> {
    let raw = read_entry(jar, entry_name)?;
    let text = String::from_utf8(raw)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "语言文件不是 UTF-8"))?;
    let mut value: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        io::Error::new(io::ErrorKind::InvalidData, format!("解析语言文件失败: {e}"))
    })?;
    let Some(map) = value.as_object_mut() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "语言文件不是 JSON 对象",
        ));
    };
    for (k, v) in updates {
        if map.contains_key(k) || is_menu_text_key(k) {
            map.insert(k.clone(), serde_json::Value::String(v.clone()));
        }
    }
    let out = serde_json::to_string(&value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("序列化失败: {e}")))?;
    Ok(EntryReplacement {
        name: norm(entry_name),
        data: out.into_bytes(),
    })
}

fn backup_path_for(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".bak");
    let candidate = path.with_file_name(&name);
    if !candidate.exists() {
        return candidate;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut name2 = path.file_name().unwrap_or_default().to_os_string();
    name2.push(format!(".{stamp}.bak"));
    path.with_file_name(name2)
}

/// 解析 PNG 宽高（用于替换前提示尺寸差异）。
pub fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 24 || &data[0..8] != b"\x89PNG\r\n\x1a\n" || &data[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    Some((w, h))
}

/// 替换或新增 JAR 内的若干条目。`keep_backup` 为 true 时替换前备份为 `.bak`。
///
/// 若原 JAR 含有签名文件（`META-INF/*.SF|*.DSA|*.RSA|*.EC|SIG-*`），会在写入时自动移除，
/// 避免修改资源后 Java 校验签名摘要失败。
pub fn write_entries(
    jar: &Path,
    replacements: &[EntryReplacement],
    keep_backup: bool,
) -> io::Result<WriteOutcome> {
    if replacements.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "没有需要写入的条目",
        ));
    }

    let before_size = fs::metadata(jar)?.len();
    let src = File::open(jar)?;
    let mut archive = ZipArchive::new(BufReader::new(src))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("无法打开 JAR: {e}")))?;

    let mut wanted: HashMap<String, &EntryReplacement> = HashMap::new();
    for r in replacements {
        wanted.insert(norm(&r.name).to_lowercase(), r);
    }

    // 先保存原始副本，保证可单条目还原（只保留最早的一份）
    for r in replacements {
        let name = norm(&r.name);
        if let Ok(orig) = read_entry(jar, &name) {
            stash_original(jar, &name, &orig)?;
        }
    }

    let total = archive.len();
    let mut order: Vec<usize> = Vec::with_capacity(total);
    let mut manifest_idx: Option<usize> = None;
    for i in 0..total {
        let entry = archive.by_index(i).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("读取条目失败: {e}"))
        })?;
        if norm(entry.name()).eq_ignore_ascii_case("META-INF/MANIFEST.MF") && manifest_idx.is_none()
        {
            manifest_idx = Some(i);
        }
        order.push(i);
    }
    if let Some(mi) = manifest_idx {
        order.retain(|&i| i != mi);
        order.insert(0, mi);
    }

    let tmp_path = jar.with_extension("jar.edit.tmp");
    if tmp_path.exists() {
        let _ = fs::remove_file(&tmp_path);
    }

    let mut replaced: Vec<String> = Vec::new();
    let mut seen_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut written_count: usize = 0;

    {
        let out_file = File::create(&tmp_path)?;
        let mut writer = ZipWriter::new(BufWriter::new(out_file));

        for &idx in &order {
            let mut entry = archive.by_index(idx).map_err(|e| {
                io::Error::new(io::ErrorKind::InvalidData, format!("读取条目失败: {e}"))
            })?;
            let name = norm(entry.name());
            let key = name.to_lowercase();

            // 修改过的 JAR 必须移除旧签名，否则 JVM 加载时摘要校验会直接报错
            if is_signature_entry(&name) && !wanted.contains_key(&key) {
                continue;
            }

            let mut opts = SimpleFileOptions::default();
            if let Some(dt) = entry.last_modified() {
                opts = opts.last_modified_time(dt);
            }
            opts = opts.large_file(entry.size() > 2 * 1024 * 1024 * 1024);

            if entry.is_dir() {
                writer
                    .add_directory(name.trim_end_matches('/'), opts)
                    .map_err(|e| io::Error::other(format!("写入目录失败: {e}")))?;
                written_count += 1;
                continue;
            }

            let original_method = entry.compression();
            let is_replaced = wanted.contains_key(&key);
            let method = if is_replaced {
                // 图片等已压缩内容用 Stored，文本用 Deflate
                if key.ends_with(".png") {
                    CompressionMethod::Stored
                } else {
                    CompressionMethod::Deflated
                }
            } else {
                original_method
            };
            opts = opts.compression_method(method);

            writer
                .start_file(name.as_str(), opts)
                .map_err(|e| io::Error::other(format!("写入条目失败: {e}")))?;

            if let Some(rep) = wanted.get(&key) {
                writer.write_all(&rep.data)?;
                replaced.push(name.clone());
                seen_keys.insert(key);
            } else {
                io::copy(&mut entry, &mut writer)?;
            }
            written_count += 1;
        }

        // 支持新增原 JAR 中原本不存在的条目（例如为精简/模组版 JAR 新增 splashes.txt）
        for r in replacements {
            let name = norm(&r.name);
            let key = name.to_lowercase();
            if !seen_keys.insert(key.clone()) {
                continue;
            }
            let method = if key.ends_with(".png") {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            };
            let opts = SimpleFileOptions::default().compression_method(method);
            writer
                .start_file(name.as_str(), opts)
                .map_err(|e| io::Error::other(format!("新增条目失败: {e}")))?;
            writer.write_all(&r.data)?;
            replaced.push(name);
            written_count += 1;
        }

        writer
            .finish()
            .map_err(|e| io::Error::other(format!("完成写入失败: {e}")))?;
    }

    // 校验：条目数一致、全部可读、写入条目内容与期望逐字节一致
    let verify = (|| -> io::Result<()> {
        let f = File::open(&tmp_path)?;
        let mut ar = ZipArchive::new(BufReader::new(f)).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("校验打开失败: {e}"))
        })?;
        if ar.len() != written_count {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "校验失败：条目数不一致（期望 {written_count}，实际 {}）",
                    ar.len()
                ),
            ));
        }
        let mut sink = [0u8; 64 * 1024];
        for i in 0..ar.len() {
            let mut e = ar.by_index(i).map_err(|err| {
                io::Error::new(io::ErrorKind::InvalidData, format!("校验读取失败: {err}"))
            })?;
            while e.read(&mut sink)? > 0 {}
        }
        for r in replacements {
            let mut e = ar.by_name(&norm(&r.name)).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("校验失败：缺少条目 {}", r.name),
                )
            })?;
            let mut got = Vec::new();
            e.read_to_end(&mut got)?;
            if got != r.data {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("校验失败：条目内容不一致 {}", r.name),
                ));
            }
        }
        Ok(())
    })();

    if let Err(e) = verify {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    let after_size = fs::metadata(&tmp_path)?.len();
    let backup_path = if keep_backup {
        let bak = backup_path_for(jar);
        fs::copy(jar, &bak)?;
        Some(bak)
    } else {
        None
    };

    if let Err(e) = fs::rename(&tmp_path, jar) {
        let _ = fs::remove_file(&tmp_path);
        return Err(io::Error::new(
            e.kind(),
            format!("替换 JAR 失败（可能正被游戏占用，请先关闭游戏）: {e}"),
        ));
    }

    Ok(WriteOutcome {
        before_size,
        after_size,
        backup_path,
        replaced,
    })
}

/// 从最近的 `.bak` 备份还原整个 JAR，返回备份文件路径。
pub fn restore_from_backup(jar: &Path) -> io::Result<PathBuf> {
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let dir = jar.parent().unwrap_or_else(|| Path::new("."));
    let stem = jar
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown.jar")
        .to_string();

    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with(&stem) && name.ends_with(".bak") {
                if let Ok(md) = fs::metadata(&p) {
                    let t = md.modified().unwrap_or(std::time::UNIX_EPOCH);
                    candidates.push((t, p));
                }
            }
        }
    }

    let Some((_, newest)) = candidates.into_iter().max_by_key(|(t, _)| *t) else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "未找到该 JAR 的 .bak 备份",
        ));
    };

    fs::copy(&newest, jar)?;
    Ok(newest)
}
