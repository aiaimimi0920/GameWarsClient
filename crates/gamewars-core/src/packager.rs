//! 本地分片游戏目录无跟随快照扫描、读取前限额门禁、爽点预设 JSON 验证与内容寻址打包器。

use crate::manifest::{
    inspect_mp4_reader_duration_ms, is_safe_relative_path, validate_game_bundle, FileEntry,
    GameManifest, ManifestError, PackedGameBundle, SliceSummary, MAX_CLIP_DURATION_MS,
    MAX_DIRECTORY_DEPTH, MAX_FILE_COUNT, MAX_GAME_TOTAL_BYTES, MAX_SINGLE_FILE_BYTES,
    MIN_CLIP_DURATION_MS,
};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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
    running_meta_bytes: &mut u64,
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
        if !is_safe_relative_path(&rel) {
            return Err(ManifestError::InvalidPath(rel));
        }
        let abs = entry.path();
        let meta = ensure_not_symlink_or_reparse(&abs, &rel)?;
        if meta.is_dir() {
            collect_relative_files(root, &rel, depth + 1, running_meta_bytes, out)?;
        } else if meta.is_file() {
            if out.len() >= MAX_FILE_COUNT {
                return Err(ManifestError::TooManyFiles(out.len() + 1));
            }
            let sz = meta.len();
            if sz == 0 || sz > MAX_SINGLE_FILE_BYTES {
                return Err(ManifestError::FileTooLarge {
                    path: rel,
                    size: sz,
                });
            }
            *running_meta_bytes = running_meta_bytes.saturating_add(sz);
            if *running_meta_bytes > MAX_GAME_TOTAL_BYTES {
                return Err(ManifestError::TotalSizeExceeded(*running_meta_bytes));
            }
            out.push((rel, abs));
        }
    }
    Ok(())
}

/// 64 KiB 固定缓冲流式哈希 + 稀疏 MP4 探针 + 可选原子块导出（单线程峰值堆内存 O(1)，无需整文件载入内存）。
fn stream_hash_and_probe_file(
    rel: &str,
    abs: &Path,
    out_dir: Option<&Path>,
    worker_id: usize,
    item_idx: usize,
) -> Result<FileEntry, ManifestError> {
    let meta = ensure_not_symlink_or_reparse(abs, rel)?;
    if !meta.is_file() {
        return Err(ManifestError::InvalidPath(rel.to_string()));
    }
    if meta.len() == 0 || meta.len() > MAX_SINGLE_FILE_BYTES {
        return Err(ManifestError::FileTooLarge {
            path: rel.to_string(),
            size: meta.len(),
        });
    }

    let mut file = File::open(abs).map_err(|e| ManifestError::IoMessage(e.to_string()))?;
    let mut maybe_tmp: Option<(PathBuf, BufWriter<File>)> = match out_dir {
        Some(target) => {
            let tmp_path = target.join("blobs").join(format!(
                "pack.{}.{}.{}.tmp",
                std::process::id(),
                worker_id,
                item_idx
            ));
            let tmp_file =
                File::create(&tmp_path).map_err(|e| ManifestError::IoMessage(e.to_string()))?;
            Some((tmp_path, BufWriter::with_capacity(256 * 1024, tmp_file)))
        }
        None => None,
    };

    let cleanup_tmp = |tmp: &mut Option<(PathBuf, BufWriter<File>)>| {
        if let Some((path, f)) = tmp.take() {
            drop(f);
            let _ = fs::remove_file(path);
        }
    };

    let mut buf = [0u8; 64 * 1024];
    let mut digest = Sha256::new();
    let mut actual_size = 0u64;
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                cleanup_tmp(&mut maybe_tmp);
                return Err(ManifestError::IoMessage(e.to_string()));
            }
        };
        actual_size = actual_size.saturating_add(n as u64);
        if actual_size > MAX_SINGLE_FILE_BYTES {
            cleanup_tmp(&mut maybe_tmp);
            return Err(ManifestError::FileTooLarge {
                path: rel.to_string(),
                size: actual_size,
            });
        }
        digest.update(&buf[..n]);
        if let Some((_, ref mut tmp_file)) = maybe_tmp {
            if let Err(e) = tmp_file.write_all(&buf[..n]) {
                cleanup_tmp(&mut maybe_tmp);
                return Err(ManifestError::IoMessage(e.to_string()));
            }
        }
    }

    if actual_size == 0 {
        cleanup_tmp(&mut maybe_tmp);
        return Err(ManifestError::FileTooLarge {
            path: rel.to_string(),
            size: 0,
        });
    }

    let sha256 = hex::encode(digest.finalize());
    let duration_ms = if rel.to_ascii_lowercase().ends_with(".mp4") {
        let ms = match inspect_mp4_reader_duration_ms(&mut file, actual_size) {
            Ok(ms) => ms,
            Err(err) => {
                cleanup_tmp(&mut maybe_tmp);
                return Err(err);
            }
        };
        if !(MIN_CLIP_DURATION_MS..=MAX_CLIP_DURATION_MS).contains(&ms) {
            cleanup_tmp(&mut maybe_tmp);
            return Err(ManifestError::ClipDurationOutOfRange {
                path: rel.to_string(),
                duration_ms: ms,
            });
        }
        Some(ms)
    } else {
        None
    };

    if let Some((tmp_path, mut tmp_file)) = maybe_tmp.take() {
        if let Err(e) = tmp_file.flush() {
            drop(tmp_file);
            let _ = fs::remove_file(&tmp_path);
            return Err(ManifestError::IoMessage(e.to_string()));
        }
        drop(tmp_file);
        let dst = out_dir.unwrap().join("blobs").join(&sha256);
        if existing_blob_matches(&dst, actual_size, &sha256) {
            let _ = fs::remove_file(&tmp_path);
        } else if let Err(e) = fs::rename(&tmp_path, &dst) {
            let _ = fs::remove_file(&tmp_path);
            if !existing_blob_matches(&dst, actual_size, &sha256) {
                return Err(ManifestError::IoMessage(e.to_string()));
            }
        }
    }

    Ok(FileEntry {
        path: rel.to_string(),
        sha256,
        size: actual_size,
        duration_ms,
    })
}

/// 无跟随校验源码根目录及 `gamewars.game.json`（禁止符号链接/重解析点，强制 `<= 256 KiB` 体积上限）。
pub(crate) fn read_manifest_from_source_dir(
    source_dir: &Path,
) -> Result<GameManifest, ManifestError> {
    let root_meta = ensure_not_symlink_or_reparse(source_dir, "source_dir")?;
    if !root_meta.is_dir() {
        return Err(ManifestError::InvalidPath("source_dir".into()));
    }
    let manifest_path = source_dir.join("gamewars.game.json");
    let manifest_bytes = read_bounded_file(&manifest_path, "gamewars.game.json", 256 * 1024)?;
    serde_json::from_slice(&manifest_bytes)
        .map_err(|e| ManifestError::IoMessage(format!("解析 gamewars.game.json 失败: {e}")))
}

/// 纯 Rust 本地分片游戏目录无跟随快照扫描、多核 64 KiB 流式哈希、稀疏 MP4 视频轨探针与内容寻址打包。
pub fn pack_game_directory(
    source_dir: &Path,
    out_dir: Option<&Path>,
) -> Result<(PackedGameBundle, BTreeMap<String, PathBuf>), ManifestError> {
    let manifest = read_manifest_from_source_dir(source_dir)?;

    let mut discovered = Vec::new();
    let mut running_meta_bytes = 0u64;
    collect_relative_files(source_dir, "", 0, &mut running_meta_bytes, &mut discovered)?;

    if let Some(target) = out_dir {
        fs::create_dir_all(target.join("blobs"))
            .map_err(|e| ManifestError::IoMessage(e.to_string()))?;
    }

    let total_items = discovered.len();
    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 8))
        .unwrap_or(4)
        .min(total_items.max(1));

    let slots: Mutex<Vec<Option<FileEntry>>> = Mutex::new(vec![None; total_items]);
    let first_err: Mutex<Option<ManifestError>> = Mutex::new(None);
    let aborted = AtomicBool::new(false);
    let cursor = AtomicUsize::new(0);

    std::thread::scope(|s| {
        for worker_id in 0..worker_count {
            let discovered_ref = &discovered;
            let slots_ref = &slots;
            let err_ref = &first_err;
            let aborted_ref = &aborted;
            let cursor_ref = &cursor;
            s.spawn(move || {
                while !aborted_ref.load(Ordering::Relaxed) {
                    let idx = cursor_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= discovered_ref.len() {
                        break;
                    }
                    let (ref rel, ref abs) = discovered_ref[idx];
                    match stream_hash_and_probe_file(rel, abs, out_dir, worker_id, idx) {
                        Ok(entry) => {
                            slots_ref.lock()[idx] = Some(entry);
                        }
                        Err(err) => {
                            aborted_ref.store(true, Ordering::Relaxed);
                            let mut guard = err_ref.lock();
                            if guard.is_none() {
                                *guard = Some(err);
                            }
                            break;
                        }
                    }
                }
            });
        }
    });

    if let Some(err) = first_err.into_inner() {
        return Err(err);
    }

    let resolved = slots.into_inner();
    let mut files = Vec::with_capacity(total_items);
    let mut blob_sources: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
    let mut path_by_rel: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut mp4_durations = BTreeMap::new();
    let mut running_total = 0u64;

    for (idx, (rel, abs)) in discovered.into_iter().enumerate() {
        let entry = resolved[idx]
            .clone()
            .ok_or_else(|| ManifestError::IoMessage(format!("missing packed slot for {rel}")))?;
        running_total = running_total.saturating_add(entry.size);
        if running_total > MAX_GAME_TOTAL_BYTES {
            return Err(ManifestError::TotalSizeExceeded(running_total));
        }
        if let Some(ms) = entry.duration_ms {
            mp4_durations.insert(rel.clone(), ms);
        }
        path_by_rel.insert(rel, abs.clone());
        blob_sources
            .entry(entry.sha256.clone())
            .or_insert((abs, entry.size));
        files.push(entry);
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
