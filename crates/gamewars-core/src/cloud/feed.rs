//! 远端信息流解码与文件授权：引擎直接构建最终清单，公开接口仍返回按路径排序的文件表。
use super::{CloudError, GameWarsCloudClient};
use crate::feed::{FeedClipCard, FeedGameItem};
use crate::manifest::{
    is_hex64, is_safe_relative_path, is_valid_object_id, Orientation, MAX_SINGLE_FILE_BYTES,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteFeedPage {
    items: Vec<RemoteFeedItem>,
    #[allow(dead_code)]
    next_after: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFileDescriptor {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteOverviewClip {
    title: String,
    clip_path: String,
    clip_url: String,
    duration_ms: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteClimaxSlice {
    id: String,
    title: String,
    loadout_tags: Vec<String>,
    clip_path: String,
    clip_url: String,
    duration_ms: u32,
    preload_files: Vec<String>,
    preload_bytes: u64,
    preset_path: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteFeedItem {
    publication_id: String,
    game_id: String,
    version_id: String,
    slug: String,
    label: String,
    title: String,
    summary: String,
    orientation: Orientation,
    controls: Vec<String>,
    entry_path: String,
    total_bytes: u64,
    boot_files: Vec<String>,
    overview_clip: Option<RemoteOverviewClip>,
    climax_slices: Vec<RemoteClimaxSlice>,
    default_slice_id: String,
    file_count: Option<usize>,
    #[serde(default)]
    files_unchanged: bool,
    #[serde(default)]
    files: Vec<RemoteFileDescriptor>,
}

#[derive(Debug, Clone)]
pub struct FetchedFeedBundle {
    pub items: Vec<FeedGameItem>,
    /// `publication_id -> (rel_path -> (sha256, size))`
    pub authorized_files: BTreeMap<String, BTreeMap<String, (String, u64)>>,
}

#[derive(Debug, Clone)]
pub enum FeedFetchOutcome {
    Modified(FetchedFeedBundle, Option<String>),
    NotModified,
}

pub(crate) struct PreparedFeed<M> {
    pub items: Vec<FeedGameItem>,
    pub manifests: BTreeMap<String, M>,
    pub reused: BTreeSet<String>,
    pub etag: Option<String>,
}

fn validated_files(mut files: Vec<RemoteFileDescriptor>) -> Vec<RemoteFileDescriptor> {
    files.retain_mut(|file| {
        if file.size > MAX_SINGLE_FILE_BYTES || !is_safe_relative_path(&file.path) {
            return false;
        }
        // 正常清单已经是 64 位小写十六进制，不必逐条重写字符串。
        if is_hex64(&file.sha256) {
            return true;
        }
        let trimmed = file.sha256.trim();
        if trimmed.len() != 64 {
            return false;
        }
        if trimmed.len() != file.sha256.len() {
            file.sha256 = trimmed.to_owned();
        }
        file.sha256.make_ascii_lowercase();
        is_hex64(&file.sha256)
    });
    // 正常服务端已按唯一路径升序返回。乱序或重复时稳定排序，保留第一条合法记录。
    if !files.windows(2).all(|pair| pair[0].path < pair[1].path) {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        files.dedup_by(|a, b| a.path == b.path);
    }
    files
}

impl GameWarsCloudClient {
    pub fn fetch_feed(&self, orientation: Option<&str>) -> Result<FetchedFeedBundle, CloudError> {
        match self.fetch_feed_conditional(orientation, None)? {
            FeedFetchOutcome::Modified(bundle, _) => Ok(bundle),
            FeedFetchOutcome::NotModified => Ok(FetchedFeedBundle {
                items: Vec::new(),
                authorized_files: BTreeMap::new(),
            }),
        }
    }

    pub fn fetch_feed_conditional(
        &self,
        orientation: Option<&str>,
        if_none_match: Option<&str>,
    ) -> Result<FeedFetchOutcome, CloudError> {
        let page =
            self.fetch_prepared_feed(orientation, if_none_match, &BTreeMap::new(), |files, _| {
                files
                    .into_iter()
                    .map(|f| (f.path, (f.sha256, f.size)))
                    .collect()
            })?;
        Ok(match page {
            Some(page) => FeedFetchOutcome::Modified(
                FetchedFeedBundle {
                    items: page.items,
                    authorized_files: page.manifests,
                },
                page.etag,
            ),
            None => FeedFetchOutcome::NotModified,
        })
    }

    pub(crate) fn fetch_prepared_feed<M>(
        &self,
        orientation: Option<&str>,
        if_none_match: Option<&str>,
        known: &BTreeMap<String, (String, usize)>,
        build_manifest: impl Fn(Vec<RemoteFileDescriptor>, Option<&str>) -> M,
    ) -> Result<Option<PreparedFeed<M>>, CloudError> {
        let mut url = self.build_url(["v1", "games", "feed"])?;
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("limit", "20");
            if let Some(o) = orientation.filter(|s| !s.is_empty()) {
                qp.append_pair("orientation", o);
            }
        }
        let mut req = self.agent.get(url.as_str());
        let has_conditional = if let Some(tag) = if_none_match.filter(|s| !s.trim().is_empty()) {
            req = req.set("If-None-Match", tag);
            if !known.is_empty() {
                // 304 也会构造协商头。每对规范 UUID 加冒号和分隔符，直接写入一块缓冲区。
                let mut hint = String::with_capacity(known.len() * 74 - 1);
                for (id, (version, _)) in known {
                    if !hint.is_empty() {
                        hint.push(',');
                    }
                    hint.push_str(id);
                    hint.push(':');
                    hint.push_str(version);
                }
                req = req.set("X-GameWars-Known-Manifests", &hint);
            }
            true
        } else {
            false
        };
        let resp = match req.call() {
            Ok(r) if has_conditional && r.status() == 304 => {
                return Ok(None);
            }
            Ok(r) => r,
            Err(ureq::Error::Status(304, _)) if has_conditional => {
                return Ok(None);
            }
            Err(ureq::Error::Status(code, r)) => {
                return Err(Self::parse_api_error(
                    code,
                    &r.into_string().unwrap_or_default(),
                ));
            }
            Err(ureq::Error::Transport(t)) => return Err(CloudError::Transport(t.to_string())),
        };
        let delta_tag = resp.header("X-GameWars-Feed-ETag");
        let delta = delta_tag.is_some();
        if delta
            && (!has_conditional
                || known.is_empty()
                || resp.header("ETag").is_some()
                || !delta_tag.is_some_and(valid_page_tag))
        {
            return Err(CloudError::InvalidJson("invalid_feed_delta".into()));
        }
        let response_etag = delta_tag
            .or_else(|| resp.header("ETag"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let raw = resp
            .into_string()
            .map_err(|e| CloudError::Transport(e.to_string()))?;
        let page: RemoteFeedPage =
            serde_json::from_str(&raw).map_err(|e| CloudError::InvalidJson(e.to_string()))?;

        let mut items = Vec::with_capacity(page.items.len());
        let mut manifests = BTreeMap::new();
        let mut reused = BTreeSet::new();
        let mut seen = BTreeSet::new();

        for r in page.items {
            if !is_valid_object_id(&r.publication_id)
                || !is_valid_object_id(&r.game_id)
                || r.publication_id.starts_with("local-")
                || !seen.insert(r.publication_id.clone())
            {
                return Err(CloudError::InvalidJson(
                    "invalid_or_reserved_publication_id".into(),
                ));
            }
            if r.files_unchanged {
                if !delta
                    || !r.files.is_empty()
                    || !known
                        .get(&r.publication_id)
                        .is_some_and(|(version, count)| {
                            version == &r.version_id && Some(*count) == r.file_count
                        })
                {
                    return Err(CloudError::InvalidJson("invalid_manifest_reuse".into()));
                }
                reused.insert(r.publication_id.clone());
            } else {
                let count = r.files.len();
                let files = validated_files(r.files);
                let complete = (1..=512).contains(&count)
                    && Some(count) == r.file_count
                    && count == files.len();
                if delta && !complete {
                    return Err(CloudError::InvalidJson("incomplete_feed_delta".into()));
                }
                if !files.is_empty() {
                    let version = complete.then_some(r.version_id.as_str());
                    manifests.insert(r.publication_id.clone(), build_manifest(files, version));
                }
            }

            let resolve_media_url = |raw_url: String, clip_path: &str| -> String {
                if raw_url.starts_with("https://") || raw_url.starts_with("http://") {
                    raw_url
                } else if raw_url.starts_with('/') {
                    format!("{}{}", self.origin, raw_url)
                } else {
                    format!(
                        "{}/v1/games/play/{}/{}",
                        self.origin, r.publication_id, clip_path
                    )
                }
            };

            let mut clips = Vec::new();
            if let Some(oc) = r.overview_clip {
                let full_url = resolve_media_url(oc.clip_url, &oc.clip_path);
                clips.push(FeedClipCard::overview(
                    oc.title,
                    oc.clip_path,
                    full_url,
                    oc.duration_ms,
                ));
            }
            for s in r.climax_slices {
                let full_url = resolve_media_url(s.clip_url, &s.clip_path);
                clips.push(FeedClipCard::climax_slice(
                    s.title,
                    s.clip_path,
                    full_url,
                    s.duration_ms,
                    s.id,
                    s.loadout_tags,
                    s.preload_files,
                    s.preload_bytes,
                    s.preset_path,
                ));
            }
            items.push(FeedGameItem {
                publication_id: r.publication_id,
                game_id: r.game_id,
                version_id: r.version_id,
                slug: r.slug,
                label: r.label,
                title: r.title,
                summary: r.summary,
                orientation: r.orientation,
                controls: r.controls,
                entry_path: r.entry_path,
                total_bytes: r.total_bytes,
                boot_files: r.boot_files,
                clips,
                default_climax_slice_id: r.default_slice_id,
            });
        }
        Ok(Some(PreparedFeed {
            items,
            manifests,
            reused,
            etag: response_etag,
        }))
    }
}

fn valid_page_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    bytes.len() == 34
        && bytes[0] == b'"'
        && bytes[33] == b'"'
        && bytes[1..33].iter().all(u8::is_ascii_hexdigit)
}
