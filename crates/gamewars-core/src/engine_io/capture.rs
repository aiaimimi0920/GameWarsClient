//! 冷回源写盘时只旁路保留要交付的区间，文件偏移使用左闭右开边界。
use super::{ReadPlan, RequestOptions, FIRST_WINDOW_BYTES};
use std::io::{self, BufWriter, Write};
use std::ops::Range;
use std::sync::Arc;

const MAX_BYTES: u64 = 512 * 1024;
const DISK_BUFFER_BYTES: u64 = 256 * 1024;

#[derive(Clone)]
pub(super) struct CapturedBody {
    window: Range<u64>,
    bytes: Vec<u8>,
}

impl CapturedBody {
    pub(super) fn len(&self) -> usize {
        self.bytes.len()
    }

    pub(super) fn read(self: Arc<Self>, range: Option<(u64, u64)>, total: u64) -> Option<Vec<u8>> {
        let (start, end) = range.unwrap_or((0, total.checked_sub(1)?));
        let lo = usize::try_from(start.checked_sub(self.window.start)?).ok()?;
        let hi = usize::try_from(end.checked_sub(self.window.start)?).ok()?;
        if lo == 0 && hi.checked_add(1)? == self.bytes.len() {
            return Some(match Arc::try_unwrap(self) {
                Ok(body) => body.bytes,
                Err(shared) => shared.bytes.clone(),
            });
        }
        Some(self.bytes.get(lo..=hi)?.to_vec())
    }

    pub(super) fn take_if_complete(self, range: Option<(u64, u64)>, total: u64) -> Option<Vec<u8>> {
        let (start, len) = match range {
            Some((start, end)) => (start, end - start + 1),
            None => (0, total),
        };
        (self.window.start == start && self.bytes.len() as u64 == len).then_some(self.bytes)
    }
}

pub(super) struct RangeTeeWriter<W: Write> {
    inner: BufWriter<W>,
    whole: bool,
    written: u64,
    capture: CapturedBody,
}

impl<W: Write> RangeTeeWriter<W> {
    pub(super) fn new(
        inner: W,
        options: &RequestOptions<'_>,
        known: Option<&(ReadPlan, u64)>,
    ) -> Self {
        let window = if options.head {
            0..0
        } else if options.prewarm.is_some() {
            // 可信小块只保留一份写盘缓冲，校验提交后可直接交给正在等候的前台请求。
            // 大块或未知长度仍流式写盘，不为可能出现的读者额外分配正文。
            match known {
                Some((_, total)) if *total <= DISK_BUFFER_BYTES => 0..*total,
                _ => 0..0,
            }
        } else if let Some((plan, total)) = known {
            let requested = match plan.read_range {
                Some((start, end)) => start..end + 1,
                None => 0..*total,
            };
            if requested.end - requested.start <= MAX_BYTES {
                requested
            } else {
                0..0
            }
        } else if options.range.is_some() {
            // 无可信长度时不能猜测后缀或开放区间，沿用完整校验后按实际长度读取。
            0..0
        } else if options.first_window {
            0..FIRST_WINDOW_BYTES
        } else {
            0..MAX_BYTES
        };
        let capacity = if known.is_some() {
            window.end - window.start
        } else {
            0
        };
        // 可信整块窗口本身就是写盘缓冲。其他路径仍流式落盘，小文件按实际大小预留。
        let whole = capacity > 0 && known.is_some_and(|(_, total)| capacity == *total);
        let disk_capacity = if whole {
            0
        } else {
            known.map_or(DISK_BUFFER_BYTES, |(_, total)| {
                DISK_BUFFER_BYTES.min(*total)
            })
        };
        Self {
            inner: BufWriter::with_capacity(disk_capacity as usize, inner),
            whole,
            written: 0,
            capture: CapturedBody {
                window,
                bytes: Vec::with_capacity(capacity as usize),
            },
        }
    }

    pub(super) fn finish(self) -> CapturedBody {
        self.capture
    }

    // 失败的临时文件马上就要删除，不能让 BufWriter 析构时再把尾部写入磁盘。
    pub(super) fn discard(self) {
        drop(self.inner.into_parts());
    }
}

impl<W: Write> Write for RangeTeeWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.whole {
            if buf.len() <= self.capture.window.end as usize - self.capture.bytes.len() {
                self.capture.bytes.extend_from_slice(buf);
                return Ok(buf.len());
            }
            // 超长正文不能扩大窗口；先写出已有字节，仍由外层按实际摘要和长度拒绝。
            self.flush()?;
            self.whole = false;
        }
        let n = self.inner.write(buf)?;
        let next = self.written + n as u64;
        let lo = self.written.max(self.capture.window.start);
        let hi = next.min(self.capture.window.end);
        if lo < hi {
            self.capture.bytes.extend_from_slice(
                &buf[(lo - self.written) as usize..(hi - self.written) as usize],
            );
        }
        self.written = next;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        // 记录实际落盘进度，短写、中途 flush 和失败后重试都不能重复写入前缀。
        while self.whole && self.written < self.capture.bytes.len() as u64 {
            match self
                .inner
                .write(&self.capture.bytes[self.written as usize..])
            {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => self.written += n as u64,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_download_does_not_flush_pending_bytes_to_disk() {
        let opts = RequestOptions {
            prewarm: Some(1),
            ..Default::default()
        };
        let mut disk = Vec::new();
        let mut writer = RangeTeeWriter::new(&mut disk, &opts, None);
        writer.write_all(&vec![7; 48 * 1024]).unwrap();
        writer.discard();
        assert_eq!(disk.len(), 0);
    }

    #[test]
    fn cold_whole_buffer_budget() {
        let opts = RequestOptions::default();
        let mut sizes = Vec::new();
        for size in [4096, 256 * 1024, 512 * 1024] {
            let plan = (opts.plan(&"a".repeat(64), size).unwrap(), size);
            let mut disk = Vec::new();
            let mut writer = RangeTeeWriter::new(&mut disk, &opts, Some(&plan));
            sizes.push(writer.inner.capacity() + writer.capture.bytes.capacity());
            let bytes = vec![7; size as usize];
            for chunk in bytes.chunks(16384) {
                writer.write_all(chunk).unwrap();
            }
            writer.flush().unwrap();
            writer.flush().unwrap();
            assert_eq!(writer.finish().take_if_complete(None, size).unwrap(), bytes);
            assert_eq!(disk, bytes);
        }
        assert_eq!(sizes, [4096, 256 * 1024, 512 * 1024]);
    }

    #[test]
    fn whole_flush_resumes_after_short_write_and_bounds_oversized_input() {
        let opts = RequestOptions::default();
        let plan = (opts.plan(&"a".repeat(64), 6).unwrap(), 6);
        let mut first = [0; 2];
        let mut writer = RangeTeeWriter::new(&mut first[..], &opts, Some(&plan));
        writer.write_all(b"abcd").unwrap();
        assert_eq!(writer.flush().unwrap_err().kind(), io::ErrorKind::WriteZero);
        let mut rest = [0; 5];
        *writer.inner.get_mut() = &mut rest[..];
        writer.flush().unwrap();
        writer.write_all(b"efg").unwrap();
        writer.flush().unwrap();
        let captured = writer.finish();
        assert_eq!(captured.bytes, b"abcdef");
        assert_eq!(captured.bytes.capacity(), 6);
        assert!(captured.take_if_complete(None, 7).is_none());
        assert_eq!(&first, b"ab");
        assert_eq!(&rest, b"cdefg");
    }

    #[test]
    fn prewarm_uses_one_bounded_buffer_even_without_waiters() {
        let opts = RequestOptions {
            prewarm: Some(1),
            ..Default::default()
        };
        for size in [6, DISK_BUFFER_BYTES, DISK_BUFFER_BYTES + 1] {
            let plan = (opts.plan(&"a".repeat(64), size).unwrap(), size);
            let mut disk = Vec::new();
            let mut writer = RangeTeeWriter::new(&mut disk, &opts, Some(&plan));
            let budget = size.min(DISK_BUFFER_BYTES) as usize;
            assert_eq!(
                writer.inner.capacity() + writer.capture.bytes.capacity(),
                budget
            );
            let body = vec![7; size as usize];
            writer.write_all(&body[..3]).unwrap();
            writer.flush().unwrap();
            writer.write_all(&body[3..]).unwrap();
            writer.flush().unwrap();
            let captured = writer.finish();
            assert_eq!(disk, body);
            if size <= DISK_BUFFER_BYTES {
                assert_eq!(captured.take_if_complete(None, size).unwrap(), body);
            } else {
                assert_eq!(captured.bytes.capacity(), 0);
            }
        }
        let unknown = RangeTeeWriter::new(Vec::new(), &opts, None);
        assert_eq!(unknown.capture.bytes.capacity(), 0);
        assert_eq!(unknown.inner.capacity(), DISK_BUFFER_BYTES as usize);
    }

    #[test]
    fn partial_keeps_streaming_with_bounded_disk_buffer() {
        let opts = RequestOptions {
            range: Some("bytes=2-4"),
            ..Default::default()
        };
        let plan = (opts.plan(&"a".repeat(64), 6).unwrap(), 6);
        let mut disk = Vec::new();
        let mut writer = RangeTeeWriter::new(&mut disk, &opts, Some(&plan));
        assert_eq!(writer.inner.capacity(), 6);
        writer.write_all(b"abc").unwrap();
        writer.flush().unwrap();
        writer.write_all(b"def").unwrap();
        writer.flush().unwrap();
        let captured = writer.finish();
        assert_eq!(disk, b"abcdef");
        assert_eq!(captured.take_if_complete(Some((2, 4)), 6).unwrap(), b"cde");
    }
}
