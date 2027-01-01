//! A small profiler for the engine (no outside tool needed): named sections, each with how often it ran, its time with
//! what it called (inclusive) and without (self). Off unless switched on; then every section costs two clock reads. For
//! finding where a fight's time goes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Instant;

use crate::value::Name;

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static STACK: RefCell<Vec<(Name, Instant, u64)>> = const { RefCell::new(Vec::new()) };
    static TABLE: RefCell<HashMap<Name, (u64, u64, u64)>> = RefCell::new(HashMap::new());
    static COUNTS: RefCell<HashMap<Name, u64>> = RefCell::new(HashMap::new());
}

/// Count an event (no time taken).
#[inline]
pub fn count(name: Name) {
    if on() {
        COUNTS.with(|c| *c.borrow_mut().entry(name).or_insert(0) += 1);
    }
}

pub fn counts() -> Vec<(Name, u64)> {
    let mut v: Vec<(Name, u64)> = COUNTS.with(|c| c.borrow().iter().map(|(k, v)| (*k, *v)).collect());
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v
}

/// Some thread switched the profiler on: asked first, for it costs less than a thread's own flag.
static ANY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_on(on: bool) {
    if on {
        ANY.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    ON.with(|c| c.set(on));
}

#[inline]
pub fn on() -> bool {
    ANY.load(std::sync::atomic::Ordering::Relaxed) && ON.with(|c| c.get())
}

pub struct Guard(bool);

/// A section begins; it ends when the guard goes.
#[inline]
pub fn enter(name: Name) -> Guard {
    if !on() {
        return Guard(false);
    }
    STACK.with(|s| s.borrow_mut().push((name, Instant::now(), 0)));
    Guard(true)
}

/// A section whose name is worked out only when the profiler is on.
#[inline]
pub fn enter_with(name: impl FnOnce() -> Name) -> Guard {
    if !on() {
        return Guard(false);
    }
    enter(name())
}

impl Drop for Guard {
    #[inline]
    fn drop(&mut self) {
        if !self.0 {
            return;
        }
        STACK.with(|s| {
            let mut s = s.borrow_mut();
            let Some((name, t0, child)) = s.pop() else { return };
            let el = t0.elapsed().as_nanos() as u64;
            if let Some(parent) = s.last_mut() {
                parent.2 += el;
            }
            TABLE.with(|t| {
                let mut t = t.borrow_mut();
                let e = t.entry(name).or_insert((0, 0, 0));
                e.0 += 1;
                e.1 += el;
                e.2 += el.saturating_sub(child);
            });
        });
    }
}

/// The sections by self time, the largest first: (name, count, inclusive ns, self ns).
pub fn table() -> Vec<(Name, u64, u64, u64)> {
    let mut v: Vec<(Name, u64, u64, u64)> = TABLE.with(|t| t.borrow().iter().map(|(k, v)| (*k, v.0, v.1, v.2)).collect());
    v.sort_by(|a, b| b.3.cmp(&a.3));
    v
}

pub fn clear() {
    TABLE.with(|t| t.borrow_mut().clear());
}

/// A diagnostic's environment variable, read once a process (None: not set). For the switches of the hot loops: asking
/// the system at each timers' pass, task's end and attribute's change is slow. A program that sets one itself does so
/// before the first world.
#[macro_export]
macro_rules! env_once {
    ($name:literal) => {{
        static VALUE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        VALUE.get_or_init(|| std::env::var($name).ok()).as_ref()
    }};
}

// ---- Allocation profiler by current engine frame (enabled with FB_ALLOC_PROF=1) ----
const AP_MAX: usize = 256;
thread_local! {
    static AP_NAMES: [std::cell::Cell<crate::value::Name>; AP_MAX] = [const { std::cell::Cell::new(crate::value::Name(0)) }; AP_MAX];
    static AP_BYTES: [std::cell::Cell<u64>; AP_MAX] = [const { std::cell::Cell::new(0) }; AP_MAX];
    static AP_SP: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static AP_TABLE: std::cell::RefCell<std::collections::HashMap<crate::value::Name, (u64, u64)>> = std::cell::RefCell::new(std::collections::HashMap::new());
}
pub static AP_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[inline]
pub fn ap_note(size: usize, is_alloc: bool) {
    if is_alloc && AP_ON.load(std::sync::atomic::Ordering::Relaxed) {
        AP_SP.with(|sp| {
            let i = sp.get();
            if i > 0 { AP_BYTES.with(|b| b[i - 1].set(b[i - 1].get() + size as u64)); }
        });
    }
}

pub struct ApGuard(usize);
#[inline]
pub fn ap_enter(name: crate::value::Name) -> ApGuard {
    if !AP_ON.load(std::sync::atomic::Ordering::Relaxed) { return ApGuard(usize::MAX); }
    let pos = AP_SP.with(|sp| { let i = sp.get(); sp.set(i + 1); i });
    if pos < AP_MAX {
        AP_NAMES.with(|n| n[pos].set(name));
        AP_BYTES.with(|b| b[pos].set(0));
    }
    ApGuard(pos)
}
impl Drop for ApGuard {
    fn drop(&mut self) {
        if self.0 == usize::MAX { return; }
        let pos = AP_SP.with(|sp| { let i = sp.get() - 1; sp.set(i); i });
        if pos < AP_MAX {
            let a = AP_BYTES.with(|b| b[pos].get());
            let name = AP_NAMES.with(|n| n[pos].get());
            if pos > 0 { AP_BYTES.with(|b| b[pos - 1].set(b[pos - 1].get() + a)); }
            AP_TABLE.with(|t| {
                if let Ok(mut t) = t.try_borrow_mut() {
                    let e = t.entry(name).or_insert((0, 0));
                    e.0 += a; e.1 += 1;
                }
            });
        }
    }
}
pub fn ap_report(n: usize) -> Vec<(crate::value::Name, u64, u64, u64)> {
    let mut v: Vec<_> = AP_TABLE.with(|t| t.borrow().iter().map(|(k, v)| (*k, v.0, v.1, 0)).collect());
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v.truncate(n);
    v
}
