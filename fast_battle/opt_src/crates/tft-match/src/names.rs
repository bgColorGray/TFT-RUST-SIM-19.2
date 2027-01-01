//! Interned names (unit data, charms, tags): a `Name` is a small number, compared and hashed for free; the
//! text is kept once for the whole process.
//!
//! The process-wide table sits behind a lock; every thread keeps its own copy of what it has asked for so far
//! (a text's number, a number's text), so a name asked for again costs one hash of its text and no lock.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::{OnceLock, RwLock};

use crate::fx::FxBuild;

#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(pub u32);

struct Table {
    ids: HashMap<&'static str, u32, FxBuild>,
    texts: Vec<&'static str>,
}

fn table() -> &'static RwLock<Table> {
    static T: OnceLock<RwLock<Table>> = OnceLock::new();
    T.get_or_init(|| RwLock::new(Table { ids: HashMap::default(), texts: Vec::new() }))
}

const FAST: usize = 4096;

thread_local! {
    static IDS: RefCell<HashMap<&'static str, u32, FxBuild>> = RefCell::new(HashMap::default());
    static TEXTS: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    /// the last name asked for by each text's address and length; always checked against the text itself, so a
    /// reused address with other text only falls through to the table
    static RECENT: RefCell<Vec<(usize, usize, u32)>> = const { RefCell::new(Vec::new()) };
    /// Thread-local dynamically interned names (ids >= LOCAL_BASE), never touching the global table.
    static LOCAL_IDS: RefCell<HashMap<&'static str, u32, FxBuild>> = RefCell::new(HashMap::default());
    static LOCAL_TEXTS: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    static LOCAL_ENABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
const LOCAL_BASE: u32 = 0x4000_0000;

impl Name {
    /// The name for a text, made the first time it is asked for.
    pub fn new(text: &str) -> Name {
        let at = text.as_ptr() as usize;
        let slot = ((at >> 3) ^ (at >> 15) ^ text.len()) & (FAST - 1);
        let hit = RECENT.with(|r| {
            let r = r.borrow();
            match r.get(slot) {
                Some(&(p, l, id)) if p == at && l == text.len() => Some(id),
                _ => None,
            }
        });
        if let Some(id) = hit {
            if Name(id).as_str() == text {
                return Name(id);
            }
        }
        let mut id_opt = IDS.with(|m| m.borrow().get(text).copied());
        if id_opt.is_none() && LOCAL_ENABLE.with(|c| c.get()) {
            id_opt = LOCAL_IDS.with(|m| m.borrow().get(text).copied());
        }
        let id = match id_opt {
            Some(id) => id,
            None => {
                if LOCAL_ENABLE.with(|c| c.get()) {
                    // Check global table with read lock ONLY (never acquire write lock in hot path)
                    if let Some(id) = { table().read().unwrap().ids.get(text).copied() } {
                        IDS.with(|m| m.borrow_mut().insert(leaked_static(text), id));
                        id
                    } else {
                        // Allocate thread-local id (safe: World is !Send and never crosses threads)
                        LOCAL_IDS.with(|m| {
                            let mut m = m.borrow_mut();
                            if let Some(&id) = m.get(text) { return id; }
                            let leaked = leaked_static(text);
                            let idx = LOCAL_TEXTS.with(|v| { let mut v = v.borrow_mut(); let i = v.len() as u32; v.push(leaked); i });
                            let id = LOCAL_BASE + idx;
                            m.insert(leaked, id);
                            id
                        })
                    }
                } else {
                    let (id, leaked) = Name::global(text);
                    IDS.with(|m| m.borrow_mut().insert(leaked, id));
                    id
                }
            }
        };
        RECENT.with(|r| {
            let mut r = r.borrow_mut();
            if r.is_empty() {
                r.resize(FAST, (0, 0, 0));
            }
            r[slot] = (at, text.len(), id);
        });
        Name(id)
    }

    fn global(text: &str) -> (u32, &'static str) {
        {
            let t = table().read().unwrap();
            if let Some((&k, &id)) = t.ids.get_key_value(text) {
                return (id, k);
            }
        }
        let mut t = table().write().unwrap();
        if let Some((&k, &id)) = t.ids.get_key_value(text) {
            return (id, k);
        }
        let leaked: &'static str = Box::leak(text.to_owned().into_boxed_str());
        let id = t.texts.len() as u32;
        t.texts.push(leaked);
        t.ids.insert(leaked, id);
        (id, leaked)
    }

    pub fn new_global(text: &str) -> Name {
        if let Some(id) = IDS.with(|m| m.borrow().get(text).copied()) {
            // Ensure id is a global id (< LOCAL_BASE)
            if id < LOCAL_BASE { return Name(id); }
        }
        if let Some(&id) = table().read().unwrap().ids.get(text) {
            IDS.with(|m| m.borrow_mut().insert(leaked_static(text), id));
            return Name(id);
        }
        let (id, leaked) = Name::global(text);
        IDS.with(|m| m.borrow_mut().insert(leaked, id));
        Name(id)
    }

    pub fn enable_local_dynamic(on: bool) {
        LOCAL_ENABLE.with(|c| c.set(on));
    }

    pub fn preload_global(texts: &[&str]) {
        {
            let t = table().read().unwrap();
            if texts.iter().all(|x| t.ids.contains_key(*x)) { return; }
        }
        let mut t = table().write().unwrap();
        for &s in texts {
            if !t.ids.contains_key(s) {
                let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
                let id = t.texts.len() as u32;
                t.texts.push(leaked);
                t.ids.insert(leaked, id);
            }
        }
    }

    pub fn sync_local_and_freeze_global() {
        let t = table().read().unwrap();
        IDS.with(|m| {
            let mut m = m.borrow_mut();
            m.reserve(t.texts.len());
            for (i, &txt) in t.texts.iter().enumerate() {
                m.entry(txt).or_insert(i as u32);
            }
        });
        TEXTS.with(|v| {
            let mut v = v.borrow_mut();
            v.clear();
            v.extend_from_slice(&t.texts);
        });
    }

    pub fn as_str(self) -> &'static str {
        let i = self.0 as usize;
        if i < LOCAL_BASE as usize {
            let fast = TEXTS.with(|v| {
                let v = v.borrow();
                v.get(i).copied()
            });
            if let Some(s) = fast { return s; }
        }
        if i >= LOCAL_BASE as usize {
            return LOCAL_TEXTS.with(|v| v.borrow()[i - LOCAL_BASE as usize]);
        }
        if TEXTS.with(|v| i >= v.borrow().len()) {
            return table().read().unwrap().texts[i];
        }
        if let Some(s) = TEXTS.with(|v| v.borrow().get(i).copied()) {
            return s;
        }
        let t = table().read().unwrap();
        let s = t.texts[i];
        TEXTS.with(|v| {
            let mut v = v.borrow_mut();
            let have = v.len();
            v.extend_from_slice(&t.texts[have..]);
        });
        s
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for Name {
    fn from(s: &str) -> Name {
        Name::new(s)
    }
}

fn leaked_static(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}
