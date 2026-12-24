use super::*;
use tempfile::tempdir;

fn seed(storage: &DiskStorageManager, body: &[u8]) -> String {
    let blob = HashedBlob::new(body);
    storage.put_hashed_blob(&blob, None).unwrap();
    blob.sha().to_owned()
}

fn check_slice(storage: &DiskStorageManager, sha: &str, body: &[u8], start: usize, len: usize) {
    let range = (start as u64, (start + len - 1) as u64);
    let (bytes, size) = storage
        .read_blob_slice(sha, Some(range), false)
        .unwrap()
        .unwrap();
    assert_eq!(size, body.len() as u64);
    assert_eq!(bytes, body[start..start + len]);
}

#[test]
fn sequential_and_random_ranges_reuse_one_open_without_read_ahead() {
    let dir = tempdir().unwrap();
    let storage = DiskStorageManager::open(dir.path(), 8 << 20).unwrap();
    let body: Vec<_> = (0..(1 << 20)).map(|i| (i % 251) as u8).collect();
    let sha = seed(&storage, &body);
    for i in 0..256 {
        check_slice(&storage, &sha, &body, i * 4096, 4096);
    }
    for offset in [0, 8201, 32, body.len() - 13, 0] {
        check_slice(&storage, &sha, &body, offset, 13);
    }
    assert_eq!(storage.payload_opens.load(Ordering::Relaxed), 1);
    assert_eq!(
        storage.payload_bytes_read.load(Ordering::Relaxed),
        body.len() as u64 + 65
    );
    std::thread::scope(|scope| {
        for lane in 0..4 {
            let (storage, sha, body) = (&storage, &sha, &body);
            scope.spawn(move || {
                for i in 0..64 {
                    check_slice(storage, sha, body, (lane + 4 * i) * 4096, 4096);
                }
            });
        }
    });
    assert_eq!(storage.index.lock().readers.len(), 1);
}

#[test]
fn missing_and_truncated_files_cannot_be_served_from_idle_handles() {
    let dir = tempdir().unwrap();
    let storage = DiskStorageManager::open(dir.path(), 8 << 20).unwrap();
    for truncate in [false, true] {
        let body = b"sample-payload";
        let sha = seed(&storage, body);
        check_slice(&storage, &sha, body, 0, 3);
        let path = storage.blob_path(&sha);
        if truncate {
            std::fs::write(path, b"short").unwrap();
        } else {
            std::fs::remove_file(path).unwrap();
        }
        assert!(storage
            .read_blob_slice(&sha, Some((0, 1)), false)
            .unwrap()
            .is_none());
        assert!(storage.index.lock().readers.is_empty());
        assert!(storage.blob_size(&sha).is_none());
    }
}

#[test]
fn idle_handles_are_bounded_and_released_on_eviction_and_clear() {
    let dir = tempdir().unwrap();
    let storage = DiskStorageManager::open(dir.path(), 8 << 20).unwrap();
    for i in 0..MAX_IDLE_READERS + 2 {
        let body = vec![i as u8; 256 << 10];
        let sha = seed(&storage, &body);
        check_slice(&storage, &sha, &body, 4, 8);
    }
    assert_eq!(storage.index.lock().readers.len(), MAX_IDLE_READERS);
    storage.set_quota_bytes(1 << 20).unwrap();
    assert_eq!(storage.index.lock().readers.len(), 4);
    assert_eq!(storage.clear_evictable_blobs().unwrap(), 4);
    assert!(storage.index.lock().readers.is_empty());
}
