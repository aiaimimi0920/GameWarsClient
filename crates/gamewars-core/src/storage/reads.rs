//! Range 和小块整读独占借用文件游标；保留少量空闲句柄和一个续窗工作区，不预读或复用旧正文。
use super::*;
use std::time::SystemTime;

const MAX_IDLE_READERS: usize = 8;
const MAX_REUSABLE_WHOLE_BYTES: u64 = 64 * 1024;

#[cfg(test)]
mod tests;

#[derive(Debug)]
pub(super) struct BlobReader {
    file: File,
    path: PathBuf,
    position: u64,
    modified: Option<SystemTime>,
    ranged: bool,
}

impl BlobIndexState {
    pub(super) fn take_reader(&mut self, sha: &str) -> Option<BlobReader> {
        let i = self
            .readers
            .iter()
            .rposition(|(key, _)| key.as_ref() == sha)?;
        Some(self.readers.remove(i).1)
    }

    // 同一块最多留一个。并发读各用各的游标；返回被替换的句柄，在索引锁外关闭。
    fn recycle_reader(&mut self, sha: &str, mut reader: BlobReader) -> Option<BlobReader> {
        if reader.modified.is_none() || self.evicting_blobs.contains(sha) {
            return Some(reader);
        }
        let Some(entry) = self.blobs.get(sha) else {
            return Some(reader);
        };
        let key = Arc::clone(&entry.key);
        let mut old = self.take_reader(sha);
        if let Some(previous) = &old {
            reader.ranged |= previous.ranged;
        } else if self.readers.len() == MAX_IDLE_READERS {
            // 小资源只借空位或替换最旧的整读，不能挤掉视频续读游标。
            let victim = self.readers.iter().position(|(_, r)| !r.ranged);
            let Some(i) = victim.or(reader.ranged.then_some(0)) else {
                return Some(reader);
            };
            old = Some(self.readers.remove(i).1);
        }
        self.readers.push((key, reader));
        old
    }
}

impl IndexedBlob<'_> {
    pub(crate) fn read_window(
        &self,
        start: u64,
        end: u64,
    ) -> Result<Option<(Vec<u8>, u64)>, StorageError> {
        let buffer = std::mem::take(&mut *self.storage.window_buffer.lock());
        self.storage
            .read_indexed_blob_slice(self.sha, self.size, Some((start, end)), false, buffer)
    }
}

impl DiskStorageManager {
    pub(super) fn blob_file_matches(&self, sha: &str, size: u64) -> bool {
        // 同一工作线程逐个预热时只复用路径空间，不缓存根目录、文件状态或验证结果。
        thread_local! {
            static SCRATCH: std::cell::Cell<PathBuf> = const { std::cell::Cell::new(PathBuf::new()) };
        }
        SCRATCH.with(|slot| {
            let mut path = Self::blob_path_in(&self.root_dir, sha, slot.take());
            let matches =
                fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() == size);
            path.clear();
            slot.set(path);
            matches
        })
    }

    pub(crate) fn recycle_window(&self, mut bytes: Vec<u8>) {
        let mut idle = self.window_buffer.lock();
        if idle.capacity() < bytes.capacity() {
            std::mem::swap(&mut *idle, &mut bytes);
        }
    }

    pub(super) fn discard_reader(&self, sha: &str) {
        let reader = self.index.lock().take_reader(sha);
        drop(reader);
    }

    fn open_reader(&self, sha: &str, total: u64, ranged: bool) -> Option<BlobReader> {
        let reusable = ranged || total <= MAX_REUSABLE_WHOLE_BYTES;
        if reusable {
            let idle = self.index.lock().take_reader(sha);
            if let Some(mut reader) = idle {
                // 不能仅检查句柄：文件可能已被外部删除或截断，旧句柄仍可读。
                let meta = fs::symlink_metadata(&reader.path).ok()?;
                if !meta.is_file() || meta.len() != total {
                    return None;
                }
                if meta.modified().ok() == reader.modified {
                    reader.ranged |= ranged;
                    return Some(reader);
                }
            }
        }
        let path = self.blob_path(sha);
        let file = File::open(&path).ok()?;
        #[cfg(test)]
        self.payload_opens.fetch_add(1, Ordering::Relaxed);
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() != total {
            return None;
        }
        let modified = if reusable { meta.modified().ok() } else { None };
        Some(BlobReader {
            file,
            path,
            position: 0,
            modified,
            ranged,
        })
    }

    /// 锁外按闭区间 `Some((start, end_inclusive))` 读取磁盘块；若磁盘发生截断/短读，立即判定损坏并失效缓存返回 `Ok(None)` 触发回源恢复。
    pub fn read_blob_slice(
        &self,
        sha256: &str,
        range: Option<(u64, u64)>,
        head_only: bool,
    ) -> Result<Option<(Vec<u8>, u64)>, StorageError> {
        let Some(blob) = self.indexed_blob(sha256) else {
            return Ok(None);
        };
        blob.read(range, head_only)
    }

    pub(super) fn read_indexed_blob_slice(
        &self,
        sha256: &str,
        total_size: u64,
        range: Option<(u64, u64)>,
        head_only: bool,
        mut data: Vec<u8>,
    ) -> Result<Option<(Vec<u8>, u64)>, StorageError> {
        if total_size == 0 {
            self.invalidate_corrupted_blob(sha256);
            return Ok(None);
        }
        if head_only {
            if !self.blob_file_matches(sha256, total_size) {
                self.invalidate_corrupted_blob(sha256);
                return Ok(None);
            }
            if let Some((start, end)) = range {
                if start >= total_size || end < start {
                    return Err(StorageError::RangeNotSatisfiable { total_size });
                }
            }
            self.index.lock().touch_blob(sha256);
            return Ok(Some((Vec::new(), total_size)));
        }

        let Some(mut reader) = self.open_reader(sha256, total_size, range.is_some()) else {
            self.invalidate_corrupted_blob(sha256);
            return Ok(None);
        };

        let (offset, expected_len) = match range {
            Some((start, end)) => {
                if start >= total_size || end < start {
                    return Err(StorageError::RangeNotSatisfiable { total_size });
                }
                let clamped_end = end.min(total_size - 1);
                (start, clamped_end - start + 1)
            }
            None => (0, total_size),
        };

        let buf = {
            if offset != reader.position {
                reader
                    .file
                    .seek(SeekFrom::Start(offset))
                    .map_err(|e| StorageError::Io(e.to_string()))?;
            }
            let len = usize::try_from(expected_len)
                .map_err(|_| StorageError::Io("blob_slice_too_large".into()))?;
            let complete = if data.len() >= len {
                // 定长续窗直接覆盖已初始化的空间，不对整块清零；短读绝不能交付残留字节。
                data.truncate(len);
                match reader.file.read_exact(&mut data) {
                    Ok(()) => true,
                    Err(e) if e.kind() == ErrorKind::UnexpectedEof => false,
                    Err(e) => return Err(StorageError::Io(e.to_string())),
                }
            } else {
                data.clear();
                data.reserve_exact(len);
                (&mut reader.file)
                    .take(expected_len)
                    .read_to_end(&mut data)
                    .map_err(|e| StorageError::Io(e.to_string()))?
                    == len
            };
            if !complete {
                drop(reader);
                self.invalidate_corrupted_blob(sha256);
                return Ok(None);
            }
            #[cfg(test)]
            self.payload_bytes_read
                .fetch_add(expected_len, Ordering::Relaxed);
            data
        };

        reader.position = offset + expected_len;
        let old = {
            let mut idx = self.index.lock();
            idx.touch_blob(sha256);
            idx.recycle_reader(sha256, reader)
        };
        drop(old);
        Ok(Some((buf, total_size)))
    }
}
