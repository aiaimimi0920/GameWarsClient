use super::*;
use std::io::{Cursor, Error, ErrorKind};

struct MeasuredReader {
    remaining: u64,
    max_buffer: usize,
    bytes_read: u64,
}
impl Read for MeasuredReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.max_buffer = self.max_buffer.max(buf.len());
        let n = self.remaining.min(buf.len() as u64) as usize;
        buf[..n].fill(42);
        self.remaining -= n as u64;
        self.bytes_read += n as u64;
        Ok(n)
    }
}

#[test]
fn existing_blob_verification_is_bounded_and_preserves_integrity() {
    let size = 4 * 1024 * 1024;
    let sha = hex::encode(Sha256::digest(vec![42; size]));
    let mut reader = MeasuredReader {
        remaining: size as u64,
        max_buffer: 0,
        bytes_read: 0,
    };
    assert!(stream_matches(&mut reader, size as u64, &sha).unwrap());
    assert!(reader.max_buffer <= 64 * 1024);
    assert_eq!(reader.bytes_read, size as u64);
    let mut growing = MeasuredReader {
        remaining: u64::MAX,
        max_buffer: 0,
        bytes_read: 0,
    };
    assert!(!stream_matches(&mut growing, size as u64, &sha).unwrap());
    assert_eq!(growing.bytes_read, size as u64 + 1);
    assert!(!stream_matches(Cursor::new(b"short"), size as u64, &sha).unwrap());
    assert!(!stream_matches(Cursor::new(vec![43; size]), size as u64, &sha).unwrap());
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(Error::new(ErrorKind::Other, "read failed"))
        }
    }
    assert!(stream_matches(Broken, size as u64, &sha).is_err());
}

#[test]
fn repacking_recovers_corrupted_existing_blob() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/neon-drift-circuit");
    let out = tempfile::tempdir().unwrap();
    let (first, _) = pack_game_directory(&source, Some(out.path())).unwrap();
    let file = &first.files[0];
    let path = out.path().join("blobs").join(&file.sha256);
    fs::write(&path, vec![0; file.size as usize]).unwrap();
    let (second, _) = pack_game_directory(&source, Some(out.path())).unwrap();
    assert_eq!(first.files, second.files);
    assert!(existing_blob_matches(&path, file.size, &file.sha256));
    let leftover_tmps = fs::read_dir(out.path().join("blobs"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .count();
    assert_eq!(leftover_tmps, 0);
}

#[test]
fn sparse_mp4_reader_skips_large_mdat_payload_and_extracts_tail_moov_duration() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../samples/neon-drift-circuit/clips/final-hairpin-nitro.mp4");
    let raw = fs::read(&source).unwrap();
    // 从真实样本提取 ftyp 与 moov，并在中间插入 2 MiB 的模拟 mdat，验证稀疏探针无需载入 mdat 即可解析尾部 moov
    let ftyp_len = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    let ftyp = &raw[..ftyp_len];
    let mut pos = ftyp_len;
    let mut moov_slice: Option<&[u8]> = None;
    while pos + 8 <= raw.len() {
        let sz = u32::from_be_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]) as usize;
        if &raw[pos + 4..pos + 8] == b"moov" {
            moov_slice = Some(&raw[pos..pos + sz]);
            break;
        }
        pos += sz;
    }
    let moov = moov_slice.expect("sample mp4 must contain moov");
    let mdat_size: u32 = 2 * 1024 * 1024;
    let mut tail_moov_mp4 = Vec::with_capacity(ftyp.len() + (mdat_size as usize) + moov.len());
    tail_moov_mp4.extend_from_slice(ftyp);
    tail_moov_mp4.extend_from_slice(&mdat_size.to_be_bytes());
    tail_moov_mp4.extend_from_slice(b"mdat");
    tail_moov_mp4.resize(ftyp.len() + (mdat_size as usize), 0xAA);
    tail_moov_mp4.extend_from_slice(moov);

    let total = tail_moov_mp4.len() as u64;
    let mut cursor = Cursor::new(tail_moov_mp4);
    let ms = inspect_mp4_reader_duration_ms(&mut cursor, total).unwrap();
    assert_eq!(ms, 11_500);
}

#[test]
fn ensure_game_for_source_enforces_256kb_manifest_cap_and_64char_label_contract() {
    let tmp = tempfile::tempdir().unwrap();
    let oversized = vec![b' '; 300 * 1024];
    fs::write(tmp.path().join("gamewars.game.json"), oversized).unwrap();

    let client = crate::cloud::GameWarsCloudClient::try_new("http://127.0.0.1:9").unwrap();
    // 发起任何网络调用前，本地有界读取即必须拒绝超 256 KiB 清单
    let err = client
        .ensure_game_for_source("tok-test", tmp.path())
        .unwrap_err();
    assert!(matches!(err, crate::cloud::CloudError::Manifest(_)));

    // 校验版本号契约：拒绝非法前导标点或超过 64 字符，允许合法 49..=64 字符标签进入打包阶段
    let bad_label_err = client
        .upload_and_submit_version("tok-test", "game-1", 1, "-bad-start", tmp.path())
        .unwrap_err();
    assert!(matches!(
        bad_label_err,
        crate::cloud::CloudError::InvalidEndpoint(_)
    ));
    let too_long_label = "v".to_string() + &"1".repeat(64);
    assert!(matches!(
        client
            .upload_and_submit_version("tok-test", "game-1", 1, &too_long_label, tmp.path())
            .unwrap_err(),
        crate::cloud::CloudError::InvalidEndpoint(_)
    ));
    let valid_56_char_label = format!("v1.0.0-rc.{}", "a".repeat(46));
    assert_eq!(valid_56_char_label.len(), 56);
    assert!(matches!(
        client
            .upload_and_submit_version("tok-test", "game-1", 1, &valid_56_char_label, tmp.path())
            .unwrap_err(),
        crate::cloud::CloudError::Manifest(_)
    ));
}

#[test]
fn save_store_prunes_idle_slot_mutexes_above_high_watermark() {
    let tmp = tempfile::tempdir().unwrap();
    let store = crate::saves::AccountSaveStore::open(tmp.path()).unwrap();
    for idx in 0..600 {
        let _lock = store.slot_mutex("ns1", "game1", &format!("slot_{idx}"));
    }
    // 持有 1 个活跃锁触发超阈值回收后，其余已释放空闲锁应被清理
    let held = store.slot_mutex("ns1", "game1", "slot_active");
    let _extra = store.slot_mutex("ns1", "game1", "slot_trigger");
    drop(held);
    let _after = store.slot_mutex("ns1", "game1", "slot_final");
    assert_eq!(store.total_save_count(), 0);
}
