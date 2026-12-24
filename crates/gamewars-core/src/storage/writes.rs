//! 校验后的块提交与批量导入。
use super::*;
use std::io::{BufWriter, Write};

impl DiskStorageManager {
    /// 锁外校验 SHA-256 与落盘，元数据仅在短锁内原子提交。
    pub fn put_blob_verified(
        &self,
        expected_sha256: &str,
        bytes: &[u8],
        pin_for_publication: Option<&str>,
    ) -> Result<Vec<String>, StorageError> {
        if !is_hex64(expected_sha256) || bytes.is_empty() {
            return Err(StorageError::InvalidIdentifier(expected_sha256.to_string()));
        }
        let blob = HashedBlob::new(bytes);
        if blob.sha != expected_sha256 {
            return Err(StorageError::ChecksumMismatch {
                expected: expected_sha256.to_string(),
                actual: blob.sha,
            });
        }
        self.put_hashed_blob(&blob, pin_for_publication)
    }

    pub(crate) fn put_hashed_blob(
        &self,
        blob: &HashedBlob<'_>,
        pin_for_publication: Option<&str>,
    ) -> Result<Vec<String>, StorageError> {
        self.put_hashed_blob_inner(blob, pin_for_publication, true)
    }

    /// 将已流式写入同分区 `tmp/` 且已校验 SHA-256 与长度的临时文件原子迁入内容寻址仓（全程零整块内存驻留）。
    pub fn commit_verified_tmp_file(
        &self,
        tmp_path: &Path,
        verified_sha256: &str,
        total_size: u64,
        pin_for_publication: Option<&str>,
    ) -> Result<Vec<String>, StorageError> {
        self.commit_verified_tmp_file_inner(
            tmp_path,
            verified_sha256,
            total_size,
            pin_for_publication,
            true,
        )
    }

    fn commit_verified_tmp_file_inner(
        &self,
        tmp_path: &Path,
        verified_sha256: &str,
        total_size: u64,
        pin_for_publication: Option<&str>,
        persist_now: bool,
    ) -> Result<Vec<String>, StorageError> {
        if !is_hex64(verified_sha256) || total_size == 0 {
            let _ = fs::remove_file(tmp_path);
            return Err(StorageError::InvalidIdentifier(verified_sha256.to_string()));
        }
        if self.has_blob(verified_sha256) {
            let _ = fs::remove_file(tmp_path);
            let mut idx = self.index.lock();
            idx.touch_blob(verified_sha256);
            idx.pin_if_active(pin_for_publication, verified_sha256);
            return Ok(Vec::new());
        }

        let evicted = match self.reserve_and_evict_until_fits(total_size) {
            Ok(ev) => ev,
            Err(err) => {
                let _ = fs::remove_file(tmp_path);
                return Err(err);
            }
        };
        let dst = self.blob_path(verified_sha256);
        if let Some(parent) = dst.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                let _ = fs::remove_file(tmp_path);
                self.release_reservation(total_size);
                return Err(StorageError::Io(e.to_string()));
            }
        }
        if let Err(e) = fs::rename(tmp_path, &dst) {
            let _ = fs::remove_file(tmp_path);
            if !dst.is_file() {
                self.release_reservation(total_size);
                return Err(StorageError::Io(e.to_string()));
            }
        }

        let put_clock = {
            let mut idx = self.index.lock();
            idx.reserved_bytes = idx.reserved_bytes.saturating_sub(total_size);
            let clk = idx.insert_or_replace_blob(verified_sha256, total_size);
            idx.pin_if_active(pin_for_publication, verified_sha256);
            clk
        };
        if persist_now {
            self.append_wal_commit(verified_sha256, total_size, put_clock, &evicted)?;
        }
        Ok(evicted)
    }

    /// 批量导入本地样本分块：流式 64 KiB 边读边哈希直写临时文件（O(1) 堆内存），所有新块落盘后合并执行一次快照。
    pub fn put_blobs_from_paths_batch<'a, I>(&self, entries: I) -> Result<usize, StorageError>
    where
        I: IntoIterator<Item = (&'a String, &'a PathBuf)>,
    {
        let mut inserted = 0usize;
        let mut batch_err: Option<StorageError> = None;
        let mut buf = [0u8; 64 * 1024];
        for (sha, path) in entries {
            if !is_hex64(sha) {
                batch_err = Some(StorageError::InvalidIdentifier(sha.clone()));
                break;
            }
            if !self.has_blob(sha) {
                let mut src = match File::open(path) {
                    Ok(f) => f,
                    Err(e) => {
                        batch_err = Some(StorageError::Io(e.to_string()));
                        break;
                    }
                };
                let tmp_path = self.next_unique_tmp_path("batch");
                let tmp_file = match File::create(&tmp_path) {
                    Ok(f) => f,
                    Err(e) => {
                        batch_err = Some(StorageError::Io(e.to_string()));
                        break;
                    }
                };
                let mut writer = BufWriter::with_capacity(64 * 1024, tmp_file);
                let mut digest = Sha256::new();
                let mut total_size = 0u64;
                let stream_res = (|| -> Result<(), StorageError> {
                    loop {
                        let n = src
                            .read(&mut buf)
                            .map_err(|e| StorageError::Io(e.to_string()))?;
                        if n == 0 {
                            break;
                        }
                        total_size = total_size.saturating_add(n as u64);
                        digest.update(&buf[..n]);
                        writer
                            .write_all(&buf[..n])
                            .map_err(|e| StorageError::Io(e.to_string()))?;
                    }
                    writer
                        .flush()
                        .map_err(|e| StorageError::Io(e.to_string()))?;
                    Ok(())
                })();
                drop(writer);
                if let Err(e) = stream_res {
                    let _ = fs::remove_file(&tmp_path);
                    batch_err = Some(e);
                    break;
                }
                let actual = hex::encode(digest.finalize());
                if &actual != sha {
                    let _ = fs::remove_file(&tmp_path);
                    batch_err = Some(StorageError::ChecksumMismatch {
                        expected: sha.clone(),
                        actual,
                    });
                    break;
                }
                if let Err(e) =
                    self.commit_verified_tmp_file_inner(&tmp_path, sha, total_size, None, false)
                {
                    batch_err = Some(e);
                    break;
                }
                inserted += 1;
            }
        }
        if inserted > 0 {
            if let Err(persist_err) = self.persist_index_snapshot() {
                return Err(batch_err.unwrap_or(persist_err));
            }
        }
        if let Some(err) = batch_err {
            return Err(err);
        }
        Ok(inserted)
    }

    fn put_hashed_blob_inner(
        &self,
        blob: &HashedBlob<'_>,
        pin_for_publication: Option<&str>,
        persist_now: bool,
    ) -> Result<Vec<String>, StorageError> {
        let bytes = blob.bytes;
        let expected_sha256 = blob.sha();
        if bytes.is_empty() {
            return Err(StorageError::InvalidIdentifier(expected_sha256.to_string()));
        }
        if self.has_blob(expected_sha256) {
            let mut idx = self.index.lock();
            idx.touch_blob(expected_sha256);
            idx.pin_if_active(pin_for_publication, expected_sha256);
            return Ok(Vec::new());
        }

        let size = bytes.len() as u64;
        let evicted = self.reserve_and_evict_until_fits(size)?;
        let dst = self.blob_path(expected_sha256);
        if let Some(parent) = dst.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                self.release_reservation(size);
                return Err(StorageError::Io(e.to_string()));
            }
        }
        let tmp = self.next_unique_tmp_path(expected_sha256);
        if let Err(e) = fs::write(&tmp, bytes) {
            self.release_reservation(size);
            return Err(StorageError::Io(e.to_string()));
        }
        if let Err(e) = fs::rename(&tmp, &dst) {
            let _ = fs::remove_file(&tmp);
            if !dst.is_file() {
                self.release_reservation(size);
                return Err(StorageError::Io(e.to_string()));
            }
        }

        let put_clock = {
            let mut idx = self.index.lock();
            idx.reserved_bytes = idx.reserved_bytes.saturating_sub(size);
            let clk = idx.insert_or_replace_blob(expected_sha256, size);
            idx.pin_if_active(pin_for_publication, expected_sha256);
            clk
        };
        if persist_now {
            self.append_wal_commit(expected_sha256, size, put_clock, &evicted)?;
        }
        Ok(evicted)
    }
}
