//! 开玩期零抢占三级 I/O 调度器（支持队列去重、切卡代际取消与 RAII 并发名额自动回收）：
//! - `P0ActiveGameVfs`：当前开玩游戏的实时按需分块读取（始终放行）；
//! - `P1CurrentCardPrewarm`：信息流当前停留卡片的爽点首跳文件预热（进入开玩态后暂停）；
//! - `P2NextCardClipPrefetch`：下一款游戏的短片预取（进入开玩态后立即冻结）。

use parking_lot::{Condvar, Mutex};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum IoPriority {
    P0ActiveGameVfs = 0,
    P1CurrentCardPrewarm = 1,
    P2NextCardClipPrefetch = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoJob {
    pub id: u64,
    pub generation: u64,
    pub priority: IoPriority,
    pub key: String,
    pub bytes: u64,
}

#[derive(Debug)]
pub struct ZeroStutterScheduler {
    play_mode_locked: bool,
    background_generation: u64,
    max_inflight: usize,
    inflight_p0: usize,
    inflight_background: usize,
    queued_keys: HashSet<String>,
    p0_queue: VecDeque<IoJob>,
    p1_queue: VecDeque<IoJob>,
    p2_queue: VecDeque<IoJob>,
}

impl ZeroStutterScheduler {
    pub fn new(max_inflight: usize) -> Self {
        Self {
            play_mode_locked: false,
            background_generation: 1,
            max_inflight: max_inflight.max(1),
            inflight_p0: 0,
            inflight_background: 0,
            queued_keys: HashSet::new(),
            p0_queue: VecDeque::new(),
            p1_queue: VecDeque::new(),
            p2_queue: VecDeque::new(),
        }
    }

    pub fn is_play_mode_locked(&self) -> bool {
        self.play_mode_locked
    }

    pub fn background_generation(&self) -> u64 {
        self.background_generation
    }

    /// 切换卡片或游戏时递增后台代际并清空过期预热队列，防止快速连刷堆积无效预热任务。
    pub fn bump_background_generation(&mut self) -> u64 {
        self.background_generation += 1;
        if self.p0_queue.is_empty() {
            self.p1_queue.clear();
            self.p2_queue.clear();
            self.queued_keys.clear();
        } else {
            for j in self.p1_queue.drain(..) {
                self.queued_keys.remove(&j.key);
            }
            for j in self.p2_queue.drain(..) {
                self.queued_keys.remove(&j.key);
            }
        }
        self.background_generation
    }

    pub fn enqueue(&mut self, mut job: IoJob) -> bool {
        if job.priority != IoPriority::P0ActiveGameVfs && self.play_mode_locked {
            return false;
        }
        if !self.queued_keys.insert(job.key.clone()) {
            return false;
        }
        if job.generation == 0 {
            job.generation = self.background_generation;
        }
        match job.priority {
            IoPriority::P0ActiveGameVfs => self.p0_queue.push_back(job),
            IoPriority::P1CurrentCardPrewarm => self.p1_queue.push_back(job),
            IoPriority::P2NextCardClipPrefetch => self.p2_queue.push_back(job),
        }
        true
    }

    /// 进入开玩态：立即冻结所有后台预热与下一张卡片预取，仅调度 P0 游戏运行时按需分块。
    pub fn enter_play_mode(&mut self) {
        self.play_mode_locked = true;
        self.bump_background_generation();
    }

    /// 退回信息流态：恢复当前卡片预热与下一张短片预取。
    pub fn return_to_feed_mode(&mut self) {
        self.play_mode_locked = false;
        self.bump_background_generation();
    }

    pub fn try_acquire_p0(&mut self) -> bool {
        // 前台 P0 享有独立保底并发额度，不与后台预热混抢阻塞
        if self.inflight_p0 >= self.max_inflight.saturating_add(4) {
            return false;
        }
        self.inflight_p0 += 1;
        true
    }

    pub fn poll_next(&mut self) -> Option<IoJob> {
        if self.inflight_p0 + self.inflight_background >= self.max_inflight {
            return None;
        }
        if let Some(job) = self.p0_queue.pop_front() {
            self.queued_keys.remove(&job.key);
            self.inflight_p0 += 1;
            return Some(job);
        }
        if self.play_mode_locked {
            return None;
        }
        while let Some(job) = self.p1_queue.pop_front() {
            self.queued_keys.remove(&job.key);
            if job.generation == self.background_generation {
                self.inflight_background += 1;
                return Some(job);
            }
        }
        while let Some(job) = self.p2_queue.pop_front() {
            self.queued_keys.remove(&job.key);
            if job.generation == self.background_generation {
                self.inflight_background += 1;
                return Some(job);
            }
        }
        None
    }

    pub fn complete(&mut self, priority: IoPriority) {
        match priority {
            IoPriority::P0ActiveGameVfs => {
                self.inflight_p0 = self.inflight_p0.saturating_sub(1);
            }
            IoPriority::P1CurrentCardPrewarm | IoPriority::P2NextCardClipPrefetch => {
                self.inflight_background = self.inflight_background.saturating_sub(1);
            }
        }
    }

    pub fn inflight_counts(&self) -> (usize, usize) {
        (self.inflight_p0, self.inflight_background)
    }

    pub fn pending_background_count(&self) -> usize {
        self.p1_queue.len() + self.p2_queue.len()
    }

    pub(crate) fn has_pending_card_jobs(&self) -> bool {
        !self.p1_queue.is_empty()
    }

    pub(crate) fn pending_background_jobs(&self) -> impl Iterator<Item = &IoJob> {
        self.p1_queue.iter().chain(&self.p2_queue)
    }

    // 仅重排 P1，不改变去重键和名额。被推迟的任务保留给下一批，下载失败时仍能重试。
    pub(crate) fn defer_busy_prewarm(
        &mut self,
        limit: usize,
        mut busy: impl FnMut(&IoJob) -> bool,
    ) -> usize {
        let mut ready = 0;
        let mut unchecked = self.p1_queue.len();
        while ready < limit && unchecked > 0 {
            unchecked -= 1;
            if busy(&self.p1_queue[ready]) {
                let job = self.p1_queue.remove(ready).expect("checked P1 index");
                self.p1_queue.push_back(job);
            } else {
                ready += 1;
            }
        }
        // 没有推迟的 P1 时，保留原有 P2 调度行为。
        if ready == self.p1_queue.len() {
            limit
        } else {
            ready
        }
    }
}

/// 唤醒等待 P0 前台 VFS 并发名额的线程；与 `ZeroStutterScheduler` 成对使用。
#[derive(Debug, Default)]
pub struct SchedulerNotifier {
    p0_ready: Condvar,
}

impl SchedulerNotifier {
    pub fn new() -> Self {
        Self {
            p0_ready: Condvar::new(),
        }
    }

    pub fn notify_p0(&self) {
        self.p0_ready.notify_one();
    }

    pub fn notify_all_p0(&self) {
        self.p0_ready.notify_all();
    }

    /// 阻塞等待直到取得 P0 名额、达到截止时间或 `should_abort` 返回 true。
    pub fn acquire_p0_blocking<F>(
        self: &Arc<Self>,
        scheduler: &Arc<Mutex<ZeroStutterScheduler>>,
        timeout: Duration,
        mut should_abort: F,
    ) -> Result<SchedulerPermit, bool>
    where
        F: FnMut() -> bool,
    {
        let deadline = Instant::now() + timeout;
        let mut sched = scheduler.lock();
        loop {
            if should_abort() {
                return Err(true);
            }
            if sched.try_acquire_p0() {
                return Ok(SchedulerPermit::wrap_with_notifier(
                    Arc::clone(scheduler),
                    IoPriority::P0ActiveGameVfs,
                    Some(Arc::clone(self)),
                ));
            }
            if self.p0_ready.wait_until(&mut sched, deadline).timed_out() {
                return Err(false);
            }
        }
    }
}

/// RAII 调度名额守卫：即使循环中途 `break`、提前返回或错误退出，也会 100% 归还 inflight 名额。
pub struct SchedulerPermit {
    scheduler: Arc<Mutex<ZeroStutterScheduler>>,
    priority: IoPriority,
    notifier: Option<Arc<SchedulerNotifier>>,
}

impl SchedulerPermit {
    pub fn wrap(scheduler: Arc<Mutex<ZeroStutterScheduler>>, priority: IoPriority) -> Self {
        Self {
            scheduler,
            priority,
            notifier: None,
        }
    }

    pub fn wrap_with_notifier(
        scheduler: Arc<Mutex<ZeroStutterScheduler>>,
        priority: IoPriority,
        notifier: Option<Arc<SchedulerNotifier>>,
    ) -> Self {
        Self {
            scheduler,
            priority,
            notifier,
        }
    }
}

impl Drop for SchedulerPermit {
    fn drop(&mut self) {
        self.scheduler.lock().complete(self.priority);
        if self.priority == IoPriority::P0ActiveGameVfs {
            if let Some(ref notifier) = self.notifier {
                notifier.notify_p0();
            }
        }
    }
}
