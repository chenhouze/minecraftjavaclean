//! 安全删除器模块：支持系统回收站（可恢复）、永久删除与清单导出。

use crate::models::{format_size, CategoryType, ScanItem};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct DeleteSummary {
    pub deleted_count: usize,
    pub freed_bytes: u64,
    pub failed: Vec<(PathBuf, String)>,
    pub used_recycle_bin: bool,
}

fn permanent_delete_path(path: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        // 只删除链接本身，不递归进入链接目标。
        if path.is_dir() {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        }
    } else if file_type.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// 合并重复路径与被选中父目录覆盖的子项，避免重复删除及重复统计释放空间。
fn selected_delete_roots(items: &[ScanItem]) -> Vec<&ScanItem> {
    let mut selected = BTreeMap::new();
    for item in items.iter().filter(|item| item.checked) {
        selected.entry(item.path.clone()).or_insert(item);
    }

    selected
        .iter()
        .filter_map(|(path, item)| {
            let mut ancestor = path.parent();
            while let Some(parent) = ancestor {
                if selected.contains_key(parent) {
                    return None;
                }
                ancestor = parent.parent();
            }
            Some(*item)
        })
        .collect()
}

/// 执行删除选中的 ScanItem 列表。
pub fn delete_items<F>(
    items: &[ScanItem],
    permanent: bool,
    clean_empty_dirs: bool,
    batch_size: usize,
    mut progress_cb: Option<F>,
) -> DeleteSummary
where
    F: FnMut(usize, usize, &str),
{
    let selected = selected_delete_roots(items);
    let total = selected.len();
    let mut summary = DeleteSummary {
        deleted_count: 0,
        freed_bytes: 0,
        failed: Vec::new(),
        used_recycle_bin: !permanent,
    };

    if total == 0 {
        return summary;
    }

    let mut parent_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for item in &selected {
        if !item.is_dir {
            if let Some(parent) = item.path.parent() {
                parent_dirs.insert(parent.to_path_buf());
            }
        }
    }

    if permanent {
        for (idx, item) in selected.iter().enumerate() {
            match permanent_delete_path(&item.path) {
                Ok(()) => {
                    summary.deleted_count += 1;
                    summary.freed_bytes += item.size;
                }
                Err(e) => {
                    summary.failed.push((item.path.clone(), e.to_string()));
                }
            }
            if let Some(cb) = progress_cb.as_mut() {
                let label = if item.relative_label.is_empty() {
                    item.path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                } else {
                    &item.relative_label
                };
                cb(idx + 1, total, label);
            }
        }
    } else {
        let step = batch_size.max(1);
        let mut processed = 0usize;
        for chunk in selected.chunks(step) {
            let mut existing: Vec<&ScanItem> = Vec::with_capacity(chunk.len());
            for item in chunk {
                match fs::symlink_metadata(&item.path) {
                    Ok(_) => existing.push(*item),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        summary.failed.push((
                            item.path.clone(),
                            "路径已不存在，未计入释放空间".to_string(),
                        ));
                    }
                    Err(e) => {
                        summary
                            .failed
                            .push((item.path.clone(), format!("无法访问路径: {e}")));
                    }
                }
            }

            let chunk_paths: Vec<&Path> = existing.iter().map(|it| it.path.as_path()).collect();
            let batch_ok = if chunk_paths.is_empty() {
                Ok(())
            } else {
                trash::delete_all(&chunk_paths)
            };

            match batch_ok {
                Ok(()) => {
                    for item in existing {
                        summary.deleted_count += 1;
                        summary.freed_bytes += item.size;
                    }
                }
                Err(batch_err) => {
                    for item in existing {
                        match fs::symlink_metadata(&item.path) {
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                                // 批量操作可能已部分成功。
                                summary.deleted_count += 1;
                                summary.freed_bytes += item.size;
                                continue;
                            }
                            Err(e) => {
                                summary.failed.push((
                                    item.path.clone(),
                                    format!("无法确认删除结果: {e} (batch: {batch_err})"),
                                ));
                                continue;
                            }
                            Ok(_) => {}
                        }
                        match trash::delete(&item.path) {
                            Ok(()) => {
                                summary.deleted_count += 1;
                                summary.freed_bytes += item.size;
                            }
                            Err(e) => {
                                summary
                                    .failed
                                    .push((item.path.clone(), format!("{e} (batch: {batch_err})")));
                            }
                        }
                    }
                }
            }

            processed += chunk.len();
            if let Some(cb) = progress_cb.as_mut() {
                if let Some(last) = chunk.last() {
                    let label = if last.relative_label.is_empty() {
                        last.path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                    } else {
                        &last.relative_label
                    };
                    cb(processed, total, label);
                }
            }
        }
    }

    if clean_empty_dirs {
        let protected = [
            "objects",
            "indexes",
            "assets",
            "config",
            "saves",
            "mods",
            "resourcepacks",
            "versions",
            "libraries",
            "logs",
            "crash-reports",
            ".mixin.out",
        ];
        let mut dirs: Vec<PathBuf> = parent_dirs.into_iter().collect();
        dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));

        for pdir in dirs {
            let name_l = pdir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();
            if pdir.is_dir() && !protected.contains(&name_l.as_str()) {
                let is_empty = fs::read_dir(&pdir)
                    .map(|mut it| it.next().is_none())
                    .unwrap_or(false);
                if is_empty {
                    let _ = fs::remove_dir(&pdir);
                }
            }
        }
    }

    summary
}

#[derive(Serialize)]
struct ExportItem<'a> {
    path: String,
    category: CategoryType,
    sub_category: &'a str,
    size: u64,
    is_dir: bool,
    reason: &'a str,
}

#[derive(Serialize)]
struct ExportPayload<'a> {
    total_items: usize,
    total_bytes: u64,
    total_human: String,
    items: Vec<ExportItem<'a>>,
}

/// 将待清理列表导出为 JSON 或文本清单。
pub fn export_scan_report(items: &[ScanItem], output_path: &Path) -> std::io::Result<()> {
    let selected: Vec<&ScanItem> = items.iter().filter(|i| i.checked).collect();
    let total_bytes: u64 = selected.iter().map(|i| i.size).sum();

    let is_json = output_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));

    if is_json {
        let payload = ExportPayload {
            total_items: selected.len(),
            total_bytes,
            total_human: format_size(total_bytes),
            items: selected
                .iter()
                .map(|i| ExportItem {
                    path: i.path.to_string_lossy().to_string(),
                    category: i.category,
                    sub_category: &i.sub_category,
                    size: i.size,
                    is_dir: i.is_dir,
                    reason: &i.reason,
                })
                .collect(),
        };
        let content = serde_json::to_string_pretty(&payload).map_err(std::io::Error::other)?;
        fs::write(output_path, content)
    } else {
        let mut lines = vec![
            format!(
                "Minecraft 冗余文件清理清单 (共 {} 项, {})",
                selected.len(),
                format_size(total_bytes)
            ),
            "=".repeat(72),
        ];
        for i in selected {
            lines.push(format!(
                "[{:?} | {}] {} | {} | {}",
                i.category,
                i.sub_category,
                i.display_size(),
                i.path.display(),
                i.reason
            ));
        }
        fs::write(output_path, lines.join("\n"))
    }
}