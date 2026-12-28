//! Minecraft Java 版 mods/ 模组 JAR 元数据提取模块。

use crate::models::ModInfo;
use regex::Regex;
use serde_json::Value as JsonValue;
use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use toml::Value as TomlValue;
use walkdir::WalkDir;
use zip::ZipArchive;

/// 元数据与内嵌 JAR 均限制读取体积，避免异常模组包导致内存暴涨。
const MAX_METADATA_BYTES: u64 = 4 * 1024 * 1024;
const MAX_NESTED_JAR_BYTES: u64 = 64 * 1024 * 1024;

fn leading_tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:\[[^\]]+\]|\([^)]+\))+").unwrap())
}

fn jar_version_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:[-_+.]v?(?:\d+\.\d+|\d{4,}|mc\d+|build[._-]?\d+|forge|fabric|neoforge|quilt|universal)|[-_+.][rv]\d+|[-_.]\[\d+(?:\.\d+)*\]).*$",
        )
        .unwrap()
    })
}

pub fn strip_jar_version(filename_stem: &str) -> String {
    let without_leading = leading_tag_regex()
        .replace(filename_stem.trim(), "")
        .trim_start_matches(['-', '_', '+', '.', ' '])
        .to_string();
    let base = if without_leading.is_empty() {
        filename_stem.trim()
    } else {
        without_leading.as_str()
    };
    let cleaned = jar_version_regex()
        .replace(base, "")
        .trim_matches(|c| matches!(c, '-' | '_' | '+' | '.' | ' '))
        .to_string();
    if cleaned.is_empty() {
        filename_stem.to_string()
    } else {
        cleaned
    }
}

fn read_zip_entry_string<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Option<String> {
    let matched_name = if archive.by_name(name).is_ok() {
        name.to_string()
    } else {
        archive
            .file_names()
            .find(|cand| {
                cand.trim_start_matches("./")
                    .replace('\\', "/")
                    .eq_ignore_ascii_case(name)
            })?
            .to_string()
    };

    let file = archive.by_name(&matched_name).ok()?;
    if file.size() > MAX_METADATA_BYTES {
        return None;
    }
    let mut buf = Vec::with_capacity(file.size() as usize);
    file.take(MAX_METADATA_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_METADATA_BYTES {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn strip_bom(raw: &str) -> &str {
    raw.trim_start_matches('\u{feff}').trim()
}

/// 对旧版 mcmod.info 等常见非严格 JSON（含注释、尾逗号、字符串内裸换行）做温和清洗。
fn sanitize_lenient_json(raw: &str) -> String {
    let chars: Vec<char> = strip_bom(raw).chars().collect();
    let mut no_comments = String::with_capacity(chars.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if in_string {
            if escaped {
                no_comments.push(ch);
                escaped = false;
            } else if ch == '\\' {
                no_comments.push(ch);
                escaped = true;
            } else if ch == '"' {
                no_comments.push(ch);
                in_string = false;
            } else if ch == '\n' {
                no_comments.push_str("\\n");
            } else if ch == '\r' {
                no_comments.push_str("\\r");
            } else if ch == '\t' {
                no_comments.push_str("\\t");
            } else if ch.is_control() {
                no_comments.push(' ');
            } else {
                no_comments.push(ch);
            }
            i += 1;
            continue;
        }

        if ch == '"' {
            in_string = true;
            no_comments.push(ch);
            i += 1;
        } else if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else {
            no_comments.push(ch);
            i += 1;
        }
    }

    // 去除对象/数组末尾多余逗号
    let out_chars: Vec<char> = no_comments.chars().collect();
    let mut cleaned = String::with_capacity(out_chars.len());
    in_string = false;
    escaped = false;
    let mut j = 0;
    while j < out_chars.len() {
        let ch = out_chars[j];
        if in_string {
            cleaned.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            j += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            cleaned.push(ch);
            j += 1;
            continue;
        }
        if ch == ',' {
            let mut k = j + 1;
            while k < out_chars.len() && out_chars[k].is_whitespace() {
                k += 1;
            }
            if k < out_chars.len() && matches!(out_chars[k], '}' | ']') {
                j += 1;
                continue;
            }
        }
        cleaned.push(ch);
        j += 1;
    }

    cleaned
}

fn parse_json_lenient(raw: &str) -> Option<JsonValue> {
    let trimmed = strip_bom(raw);
    if let Ok(v) = serde_json::from_str::<JsonValue>(trimmed) {
        return Some(v);
    }
    let sanitized = sanitize_lenient_json(trimmed);
    serde_json::from_str::<JsonValue>(&sanitized).ok()
}

fn collect_provides_aliases(val: Option<&JsonValue>) -> Vec<String> {
    let Some(JsonValue::Array(arr)) = val else {
        return Vec::new();
    };
    let mut aliases = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            aliases.push(s.to_string());
        } else if let Some(s) = item
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            aliases.push(s.to_string());
        }
    }
    aliases
}

fn extract_manifest_fallback(raw: &str, source_file: &Path, disabled: bool) -> Option<ModInfo> {
    let mut auto_mod = None;
    let mut impl_title = None;
    let mut spec_title = None;

    // 合并 MANIFEST.MF 续行（以单个空格开头的续行）
    let mut unfolded = Vec::new();
    for line in strip_bom(raw).lines() {
        if let Some(rest) = line.strip_prefix(' ') {
            if let Some(last) = unfolded.last_mut() {
                let s: &mut String = last;
                s.push_str(rest);
            }
        } else {
            unfolded.push(line.to_string());
        }
    }

    for line in unfolded {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            if key.eq_ignore_ascii_case("Automatic-Module-Name") {
                auto_mod = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("Implementation-Title") {
                impl_title = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("Specification-Title") {
                spec_title = Some(val.to_string());
            }
        }
    }

    let is_generic = |s: &str| {
        let l = s.trim().to_lowercase();
        l.is_empty()
            || matches!(
                l.as_str(),
                "minecraft" | "forge" | "neoforge" | "fabric" | "quilt" | "examplemod" | "mod"
            )
    };

    let title = impl_title
        .filter(|s| !is_generic(s))
        .or_else(|| spec_title.filter(|s| !is_generic(s)));
    let module_tail = auto_mod
        .as_deref()
        .and_then(|m| m.rsplit('.').next())
        .map(str::trim)
        .filter(|s| !is_generic(s))
        .map(str::to_string);

    let mod_id = module_tail
        .clone()
        .or_else(|| title.as_ref().map(|t| t.to_lowercase().replace(' ', "_")))?;
    let display_name = title.unwrap_or_else(|| mod_id.clone());
    let mut aliases = Vec::new();
    if let Some(m) = auto_mod {
        aliases.push(m);
    }

    Some(ModInfo {
        mod_id,
        display_name,
        aliases,
        source_file: source_file.to_path_buf(),
        loader: "Manifest".to_string(),
        disabled,
    })
}

fn extract_from_zip<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    source_file: &Path,
    disabled: bool,
    depth: u8,
) -> Vec<ModInfo> {
    let mut found = Vec::new();

    // 1. Fabric: fabric.mod.json
    if let Some(raw) = read_zip_entry_string(archive, "fabric.mod.json") {
        if let Some(JsonValue::Object(obj)) = parse_json_lenient(&raw) {
            if let Some(mod_id) = obj.get("id").and_then(|v| v.as_str()).map(str::trim) {
                if !mod_id.is_empty() {
                    let display = obj
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(mod_id);
                    let aliases = collect_provides_aliases(obj.get("provides"));
                    found.push(ModInfo {
                        mod_id: mod_id.to_string(),
                        display_name: display.to_string(),
                        aliases,
                        source_file: source_file.to_path_buf(),
                        loader: "Fabric".to_string(),
                        disabled,
                    });
                }
            }
        }
    }

    // 2. Quilt: quilt.mod.json
    if let Some(raw) = read_zip_entry_string(archive, "quilt.mod.json") {
        if let Some(JsonValue::Object(obj)) = parse_json_lenient(&raw) {
            if let Some(ql) = obj.get("quilt_loader").and_then(|v| v.as_object()) {
                if let Some(mod_id) = ql.get("id").and_then(|v| v.as_str()).map(str::trim) {
                    if !mod_id.is_empty() {
                        let display = ql
                            .get("metadata")
                            .and_then(|m| m.get("name"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(mod_id);
                        let aliases = collect_provides_aliases(ql.get("provides"));
                        found.push(ModInfo {
                            mod_id: mod_id.to_string(),
                            display_name: display.to_string(),
                            aliases,
                            source_file: source_file.to_path_buf(),
                            loader: "Quilt".to_string(),
                            disabled,
                        });
                    }
                }
            }
        }
    }

    // 3. NeoForge / Forge: META-INF/neoforge.mods.toml & META-INF/mods.toml
    for (toml_path, loader_name) in [
        ("META-INF/neoforge.mods.toml", "NeoForge"),
        ("META-INF/mods.toml", "Forge"),
    ] {
        if let Some(raw) = read_zip_entry_string(archive, toml_path) {
            if let Ok(TomlValue::Table(tbl)) = toml::from_str::<TomlValue>(strip_bom(&raw)) {
                if let Some(TomlValue::Array(mods_arr)) = tbl.get("mods") {
                    for entry in mods_arr {
                        if let Some(map) = entry.as_table() {
                            if let Some(mod_id) =
                                map.get("modId").and_then(|v| v.as_str()).map(str::trim)
                            {
                                if !mod_id.is_empty() {
                                    let display = map
                                        .get("displayName")
                                        .and_then(|v| v.as_str())
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or(mod_id);
                                    let mut aliases = Vec::new();
                                    if let Some(ns) = map
                                        .get("namespace")
                                        .and_then(|v| v.as_str())
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty() && *s != mod_id)
                                    {
                                        aliases.push(ns.to_string());
                                    }
                                    found.push(ModInfo {
                                        mod_id: mod_id.to_string(),
                                        display_name: display.to_string(),
                                        aliases,
                                        source_file: source_file.to_path_buf(),
                                        loader: loader_name.to_string(),
                                        disabled,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 4. Legacy Forge: mcmod.info
    if let Some(raw) = read_zip_entry_string(archive, "mcmod.info") {
        if let Some(val) = parse_json_lenient(&raw) {
            let entries: Option<&Vec<JsonValue>> = if let Some(arr) = val.as_array() {
                Some(arr)
            } else {
                val.get("modList").and_then(|v| v.as_array())
            };
            if let Some(arr) = entries {
                for entry in arr {
                    if let Some(map) = entry.as_object() {
                        let mod_id = map
                            .get("modid")
                            .or_else(|| map.get("modId"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or("");
                        if !mod_id.is_empty() {
                            let display = map
                                .get("name")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(mod_id);
                            found.push(ModInfo {
                                mod_id: mod_id.to_string(),
                                display_name: display.to_string(),
                                aliases: Vec::new(),
                                source_file: source_file.to_path_buf(),
                                loader: "Forge(Legacy)".to_string(),
                                disabled,
                            });
                        }
                    }
                }
            }
        }
    }

    // 5. LiteLoader: litemod.json
    if let Some(raw) = read_zip_entry_string(archive, "litemod.json") {
        if let Some(JsonValue::Object(obj)) = parse_json_lenient(&raw) {
            if let Some(name) = obj.get("name").and_then(|v| v.as_str()).map(str::trim) {
                if !name.is_empty() {
                    found.push(ModInfo {
                        mod_id: name.to_lowercase().replace(' ', "_"),
                        display_name: name.to_string(),
                        aliases: Vec::new(),
                        source_file: source_file.to_path_buf(),
                        loader: "LiteLoader".to_string(),
                        disabled,
                    });
                }
            }
        }
    }

    // 6. 兜底：若顶层 JAR 未含主流模组描述文件，尝试读取 MANIFEST.MF 标识（CoreMod / 库 JAR）
    if found.is_empty() && depth == 0 {
        if let Some(raw) = read_zip_entry_string(archive, "META-INF/MANIFEST.MF") {
            if let Some(info) = extract_manifest_fallback(&raw, source_file, disabled) {
                found.push(info);
            }
        }
    }

    // 7. 递归扫描内嵌子模组/库 JAR (Jar-in-Jar)
    if depth < 3 {
        let nested_names: Vec<String> = (0..archive.len())
            .filter_map(|i| {
                let name = archive.by_index(i).ok()?.name().to_string();
                let lower = name.trim_start_matches("./").replace('\\', "/").to_lowercase();
                if (lower.starts_with("meta-inf/jars/") || lower.starts_with("meta-inf/jarjar/"))
                    && lower.ends_with(".jar")
                {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();

        for nested_name in nested_names {
            if let Ok(entry) = archive.by_name(&nested_name) {
                if entry.size() > MAX_NESTED_JAR_BYTES {
                    continue;
                }
                let mut bytes = Vec::with_capacity(entry.size() as usize);
                if entry
                    .take(MAX_NESTED_JAR_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .is_ok()
                    && bytes.len() as u64 <= MAX_NESTED_JAR_BYTES
                {
                    if let Ok(mut nested_zip) = ZipArchive::new(Cursor::new(bytes)) {
                        found.extend(extract_from_zip(
                            &mut nested_zip,
                            source_file,
                            disabled,
                            depth + 1,
                        ));
                    }
                }
            }
        }
    }

    found
}

/// 扫描 mods/ 目录下的模组文件并提取模组信息。
pub fn inspect_mods_dir(mods_dir: &Path, include_disabled: bool) -> (Vec<ModInfo>, Vec<String>) {
    if !mods_dir.is_dir() {
        return (Vec::new(), Vec::new());
    }

    let mut candidates: Vec<(PathBuf, bool)> = Vec::new();
    for entry in WalkDir::new(mods_dir)
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !e
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with('.'))
        })
        .flatten()
    {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let lower_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_lowercase())
            .unwrap_or_default();
        if lower_name.ends_with(".jar") {
            candidates.push((path.to_path_buf(), false));
        } else if include_disabled
            && (lower_name.ends_with(".jar.disabled") || lower_name.ends_with(".jar.bak"))
        {
            candidates.push((path.to_path_buf(), true));
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0));

    let mut mods = Vec::new();
    let mut warnings = Vec::new();

    for (jar_path, disabled) in candidates {
        let mut stem = jar_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        for suffix in [".jar.disabled", ".jar.bak", ".jar"] {
            if stem.to_lowercase().ends_with(suffix) {
                stem.truncate(stem.len() - suffix.len());
                break;
            }
        }

        let mut extracted = Vec::new();
        match File::open(&jar_path) {
            Ok(file) => match ZipArchive::new(file) {
                Ok(mut archive) => {
                    extracted = extract_from_zip(&mut archive, &jar_path, disabled, 0);
                }
                Err(e) => {
                    warnings.push(format!(
                        "解析模组 JAR 失败 {}: {e}",
                        jar_path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                    ));
                }
            },
            Err(e) => {
                warnings.push(format!(
                    "打开模组 JAR 失败 {}: {e}",
                    jar_path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                ));
            }
        }

        if !extracted.is_empty() {
            mods.extend(extracted);
        } else {
            let guessed = strip_jar_version(&stem);
            mods.push(ModInfo {
                mod_id: guessed.to_lowercase().replace(' ', "_"),
                display_name: guessed,
                aliases: Vec::new(),
                source_file: jar_path,
                loader: "Unknown".to_string(),
                disabled,
            });
        }
    }

    (mods, warnings)
}
