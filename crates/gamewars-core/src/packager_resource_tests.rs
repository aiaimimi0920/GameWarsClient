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
