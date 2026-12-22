//! `gamewars.game.json` v1 序列化模型、1 GiB / 32 MiB / 25 MiB 爽点首跳预算门禁、
//! 与溢出安全 ISO-BMFF MP4 二进制 `ftyp` + `moov(mvhd + vide/avc1)` 视频轨时长探针。

pub use crate::packager::pack_game_directory;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

pub const MAX_GAME_TOTAL_BYTES: u64 = 1_073_741_824; // 1 GiB
pub const MAX_SINGLE_FILE_BYTES: u64 = 33_554_432; // 32 MiB
pub const MAX_SLICE_PRELOAD_BYTES: u64 = 26_214_400; // 25 MiB
pub const MAX_FILE_COUNT: usize = 512;
pub const MAX_DIRECTORY_DEPTH: usize = 12;
pub const MIN_CLIP_DURATION_MS: u32 = 10_000;
pub const MAX_CLIP_DURATION_MS: u32 = 15_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Orientation {
    Portrait,
    Landscape,
    Adaptive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSpec {
    pub title: String,
    pub clip_path: String,
    pub duration_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClimaxSliceSpec {
    pub id: String,
    pub title: String,
    pub loadout_tags: Vec<String>,
    pub clip_path: String,
    pub duration_ms: u32,
    #[serde(default)]
    pub preload_files: Vec<String>,
    pub preset_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameManifest {
    pub schema_version: u32,
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    pub orientation: Orientation,
    pub controls: Vec<String>,
    pub entry: String,
    pub boot_files: Vec<String>,
    #[serde(default)]
    pub overview_clip: Option<ClipSpec>,
    pub climax_slices: Vec<ClimaxSliceSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SliceSummary {
    pub id: String,
    pub preload_bytes: u64,
    pub clip_duration_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackedGameBundle {
    pub format: String,
    pub total_bytes: u64,
    pub unique_blob_count: usize,
    pub slice_summaries: Vec<SliceSummary>,
    pub manifest: GameManifest,
    pub files: Vec<FileEntry>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ManifestError {
    #[error("不支持的清单 schemaVersion: {0}")]
    UnsupportedSchemaVersion(u32),
    #[error("无效的游戏 slug: {0}")]
    InvalidSlug(String),
    #[error("无效的游戏标题或卖点")]
    InvalidTitle,
    #[error("非法相对路径或标识: {0}")]
    InvalidPath(String),
    #[error("非法 SHA-256 摘要: {0}")]
    InvalidSha256(String),
    #[error("游戏包文件列表为空")]
    EmptyFileList,
    #[error("文件数量超过上限 512: {0}")]
    TooManyFiles(usize),
    #[error("单文件大小越界 ({path}: {size} bytes)")]
    FileTooLarge { path: String, size: u64 },
    #[error("整包总大小超过 1 GiB 上限: {0} bytes")]
    TotalSizeExceeded(u64),
    #[error("清单引用的文件缺失: {0}")]
    MissingReferencedFile(String),
    #[error("爽点切片数量必须为 1..=3，实际为 {0}")]
    InvalidClimaxSliceCount(usize),
    #[error("重复的爽点切片 ID: {0}")]
    DuplicateSliceId(String),
    #[error("爽点切片缺少承诺装备标签: {0}")]
    EmptyLoadoutTags(String),
    #[error("短片时长越界 ({path}: {duration_ms} ms，要求 10000..=15000 ms)")]
    ClipDurationOutOfRange { path: String, duration_ms: u32 },
    #[error("短片声明时长与二进制实测不符 ({path}: 声明 {declared} ms, 实测 {actual} ms)")]
    ClipDurationMismatch {
        path: String,
        declared: u32,
        actual: u32,
    },
    #[error("爽点 {slice_id} 首跳预热总大小超过 25 MiB: {preload_bytes} bytes")]
    SlicePreloadBudgetExceeded {
        slice_id: String,
        preload_bytes: u64,
    },
    #[error("无效的 MP4 视频容器: {0}")]
    InvalidMp4Container(&'static str),
    #[error("预设 JSON 结构非法 ({path}): {reason}")]
    InvalidPresetJson { path: String, reason: String },
    #[error("本地文件读取或打包错误: {0}")]
    IoMessage(String),
}

pub fn is_windows_reserved_stem(stem: &str) -> bool {
    let bytes = stem.as_bytes();
    if !(3..=4).contains(&bytes.len()) {
        return false;
    }
    let mut upper = [0u8; 4];
    for (dst, src) in upper.iter_mut().zip(bytes.iter()) {
        *dst = src.to_ascii_uppercase();
    }
    match &upper[..bytes.len()] {
        b"CON" | b"PRN" | b"AUX" | b"NUL" => true,
        [b'C', b'O', b'M', d] | [b'L', b'P', b'T', d] => (b'1'..=b'9').contains(d),
        _ => false,
    }
}

pub fn is_valid_object_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 64 || is_windows_reserved_stem(id) {
        return false;
    }
    id.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn is_valid_game_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    if bytes.len() < 2 || bytes.len() > 64 || is_windows_reserved_stem(slug) {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        || !(bytes[bytes.len() - 1].is_ascii_lowercase() || bytes[bytes.len() - 1].is_ascii_digit())
    {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 180 || path.starts_with('/') || path.contains('\\') {
        return false;
    }
    for segment in path.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.ends_with('.')
            || segment.ends_with(' ')
        {
            return false;
        }
        let stem = segment.split('.').next().unwrap_or("");
        if is_windows_reserved_stem(stem) {
            return false;
        }
        if !segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return false;
        }
    }
    true
}

pub fn content_type_for_path(path: &str) -> &'static str {
    let Some((_, ext)) = path.rsplit_once('.') else {
        return "application/octet-stream";
    };
    if ext.eq_ignore_ascii_case("html") {
        "text/html; charset=utf-8"
    } else if ext.eq_ignore_ascii_case("js") || ext.eq_ignore_ascii_case("mjs") {
        "text/javascript; charset=utf-8"
    } else if ext.eq_ignore_ascii_case("css") {
        "text/css; charset=utf-8"
    } else if ext.eq_ignore_ascii_case("json") {
        "application/json; charset=utf-8"
    } else if ext.eq_ignore_ascii_case("wasm") {
        "application/wasm"
    } else if ext.eq_ignore_ascii_case("mp4") {
        "video/mp4"
    } else if ext.eq_ignore_ascii_case("png") {
        "image/png"
    } else if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        "image/jpeg"
    } else if ext.eq_ignore_ascii_case("webp") {
        "image/webp"
    } else if ext.eq_ignore_ascii_case("svg") {
        "image/svg+xml"
    } else if ext.eq_ignore_ascii_case("mp3") {
        "audio/mpeg"
    } else if ext.eq_ignore_ascii_case("ogg") {
        "audio/ogg"
    } else if ext.eq_ignore_ascii_case("wav") {
        "audio/wav"
    } else {
        "application/octet-stream"
    }
}

pub fn is_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBundleSummary {
    pub total_bytes: u64,
    pub slice_preload_bytes: BTreeMap<String, u64>,
}

pub fn validate_game_bundle(
    manifest: &GameManifest,
    files: &[FileEntry],
) -> Result<ValidatedBundleSummary, ManifestError> {
    if manifest.schema_version != 1 {
        return Err(ManifestError::UnsupportedSchemaVersion(
            manifest.schema_version,
        ));
    }
    if !is_valid_game_slug(&manifest.slug) {
        return Err(ManifestError::InvalidSlug(manifest.slug.clone()));
    }
    if manifest.title.trim().is_empty() || manifest.title.chars().count() > 120 {
        return Err(ManifestError::InvalidTitle);
    }
    if files.is_empty() {
        return Err(ManifestError::EmptyFileList);
    }
    if files.len() > MAX_FILE_COUNT {
        return Err(ManifestError::TooManyFiles(files.len()));
    }
    let slice_count = manifest.climax_slices.len();
    if !(1..=3).contains(&slice_count) {
        return Err(ManifestError::InvalidClimaxSliceCount(slice_count));
    }

    let mut file_sizes = BTreeMap::new();
    let mut total_bytes: u64 = 0;
    for file in files {
        if !is_safe_relative_path(&file.path) {
            return Err(ManifestError::InvalidPath(file.path.clone()));
        }
        if !is_hex64(&file.sha256) {
            return Err(ManifestError::InvalidSha256(file.sha256.clone()));
        }
        if file.size == 0 || file.size > MAX_SINGLE_FILE_BYTES {
            return Err(ManifestError::FileTooLarge {
                path: file.path.clone(),
                size: file.size,
            });
        }
        total_bytes = total_bytes.saturating_add(file.size);
        if total_bytes > MAX_GAME_TOTAL_BYTES {
            return Err(ManifestError::TotalSizeExceeded(total_bytes));
        }
        if file_sizes.insert(file.path.clone(), file.size).is_some() {
            return Err(ManifestError::InvalidPath(file.path.clone()));
        }
    }

    let require_file = |p: &str| -> Result<u64, ManifestError> {
        if !is_safe_relative_path(p) {
            return Err(ManifestError::InvalidPath(p.to_string()));
        }
        file_sizes
            .get(p)
            .copied()
            .ok_or_else(|| ManifestError::MissingReferencedFile(p.to_string()))
    };

    require_file(&manifest.entry)?;
    for boot in &manifest.boot_files {
        require_file(boot)?;
    }
    if let Some(overview) = &manifest.overview_clip {
        require_file(&overview.clip_path)?;
        if !(MIN_CLIP_DURATION_MS..=MAX_CLIP_DURATION_MS).contains(&overview.duration_ms) {
            return Err(ManifestError::ClipDurationOutOfRange {
                path: overview.clip_path.clone(),
                duration_ms: overview.duration_ms,
            });
        }
    }

    let mut seen_slice_ids = BTreeSet::new();
    let mut slice_preload_bytes = BTreeMap::new();
    for slice in &manifest.climax_slices {
        if !is_valid_game_slug(&slice.id) {
            return Err(ManifestError::InvalidPath(slice.id.clone()));
        }
        if !seen_slice_ids.insert(slice.id.clone()) {
            return Err(ManifestError::DuplicateSliceId(slice.id.clone()));
        }
        if slice.loadout_tags.is_empty()
            || slice.loadout_tags.len() > 6
            || slice.loadout_tags.iter().any(|t| t.trim().is_empty())
        {
            return Err(ManifestError::EmptyLoadoutTags(slice.id.clone()));
        }
        require_file(&slice.clip_path)?;
        require_file(&slice.preset_path)?;
        if !(MIN_CLIP_DURATION_MS..=MAX_CLIP_DURATION_MS).contains(&slice.duration_ms) {
            return Err(ManifestError::ClipDurationOutOfRange {
                path: slice.clip_path.clone(),
                duration_ms: slice.duration_ms,
            });
        }
        let mut unique_preload = BTreeSet::new();
        unique_preload.insert(manifest.entry.as_str());
        for boot in &manifest.boot_files {
            unique_preload.insert(boot.as_str());
        }
        unique_preload.insert(slice.preset_path.as_str());
        for path in &slice.preload_files {
            unique_preload.insert(path.as_str());
        }
        let mut preload_sum: u64 = 0;
        for path in unique_preload {
            preload_sum = preload_sum.saturating_add(require_file(path)?);
        }
        if preload_sum > MAX_SLICE_PRELOAD_BYTES {
            return Err(ManifestError::SlicePreloadBudgetExceeded {
                slice_id: slice.id.clone(),
                preload_bytes: preload_sum,
            });
        }
        slice_preload_bytes.insert(slice.id.clone(), preload_sum);
    }

    Ok(ValidatedBundleSummary {
        total_bytes,
        slice_preload_bytes,
    })
}

fn read_u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64_be(bytes: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    let slice = bytes.get(offset..end)?;
    Some(u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn parse_box_header(
    bytes: &[u8],
    offset: usize,
    end: usize,
) -> Result<(usize, [u8; 4], usize), ManifestError> {
    if end > bytes.len() || offset >= end {
        return Err(ManifestError::InvalidMp4Container("invalid_parent_bounds"));
    }
    let min_hdr_end = offset
        .checked_add(8)
        .ok_or(ManifestError::InvalidMp4Container("box_offset_overflow"))?;
    if min_hdr_end > end {
        return Err(ManifestError::InvalidMp4Container("truncated_box_header"));
    }
    let size32 =
        read_u32_be(bytes, offset).ok_or(ManifestError::InvalidMp4Container("bad_size"))?;
    let type_slice = bytes
        .get(offset + 4..offset + 8)
        .ok_or(ManifestError::InvalidMp4Container("truncated_fourcc"))?;
    let fourcc = [type_slice[0], type_slice[1], type_slice[2], type_slice[3]];

    let (header_len, box_size) = if size32 == 1 {
        let ext_end = offset
            .checked_add(16)
            .ok_or(ManifestError::InvalidMp4Container("box_offset_overflow"))?;
        if ext_end > end {
            return Err(ManifestError::InvalidMp4Container("truncated_largesize"));
        }
        let large = read_u64_be(bytes, offset + 8)
            .ok_or(ManifestError::InvalidMp4Container("bad_largesize"))?;
        let large_usize = usize::try_from(large)
            .map_err(|_| ManifestError::InvalidMp4Container("box_overflow"))?;
        (16usize, large_usize)
    } else if size32 == 0 {
        (8usize, end - offset)
    } else {
        (8usize, size32 as usize)
    };

    if box_size < header_len {
        return Err(ManifestError::InvalidMp4Container(
            "box_smaller_than_header",
        ));
    }
    let box_end = offset
        .checked_add(box_size)
        .ok_or(ManifestError::InvalidMp4Container("box_offset_overflow"))?;
    if box_end > end {
        return Err(ManifestError::InvalidMp4Container("invalid_box_bounds"));
    }
    Ok((header_len, fourcc, box_size))
}

fn contains_video_track_and_h264(bytes: &[u8], trak_start: usize, trak_end: usize) -> bool {
    let Some(trak_slice) = bytes.get(trak_start..trak_end) else {
        return false;
    };
    let has_vide_hdlr = trak_slice.windows(4).any(|w| w == b"vide");
    let has_h264_entry = trak_slice.windows(4).any(|w| w == b"avc1" || w == b"avc3");
    has_vide_hdlr && has_h264_entry
}

/// 稀疏流式 MP4 容器探针：仅读取顶层 box 头部跳过 `mdat` 视频载荷，且仅加载有界 `moov`（`<= 4 MiB`）解析 `mvhd` 与 H.264 视频轨，达到 O(1) 峰值内存。
pub fn inspect_mp4_reader_duration_ms<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
    total_size: u64,
) -> Result<u32, ManifestError> {
    if total_size < 32 {
        return Err(ManifestError::InvalidMp4Container("file_too_small"));
    }
    let mut offset = 0u64;
    let mut seen_ftyp = false;
    let mut ftyp_bytes: Vec<u8> = Vec::new();
    let mut top_boxes = 0usize;

    while offset < total_size {
        top_boxes += 1;
        if top_boxes > 128 {
            return Err(ManifestError::InvalidMp4Container("too_many_top_boxes"));
        }
        if total_size - offset < 8 {
            return Err(ManifestError::InvalidMp4Container("truncated_box_header"));
        }
        reader
            .seek(std::io::SeekFrom::Start(offset))
            .map_err(|_| ManifestError::InvalidMp4Container("io_seek_failed"))?;
        let mut hdr8 = [0u8; 8];
        reader
            .read_exact(&mut hdr8)
            .map_err(|_| ManifestError::InvalidMp4Container("truncated_box_header"))?;
        let size32 = u32::from_be_bytes([hdr8[0], hdr8[1], hdr8[2], hdr8[3]]);
        let fourcc = [hdr8[4], hdr8[5], hdr8[6], hdr8[7]];

        let (header_len, box_size): (u64, u64) = if size32 == 1 {
            if total_size - offset < 16 {
                return Err(ManifestError::InvalidMp4Container("truncated_largesize"));
            }
            let mut ext8 = [0u8; 8];
            reader
                .read_exact(&mut ext8)
                .map_err(|_| ManifestError::InvalidMp4Container("truncated_largesize"))?;
            (16, u64::from_be_bytes(ext8))
        } else if size32 == 0 {
            (8, total_size - offset)
        } else {
            (8, size32 as u64)
        };

        if box_size < header_len {
            return Err(ManifestError::InvalidMp4Container(
                "box_smaller_than_header",
            ));
        }
        let box_end = offset
            .checked_add(box_size)
            .ok_or(ManifestError::InvalidMp4Container("box_offset_overflow"))?;
        if box_end > total_size {
            return Err(ManifestError::InvalidMp4Container("invalid_box_bounds"));
        }

        if offset == 0 {
            if &fourcc != b"ftyp" || !(16..=4096).contains(&box_size) {
                return Err(ManifestError::InvalidMp4Container("missing_leading_ftyp"));
            }
            seen_ftyp = true;
            ftyp_bytes.resize(box_size as usize, 0);
            ftyp_bytes[..8].copy_from_slice(&hdr8);
            let hdr_u = header_len as usize;
            if hdr_u == 16 {
                ftyp_bytes[8..16].copy_from_slice(&box_size.to_be_bytes());
            }
            reader
                .read_exact(&mut ftyp_bytes[hdr_u..])
                .map_err(|_| ManifestError::InvalidMp4Container("truncated_ftyp"))?;
        }
        if &fourcc == b"moov" {
            if !seen_ftyp {
                return Err(ManifestError::InvalidMp4Container("moov_before_ftyp"));
            }
            if box_size > 4 * 1024 * 1024 {
                return Err(ManifestError::InvalidMp4Container("moov_box_too_large"));
            }
            let moov_len = box_size as usize;
            let hdr_u = header_len as usize;
            let mut synthetic = Vec::with_capacity(ftyp_bytes.len() + moov_len);
            synthetic.extend_from_slice(&ftyp_bytes);
            let base = synthetic.len();
            synthetic.resize(base + moov_len, 0);
            synthetic[base..base + 8].copy_from_slice(&hdr8);
            if hdr_u == 16 {
                synthetic[base + 8..base + 16].copy_from_slice(&box_size.to_be_bytes());
            }
            reader
                .read_exact(&mut synthetic[base + hdr_u..])
                .map_err(|_| ManifestError::InvalidMp4Container("truncated_moov_payload"))?;
            return inspect_mp4_duration_ms(&synthetic);
        }
        offset = box_end;
    }
    Err(ManifestError::InvalidMp4Container("missing_moov"))
}

pub fn inspect_mp4_duration_ms(bytes: &[u8]) -> Result<u32, ManifestError> {
    if bytes.len() < 32 {
        return Err(ManifestError::InvalidMp4Container("file_too_small"));
    }
    let mut offset = 0usize;
    let end = bytes.len();
    let mut seen_ftyp = false;
    let mut top_boxes = 0usize;

    while offset < end {
        top_boxes += 1;
        if top_boxes > 128 {
            return Err(ManifestError::InvalidMp4Container("too_many_top_boxes"));
        }
        let (header_len, fourcc, box_size) = parse_box_header(bytes, offset, end)?;
        if offset == 0 {
            if &fourcc != b"ftyp" || box_size < 16 {
                return Err(ManifestError::InvalidMp4Container("missing_leading_ftyp"));
            }
            seen_ftyp = true;
        }
        if &fourcc == b"moov" {
            if !seen_ftyp {
                return Err(ManifestError::InvalidMp4Container("moov_before_ftyp"));
            }
            let mut child_offset = offset
                .checked_add(header_len)
                .ok_or(ManifestError::InvalidMp4Container("box_offset_overflow"))?;
            let moov_end = offset
                .checked_add(box_size)
                .ok_or(ManifestError::InvalidMp4Container("box_offset_overflow"))?;
            let mut child_count = 0usize;
            let mut found_duration_ms: Option<u32> = None;
            let mut found_h264_video = false;

            while child_offset < moov_end {
                child_count += 1;
                if child_count > 128 {
                    return Err(ManifestError::InvalidMp4Container("too_many_moov_children"));
                }
                let (c_hdr, c_type, c_size) = parse_box_header(bytes, child_offset, moov_end)?;
                let payload_start = child_offset
                    .checked_add(c_hdr)
                    .ok_or(ManifestError::InvalidMp4Container("box_offset_overflow"))?;
                let child_end = child_offset
                    .checked_add(c_size)
                    .ok_or(ManifestError::InvalidMp4Container("box_offset_overflow"))?;
                let payload = bytes
                    .get(payload_start..child_end)
                    .ok_or(ManifestError::InvalidMp4Container("invalid_box_bounds"))?;

                if &c_type == b"mvhd" {
                    if payload.len() < 20 {
                        return Err(ManifestError::InvalidMp4Container("truncated_mvhd"));
                    }
                    let version = payload[0];
                    let (timescale, duration) = if version == 0 {
                        let ts = read_u32_be(payload, 12).unwrap_or(0) as u64;
                        let dur = read_u32_be(payload, 16).unwrap_or(0) as u64;
                        (ts, dur)
                    } else if version == 1 {
                        if payload.len() < 32 {
                            return Err(ManifestError::InvalidMp4Container("truncated_mvhd_v1"));
                        }
                        let ts = read_u32_be(payload, 20).unwrap_or(0) as u64;
                        let dur = read_u64_be(payload, 24).unwrap_or(0);
                        (ts, dur)
                    } else {
                        return Err(ManifestError::InvalidMp4Container(
                            "unsupported_mvhd_version",
                        ));
                    };
                    if timescale == 0 || duration == 0 {
                        return Err(ManifestError::InvalidMp4Container("zero_mvhd_duration"));
                    }
                    let ms =
                        ((duration as u128) * 1000 + (timescale as u128 / 2)) / (timescale as u128);
                    let ms_u32 = u32::try_from(ms)
                        .map_err(|_| ManifestError::InvalidMp4Container("duration_overflow"))?;
                    found_duration_ms = Some(ms_u32);
                } else if &c_type == b"trak"
                    && contains_video_track_and_h264(bytes, payload_start, child_end)
                {
                    found_h264_video = true;
                }
                child_offset = child_end;
            }

            let Some(duration_ms) = found_duration_ms else {
                return Err(ManifestError::InvalidMp4Container("missing_mvhd"));
            };
            if !found_h264_video {
                return Err(ManifestError::InvalidMp4Container(
                    "missing_h264_video_track",
                ));
            }
            return Ok(duration_ms);
        }
        offset = offset
            .checked_add(box_size)
            .ok_or(ManifestError::InvalidMp4Container("box_offset_overflow"))?;
    }
    Err(ManifestError::InvalidMp4Container("missing_moov"))
}
