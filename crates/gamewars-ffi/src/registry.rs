//! 代际引擎句柄注册表与 FFI Panic 隔离墙：
//! - C-ABI 与 JNI 句柄均为单调递增非零代际 ID，从不解引用裸内存指针；
//! - 每次调用在极短读锁内克隆 `Arc<GameWarsEngine>`，锁外执行阻塞磁盘/网络 I/O；
//! - `destroy` 仅从注册表摘除该代际 ID，任何已在途的后台线程安全持有自身 `Arc` 直至自然结束，彻底根除 Use-After-Free 与二次释放崩溃。

use gamewars_core::engine::GameWarsEngine;
use parking_lot::{Mutex, RwLock};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

static ENGINE_REGISTRY: OnceLock<RwLock<BTreeMap<usize, Arc<GameWarsEngine>>>> = OnceLock::new();
static NEXT_ENGINE_GEN: AtomicUsize = AtomicUsize::new(1);
static LIVE_VFS_BUFFERS: OnceLock<Mutex<BTreeSet<usize>>> = OnceLock::new();
static LIVE_C_STRINGS: OnceLock<Mutex<BTreeSet<usize>>> = OnceLock::new();

fn registry() -> &'static RwLock<BTreeMap<usize, Arc<GameWarsEngine>>> {
    ENGINE_REGISTRY.get_or_init(|| RwLock::new(BTreeMap::new()))
}

fn vfs_allocs() -> &'static Mutex<BTreeSet<usize>> {
    LIVE_VFS_BUFFERS.get_or_init(|| Mutex::new(BTreeSet::new()))
}

fn cstr_allocs() -> &'static Mutex<BTreeSet<usize>> {
    LIVE_C_STRINGS.get_or_init(|| Mutex::new(BTreeSet::new()))
}

pub fn register_engine(engine: GameWarsEngine) -> usize {
    let mut id = NEXT_ENGINE_GEN.fetch_add(1, Ordering::Relaxed);
    if id == 0 {
        id = NEXT_ENGINE_GEN.fetch_add(1, Ordering::Relaxed);
    }
    registry().write().insert(id, Arc::new(engine));
    id
}

pub fn get_engine(id: usize) -> Option<Arc<GameWarsEngine>> {
    if id == 0 {
        return None;
    }
    registry().read().get(&id).cloned()
}

pub fn unregister_engine(id: usize) -> bool {
    if id == 0 {
        return false;
    }
    if let Some(engine) = registry().write().remove(&id) {
        let _ = engine.exit_play_to_feed();
        true
    } else {
        false
    }
}

pub fn track_vfs_ptr(addr: usize) {
    if addr != 0 {
        vfs_allocs().lock().insert(addr);
    }
}

pub fn claim_vfs_ptr(addr: usize) -> bool {
    addr != 0 && vfs_allocs().lock().remove(&addr)
}

pub fn track_cstring_ptr(addr: usize) {
    if addr != 0 {
        cstr_allocs().lock().insert(addr);
    }
}

pub fn claim_cstring_ptr(addr: usize) -> bool {
    addr != 0 && cstr_allocs().lock().remove(&addr)
}

/// 隔离一切可展开 Rust Panic，严禁跨越 `extern "C"` 或 `extern "system"` ABI 边界。
pub fn guard_ffi<T, F>(fallback: T, func: F) -> T
where
    F: FnOnce() -> T,
{
    match catch_unwind(AssertUnwindSafe(func)) {
        Ok(val) => val,
        Err(_) => fallback,
    }
}
