//! 核心数据模型与格式化工具。

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CategoryType {
    Language,
    Audio,
    ConfigSave,
    ConfigMod,
    ConfigRisk,
    Trace,
    Library,
    Java,
}

impl CategoryType {
    pub fn label(self) -> &'static str {
        match self {
            CategoryType::Language => "语言文件",
            CategoryType::Audio => "音频文件",
            CategoryType::ConfigSave => "Config 非现存存档残留",
            CategoryType::ConfigMod => "Config 已卸载模组残留",
            CategoryType::ConfigRisk => "Config 风险内容（需手动确认）",
            CategoryType::Trace => "游戏使用痕迹",
            CategoryType::Library => "依赖库无用文件",
            CategoryType::Java => "Java 无用内容",
        }
    }

    /// 风险内容：只识别列出，必须由用户手动勾选后才能删除。
    pub fn is_risk(self) -> bool {
        matches!(self, CategoryType::ConfigRisk)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct McPaths {
    pub instance_dir: PathBuf,
    pub mc_root: PathBuf,
    pub assets_dir: Option<PathBuf>,
    pub saves_dir: Option<PathBuf>,
    pub mods_dir: Option<PathBuf>,
    pub config_dir: Option<PathBuf>,
    pub resourcepacks_dir: Option<PathBuf>,
    pub is_version_isolated: bool,
    pub version_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModInfo {
    pub mod_id: String,
    pub display_name: String,
    pub aliases: Vec<String>,
    pub source_file: PathBuf,
    pub loader: String,
    pub disabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanItem {
    pub path: PathBuf,
    pub category: CategoryType,
    pub sub_category: String,
    pub size: u64,
    pub reason: String,
    pub relative_label: String,
    pub checked: bool,
    pub is_dir: bool,
    pub file_count: usize,
    pub meta: BTreeMap<String, String>,
}

impl ScanItem {
    pub fn display_size(&self) -> String {
        format_size(self.size)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanResult {
    pub paths: McPaths,
    pub items: Vec<ScanItem>,
    pub detected_languages: Vec<String>,
    pub detected_saves: Vec<String>,
    pub detected_mods: Vec<ModInfo>,
    pub warnings: Vec<String>,
}

impl ScanResult {
    pub fn by_category(&self, category: CategoryType) -> Vec<&ScanItem> {
        self.items
            .iter()
            .filter(|item| item.category == category)
            .collect()
    }

    pub fn total_size(&self, only_checked: bool) -> u64 {
        self.items
            .iter()
            .filter(|item| !only_checked || item.checked)
            .map(|item| item.size)
            .sum()
    }
}

#[derive(Debug, Clone)]
pub struct CleanOptions {
    pub keep_languages: HashSet<String>,
    pub include_resourcepack_langs: bool,
    pub audio_subcategories: HashSet<String>,
    pub include_resourcepack_audio: bool,
    pub scan_config_orphaned_saves: bool,
    pub scan_config_orphaned_mods: bool,
    /// 是否识别 config/ 中的「风险内容」（只列出，默认不勾选，需手动确认后删除）
    pub scan_config_risk: bool,
    pub treat_disabled_mods_as_installed: bool,
    pub config_whitelist: HashSet<String>,
    pub permanent_delete: bool,
    pub clean_empty_dirs: bool,

    // ---- 使用痕迹清理 ----
    /// 是否扫描游戏使用痕迹
    pub scan_traces: bool,
    /// 运行日志 logs/
    pub trace_logs: bool,
    /// 崩溃报告 crash-reports/
    pub trace_crash_reports: bool,
    /// Mixin 缓存 .mixin.out/
    pub trace_mixin_out: bool,
    /// Fabric 加载器缓存 .fabric/
    pub trace_fabric_cache: bool,
    /// 下载缓存 downloads/
    pub trace_downloads: bool,
    /// 调试目录 debug/
    pub trace_debug_dir: bool,
    /// 数据缓存目录 data/
    pub trace_data_dir: bool,
    /// 语言缓存 lang.json
    pub trace_lang_json: bool,
    /// 存档备份文件夹（backups/、simplebackups/ 等）
    pub trace_save_backups: bool,
    /// JVM 崩溃转储 hs_err_pid*.log / replay_pid*.log
    pub trace_error_dumps: bool,
    /// 账号与联机缓存（usercache / usernamecache / realms_persistence 等），默认关闭
    pub trace_account_files: bool,
    /// Windows「最近使用的项目」快捷方式，默认关闭
    pub trace_windows_recent: bool,
    /// Windows 预读取 Prefetch（通常需要管理员权限），默认关闭
    pub trace_prefetch: bool,

    // ---- 依赖库清理 ----
    /// 保护的依赖库路径前缀（相对 `libraries/`），命中者不列出、不删除。
    /// 用于保护启动器运行时动态注入的库（如 `-javaagent` 的 lwjgl-unsafe-agent）。
    pub library_protect_prefixes: Vec<String>,

    // ---- Java 无用内容清理 ----
    /// 是否扫描 Java 无用内容
    pub scan_java: bool,
    /// 手动添加的 Java 路径（当游戏文件夹内未找到或需要额外清理时）
    pub java_manual_paths: Vec<PathBuf>,
    /// 清理调试符号与崩溃转储（*.pdb / *.diz / *.debuginfo / *.map / hs_err_pid* / *.hprof）
    pub java_clean_symbols: bool,
    /// 清理源码压缩包与示例（src.zip / lib/src.zip / javafx-src.zip / demo/ / sample/）
    pub java_clean_sources: bool,
    /// 清理文档手册与附带独立工具（man/ / docs/ / missioncontrol/ / visualvm/ / db/）
    pub java_clean_docs: bool,
    /// 清理 JDK 开发组件（jmods/ / include/ / lib/ct.sym，仅影响编译/jlink，不影响游戏运行）
    pub java_clean_jdk_dev: bool,
    /// 清理许可与法律声明目录（legal/），默认关闭
    pub java_clean_legal: bool,
    /// 清理 JDK 编译与开发工具可执行文件（javac / javadoc / tools.jar 等），默认关闭
    pub java_clean_dev_bin: bool,
}

impl Default for CleanOptions {
    fn default() -> Self {
        let mut keep_languages = HashSet::new();
        keep_languages.insert("zh_cn".to_string());
        keep_languages.insert("en_us".to_string());

        let mut audio_subcategories = HashSet::new();
        for s in ["music", "records", "ambient", "other"] {
            audio_subcategories.insert(s.to_string());
        }

        Self {
            keep_languages,
            include_resourcepack_langs: false,
            audio_subcategories,
            include_resourcepack_audio: false,
            scan_config_orphaned_saves: true,
            scan_config_orphaned_mods: true,
            scan_config_risk: true,
            treat_disabled_mods_as_installed: true,
            config_whitelist: HashSet::new(),
            permanent_delete: false,
            clean_empty_dirs: true,
            scan_traces: true,
            trace_logs: true,
            trace_crash_reports: true,
            trace_mixin_out: true,
            trace_fabric_cache: true,
            trace_downloads: true,
            trace_debug_dir: true,
            trace_data_dir: true,
            trace_lang_json: true,
            trace_save_backups: true,
            trace_error_dumps: true,
            trace_account_files: false,
            trace_windows_recent: false,
            trace_prefetch: false,
            library_protect_prefixes: crate::libraries_scanner::default_protected_prefixes(),
            scan_java: true,
            java_manual_paths: Vec::new(),
            java_clean_symbols: true,
            java_clean_sources: true,
            java_clean_docs: true,
            java_clean_jdk_dev: true,
            java_clean_legal: false,
            java_clean_dev_bin: false,
        }
    }
}

/// 去掉 Windows 的 `\\?\` 长路径前缀。
///
/// `std::fs::canonicalize` 在 Windows 上会返回扩展长度路径（`\\?\E:\...`），
/// 这类路径写进 `.bat` 给 `cmd` 时，`cd /d`、`start`、直接调用程序都会报
/// 「系统找不到指定的路径。」，所以对外输出的字符串一律先剥掉前缀。
pub fn plain_path(path: PathBuf) -> PathBuf {
    let Some(s) = path.to_str() else {
        return path;
    };
    let Some(rest) = s.strip_prefix(r"\\?\") else {
        return path;
    };
    match rest.strip_prefix(r"UNC\") {
        Some(unc) => PathBuf::from(format!(r"\\{unc}")),
        None => PathBuf::from(rest),
    }
}

/// 同上，但直接产出字符串。
pub fn plain_str(path: &std::path::Path) -> String {
    plain_path(path.to_path_buf()).display().to_string()
}

pub fn format_size(num_bytes: u64) -> String {
    if num_bytes < 1024 {
        return format!("{num_bytes} B");
    }
    let mut value = num_bytes as f64;
    for unit in ["KB", "MB", "GB", "TB"] {
        value /= 1024.0;
        if value < 1024.0 || unit == "TB" {
            return format!("{value:.2} {unit}");
        }
    }
    format!("{num_bytes} B")
}
