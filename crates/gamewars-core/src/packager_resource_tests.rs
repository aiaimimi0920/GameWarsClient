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
}
