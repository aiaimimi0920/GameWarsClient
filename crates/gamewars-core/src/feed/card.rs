//! 五端共用的游戏与短片卡片数据，和信息流状态机分开维护。
use crate::manifest::Orientation;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClipKindTag {
    Overview,
    ClimaxSlice,
}

/// 五端统一扁平 DTO（PC `ui/app.js`、Swift `GameWarsFeedClip`、Android `GameWarsAndroidViewModel` 零歧义直解）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedClipCard {
    pub title: String,
    pub clip_path: String,
    pub clip_url: String,
    pub duration_ms: u32,
    pub kind: ClipKindTag,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slice_id: Option<String>,
    #[serde(default)]
    pub loadout_tags: Vec<String>,
    #[serde(default)]
    pub preload_files: Vec<String>,
    #[serde(default)]
    pub preload_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset_path: Option<String>,
}

impl FeedClipCard {
    pub fn overview(title: String, clip_path: String, clip_url: String, duration_ms: u32) -> Self {
        Self {
            title,
            clip_path,
            clip_url,
            duration_ms,
            kind: ClipKindTag::Overview,
            slice_id: None,
            loadout_tags: Vec::new(),
            preload_files: Vec::new(),
            preload_bytes: 0,
            preset_path: None,
        }
    }

    pub fn climax_slice(
        title: String,
        clip_path: String,
        clip_url: String,
        duration_ms: u32,
        slice_id: String,
        loadout_tags: Vec<String>,
        preload_files: Vec<String>,
        preload_bytes: u64,
        preset_path: String,
    ) -> Self {
        Self {
            title,
            clip_path,
            clip_url,
            duration_ms,
            kind: ClipKindTag::ClimaxSlice,
            slice_id: Some(slice_id),
            loadout_tags,
            preload_files,
            preload_bytes,
            preset_path: Some(preset_path),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedGameItem {
    pub publication_id: String,
    pub game_id: String,
    pub version_id: String,
    pub slug: String,
    pub label: String,
    pub title: String,
    pub summary: String,
    pub orientation: Orientation,
    pub controls: Vec<String>,
    pub entry_path: String,
    pub total_bytes: u64,
    pub boot_files: Vec<String>,
    pub clips: Vec<FeedClipCard>,
    pub default_climax_slice_id: String,
}
