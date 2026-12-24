//! 当前局的防淘汰索引。已注册资源只读共享；额外回源块只影响当前局。
use super::*;

pub(crate) type PlayPins = Arc<HashSet<Arc<str>>>;

#[derive(Debug, Default)]
pub(super) struct ActivePins {
    manifest: PlayPins,
    // 动态补锁与清单互斥，首个额外块也不必在磁盘索引锁内复制整个清单。
    extra: HashSet<Arc<str>>,
}

impl ActivePins {
    pub(super) fn contains(&self, sha: &str) -> bool {
        self.manifest.contains(sha) || self.extra.contains(sha)
    }

    pub(super) fn len(&self) -> usize {
        self.manifest.len() + self.extra.len()
    }
}

impl BlobIndexState {
    pub(super) fn pin_if_active(&mut self, publication: Option<&str>, sha: &str) {
        if publication.is_some()
            && self.active_pin_publication.as_deref() == publication
            && !self.pinned_blobs.contains(sha)
        {
            self.pinned_blobs.extra.insert(Arc::from(sha));
        }
    }
}

impl DiskStorageManager {
    pub fn set_active_play_pins<I, S>(&self, publication_id: String, hashes: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let pins = hashes
            .into_iter()
            .map(|s| Arc::<str>::from(s.into()))
            .collect();
        self.activate_play_pins(publication_id, Arc::new(pins));
    }

    pub(crate) fn activate_play_pins(&self, publication_id: String, hashes: PlayPins) {
        let mut idx = self.index.lock();
        idx.active_pin_publication = Some(publication_id);
        idx.pinned_blobs = ActivePins {
            manifest: hashes,
            extra: HashSet::new(),
        };
    }

    pub fn pin_blob_if_active_publication(&self, publication_id: &str, sha256: &str) {
        self.index
            .lock()
            .pin_if_active(Some(publication_id), sha256);
    }

    pub fn clear_pins(&self) {
        let mut idx = self.index.lock();
        if idx.active_pin_publication.take().is_none() {
            return;
        }
        let pins = std::mem::take(&mut idx.pinned_blobs);
        // 小缓存、大清单时只遍历磁盘驻留块；仍给交集内每一块刷新 LRU。
        if idx.blobs.capacity() < pins.len() {
            let resident: Vec<_> = idx
                .blobs
                .keys()
                .filter(|key| pins.contains(*key))
                .cloned()
                .collect();
            for sha in resident {
                idx.touch_blob(&sha);
            }
        } else {
            for sha in pins.manifest.iter().chain(&pins.extra) {
                idx.touch_blob(sha);
            }
        }
        drop(idx);
    }
}
