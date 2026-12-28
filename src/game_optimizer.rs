//! 游戏优化模块：options.txt 画质性能预设调优（改前自动备份，可一键还原）。
//!
//! 原则：
//! - 只修改 options.txt 中**已存在**的键，绝不新增键（避免不同版本键名差异造成脏数据）。
//! - 自动识别值的书写格式：旧版 `true/false` 与新版数值/字符串写法都兼容。
//! - 写入前把原文件备份为 `options.txt.mc-cleaner.bak`（已存在则加时间戳）。
//! - 日志 / 崩溃报告清理复用 traces_scanner，不在本模块重复实现。

use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// 画质 / 性能预设（共 10 档，由低到高）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OptimizePreset {
    /// 1 极简：能跑就行
    Potato,
    /// 2 很低
    VeryLow,
    /// 3 低
    Low,
    /// 4 中低
    MediumLow,
    /// 5 均衡
    Balanced,
    /// 6 中高
    MediumHigh,
    /// 7 高
    High,
    /// 8 很高
    VeryHigh,
    /// 9 极致
    Ultra,
    /// 10 极限：全部拉满
    Extreme,
}

/// 全部预设（由低到高），前端按此顺序渲染。
pub const ALL_PRESETS: [OptimizePreset; 10] = [
    OptimizePreset::Potato,
    OptimizePreset::VeryLow,
    OptimizePreset::Low,
    OptimizePreset::MediumLow,
    OptimizePreset::Balanced,
    OptimizePreset::MediumHigh,
    OptimizePreset::High,
    OptimizePreset::VeryHigh,
    OptimizePreset::Ultra,
    OptimizePreset::Extreme,
];

impl OptimizePreset {
    /// 档位序号（0 最低，9 最高）。
    pub fn index(self) -> usize {
        match self {
            OptimizePreset::Potato => 0,
            OptimizePreset::VeryLow => 1,
            OptimizePreset::Low => 2,
            OptimizePreset::MediumLow => 3,
            OptimizePreset::Balanced => 4,
            OptimizePreset::MediumHigh => 5,
            OptimizePreset::High => 6,
            OptimizePreset::VeryHigh => 7,
            OptimizePreset::Ultra => 8,
            OptimizePreset::Extreme => 9,
        }
    }

    /// 前端使用的键名（与 serde 序列化一致）。
    pub fn key(self) -> &'static str {
        match self {
            OptimizePreset::Potato => "potato",
            OptimizePreset::VeryLow => "verylow",
            OptimizePreset::Low => "low",
            OptimizePreset::MediumLow => "mediumlow",
            OptimizePreset::Balanced => "balanced",
            OptimizePreset::MediumHigh => "mediumhigh",
            OptimizePreset::High => "high",
            OptimizePreset::VeryHigh => "veryhigh",
            OptimizePreset::Ultra => "ultra",
            OptimizePreset::Extreme => "extreme",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            OptimizePreset::Potato => "1 · 极简",
            OptimizePreset::VeryLow => "2 · 很低",
            OptimizePreset::Low => "3 · 低",
            OptimizePreset::MediumLow => "4 · 中低",
            OptimizePreset::Balanced => "5 · 均衡",
            OptimizePreset::MediumHigh => "6 · 中高",
            OptimizePreset::High => "7 · 高",
            OptimizePreset::VeryHigh => "8 · 很高",
            OptimizePreset::Ultra => "9 · 极致",
            OptimizePreset::Extreme => "10 · 极限",
        }
    }
}

/// 一个键在 10 个预设下的目标值（统一用「规范值」表达，写入时按原格式转换）。
struct KeyRule {
    key: &'static str,
    /// 中文说明
    label: &'static str,
    /// 10 档规范值（由低到高）：
    /// - "true"/"false"：布尔语义键，按原格式写 true/false 或 1/0
    /// - 其他字符串：原样写入
    values: [&'static str; 10],
    /// 布尔语义键：原值是 true/false 时按布尔写；否则按 level_values 写
    bool_like: bool,
    /// 非布尔格式时 10 档对应的写法（如 smoothLighting 0/1/2、clouds false/fast/fancy）
    level_values: Option<[&'static str; 10]>,
}

const RULES: &[KeyRule] = &[
    KeyRule {
        key: "renderDistance", label: "渲染距离（区块）",
        values: ["2", "4", "6", "8", "10", "12", "14", "18", "24", "32"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "simulationDistance", label: "模拟距离（区块）",
        values: ["2", "3", "4", "5", "6", "8", "10", "12", "16", "20"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "entityDistanceScaling", label: "实体显示距离倍率",
        values: ["0.25", "0.4", "0.5", "0.6", "0.75", "0.85", "1.0", "1.0", "1.0", "1.0"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "particles", label: "粒子效果（0 全部 / 1 减少 / 2 最少）",
        values: ["2", "2", "2", "2", "1", "1", "0", "0", "0", "0"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "mipmapLevels", label: "Mipmap 级别",
        values: ["0", "0", "0", "1", "2", "3", "4", "4", "4", "4"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "biomeBlendRadius", label: "生物群系过渡半径",
        values: ["0", "0", "0", "1", "2", "2", "2", "3", "4", "5"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "entityShadows", label: "实体阴影",
        values: ["false", "false", "false", "false", "false", "true", "true", "true", "true", "true"],
        bool_like: true, level_values: None,
    },
    KeyRule {
        key: "smoothLighting", label: "平滑光照",
        values: ["false", "false", "false", "false", "true", "true", "true", "true", "true", "true"],
        bool_like: true,
        level_values: Some(["0", "0", "0", "1", "2", "2", "2", "2", "2", "2"]),
    },
    KeyRule {
        key: "ao", label: "环境光遮蔽",
        values: ["false", "false", "false", "false", "true", "true", "true", "true", "true", "true"],
        bool_like: true,
        level_values: Some(["0", "0", "0", "1", "2", "2", "2", "2", "2", "2"]),
    },
    KeyRule {
        key: "graphicsMode", label: "图像品质（0 流畅 / 1 华丽 / 2 极致）",
        values: ["0", "0", "0", "0", "1", "1", "1", "2", "2", "2"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "fancyGraphics", label: "华丽画质（旧版）",
        values: ["false", "false", "false", "false", "true", "true", "true", "true", "true", "true"],
        bool_like: true, level_values: None,
    },
    KeyRule {
        key: "clouds", label: "云（旧版）",
        values: ["false", "false", "false", "true", "true", "true", "true", "true", "true", "true"],
        bool_like: true,
        level_values: Some(["false", "false", "false", "fast", "fast", "fast", "fancy", "fancy", "fancy", "fancy"]),
    },
    KeyRule {
        key: "cloudStatus", label: "云（off / fast / fancy）",
        values: ["off", "off", "off", "fast", "fast", "fast", "fancy", "fancy", "fancy", "fancy"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "renderClouds", label: "云（旧版开关）",
        values: ["false", "false", "false", "true", "true", "true", "true", "true", "true", "true"],
        bool_like: true, level_values: None,
    },
    KeyRule {
        key: "bobView", label: "视角摇晃（旧版）",
        values: ["false", "false", "false", "false", "true", "true", "true", "true", "true", "true"],
        bool_like: true, level_values: None,
    },
    KeyRule {
        key: "viewBobbing", label: "视角摇晃",
        values: ["false", "false", "false", "false", "true", "true", "true", "true", "true", "true"],
        bool_like: true, level_values: None,
    },
    KeyRule {
        key: "maxFps", label: "帧率上限（0 = 不限制）",
        values: ["60", "75", "90", "120", "144", "165", "240", "240", "0", "0"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "enableVsync", label: "垂直同步",
        values: ["true", "true", "true", "true", "true", "true", "true", "true", "true", "false"],
        bool_like: true, level_values: None,
    },
    KeyRule {
        key: "pauseOnLostFocus", label: "失去焦点时暂停",
        values: ["true", "true", "true", "true", "true", "true", "true", "false", "false", "false"],
        bool_like: true, level_values: None,
    },
    KeyRule {
        key: "screenEffectScale", label: "屏幕特效强度",
        values: ["0.0", "0.25", "0.5", "0.75", "1.0", "1.0", "1.0", "1.0", "1.0", "1.0"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "menuBackgroundBlurriness", label: "菜单背景模糊",
        values: ["0", "0", "0", "2", "5", "5", "8", "10", "10", "10"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "anisotropicFiltering", label: "各向异性过滤",
        values: ["1", "1", "1", "1", "2", "2", "4", "8", "8", "16"],
        bool_like: false, level_values: None,
    },
    KeyRule {
        key: "useVbo", label: "顶点缓冲（旧版）",
        values: ["true", "true", "true", "true", "true", "true", "true", "true", "true", "true"],
        bool_like: true, level_values: None,
    },
    KeyRule {
        key: "useVBOs", label: "顶点缓冲（旧版）",
        values: ["true", "true", "true", "true", "true", "true", "true", "true", "true", "true"],
        bool_like: true, level_values: None,
    },
    KeyRule {
        key: "fbo", label: "帧缓冲渲染（旧版）",
        values: ["true", "true", "true", "true", "true", "true", "true", "true", "true", "true"],
        bool_like: true, level_values: None,
    },
];

/// options.txt 当前状态 + 每个预设将产生的改动预览。
#[derive(Debug, Clone, Serialize)]
pub struct OptionsStatus {
    pub path: PathBuf,
    pub exists: bool,
    pub backup_path: Option<PathBuf>,
    /// 当前所有键值（保持文件顺序无关，用 BTreeMap 稳定输出）
    pub current: BTreeMap<String, String>,
    /// 预设名 → 改动列表
    pub previews: BTreeMap<String, Vec<OptionChange>>,
    /// 受支持且当前文件中存在的键说明
    pub supported_keys: Vec<SupportedKey>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SupportedKey {
    pub key: String,
    pub label: String,
    pub current: String,
}

/// 单条键值改动。
#[derive(Debug, Clone, Serialize)]
pub struct OptionChange {
    pub key: String,
    pub label: String,
    pub old_value: String,
    pub new_value: String,
}

/// 应用结果。
#[derive(Debug, Clone, Serialize)]
pub struct ApplyOutcome {
    pub path: PathBuf,
    pub backup_path: Option<PathBuf>,
    pub changes: Vec<OptionChange>,
    pub skipped_unchanged: usize,
}

/// 解析 options.txt 为键值对（`key:value` 每行一条，忽略空行与无冒号行）。
pub fn parse_options(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            if !k.is_empty() {
                map.insert(k.to_string(), v.trim().to_string());
            }
        }
    }
    map
}

/// 依据原值格式计算某键在指定预设下应写入的值；返回 None 表示不改动。
fn target_value(rule: &KeyRule, current: &str, preset: OptimizePreset) -> Option<String> {
    let idx = preset.index();
    let canonical = rule.values[idx];
    if rule.bool_like {
        let cur_l = current.trim().to_lowercase();
        if cur_l == "true" || cur_l == "false" {
            return Some(canonical.to_string());
        }
        if let Some(levels) = rule.level_values {
            return Some(levels[idx].to_string());
        }
        // 原格式未知（例如带引号），保守跳过
        return None;
    }
    Some(canonical.to_string())
}

/// 计算预设改动（只针对文件中已存在且受支持的键）。
pub fn compute_changes(
    current: &BTreeMap<String, String>,
    preset: OptimizePreset,
) -> Vec<OptionChange> {
    let mut changes = Vec::new();
    for rule in RULES {
        let Some(cur) = current.get(rule.key) else {
            continue;
        };
        let Some(target) = target_value(rule, cur, preset) else {
            continue;
        };
        if &target != cur {
            changes.push(OptionChange {
                key: rule.key.to_string(),
                label: rule.label.trim().to_string(),
                old_value: cur.clone(),
                new_value: target,
            });
        }
    }
    changes
}

fn options_path(instance_dir: &Path) -> PathBuf {
    instance_dir.join("options.txt")
}

fn find_backup(path: &Path) -> Option<PathBuf> {
    let plain = path.with_file_name("options.txt.mc-cleaner.bak");
    if plain.is_file() {
        return Some(plain);
    }
    // 时间戳备份：取最新一个
    let dir = path.parent()?;
    let mut candidates: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("options.txt.mc-cleaner.") && n.ends_with(".bak"))
        })
        .collect();
    candidates.sort();
    candidates.pop()
}

/// 读取 options.txt 状态与三个预设的改动预览。
pub fn read_status(instance_dir: &Path) -> OptionsStatus {
    let path = options_path(instance_dir);
    let text = fs::read_to_string(&path).unwrap_or_default();
    let current = parse_options(&text);
    let exists = path.is_file();

    let mut previews = BTreeMap::new();
    for p in ALL_PRESETS {
        previews.insert(p.key().to_string(), compute_changes(&current, p));
    }

    let supported_keys = RULES
        .iter()
        .filter_map(|r| {
            current.get(r.key).map(|v| SupportedKey {
                key: r.key.to_string(),
                label: r.label.trim().to_string(),
                current: v.clone(),
            })
        })
        .collect();

    OptionsStatus {
        backup_path: find_backup(&path),
        path,
        exists,
        current,
        previews,
        supported_keys,
    }
}

/// 应用预设：改前备份，按行原位替换值，保留其余行不动。
pub fn apply_preset(instance_dir: &Path, preset: OptimizePreset) -> io::Result<ApplyOutcome> {
    let path = options_path(instance_dir);
    let text = fs::read_to_string(&path).map_err(|e| {
        io::Error::new(e.kind(), format!("无法读取 {}：{e}（请先启动一次游戏生成设置文件）", path.display()))
    })?;
    let current = parse_options(&text);
    let changes = compute_changes(&current, preset);
    if changes.is_empty() {
        return Ok(ApplyOutcome {
            path,
            backup_path: find_backup(&options_path(instance_dir)),
            changes,
            skipped_unchanged: 0,
        });
    }

    let change_map: BTreeMap<&str, &str> = changes
        .iter()
        .map(|c| (c.key.as_str(), c.new_value.as_str()))
        .collect();

    let mut out_lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once(':') {
            if let Some(new_v) = change_map.get(k.trim()) {
                if v.trim() != *new_v {
                    out_lines.push(format!("{}:{}", k.trim(), new_v));
                    continue;
                }
            }
        }
        out_lines.push(line.to_string());
    }

    // 备份
    let mut backup = path.with_file_name("options.txt.mc-cleaner.bak");
    if backup.exists() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        backup = path.with_file_name(format!("options.txt.mc-cleaner.{stamp}.bak"));
    }
    fs::copy(&path, &backup)?;
    fs::write(&path, out_lines.join("\n"))?;

    Ok(ApplyOutcome {
        path,
        backup_path: Some(backup),
        changes,
        skipped_unchanged: 0,
    })
}

/// 自定义改动的校验错误（值不能破坏 `key:value` 行格式）。
fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}

/// 应用用户自定义的键值改动。
///
/// 规则：
/// - 只接受 RULES 里受支持、且当前文件中**已存在**的键（绝不新增键）；
/// - 值不能为空，且不能包含换行或冒号，避免破坏 options.txt 行格式；
/// - 与原值相同的条目直接跳过，不产生改动、也不备份。
pub fn apply_custom(
    instance_dir: &Path,
    edits: &[(String, String)],
) -> io::Result<ApplyOutcome> {
    let path = options_path(instance_dir);
    let text = fs::read_to_string(&path).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("无法读取 {}：{e}（请先启动一次游戏生成设置文件）", path.display()),
        )
    })?;
    let current = parse_options(&text);

    let mut change_map: BTreeMap<String, String> = BTreeMap::new();
    let mut changes: Vec<OptionChange> = Vec::new();
    for (key, value) in edits {
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() || value.is_empty() {
            continue;
        }
        if !RULES.iter().any(|r| r.key == key) {
            return Err(invalid(format!("不支持的设置键：{key}")));
        }
        if value.contains('\n') || value.contains('\r') || value.contains(':') {
            return Err(invalid(format!("{key} 的值不能包含冒号或换行")));
        }
        let Some(cur) = current.get(key) else {
            // 文件里没有这个键 → 不新增，跳过
            continue;
        };
        if cur == value || change_map.get(key).is_some_and(|v| v == value) {
            continue;
        }
        let label = RULES
            .iter()
            .find(|r| r.key == key)
            .map(|r| r.label.trim().to_string())
            .unwrap_or_else(|| key.to_string());
        change_map.insert(key.to_string(), value.to_string());
        changes.push(OptionChange {
            key: key.to_string(),
            label,
            old_value: cur.clone(),
            new_value: value.to_string(),
        });
    }

    if changes.is_empty() {
        return Ok(ApplyOutcome {
            path,
            backup_path: find_backup(&options_path(instance_dir)),
            changes,
            skipped_unchanged: 0,
        });
    }

    let mut out_lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some((k, _)) = trimmed.split_once(':') {
            if let Some(new_v) = change_map.get(k.trim()) {
                out_lines.push(format!("{}:{}", k.trim(), new_v));
                continue;
            }
        }
        out_lines.push(line.to_string());
    }

    let mut backup = path.with_file_name("options.txt.mc-cleaner.bak");
    if backup.exists() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        backup = path.with_file_name(format!("options.txt.mc-cleaner.{stamp}.bak"));
    }
    fs::copy(&path, &backup)?;
    fs::write(&path, out_lines.join("\n"))?;

    Ok(ApplyOutcome {
        path,
        backup_path: Some(backup),
        changes,
        skipped_unchanged: 0,
    })
}

/// 从最近一次备份还原 options.txt。
pub fn restore_backup(instance_dir: &Path) -> io::Result<PathBuf> {
    let path = options_path(instance_dir);
    let backup = find_backup(&path).ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "没有找到 options.txt 的备份文件")
    })?;
    fs::copy(&backup, &path)?;
    Ok(backup)
}

// ---------------------------------------------------------------- 单元测试

#[cfg(test)]
mod tests {
    use super::*;

    fn changes_map(cur: &BTreeMap<String, String>, p: OptimizePreset) -> BTreeMap<String, String> {
        compute_changes(cur, p)
            .into_iter()
            .map(|c| (c.key, c.new_value))
            .collect()
    }

    fn get<'a>(m: &'a BTreeMap<String, String>, k: &str) -> Option<&'a str> {
        m.get(k).map(|s| s.as_str())
    }

    #[test]
    fn ten_presets_are_ordered_and_named() {
        assert_eq!(ALL_PRESETS.len(), 10);
        for (i, p) in ALL_PRESETS.iter().enumerate() {
            assert_eq!(p.index(), i);
        }
        assert_eq!(OptimizePreset::Potato.key(), "potato");
        assert_eq!(OptimizePreset::Extreme.key(), "extreme");
        assert_eq!(OptimizePreset::Balanced.label(), "5 · 均衡");
    }

    #[test]
    fn parse_and_changes_modern_format() {
        let text = "version:3955\nrenderDistance:12\nsimulationDistance:12\nparticles:0\nsmoothLighting:2\nclouds:fast\nentityShadows:true\ngraphicsMode:1\nfov:0.5\n";
        let cur = parse_options(text);
        let map = changes_map(&cur, OptimizePreset::Potato);
        assert_eq!(get(&map, "renderDistance"), Some("2"));
        assert_eq!(get(&map, "particles"), Some("2"));
        assert_eq!(get(&map, "smoothLighting"), Some("0"));
        assert_eq!(get(&map, "clouds"), Some("false"));
        assert_eq!(get(&map, "entityShadows"), Some("false"));
        assert_eq!(get(&map, "graphicsMode"), Some("0"));
        assert!(!map.contains_key("fov"));
        assert!(!map.contains_key("version"));
    }

    #[test]
    fn legacy_bool_format_is_preserved() {
        let text = "smoothLighting:true\nclouds:true\nfancyGraphics:true\n";
        let cur = parse_options(text);
        let map = changes_map(&cur, OptimizePreset::Potato);
        assert_eq!(get(&map, "smoothLighting"), Some("false"));
        assert_eq!(get(&map, "clouds"), Some("false"));
        assert_eq!(get(&map, "fancyGraphics"), Some("false"));
    }

    #[test]
    fn apply_creates_backup_and_keeps_unknown_lines() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("options.txt");
        fs::write(&p, "renderDistance:12\nfov:0.5\nlang:zh_cn\n").unwrap();
        let outcome = apply_preset(dir.path(), OptimizePreset::Balanced).unwrap();
        assert_eq!(outcome.changes.len(), 1);
        let after = fs::read_to_string(&p).unwrap();
        assert!(after.contains("renderDistance:10"));
        assert!(after.contains("fov:0.5"));
        assert!(after.contains("lang:zh_cn"));
        let backup = outcome.backup_path.unwrap();
        assert!(fs::read_to_string(backup).unwrap().contains("renderDistance:12"));

        // 还原
        restore_backup(dir.path()).unwrap();
        assert!(fs::read_to_string(&p).unwrap().contains("renderDistance:12"));
    }

    #[test]
    fn extended_keys_follow_preset() {
        let text = "maxFps:60\npauseOnLostFocus:false\nviewBobbing:true\ncloudStatus:fancy\nscreenEffectScale:1.0\nmenuBackgroundBlurriness:10\nuseVbo:false\nenableVsync:false\nanisotropicFiltering:8\n";
        let cur = parse_options(text);

        let low = changes_map(&cur, OptimizePreset::Low);
        assert_eq!(get(&low, "maxFps"), Some("90"));
        assert_eq!(get(&low, "pauseOnLostFocus"), Some("true"));
        assert_eq!(get(&low, "viewBobbing"), Some("false"));
        assert_eq!(get(&low, "cloudStatus"), Some("off"));
        assert_eq!(get(&low, "screenEffectScale"), Some("0.5"));
        assert_eq!(get(&low, "menuBackgroundBlurriness"), Some("0"));
        assert_eq!(get(&low, "useVbo"), Some("true"));
        assert_eq!(get(&low, "enableVsync"), Some("true"));
        assert_eq!(get(&low, "anisotropicFiltering"), Some("1"));

        let extreme = changes_map(&cur, OptimizePreset::Extreme);
        assert_eq!(get(&extreme, "maxFps"), Some("0"));
        assert_eq!(get(&extreme, "anisotropicFiltering"), Some("16"));
        // 原值已是目标值时不再产生改动
        assert_eq!(get(&extreme, "enableVsync"), None);
        assert_eq!(get(&extreme, "cloudStatus"), None);
        assert_eq!(get(&extreme, "pauseOnLostFocus"), None);
    }

    #[test]
    fn higher_preset_never_lowers_render_distance() {
        let cur = parse_options("renderDistance:4\n");
        let mut prev = 0u32;
        for p in ALL_PRESETS {
            let v: u32 = get(&changes_map(&cur, p), "renderDistance")
                .and_then(|s| s.parse().ok())
                .unwrap_or(4);
            assert!(v >= prev, "档位 {:?} 的渲染距离不应低于前一档", p);
            prev = v;
        }
    }

    #[test]
    fn custom_apply_only_touches_supported_existing_keys() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("options.txt");
        fs::write(&p, "renderDistance:12\nmaxFps:60\nfov:0.5\n").unwrap();

        let edits = vec![
            ("renderDistance".to_string(), "20".to_string()),
            ("fov".to_string(), "0.9".to_string()),          // 不受支持 → 报错
        ];
        assert!(apply_custom(dir.path(), &edits).is_err());

        let ok = vec![
            ("renderDistance".to_string(), "20".to_string()),
            ("maxFps".to_string(), "120".to_string()),
            ("simulationDistance".to_string(), "8".to_string()), // 文件里没有 → 跳过
            ("renderDistance".to_string(), "20".to_string()),    // 与上面重复 → 只算一次
        ];
        let outcome = apply_custom(dir.path(), &ok).unwrap();
        assert_eq!(outcome.changes.len(), 2);
        let after = fs::read_to_string(&p).unwrap();
        assert!(after.contains("renderDistance:20"));
        assert!(after.contains("maxFps:120"));
        assert!(after.contains("fov:0.5"));
        assert!(!after.contains("simulationDistance"));
        assert!(outcome.backup_path.is_some());
    }

    #[test]
    fn custom_apply_rejects_values_that_break_format() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("options.txt"), "renderDistance:12\n").unwrap();
        let bad = vec![("renderDistance".to_string(), "12:34".to_string())];
        let err = apply_custom(dir.path(), &bad).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        // 原文件未被改动
        assert!(fs::read_to_string(dir.path().join("options.txt"))
            .unwrap()
            .contains("renderDistance:12"));
    }

    #[test]
    fn custom_apply_without_changes_keeps_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("options.txt");
        fs::write(&p, "renderDistance:12\n").unwrap();
        let outcome = apply_custom(dir.path(), &[("renderDistance".to_string(), "12".to_string())]).unwrap();
        assert!(outcome.changes.is_empty());
        assert!(outcome.backup_path.is_none());
        assert_eq!(fs::read_to_string(&p).unwrap(), "renderDistance:12\n");
    }

    #[test]
    fn missing_keys_are_never_added() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("options.txt"), "fov:0.5\n").unwrap();
        let outcome = apply_preset(dir.path(), OptimizePreset::Potato).unwrap();
        assert!(outcome.changes.is_empty());
        assert_eq!(fs::read_to_string(dir.path().join("options.txt")).unwrap(), "fov:0.5\n");
    }
}