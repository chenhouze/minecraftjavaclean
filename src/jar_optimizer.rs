//! 游戏本体 JAR 优化模块。
//!
//! 对 `.minecraft/versions/<版本>/<版本>.jar` 做「无损重打包」优化：
//! 1. 移除签名文件（META-INF/*.SF、*.DSA、*.RSA、*.EC、SIG-*）——客户端 JAR 以 classpath 方式加载，不需要签名校验；
//! 2. 去除重复条目（同名条目只保留最后一份，避免读取歧义）；
//! 3. 以最高压缩级别（Deflate 9）重新压缩；
//! 4. 对本身已压缩的媒体（png / ogg / jpg / zip 等）改用 Stored，避免二次压缩带来的体积与耗时；
//! 5. 保留每个条目的原始修改时间，并保证 META-INF/MANIFEST.MF 位于最前。
//!
//! 全流程先写入临时文件并完整校验，通过后才备份原文件并替换，失败时原 JAR 不受任何影响。

use crate::models::McPaths;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// 本身已经是压缩格式的扩展名：再压缩几乎没有收益，改用 Stored 更快也更小。
const ALREADY_COMPRESSED: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "ogg", "mp3", "m4a", "zip", "jar", "gz", "bz2", "xz",
    "zst", "ico", "ttf", "otf", "woff", "woff2",
];

fn ext_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase()
}

/// 是否为签名相关文件（移除后 JAR 变为未签名，但不影响 classpath 加载）。
pub fn is_signature_entry(name: &str) -> bool {
    let lower = name.replace('\\', "/").to_lowercase();
    if !lower.starts_with("meta-inf/") {
        return false;
    }
    let file = lower.trim_start_matches("meta-inf/");
    if file.starts_with("sig-") {
        return true;
    }
    matches!(
        Path::new(file).extension().and_then(|e| e.to_str()),
        Some("sf") | Some("dsa") | Some("rsa") | Some("ec")
    )
}

/// 候选游戏本体 JAR。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct JarCandidate {
    pub path: PathBuf,
    pub version_name: String,
    pub size: u64,
}

/// 在实例目录与 .minecraft 根目录下查找游戏本体 JAR。
pub fn find_game_jars(paths: &McPaths) -> Vec<JarCandidate> {
    let mut out: Vec<JarCandidate> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let mut roots: Vec<PathBuf> = Vec::new();
    for base in [&paths.instance_dir, &paths.mc_root] {
        let versions_dir = base.join("versions");
        if versions_dir.is_dir() && !roots.contains(&versions_dir) {
            roots.push(versions_dir);
        }
    }

    for versions_dir in roots {
        let Ok(entries) = fs::read_dir(&versions_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(ver_name) = dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let jar = dir.join(format!("{ver_name}.jar"));
            if !jar.is_file() {
                continue;
            }
            let canonical = fs::canonicalize(&jar).unwrap_or_else(|_| jar.clone());
            if !seen.insert(canonical) {
                continue;
            }
            let size = fs::metadata(&jar).map(|m| m.len()).unwrap_or(0);
            out.push(JarCandidate {
                path: jar,
                version_name: ver_name.to_string(),
                size,
            });
        }
    }

    out.sort_by(|a, b| {
        a.version_name
            .to_lowercase()
            .cmp(&b.version_name.to_lowercase())
    });
    out
}

/// JAR 分析结果。
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct JarAnalysis {
    pub path: PathBuf,
    pub file_size: u64,
    pub entry_count: usize,
    pub uncompressed_size: u64,
    pub compressed_size: u64,
    pub signature_entries: Vec<String>,
    pub duplicate_entries: usize,
    pub deflated_entries: usize,
    pub stored_entries: usize,
    pub already_compressed_entries: usize,
}

impl JarAnalysis {
    /// 粗略估算可节省空间（按经验值，仅用于界面提示）。
    pub fn estimated_saving(&self) -> u64 {
        let dup_saving = self.duplicate_entries as u64 * 512;
        let sig_saving: u64 = self.signature_entries.len() as u64 * 2048;
        let recompress = self.compressed_size / 25; // 级别 6 → 9 约再省 2%~5%
        (dup_saving + sig_saving + recompress).min(self.file_size / 2)
    }
}

/// 读取并分析一个 JAR。
pub fn analyze_jar(path: &Path) -> io::Result<JarAnalysis> {
    let file = File::open(path)?;
    let file_size = file.metadata()?.len();
    let mut archive = ZipArchive::new(BufReader::new(file))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("无法打开 JAR: {e}")))?;

    let mut analysis = JarAnalysis {
        path: path.to_path_buf(),
        file_size,
        entry_count: archive.len(),
        ..Default::default()
    };

    let mut seen: HashSet<String> = HashSet::new();
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("读取条目失败: {e}"))
        })?;
        let name = entry.name().to_string();
        if is_signature_entry(&name) {
            analysis.signature_entries.push(name.clone());
        }
        if !entry.is_dir() {
            analysis.uncompressed_size += entry.size();
            analysis.compressed_size += entry.compressed_size();
            match entry.compression() {
                CompressionMethod::Stored => analysis.stored_entries += 1,
                _ => analysis.deflated_entries += 1,
            }
            if ALREADY_COMPRESSED.contains(&ext_of(&name).as_str()) {
                analysis.already_compressed_entries += 1;
            }
        }
        if !seen.insert(name.replace('\\', "/").to_lowercase()) {
            analysis.duplicate_entries += 1;
        }
    }

    Ok(analysis)
}

/// 优化选项。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct JarOptimizeOptions {
    /// 移除 META-INF 下的签名文件
    pub strip_signatures: bool,
    /// 去除重复条目
    pub dedup: bool,
    /// 使用最高压缩级别（Deflate 9）
    pub max_compression: bool,
    /// 已压缩媒体改用 Stored
    pub smart_store: bool,
    /// 替换前保留 .bak 备份
    pub keep_backup: bool,
}

impl Default for JarOptimizeOptions {
    fn default() -> Self {
        Self {
            strip_signatures: true,
            dedup: true,
            max_compression: true,
            smart_store: true,
            keep_backup: true,
        }
    }
}

/// 单个 JAR 的优化结果。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct JarOptimizeResult {
    pub path: PathBuf,
    pub before_size: u64,
    pub after_size: u64,
    pub entries_written: usize,
    pub removed_signatures: Vec<String>,
    pub removed_duplicates: usize,
    pub backup_path: Option<PathBuf>,
    /// true 表示体积没有变小，已保留原文件
    pub skipped: bool,
    pub message: String,
}

impl JarOptimizeResult {
    pub fn saved_bytes(&self) -> u64 {
        self.before_size.saturating_sub(self.after_size)
    }
}

fn backup_path_for(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".bak");
    let candidate = path.with_file_name(&name);
    if !candidate.exists() {
        return candidate;
    }
    // 已存在备份时追加时间戳，避免覆盖历史备份
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut name2 = path.file_name().unwrap_or_default().to_os_string();
    name2.push(format!(".{stamp}.bak"));
    path.with_file_name(name2)
}

/// 校验重打包结果：条目数一致且每个条目都能完整读出。
fn verify_archive(path: &Path, expected_entries: usize) -> io::Result<()> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(BufReader::new(file))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("校验打开失败: {e}")))?;
    if archive.len() != expected_entries {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "校验失败：条目数不一致（期望 {expected_entries}，实际 {}）",
                archive.len()
            ),
        ));
    }
    let mut sink = [0u8; 64 * 1024];
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("校验读取条目失败: {e}"))
        })?;
        while entry.read(&mut sink)? > 0 {}
    }
    Ok(())
}

/// 优化单个 JAR。`progress` 回调参数为 (已处理条目, 总条目, 当前条目名)。
pub fn optimize_jar<F>(
    path: &Path,
    options: &JarOptimizeOptions,
    mut progress: Option<F>,
) -> io::Result<JarOptimizeResult>
where
    F: FnMut(usize, usize, &str),
{
    let before_size = fs::metadata(path)?.len();
    let src_file = File::open(path)?;
    let mut archive = ZipArchive::new(BufReader::new(src_file))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("无法打开 JAR: {e}")))?;

    let total = archive.len();

    // 先收集条目元信息，便于把 MANIFEST.MF 排到最前
    let mut order: Vec<usize> = Vec::with_capacity(total);
    let mut manifest_idx: Option<usize> = None;
    let mut last_occurrence: HashMap<String, usize> = HashMap::new();
    for i in 0..total {
        let entry = archive.by_index(i).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("读取条目失败: {e}"))
        })?;
        let name = entry.name().replace('\\', "/");
        last_occurrence.insert(name.to_lowercase(), i);
        if name.eq_ignore_ascii_case("META-INF/MANIFEST.MF")
            && (options.dedup || manifest_idx.is_none())
        {
            // 去重模式下 MANIFEST 也保留最后一份，并移动到最前。
            manifest_idx = Some(i);
        }
        order.push(i);
    }
    if let Some(mi) = manifest_idx {
        order.retain(|&i| i != mi);
        order.insert(0, mi);
    }

    let tmp_path = path.with_extension("jar.opt.tmp");
    if tmp_path.exists() {
        let _ = fs::remove_file(&tmp_path);
    }

    let mut removed_signatures: Vec<String> = Vec::new();
    let mut removed_duplicates = 0usize;
    let mut entries_written = 0usize;

    {
        let out_file = File::create(&tmp_path)?;
        let mut writer = ZipWriter::new(BufWriter::new(out_file));

        for (processed, &idx) in order.iter().enumerate() {
            let mut entry = archive.by_index(idx).map_err(|e| {
                io::Error::new(io::ErrorKind::InvalidData, format!("读取条目失败: {e}"))
            })?;
            let name = entry.name().replace('\\', "/");
            let key = name.to_lowercase();

            if let Some(cb) = progress.as_mut() {
                cb(processed + 1, total, &name);
            }

            if options.strip_signatures && is_signature_entry(&name) {
                removed_signatures.push(name);
                continue;
            }
            if options.dedup && last_occurrence.get(&key).copied() != Some(idx) {
                removed_duplicates += 1;
                continue;
            }

            let mut opts = SimpleFileOptions::default();
            if let Some(dt) = entry.last_modified() {
                opts = opts.last_modified_time(dt);
            }
            opts = opts.large_file(entry.size() > 2 * 1024 * 1024 * 1024);

            let use_store = options.smart_store
                && !entry.is_dir()
                && ALREADY_COMPRESSED.contains(&ext_of(&name).as_str());
            if entry.is_dir() || use_store {
                opts = opts.compression_method(CompressionMethod::Stored);
            } else {
                opts = opts.compression_method(CompressionMethod::Deflated);
                if options.max_compression {
                    opts = opts.compression_level(Some(9));
                }
            }

            if entry.is_dir() {
                writer
                    .add_directory(name.trim_end_matches('/'), opts)
                    .map_err(|e| io::Error::other(format!("写入目录失败: {e}")))?;
            } else {
                writer
                    .start_file(name.as_str(), opts)
                    .map_err(|e| io::Error::other(format!("写入条目失败: {e}")))?;
                io::copy(&mut entry, &mut writer)?;
            }
            entries_written += 1;
        }

        writer
            .finish()
            .map_err(|e| io::Error::other(format!("完成写入失败: {e}")))?;
    }

    // 校验临时文件，失败则丢弃，原文件不受影响
    if let Err(e) = verify_archive(&tmp_path, entries_written) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    let after_size = fs::metadata(&tmp_path)?.len();
    if after_size >= before_size {
        let _ = fs::remove_file(&tmp_path);
        return Ok(JarOptimizeResult {
            path: path.to_path_buf(),
            before_size,
            after_size: before_size,
            entries_written,
            removed_signatures,
            removed_duplicates,
            backup_path: None,
            skipped: true,
            message: "重新压缩后体积没有变小，已保留原文件".to_string(),
        });
    }

    let backup_path = if options.keep_backup {
        let bak = backup_path_for(path);
        fs::copy(path, &bak)?;
        Some(bak)
    } else {
        None
    };

    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(io::Error::new(
            e.kind(),
            format!("替换原 JAR 失败（可能正被游戏占用）: {e}"),
        ));
    }

    Ok(JarOptimizeResult {
        path: path.to_path_buf(),
        before_size,
        after_size,
        entries_written,
        removed_signatures,
        removed_duplicates,
        backup_path,
        skipped: false,
        message: "优化完成".to_string(),
    })
}

/// 批量优化多个 JAR，返回每个 JAR 的结果与错误信息。
pub fn optimize_jars<F>(
    jars: &[PathBuf],
    options: &JarOptimizeOptions,
    mut progress: Option<F>,
) -> (Vec<JarOptimizeResult>, Vec<(PathBuf, String)>)
where
    F: FnMut(usize, usize, &str),
{
    let mut results = Vec::new();
    let mut errors = Vec::new();
    for jar in jars {
        match optimize_jar(jar, options, progress.as_mut()) {
            Ok(r) => results.push(r),
            Err(e) => errors.push((jar.clone(), e.to_string())),
        }
    }
    (results, errors)
}

/// 供界面/日志使用的写入器刷新辅助。
pub fn flush_stdout() {
    let _ = io::stdout().flush();
}
