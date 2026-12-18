//! 当前卡片的预热队列与有界调度。
use super::{ControlState, GameWarsEngine};
use crate::feed::ClipKindTag;
use crate::scheduler::{IoJob, IoPriority, SchedulerPermit};
use std::collections::BTreeSet;

impl GameWarsEngine {
    pub(crate) fn enqueue_current_card_prewarm_locked(&self, ctrl: &mut ControlState) {
        let mut sched = self.scheduler.lock();
        if sched.is_play_mode_locked() {
            return;
        }
        let gen = sched.bump_background_generation();
        let (Some(item), Some(clip)) = (ctrl.feed.current_game(), ctrl.feed.current_clip()) else {
            return;
        };
        let paths = item.boot_files.iter().chain([&item.entry_path]);
        let extras = clip.preset_path.iter().chain(&clip.preload_files);
        let mut seen = BTreeSet::new();
        for p in paths.chain(extras.filter(|_| clip.kind == ClipKindTag::ClimaxSlice)) {
            if !seen.insert(p) {
                continue;
            }
            sched.enqueue(IoJob {
                id: ctrl.next_job_id,
                generation: gen,
                priority: IoPriority::P1CurrentCardPrewarm,
                key: format!("{}:{p}", item.publication_id),
                bytes: 0,
            });
            ctrl.next_job_id += 1;
        }
    }

    pub fn prewarm_step(&self, max_files: usize) -> usize {
        if self.is_play_io_locked() {
            return 0;
        }
        let mut jobs = Vec::new();
        {
            let mut sched = self.scheduler.lock();
            if sched.is_play_mode_locked() {
                return 0;
            }
            for _ in 0..max_files {
                if let Some(job) = sched.poll_next() {
                    let permit = SchedulerPermit::wrap(self.scheduler.clone(), job.priority);
                    jobs.push((job, permit));
                } else {
                    break;
                }
            }
        }
        let mut warmed = 0usize;
        for (job, _permit) in jobs {
            let stale = {
                let sched = self.scheduler.lock();
                sched.is_play_mode_locked() || job.generation != sched.background_generation()
            };
            if self.is_play_io_locked() || stale {
                break;
            }
            if let Some((pub_id, rel_path)) = job.key.split_once(':') {
                // 只走一次 VFS 校验；已持有后台名额，不占用前台 P0 保底额度。
                if self.vfs_prewarm_only(pub_id, rel_path, job.generation).is_ok() {
                    warmed += 1;
                }
            }
        }
        warmed
    }
}
