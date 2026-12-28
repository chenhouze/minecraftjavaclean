//! 联网下载还原：记录通过本工具清理掉、且可以从官方源重新下载的文件
//! （`assets/objects` 资源对象、`libraries/` 依赖库），在「文件还原」页勾选后
//! 联网下载、校验 SHA-1 并放回原位置。
//!
//! 历史记录保存在 EXE 同目录的 `mc_cleaner_restore.json`。
//! 下载使用 Windows 10/11 自带的 `curl.exe`（不引入额外依赖），
//! 语言资源还原后还会把清理时从 `assets/indexes/*.json` 移除的条目写回索引。

use crate::models::{plain_str, CategoryType, ScanItem};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use walkdir::WalkDir;

/// 官方源（优先使用）
pub const RESOURCE_HOST: &str = "https://resources.download.minecraft.net";
pub const LIBRARY_HOST: &str = "https://libraries.minecraft.net";
/// BMCLAPI 镜像源（官方源下载失败或校验不通过时回退使用）
pub const MIRROR_ASSET_HOST: &str = "https://bmclapi2.bangbang93.com/assets";
pub const MIRROR_LIBRARY_HOST: &str = "https://bmclapi2.bangbang93.com/maven";
pub const MIRROR_NAME: &str = "BMCLAPI 镜像";
pub const HISTORY_FILE_NAME: &str = "mc_cleaner_restore.json";
const MAX_RECORDS: usize = 5000;
const JUNK_EXTS: &[&str] = &[
    "part",
    "lastupdated",
    "tmp",
    "temp",
    "download",
    "crdownload",
    "partial",
];

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------- 数据结构

/// 清理语言文件时从 `assets/indexes/*.json` 移除的索引条目（供还原时写回）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexRef {
    pub index_file: String,
    pub vpath: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub restored: bool,
}

/// 一条可联网下载还原的已清理文件记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanedRecord {
    pub id: String,
    /// `asset`（assets/objects 资源对象）或 `library`（libraries 依赖库）
    pub kind: String,
    pub kind_label: String,
    /// 清理前的原始绝对路径
    pub path: String,
    pub url: String,
    /// 期望的 SHA-1（资源对象固定有；依赖库在下载时尝试从官方 .sha1 获取）
    #[serde(default)]
    pub sha1: Option<String>,
    pub size: u64,
    pub category: String,
    pub sub_category: String,
    pub reason: String,
    #[serde(default)]
    pub source_dir: String,
    pub cleaned_at_ms: u64,
    #[serde(default)]
    pub restored: bool,
    #[serde(default)]
    pub restored_at_ms: Option<u64>,
    #[serde(default)]
    pub index_refs: Vec<IndexRef>,
}

/// 「文件还原」页展示的候选条目。
#[derive(Debug, Clone, Serialize)]
pub struct RestoreCandidate {
    pub id: String,
    pub kind: String,
    pub kind_label: String,
    pub path: String,
    pub url: String,
    /// 官方源对应的 BMCLAPI 镜像地址（官方源不可用时回退使用；非官方源为 None）
    pub mirror_url: Option<String>,
    pub host: String,
    pub size: u64,
    pub category: String,
    pub sub_category: String,
    pub reason: String,
    pub source_dir: String,
    pub cleaned_at_ms: u64,
    pub restored: bool,
    pub restored_at_ms: Option<u64>,
    /// 原位置是否已经有同名文件（不需要再下载）
    pub exists_on_disk: bool,
    /// 尚未写回的索引条目数
    pub pending_index_refs: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemFailure {
    pub path: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct RestoreOutcome {
    pub requested: usize,
    pub downloaded_count: usize,
    /// 其中通过镜像源下载成功的条目数（其余来自官方源）
    pub mirror_downloads: usize,
    pub already_present_count: usize,
    pub failed: Vec<ItemFailure>,
    pub index_entries_restored: usize,
    pub warnings: Vec<String>,
}

/// 把官方源地址映射为 BMCLAPI 镜像地址；非官方源返回 None。
///
/// - `https://resources.download.minecraft.net/<hh>/<hash>` → `https://bmclapi2.bangbang93.com/assets/<hh>/<hash>`
/// - `https://libraries.minecraft.net/<maven 路径>` → `https://bmclapi2.bangbang93.com/maven/<maven 路径>`
pub fn mirror_url_for(url: &str) -> Option<String> {
    if let Some(rel) = url.strip_prefix(RESOURCE_HOST) {
        let rel = rel.trim_start_matches('/');
        if !rel.is_empty() {
            return Some(format!("{MIRROR_ASSET_HOST}/{rel}"));
        }
    }
    if let Some(rel) = url.strip_prefix(LIBRARY_HOST) {
        let rel = rel.trim_start_matches('/');
        if !rel.is_empty() {
            return Some(format!("{MIRROR_LIBRARY_HOST}/{rel}"));
        }
    }
    None
}

/// 候选下载地址：官方源在前，镜像源在后（依次尝试，前一个失败才用下一个）。
pub fn candidate_urls(url: &str) -> Vec<String> {
    let mut out = vec![url.to_string()];
    if let Some(mirror) = mirror_url_for(url) {
        if mirror != url {
            out.push(mirror);
        }
    }
    out
}

/// 下载地址的来源名称（用于提示信息）。
pub fn source_label(url: &str) -> &'static str {
    if url.starts_with(RESOURCE_HOST) || url.starts_with(LIBRARY_HOST) {
        "官方源"
    } else if url.starts_with(MIRROR_ASSET_HOST) || url.starts_with(MIRROR_LIBRARY_HOST) {
        MIRROR_NAME
    } else {
        "下载源"
    }
}

/// 官方源地址 + 镜像源地址组成「优先官方源，再镜像源」的下载顺序。
pub fn source_plan(url: &str) -> Vec<(String, &'static str)> {
    candidate_urls(url)
        .into_iter()
        .map(|u| {
            let label = source_label(&u);
            (u, label)
        })
        .collect()
}

// ---------------------------------------------------------------- SHA-1（用于校验下载文件）

struct Sha1 {
    h: [u32; 5],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha1 {
    fn new() -> Self {
        Self {
            h: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) =
            (self.h[0], self.h[1], self.h[2], self.h[3], self.h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        self.h[0] = self.h[0].wrapping_add(a);
        self.h[1] = self.h[1].wrapping_add(b);
        self.h[2] = self.h[2].wrapping_add(c);
        self.h[3] = self.h[3].wrapping_add(d);
        self.h[4] = self.h[4].wrapping_add(e);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 20] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0u8]);
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = [0u8; 20];
        for (i, word) in self.h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

/// 计算字节串的 SHA-1，返回 40 位小写十六进制字符串。
pub fn sha1_hex(data: &[u8]) -> String {
    let mut s = Sha1::new();
    s.update(data);
    let digest = s.finalize();
    let mut out = String::with_capacity(40);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 计算文件内容的 SHA-1（流式读取，避免大文件占内存）。
pub fn sha1_hex_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut s = Sha1::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        s.update(&buf[..n]);
    }
    let digest = s.finalize();
    let mut out = String::with_capacity(40);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

fn is_valid_sha1(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

// ---------------------------------------------------------------- 生成待还原记录

fn encode_url_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/' | b'+' | b':' | b'@');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn asset_record(
    item: &ScanItem,
    assets_dir: Option<&Path>,
    source_dir: &str,
    cleaned_at_ms: u64,
) -> Option<CleanedRecord> {
    if !matches!(item.category, CategoryType::Language | CategoryType::Audio) || item.is_dir {
        return None;
    }
    let assets_dir = assets_dir?;
    let objects_dir = assets_dir.join("objects");
    let hash = item.meta.get("hash")?.trim().to_lowercase();
    if !is_valid_sha1(&hash) {
        return None;
    }
    // 只还原真正的 assets/objects/<前2位>/<hash> 物理对象文件；资源包内文件无法从官方源下载。
    let file_name = item.path.file_name().and_then(|n| n.to_str())?;
    if !file_name.eq_ignore_ascii_case(&hash) {
        return None;
    }
    let bucket_ok = item
        .path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(&hash[..2]));
    if !bucket_ok || !item.path.starts_with(&objects_dir) {
        return None;
    }
    Some(CleanedRecord {
        id: String::new(),
        kind: "asset".to_string(),
        kind_label: "游戏资源 (assets)".to_string(),
        path: plain_str(&item.path),
        url: format!("{RESOURCE_HOST}/{}/{}", &hash[..2], hash),
        sha1: Some(hash),
        size: item.size,
        category: item.category.label().to_string(),
        sub_category: item.sub_category.clone(),
        reason: item.reason.clone(),
        source_dir: source_dir.to_string(),
        cleaned_at_ms,
        restored: false,
        restored_at_ms: None,
        index_refs: Vec::new(),
    })
}

fn library_records(
    item: &ScanItem,
    source_dir: &str,
    cleaned_at_ms: u64,
) -> Vec<CleanedRecord> {
    let mut out = Vec::new();
    if item.category != CategoryType::Library {
        return out;
    }
    if item.sub_category == "下载残留" {
        // .part / .lastUpdated 这类残缺下载文件官方源上没有，无法联网还原
        return out;
    }
    let Some(rel_after_libraries) = item
        .relative_label
        .strip_prefix("libraries/")
        .map(|s| s.trim_start_matches('/').to_string())
    else {
        return out;
    };
    if rel_after_libraries.is_empty() {
        return out;
    }
    let make = |path: PathBuf, maven_rel: &str, size: u64| CleanedRecord {
        id: String::new(),
        kind: "library".to_string(),
        kind_label: "依赖库 (libraries)".to_string(),
        path: plain_str(&path),
        url: format!("{LIBRARY_HOST}/{}", encode_url_path(maven_rel)),
        sha1: None,
        size,
        category: item.category.label().to_string(),
        sub_category: item.sub_category.clone(),
        reason: item.reason.clone(),
        source_dir: source_dir.to_string(),
        cleaned_at_ms,
        restored: false,
        restored_at_ms: None,
        index_refs: Vec::new(),
    };

    if item.is_dir {
        // 整目录被清理：删除前把目录内每个可下载文件展开成独立记录
        for entry in WalkDir::new(&item.path).follow_links(false).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path().to_path_buf();
            let Ok(inner) = path.strip_prefix(&item.path) else {
                continue;
            };
            let inner_forward = inner.to_string_lossy().replace('\\', "/");
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_lowercase())
                .unwrap_or_default();
            if JUNK_EXTS.contains(&ext.as_str()) {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let maven_rel = format!("{rel_after_libraries}/{inner_forward}");
            out.push(make(path, &maven_rel, size));
        }
    } else {
        let ext = item
            .path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_lowercase())
            .unwrap_or_default();
        if JUNK_EXTS.contains(&ext.as_str()) {
            return out;
        }
        out.push(make(item.path.clone(), &rel_after_libraries, item.size));
    }
    out
}

/// 删除前根据扫描条目生成「可联网下载还原」的计划记录（尚未落盘）。
pub fn plan_records(
    items: &[ScanItem],
    assets_dir: Option<&Path>,
    source_dir: &str,
    cleaned_at_ms: u64,
) -> Vec<CleanedRecord> {
    let mut out: Vec<CleanedRecord> = Vec::new();
    for item in items.iter().filter(|i| i.checked) {
        if let Some(rec) = asset_record(item, assets_dir, source_dir, cleaned_at_ms) {
            out.push(rec);
        } else if item.category == CategoryType::Library {
            out.extend(library_records(item, source_dir, cleaned_at_ms));
        }
    }
    out
}

/// 把清理时从 `assets/indexes` 中移除的条目挂到对应语言资源记录上（按 hash 匹配）。
pub fn attach_index_refs(
    records: &mut [CleanedRecord],
    removed: &[crate::assets_scanner::RemovedIndexEntry],
) {
    if removed.is_empty() {
        return;
    }
    for rec in records.iter_mut() {
        if rec.kind != "asset" {
            continue;
        }
        let Some(hash) = rec.sha1.as_deref() else {
            continue;
        };
        for r in removed {
            if r.hash.eq_ignore_ascii_case(hash)
                && !rec
                    .index_refs
                    .iter()
                    .any(|x| x.index_file == r.index_file && x.vpath == r.vpath)
            {
                rec.index_refs.push(IndexRef {
                    index_file: r.index_file.clone(),
                    vpath: r.vpath.clone(),
                    size: r.size,
                    restored: false,
                });
            }
        }
    }
}

/// 删除后过滤掉仍然存在的路径（删除失败的条目不需要还原记录），并分配唯一 id。
pub fn finalize_records(planned: Vec<CleanedRecord>, existing_ids: &[String], now_ms_val: u64) -> Vec<CleanedRecord> {
    let mut used: HashSet<String> = existing_ids.iter().cloned().collect();
    let mut out = Vec::new();
    for (seq, mut rec) in planned.into_iter().enumerate() {
        if fs::symlink_metadata(Path::new(&rec.path)).is_ok() {
            continue;
        }
        let mut n = 0u32;
        let id = loop {
            let cand = if n == 0 {
                format!("r{now_ms_val}-{seq}")
            } else {
                format!("r{now_ms_val}-{seq}-{n}")
            };
            if used.insert(cand.clone()) {
                break cand;
            }
            n += 1;
        };
        rec.id = id;
        out.push(rec);
    }
    out
}

// ---------------------------------------------------------------- 历史记录持久化

pub fn default_history_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(HISTORY_FILE_NAME)))
        .unwrap_or_else(|| PathBuf::from(HISTORY_FILE_NAME))
}

pub fn load_history(path: &Path) -> Vec<CleanedRecord> {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<CleanedRecord>>(&t).ok())
        .unwrap_or_default()
}

pub fn save_history(path: &Path, records: &[CleanedRecord]) -> io::Result<()> {
    let content = serde_json::to_string_pretty(records).map_err(io::Error::other)?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, content)?;
    fs::rename(&tmp, path)
}

/// 追加新记录：同一路径若已有未还原的旧记录则替换它；超过上限时优先丢弃最旧的已还原记录。
pub fn append_history(path: &Path, new_records: Vec<CleanedRecord>) -> io::Result<usize> {
    if new_records.is_empty() {
        return Ok(0);
    }
    let mut records = load_history(path);
    let added = new_records.len();
    for rec in new_records {
        if let Some(pos) = records
            .iter()
            .position(|r| r.path == rec.path && !r.restored)
        {
            records[pos] = rec;
        } else {
            records.push(rec);
        }
    }
    if records.len() > MAX_RECORDS {
        // 先丢弃最旧的已还原记录，仍超限再丢弃最旧的任意记录
        records.sort_by_key(|r| r.cleaned_at_ms);
        let mut overflow = records.len() - MAX_RECORDS;
        records.retain(|r| {
            if overflow > 0 && r.restored {
                overflow -= 1;
                false
            } else {
                true
            }
        });
        if records.len() > MAX_RECORDS {
            let extra = records.len() - MAX_RECORDS;
            records.drain(..extra);
        }
    }
    save_history(path, &records)?;
    Ok(added)
}

/// 清除历史记录：`restored_only` 为 true 时只清除已还原的记录，否则全部清空。
/// 返回被清除的记录数。
pub fn clear_history(path: &Path, restored_only: bool) -> io::Result<usize> {
    let records = load_history(path);
    let before = records.len();
    let kept: Vec<CleanedRecord> = if restored_only {
        records.into_iter().filter(|r| !r.restored).collect()
    } else {
        Vec::new()
    };
    let removed = before - kept.len();
    if kept.is_empty() {
        let _ = fs::remove_file(path);
    } else {
        save_history(path, &kept)?;
    }
    Ok(removed)
}

fn host_of(url: &str) -> String {
    url.split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or("")
        .to_string()
}

/// 列出历史记录中所有候选条目（按清理时间倒序）。
pub fn list_candidates(path: &Path) -> Vec<RestoreCandidate> {
    let mut records = load_history(path);
    records.sort_by(|a, b| b.cleaned_at_ms.cmp(&a.cleaned_at_ms));
    records
        .into_iter()
        .map(|r| {
            let exists_on_disk = fs::symlink_metadata(Path::new(&r.path)).is_ok();
            let pending_index_refs = r.index_refs.iter().filter(|x| !x.restored).count();
            RestoreCandidate {
                host: host_of(&r.url),
                mirror_url: mirror_url_for(&r.url),
                id: r.id,
                kind: r.kind,
                kind_label: r.kind_label,
                path: r.path,
                url: r.url,
                size: r.size,
                category: r.category,
                sub_category: r.sub_category,
                reason: r.reason,
                source_dir: r.source_dir,
                cleaned_at_ms: r.cleaned_at_ms,
                restored: r.restored,
                restored_at_ms: r.restored_at_ms,
                exists_on_disk,
                pending_index_refs,
            }
        })
        .collect()
}

// ---------------------------------------------------------------- 联网下载

fn curl_command() -> Command {
    #[cfg(target_os = "windows")]
    let prog = "curl.exe";
    #[cfg(not(target_os = "windows"))]
    let prog = "curl";
    let mut cmd = Command::new(prog);
    // Windows：GUI 程序启动控制台子进程时不弹出黑窗口
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

/// 用 curl 下载到指定文件（失败时返回可读错误信息）。
fn run_curl_to_file(url: &str, out: &Path) -> Result<(), String> {
    let output = curl_command()
        .args([
            "-f",
            "-L",
            "-sS",
            "--retry",
            "2",
            "--retry-delay",
            "1",
            "--connect-timeout",
            "15",
            "--max-time",
            "1200",
            "-o",
        ])
        .arg(out)
        .arg(url)
        .output()
        .map_err(|e| format!("无法启动 curl（需要 Windows 10/11 自带的 curl.exe）：{e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(match output.status.code() {
        Some(22) => format!("下载失败（服务器返回错误，文件可能不在该源）：{stderr}"),
        Some(code) => format!("下载失败（curl 退出码 {code}）：{stderr}"),
        None => format!("下载失败（curl 被终止）：{stderr}"),
    })
}

/// 依次读取 `.sha1` 校验文件（官方源优先，取不到再试镜像源）；全部失败返回 None。
fn fetch_sha1_for(url: &str) -> Option<String> {
    for (u, _label) in source_plan(url) {
        if let Some(text) = fetch_text(&format!("{u}.sha1")) {
            if let Some(hash) = parse_sha1_file(&text) {
                return Some(hash);
            }
        }
    }
    None
}

/// 获取文本内容（用于读取官方 `.sha1` 校验文件）；失败返回 None。
fn fetch_text(url: &str) -> Option<String> {
    let output = curl_command()
        .args([
            "-f",
            "-L",
            "-sS",
            "--connect-timeout",
            "15",
            "--max-time",
            "30",
            url,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

/// 从 `.sha1` 文件内容解析 40 位 SHA-1（兼容 "hash  filename" 格式）。
fn parse_sha1_file(text: &str) -> Option<String> {
    let first = text.split_whitespace().next()?.trim().to_lowercase();
    is_valid_sha1(&first).then_some(first)
}

/// 下载一条记录并校验、放到原位置。
///
/// 按「官方源 → BMCLAPI 镜像源」顺序依次尝试：某个源下载失败或 SHA-1 校验不通过时
/// 清理临时文件并换下一个源；全部失败才报告错误。成功返回（字节数，来源名称）。
fn download_and_place(rec: &CleanedRecord) -> Result<(u64, &'static str), String> {
    let dst = PathBuf::from(&rec.path);
    let parent = dst
        .parent()
        .ok_or_else(|| "还原路径无效（没有父目录）".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    let file_name = dst
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "还原路径无效（没有文件名）".to_string())?;
    let tmp = parent.join(format!(".{file_name}.mc-cleaner-download.tmp"));
    let _ = fs::remove_file(&tmp);

    // 校验 SHA-1：资源对象用记录里的 hash；依赖库尝试读取官方 .sha1（取不到再读镜像的，都取不到则跳过校验）
    let mut expected = rec.sha1.clone();
    if expected.is_none() && rec.kind == "library" {
        expected = fetch_sha1_for(&rec.url);
    }

    let plan = source_plan(&rec.url);
    let mut errors: Vec<String> = Vec::new();
    for (url, label) in &plan {
        let _ = fs::remove_file(&tmp);
        if let Err(e) = run_curl_to_file(url, &tmp) {
            let _ = fs::remove_file(&tmp);
            errors.push(e);
            continue;
        }
        if let Some(exp) = expected.as_deref() {
            let actual = match sha1_hex_file(&tmp) {
                Ok(v) => v,
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    return Err(format!("读取下载文件失败：{e}"));
                }
            };
            if !actual.eq_ignore_ascii_case(exp) {
                let _ = fs::remove_file(&tmp);
                errors.push(format!(
                    "SHA-1 校验失败（期望 {exp}，实际 {actual}）"
                ));
                continue;
            }
        }
        let size = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        if let Err(e) = fs::rename(&tmp, &dst) {
            let _ = fs::remove_file(&tmp);
            if fs::symlink_metadata(&dst).is_ok() {
                return Err("原位置已存在同名文件，未覆盖".to_string());
            }
            return Err(format!("写入目标文件失败：{e}"));
        }
        return Ok((size, label));
    }
    let _ = fs::remove_file(&tmp);
    if plan.len() <= 1 {
        return Err(format!("{}，未写入游戏目录", errors.join("；")));
    }
    let detail = plan
        .iter()
        .zip(errors.iter())
        .map(|((_, label), err)| format!("{label}：{err}"))
        .collect::<Vec<_>>()
        .join("；");
    Err(format!("官方源与镜像源均失败，未写入游戏目录（{detail}）"))
}

/// 把语言资源记录对应的索引条目写回 `assets/indexes/*.json`。
fn reinsert_index_refs(rec: &mut CleanedRecord) -> (usize, Vec<String>) {
    let mut restored = 0usize;
    let mut warnings: Vec<String> = Vec::new();
    let Some(hash) = rec.sha1.clone() else {
        return (restored, warnings);
    };
    if rec.kind != "asset" || rec.index_refs.iter().all(|r| r.restored) {
        return (restored, warnings);
    }
    let mut by_file: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, r) in rec.index_refs.iter().enumerate() {
        if !r.restored {
            by_file.entry(r.index_file.clone()).or_default().push(i);
        }
    }
    for (file, idxs) in by_file {
        let path = Path::new(&file);
        let raw = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                warnings.push(format!("无法读取索引文件 {file}：{e}"));
                continue;
            }
        };
        let mut root: serde_json::Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!("解析索引文件失败 {file}：{e}"));
                continue;
            }
        };
        let Some(objects) = root.get_mut("objects").and_then(|v| v.as_object_mut()) else {
            warnings.push(format!("索引文件缺少 objects 字段：{file}"));
            continue;
        };
        let mut changed = false;
        let mut inserted = 0usize;
        for &i in &idxs {
            let r = &rec.index_refs[i];
            if objects.contains_key(&r.vpath) {
                continue;
            }
            let mut meta = serde_json::Map::new();
            meta.insert("hash".to_string(), serde_json::Value::String(hash.clone()));
            meta.insert("size".to_string(), serde_json::Value::from(r.size));
            objects.insert(r.vpath.clone(), serde_json::Value::Object(meta));
            inserted += 1;
            changed = true;
        }
        if changed {
            let serialized = match serde_json::to_string(&root) {
                Ok(s) => s,
                Err(e) => {
                    warnings.push(format!("序列化索引失败 {file}：{e}"));
                    continue;
                }
            };
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("index.json");
            let tmp = path.with_file_name(format!("{file_name}.mc-cleaner-restore.tmp"));
            if let Err(e) = fs::write(&tmp, serialized) {
                warnings.push(format!("写入临时索引失败 {file}：{e}"));
                continue;
            }
            if let Err(e) = fs::rename(&tmp, path) {
                let _ = fs::remove_file(&tmp);
                warnings.push(format!("更新索引文件失败 {file}：{e}"));
                continue;
            }
            restored += inserted;
        }
        for &i in &idxs {
            rec.index_refs[i].restored = true;
        }
    }
    (restored, warnings)
}

/// 按记录 id 逐个联网下载还原到原位置。
///
/// `on_item(processed, total, label, ok, message)` 在每个条目处理完成后调用。
pub fn restore_records<F>(
    history_path: &Path,
    ids: &[String],
    mut on_item: F,
) -> Result<RestoreOutcome, String>
where
    F: FnMut(usize, usize, &str, bool, &str),
{
    let mut records = load_history(history_path);
    let wanted: HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();
    let targets: Vec<usize> = records
        .iter()
        .enumerate()
        .filter(|(_, r)| wanted.contains(r.id.as_str()) && !r.restored)
        .map(|(i, _)| i)
        .collect();
    let total = targets.len();
    if total == 0 {
        return Err("没有可还原的选中条目（可能已还原或记录已被清除）。".to_string());
    }

    let mut outcome = RestoreOutcome {
        requested: total,
        ..RestoreOutcome::default()
    };

    for (n, &idx) in targets.iter().enumerate() {
        let label = Path::new(&records[idx].path)
            .file_name()
            .and_then(|x| x.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| records[idx].path.clone());

        let dst = PathBuf::from(&records[idx].path);
        let mut ok = false;
        let msg: String;

        if fs::symlink_metadata(&dst).is_ok() {
            // 原位置已经有同名文件：不重复下载，视为已就绪（仍会补写索引条目）
            records[idx].restored = true;
            records[idx].restored_at_ms = Some(now_ms());
            outcome.already_present_count += 1;
            ok = true;
            msg = "原位置已存在，跳过下载".to_string();
        } else {
            match download_and_place(&records[idx]) {
                Ok((bytes, source)) => {
                    records[idx].restored = true;
                    records[idx].restored_at_ms = Some(now_ms());
                    outcome.downloaded_count += 1;
                    if source != "官方源" {
                        outcome.mirror_downloads += 1;
                    }
                    ok = true;
                    msg = format!("下载完成（{} 字节，来源：{}）", bytes, source);
                }
                Err(e) => {
                    outcome.failed.push(ItemFailure {
                        path: records[idx].path.clone(),
                        error: e.clone(),
                    });
                    msg = e;
                }
            }
        }

        if ok {
            let (cnt, warns) = reinsert_index_refs(&mut records[idx]);
            outcome.index_entries_restored += cnt;
            outcome.warnings.extend(warns);
        }

        on_item(n + 1, total, &label, ok, &msg);
    }

    if let Err(e) = save_history(history_path, &records) {
        outcome
            .warnings
            .push(format!("保存还原记录失败：{e}"));
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_known_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        let million_a = vec![b'a'; 1_000_000];
        assert_eq!(sha1_hex(&million_a), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    }

    #[test]
    fn parse_sha1_variants() {
        let h = "a9993e364706816aba3e25717850c26c9cd0d89d";
        assert_eq!(parse_sha1_file(h), Some(h.to_string()));
        assert_eq!(parse_sha1_file(&format!("{h}  brigadier-1.0.18.jar\n")), Some(h.to_string()));
        assert_eq!(parse_sha1_file("not-a-hash"), None);
    }

    #[test]
    fn official_source_first_then_mirror() {
        // 资源对象：官方源在前，BMCLAPI 镜像在后
        let asset = "https://resources.download.minecraft.net/ab/abcdef0123456789";
        assert_eq!(
            mirror_url_for(asset).as_deref(),
            Some("https://bmclapi2.bangbang93.com/assets/ab/abcdef0123456789")
        );
        assert_eq!(
            candidate_urls(asset),
            vec![
                asset.to_string(),
                "https://bmclapi2.bangbang93.com/assets/ab/abcdef0123456789".to_string(),
            ]
        );
        // 依赖库：maven 路径原样接到 /maven/ 下
        let lib = "https://libraries.minecraft.net/com/example/demo/1.0/demo-1.0.jar";
        assert_eq!(
            candidate_urls(lib),
            vec![
                lib.to_string(),
                "https://bmclapi2.bangbang93.com/maven/com/example/demo/1.0/demo-1.0.jar"
                    .to_string(),
            ]
        );
        assert_eq!(source_label(asset), "官方源");
        assert_eq!(source_label(&candidate_urls(lib)[1]), MIRROR_NAME);
        // 非官方源（例如本地测试服务器）不会生成镜像地址
        assert_eq!(mirror_url_for("http://127.0.0.1:8080/bb/hash"), None);
        assert_eq!(candidate_urls("http://127.0.0.1:8080/bb/hash").len(), 1);
        // 镜像地址本身不会再被映射
        assert_eq!(mirror_url_for(&candidate_urls(lib)[1]), None);
    }
}