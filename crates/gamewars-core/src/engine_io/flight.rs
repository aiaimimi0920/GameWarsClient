//! 同一块只允许一个回源。前台加入后，不能因原预热批次过期而丢弃已下载的部分。
use super::capture::CapturedBody;
use crate::engine::GameWarsEngine;
use parking_lot::{Mutex, MutexGuard};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct AssetFlight {
    gate: Mutex<Option<Arc<CapturedBody>>>,
    foreground_waiters: AtomicUsize,
}

pub(super) struct FlightGuard<'a> {
    flight: &'a AssetFlight,
    window: MutexGuard<'a, Option<Arc<CapturedBody>>>,
}

pub(super) enum Admission<'a> {
    Shared(Arc<CapturedBody>),
    Exclusive(FlightGuard<'a>),
}

impl FlightGuard<'_> {
    // 先发布不可变快照并放行等待者，发起者也只在锁外准备自己的响应。
    pub(super) fn finish(
        mut self,
        captured: CapturedBody,
        trusted: bool,
        foreground: bool,
    ) -> Option<CapturedBody> {
        if !trusted || captured.len() == 0 || !self.flight.has_foreground_waiter() {
            return foreground.then_some(captured);
        }
        let shared = Arc::new(captured);
        if !foreground {
            // 预热发起者不消费正文，转交所有权，最后一个前台整块读者可直接取走原缓冲。
            *self.window = Some(shared);
            return None;
        }
        *self.window = Some(Arc::clone(&shared));
        drop(self);
        Some(Arc::try_unwrap(shared).unwrap_or_else(|body| (*body).clone()))
    }
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        // 即使最后一个等待者被撤销或请求不同区间，常驻的门锁表也不能持有正文。
        if !self.flight.has_foreground_waiter() {
            *self.window = None;
        }
    }
}

impl AssetFlight {
    pub(crate) fn blob_key(feed_generation: u64, size: u64, sha: &str) -> String {
        format!("blob:{feed_generation}:{size}:{sha}")
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.gate.try_lock().is_none()
    }

    pub(super) fn enter(&self, foreground: bool) -> Admission<'_> {
        let guard = self.acquire(foreground);
        match guard.window.as_ref() {
            Some(window) => Admission::Shared(Arc::clone(window)),
            None => Admission::Exclusive(guard),
        }
    }

    pub(super) fn acquire(&self, foreground: bool) -> FlightGuard<'_> {
        if foreground {
            self.foreground_waiters.fetch_add(1, Ordering::AcqRel);
        }
        let window = self.gate.lock();
        if foreground {
            self.foreground_waiters.fetch_sub(1, Ordering::AcqRel);
        }
        FlightGuard {
            flight: self,
            window,
        }
    }

    pub(crate) fn has_foreground_waiter(&self) -> bool {
        self.foreground_waiters.load(Ordering::Acquire) > 0
    }

    #[cfg(test)]
    pub(crate) fn has_window(&self) -> bool {
        self.gate.lock().is_some()
    }

    #[cfg(test)]
    pub(crate) fn waiter_count(&self) -> usize {
        self.foreground_waiters.load(Ordering::Acquire)
    }
}

impl GameWarsEngine {
    pub(super) fn asset_flight(&self, key: String) -> Arc<AssetFlight> {
        let mut map = self.inflight_fetches.lock();
        if map.len() > 1024 {
            map.retain(|_, v| Arc::strong_count(v) > 1);
        }
        map.entry(key).or_default().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_io::{RangeTeeWriter, RequestOptions};
    use std::io::Write;
    use std::time::{Duration, Instant};

    #[test]
    fn queued_readers_release_gate_before_copying_or_checking_disk() {
        let flight = AssetFlight::default();
        let leader = flight.acquire(true);
        let opts = RequestOptions::default();
        let plan = (opts.plan(&"a".repeat(64), 6).unwrap(), 6);
        let mut writer = RangeTeeWriter::new(Vec::new(), &opts, Some(&plan));
        writer.write_all(b"abcdef").unwrap();
        writer.flush().unwrap();
        std::thread::scope(|scope| {
            let join = || match flight.enter(true) {
                Admission::Shared(window) => window,
                Admission::Exclusive(_) => panic!("expected shared window"),
            };
            let first = scope.spawn(join);
            let second = scope.spawn(join);
            let start = Instant::now();
            while flight.waiter_count() != 2 {
                assert!(start.elapsed() < Duration::from_secs(5));
                std::thread::yield_now();
            }
            let body = leader.finish(writer.finish(), true, true).unwrap();
            let a = first.join().unwrap();
            let b = second.join().unwrap();
            // 两个读者均未开始复制，门锁和常驻表此时已经释放正文。
            assert!(!flight.is_busy());
            assert!(!flight.has_window());
            assert!(Arc::ptr_eq(&a, &b));
            assert_eq!(a.read(Some((2, 4)), 6).unwrap(), b"cde");
            assert_eq!(b.read(None, 6).unwrap(), b"abcdef");
            assert_eq!(body.take_if_complete(None, 6).unwrap(), b"abcdef");
        });
    }
}
