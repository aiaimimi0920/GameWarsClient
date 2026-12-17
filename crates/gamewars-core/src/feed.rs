//! 抖音式两态（实机短片流态 ↔ 原地独占开玩态）状态机与五端统一扁平化 JSON UI 快照。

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

/// 当前可选目录的轻量摘要。客户端不得用磁盘上的历史样例猜测索引。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedCatalogEntry {
    pub game_index: usize,
    pub publication_id: String,
    pub game_id: String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub orientation: Orientation,
    pub total_clips: usize,
    pub loadout_tags: Vec<String>,
}

impl FeedCatalogEntry {
    pub fn new(game_index: usize, item: &FeedGameItem) -> Self {
        Self {
            game_index,
            publication_id: item.publication_id.clone(),
            game_id: item.game_id.clone(),
            slug: item.slug.clone(),
            title: item.title.clone(),
            summary: item.summary.clone(),
            orientation: item.orientation,
            total_clips: item.clips.len(),
            loadout_tags: item
                .clips
                .get(SwipeFeedMachine::preferred_climax_index(item))
                .map(|clip| clip.loadout_tags.clone())
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LaunchMode {
    Slice,
    Full,
    Continue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum StageState {
    FeedClip,
    #[serde(rename_all = "camelCase")]
    Playing {
        session_id: String,
        generation: u64,
        mode: LaunchMode,
        slice_id: Option<String>,
        preset_path: Option<String>,
        first_frame_ready: bool,
        capsule_expanded: bool,
    },
}

/// 每次点击「秒玩」或「完整玩」生成的不可变单局启动票据，严格绑定会话、一次性引导令牌与发起时的账户代际/命名空间。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayLaunchTicket {
    pub session_id: String,
    pub boot_token: String,
    pub generation: u64,
    pub auth_generation: u64,
    pub save_namespace: String,
    pub publication_id: String,
    pub game_id: String,
    pub entry_path: String,
    pub mode: LaunchMode,
    pub slice_id: String,
    pub slice_title: String,
    pub loadout_tags: Vec<String>,
    pub preset_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedSnapshot {
    pub total_games: usize,
    pub game_index: usize,
    pub clip_index: usize,
    pub stage: StageState,
    pub video_decoder_active: bool,
    pub current_game: Option<FeedGameItem>,
    pub current_clip: Option<FeedClipCard>,
    pub active_ticket: Option<PlayLaunchTicket>,
}

#[derive(Debug)]
pub struct SwipeFeedMachine {
    items: Vec<FeedGameItem>,
    game_index: usize,
    clip_index: usize,
    stage: StageState,
    active_ticket: Option<PlayLaunchTicket>,
    play_generation: u64,
}

impl SwipeFeedMachine {
    pub fn new(items: Vec<FeedGameItem>) -> Self {
        let first_clip = items.first().map(Self::preferred_climax_index).unwrap_or(0);
        Self {
            items,
            game_index: 0,
            clip_index: first_clip,
            stage: StageState::FeedClip,
            active_ticket: None,
            play_generation: 0,
        }
    }

    pub fn replace_items(&mut self, items: Vec<FeedGameItem>) {
        self.items = items;
        self.game_index = 0;
        self.clip_index = self
            .items
            .first()
            .map(Self::preferred_climax_index)
            .unwrap_or(0);
        self.stage = StageState::FeedClip;
        self.active_ticket = None;
    }

    pub fn upsert_item(&mut self, item: FeedGameItem) {
        if let Some(pos) = self
            .items
            .iter()
            .position(|x| x.publication_id == item.publication_id)
        {
            self.items[pos] = item;
        } else {
            self.items.push(item);
            if self.items.len() == 1 {
                self.clip_index = Self::preferred_climax_index(&self.items[0]);
            }
        }
    }

    /// 紧急下架即时熔断：若移除项在当前项之前，自动修正 `game_index` 保证当前在玩游戏不漂移；
    /// 若移除的就是当前在玩项，立即清空票据并退回下一款短片流。
    pub fn evict_publication(&mut self, publication_id: &str) -> (bool, bool) {
        let Some(pos) = self
            .items
            .iter()
            .position(|x| x.publication_id == publication_id)
        else {
            return (false, false);
        };
        let was_current = pos == self.game_index;
        self.items.remove(pos);
        if self.items.is_empty() {
            self.game_index = 0;
            self.clip_index = 0;
            self.stage = StageState::FeedClip;
            self.active_ticket = None;
        } else if was_current {
            if self.game_index >= self.items.len() {
                self.game_index = self.items.len() - 1;
            }
            self.stage = StageState::FeedClip;
            self.active_ticket = None;
            self.clip_index = Self::preferred_climax_index(&self.items[self.game_index]);
        } else if pos < self.game_index {
            self.game_index -= 1;
        }
        (true, was_current)
    }

    fn preferred_climax_index(item: &FeedGameItem) -> usize {
        item.clips
            .iter()
            .position(|c| {
                c.kind == ClipKindTag::ClimaxSlice
                    && c.slice_id.as_deref() == Some(item.default_climax_slice_id.as_str())
            })
            .or_else(|| {
                item.clips
                    .iter()
                    .position(|c| c.kind == ClipKindTag::ClimaxSlice)
            })
            .unwrap_or(0)
    }

    pub fn items(&self) -> &[FeedGameItem] {
        &self.items
    }

    pub fn has_publication(&self, publication_id: &str) -> bool {
        self.items
            .iter()
            .any(|i| i.publication_id == publication_id)
    }

    pub fn current_game(&self) -> Option<&FeedGameItem> {
        self.items.get(self.game_index)
    }

    pub fn current_clip(&self) -> Option<&FeedClipCard> {
        self.current_game()?.clips.get(self.clip_index)
    }

    pub fn stage(&self) -> &StageState {
        &self.stage
    }

    pub fn active_ticket(&self) -> Option<&PlayLaunchTicket> {
        self.active_ticket.as_ref()
    }

    pub(crate) fn play_generation(&self) -> u64 {
        self.play_generation
    }

    pub fn is_playing(&self) -> bool {
        matches!(self.stage, StageState::Playing { .. })
    }

    pub fn is_video_decoder_active(&self) -> bool {
        match &self.stage {
            StageState::FeedClip => !self.items.is_empty(),
            StageState::Playing {
                first_frame_ready, ..
            } => !*first_frame_ready,
        }
    }

    fn select_game(&mut self, index: usize) {
        if self.game_index != index {
            self.game_index = index;
            self.clip_index = Self::preferred_climax_index(&self.items[index]);
        }
        self.exit_play_to_feed();
    }

    /// 按当前目录定位，失效点击不改变任何状态；重选当前作品保留用户选段。
    pub(crate) fn select_publication(&mut self, publication_id: &str) -> bool {
        let Some(index) = self
            .items
            .iter()
            .position(|g| g.publication_id == publication_id)
        else {
            return false;
        };
        self.select_game(index);
        true
    }

    /// 上下滑切换游戏：若在边界滑动且处于 Playing，统一执行退出开玩回到当前卡片短片流，绝不产生半脱离状态。
    pub fn swipe_game(&mut self, delta: isize) -> bool {
        if self.items.is_empty() {
            self.stage = StageState::FeedClip;
            self.active_ticket = None;
            return false;
        }
        let target = if delta >= 0 {
            if self.game_index + 1 < self.items.len() {
                Some(self.game_index + 1)
            } else {
                None
            }
        } else if self.game_index > 0 {
            Some(self.game_index - 1)
        } else {
            None
        };

        if let Some(next_idx) = target {
            self.select_game(next_idx);
            true
        } else if self.is_playing() {
            self.exit_play_to_feed();
            true
        } else {
            false
        }
    }

    pub fn swipe_clip_horizontal(&mut self, delta: isize) -> bool {
        if !matches!(self.stage, StageState::FeedClip) {
            return false;
        }
        let Some(game) = self.items.get(self.game_index) else {
            return false;
        };
        if game.clips.is_empty() {
            return false;
        }
        let next =
            (self.clip_index as isize + delta).clamp(0, game.clips.len() as isize - 1) as usize;
        if next == self.clip_index {
            return false;
        }
        self.clip_index = next;
        true
    }

    pub fn select_clip_index(&mut self, index: usize) -> bool {
        if !matches!(self.stage, StageState::FeedClip) {
            return false;
        }
        let Some(game) = self.items.get(self.game_index) else {
            return false;
        };
        if index >= game.clips.len() {
            return false;
        }
        self.clip_index = index;
        true
    }

    pub fn enter_play(
        &mut self,
        full_campaign: bool,
        session_nonce: &str,
        boot_token: String,
        auth_generation: u64,
        save_namespace: String,
    ) -> Option<PlayLaunchTicket> {
        let game = self.items.get(self.game_index)?;
        self.play_generation += 1;
        let gen = self.play_generation;
        let session_id = format!("play-{gen}-{session_nonce}");

        if full_campaign {
            let ticket = PlayLaunchTicket {
                session_id: session_id.clone(),
                boot_token,
                generation: gen,
                auth_generation,
                save_namespace,
                publication_id: game.publication_id.clone(),
                game_id: game.game_id.clone(),
                entry_path: game.entry_path.clone(),
                mode: LaunchMode::Full,
                slice_id: String::new(),
                slice_title: String::new(),
                loadout_tags: Vec::new(),
                preset_path: String::new(),
            };
            self.stage = StageState::Playing {
                session_id,
                generation: gen,
                mode: LaunchMode::Full,
                slice_id: None,
                preset_path: None,
                first_frame_ready: false,
                capsule_expanded: false,
            };
            self.active_ticket = Some(ticket.clone());
            return Some(ticket);
        }

        let current = game.clips.get(self.clip_index);
        let target_slice_card = current
            .filter(|c| c.kind == ClipKindTag::ClimaxSlice)
            .or_else(|| {
                game.clips.iter().find(|c| {
                    c.kind == ClipKindTag::ClimaxSlice
                        && c.slice_id.as_deref() == Some(game.default_climax_slice_id.as_str())
                })
            })
            .or_else(|| {
                game.clips
                    .iter()
                    .find(|c| c.kind == ClipKindTag::ClimaxSlice)
            });

        let slice_id = target_slice_card
            .and_then(|c| c.slice_id.clone())
            .unwrap_or_else(|| game.default_climax_slice_id.clone());
        let slice_title = target_slice_card
            .map(|c| c.title.clone())
            .unwrap_or_default();
        let loadout_tags = target_slice_card
            .map(|c| c.loadout_tags.clone())
            .unwrap_or_default();
        let preset_path = target_slice_card
            .and_then(|c| c.preset_path.clone())
            .unwrap_or_default();

        let ticket = PlayLaunchTicket {
            session_id: session_id.clone(),
            boot_token,
            generation: gen,
            auth_generation,
            save_namespace,
            publication_id: game.publication_id.clone(),
            game_id: game.game_id.clone(),
            entry_path: game.entry_path.clone(),
            mode: LaunchMode::Slice,
            slice_id: slice_id.clone(),
            slice_title,
            loadout_tags,
            preset_path: preset_path.clone(),
        };
        self.stage = StageState::Playing {
            session_id,
            generation: gen,
            mode: LaunchMode::Slice,
            slice_id: Some(slice_id),
            preset_path: if preset_path.is_empty() {
                None
            } else {
                Some(preset_path)
            },
            first_frame_ready: false,
            capsule_expanded: false,
        };
        self.active_ticket = Some(ticket.clone());
        Some(ticket)
    }

    pub fn mark_game_ready(&mut self, expected_session_id: Option<&str>) -> bool {
        if let StageState::Playing {
            session_id,
            first_frame_ready,
            ..
        } = &mut self.stage
        {
            if let Some(expected) = expected_session_id {
                if !expected.is_empty() && expected != session_id {
                    return false;
                }
            }
            *first_frame_ready = true;
            return true;
        }
        false
    }

    pub fn toggle_edge_capsule(&mut self, expanded: bool) {
        if let StageState::Playing {
            capsule_expanded, ..
        } = &mut self.stage
        {
            *capsule_expanded = expanded;
        }
    }

    pub fn exit_play_if_session(&mut self, expected_session_id: Option<&str>) -> bool {
        if let Some(expected) = expected_session_id.filter(|s| !s.is_empty()) {
            let current = self.active_ticket.as_ref().map(|t| t.session_id.as_str());
            if current != Some(expected) {
                return false;
            }
        }
        self.stage = StageState::FeedClip;
        self.active_ticket = None;
        true
    }

    pub fn exit_play_to_feed(&mut self) {
        self.stage = StageState::FeedClip;
        self.active_ticket = None;
    }

    pub fn snapshot(&self) -> FeedSnapshot {
        FeedSnapshot {
            total_games: self.items.len(),
            game_index: self.game_index,
            clip_index: self.clip_index,
            stage: self.stage.clone(),
            video_decoder_active: self.is_video_decoder_active(),
            current_game: self.current_game().cloned(),
            current_clip: self.current_clip().cloned(),
            active_ticket: self.active_ticket.clone(),
        }
    }
}
