//! 本地分片游戏目录无跟随快照扫描、读取前限额门禁、爽点预设 JSON 验证与内容寻址打包器。

use crate::manifest::{
    inspect_mp4_duration_ms, is_safe_relative_path, validate_game_bundle, FileEntry, GameManifest,
    ManifestError, PackedGameBundle, SliceSummary, MAX_CLIP_DURATION_MS, MAX_DIRECTORY_DEPTH,
    MAX_FILE_COUNT, MAX_GAME_TOTAL_BYTES, MAX_SINGLE_FILE_BYTES, MIN_CLIP_DURATION_MS,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

// 校验已有目标块使用固定缓冲，避免与当前源文件同时持有两份 32 MiB 载荷。
fn stream_matches(reader: impl Read, size: u64, sha: &str) -> std::io::Result<bool> {
    let mut reader = reader.take(size.saturating_add(1));
    let mut buffer = [0u8; 64 * 1024];
    let mut digest = Sha256::new();
    let mut read = 0u64;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        read += count as u64;
        if read > size {
            return Ok(false);
        }
        digest.update(&buffer[..count]);
    }
    Ok(read == size && hex::encode(digest.finalize()) == sha)
}

fn existing_blob_matches(path: &Path, size: u64, sha: &str) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() == size)
    {
        return false;
    }
    stream_matches(file, size, sha).unwrap_or(false)
}

#[cfg(test)]
#[path = "packager_resource_tests.rs"]
mod resource_tests;

fn ensure_not_symlink_or_reparse(path: &Path, label: &str) -> Result<fs::Metadata, ManifestError> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| ManifestError::IoMessage(format!("{label}: {e}")))?;
    if meta.file_type().is_symlink() {
        return Err(ManifestError::InvalidPath(label.to_string()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(ManifestError::InvalidPath(label.to_string()));
        }
    }
    Ok(meta)
}

fn read_bounded_file(
    path: &Path,
    rel_label: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, ManifestError> {
    let meta = ensure_not_symlink_or_reparse(path, rel_label)?;
    if !meta.is_file() {
        return Err(ManifestError::InvalidPath(rel_label.to_string()));
    }
    if meta.len() == 0 || meta.len() > max_bytes {
        return Err(ManifestError::FileTooLarge {
            path: rel_label.to_string(),
            size: meta.len(),
        });
    }
    let file = File::open(path).map_err(|e| ManifestError::IoMessage(e.to_string()))?;
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| ManifestError::IoMessage(e.to_string()))?;
    if buf.is_empty() || (buf.len() as u64) > max_bytes {
        return Err(ManifestError::FileTooLarge {
            path: rel_label.to_string(),
            size: buf.len() as u64,
        });
    }
    Ok(buf)
}

fn collect_relative_files(
    root: &Path,
    prefix: &str,
    depth: usize,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), ManifestError> {
    if depth > MAX_DIRECTORY_DEPTH {
        return Err(ManifestError::InvalidPath(prefix.to_string()));
    }
    let dir = if prefix.is_empty() {
        root.to_path_buf()
    } else {
        root.join(prefix)
    };
    ensure_not_symlink_or_reparse(&dir, if prefix.is_empty() { "." } else { prefix })?;
    let entries = fs::read_dir(&dir).map_err(|e| ManifestError::IoMessage(e.to_string()))?;
    let mut sorted = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| ManifestError::IoMessage(e.to_string()))?;
        sorted.push(entry);
    }
    sorted.sort_by_key(|e| e.file_name());

    for entry in sorted {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if rel == "gamewars.game.json" {
            continue;
        }
        let abs = entry.path();
        let meta = ensure_not_symlink_or_reparse(&abs, &rel)?;
        if meta.is_dir() {
            collect_relative_files(root, &rel, depth + 1, out)?;
        } else if meta.is_file() {
            if out.len() >= MAX_FILE_COUNT {
                return Err(ManifestError::TooManyFiles(out.len() + 1));
            }
            out.push((rel, abs));
        }
    }
    Ok(())
}

/// 纯 Rust 本地分片游戏目录无跟随快照扫描、读取前限额门禁、MP4 视频轨探针与内容寻址打包。
pub fn pack_game_directory(
    source_dir: &Path,
    out_dir: Option<&Path>,
) -> Result<(PackedGameBundle, BTreeMap<String, PathBuf>), ManifestError> {
    let root_meta = ensure_not_symlink_or_reparse(source_dir, "source_dir")?;
    if !root_meta.is_dir() {
        return Err(ManifestError::InvalidPath("source_dir".into()));
    }
    let manifest_path = source_dir.join("gamewars.game.json");
    let manifest_bytes = read_bounded_file(&manifest_path, "gamewars.game.json", 256 * 1024)?;
    let manifest: GameManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| ManifestError::IoMessage(format!("解析 gamewars.game.json 失败: {e}")))?;

    let mut discovered = Vec::new();
    collect_relative_files(source_dir, "", 0, &mut discovered)?;

    let mut files = Vec::with_capacity(discovered.len());
    let mut blob_sources: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
    let mut path_by_rel: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut mp4_durations = BTreeMap::new();
    let mut running_total = 0u64;

    if let Some(target) = out_dir {
        fs::create_dir_all(target.join("blobs"))
            .map_err(|e| ManifestError::IoMessage(e.to_string()))?;
    }

    // 逐文件有界读取（峰值仅持有当前单文件 <= 32 MiB，1 GiB 整包绝不将全部块同时驻留内存）
    for (rel, abs) in discovered {
        if !is_safe_relative_path(&rel) {
            return Err(ManifestError::InvalidPath(rel));
        }
        let bytes = read_bounded_file(&abs, &rel, MAX_SINGLE_FILE_BYTES)?;
        let size = bytes.len() as u64;
        running_total = running_total.saturating_add(size);
        if running_total > MAX_GAME_TOTAL_BYTES {
            return Err(ManifestError::TotalSizeExceeded(running_total));
        }
        let sha256 = hex::encode(Sha256::digest(&bytes));
        let duration_ms = if rel.to_ascii_lowercase().ends_with(".mp4") {
            let ms = inspect_mp4_duration_ms(&bytes)?;
            if !(MIN_CLIP_DURATION_MS..=MAX_CLIP_DURATION_MS).contains(&ms) {
                return Err(ManifestError::ClipDurationOutOfRange {
                    path: rel.clone(),
                    duration_ms: ms,
                });
            }
            mp4_durations.insert(rel.clone(), ms);
            Some(ms)
        } else {
            None
        };
        if let Some(target) = out_dir.filter(|_| !blob_sources.contains_key(&sha256)) {
            let dst = target.join("blobs").join(&sha256);
            let valid_existing = existing_blob_matches(&dst, size, &sha256);
            if !valid_existing {
                let tmp = target
                    .join("blobs")
                    .join(format!("{sha256}.{}.tmp", std::process::id()));
                fs::write(&tmp, &bytes).map_err(|e| ManifestError::IoMessage(e.to_string()))?;
                fs::rename(&tmp, &dst).map_err(|e| ManifestError::IoMessage(e.to_string()))?;
            }
        }
        path_by_rel.insert(rel.clone(), abs.clone());
        blob_sources.entry(sha256.clone()).or_insert((abs, size));
        files.push(FileEntry {
            path: rel,
            sha256,
            size,
            duration_ms,
        });
    }

    let summary = validate_game_bundle(&manifest, &files)?;

    for slice in &manifest.climax_slices {
        if let Some(preset_abs) = path_by_rel.get(&slice.preset_path) {
            let raw = read_bounded_file(preset_abs, &slice.preset_path, 512 * 1024)?;
            let parsed: serde_json::Value =
                serde_json::from_slice(&raw).map_err(|e| ManifestError::InvalidPresetJson {
                    path: slice.preset_path.clone(),
                    reason: e.to_string(),
                })?;
            if !parsed.is_object() {
                return Err(ManifestError::InvalidPresetJson {
                    path: slice.preset_path.clone(),
                    reason: "preset must be JSON object".into(),
                });
            }
        }
    }

    if let Some(overview) = &manifest.overview_clip {
        let actual = mp4_durations.get(&overview.clip_path).copied().unwrap_or(0);
        if actual == 0 || actual.abs_diff(overview.duration_ms) > 1000 {
            return Err(ManifestError::ClipDurationMismatch {
                path: overview.clip_path.clone(),
                declared: overview.duration_ms,
                actual,
            });
        }
    }

    let mut slice_summaries = Vec::with_capacity(manifest.climax_slices.len());
    for slice in &manifest.climax_slices {
        let actual = mp4_durations.get(&slice.clip_path).copied().unwrap_or(0);
        if actual == 0 || actual.abs_diff(slice.duration_ms) > 1000 {
            return Err(ManifestError::ClipDurationMismatch {
                path: slice.clip_path.clone(),
                declared: slice.duration_ms,
                actual,
            });
        }
        slice_summaries.push(SliceSummary {
            id: slice.id.clone(),
            preload_bytes: summary.slice_preload_bytes[&slice.id],
            clip_duration_ms: actual,
        });
    }

    let descriptor = PackedGameBundle {
        format: "gamewars-game-bundle-v1".to_string(),
        total_bytes: summary.total_bytes,
        unique_blob_count: blob_sources.len(),
        slice_summaries,
        manifest,
        files,
    };

    if let Some(target) = out_dir {
        let json_bytes = serde_json::to_vec_pretty(&descriptor)
            .map_err(|e| ManifestError::IoMessage(e.to_string()))?;
        fs::write(target.join("game-bundle.json"), json_bytes)
            .map_err(|e| ManifestError::IoMessage(e.to_string()))?;
    }

    let out_sources = blob_sources
        .into_iter()
        .map(|(sha, (p, _))| (sha, p))
        .collect();
    Ok((descriptor, out_sources))
}
