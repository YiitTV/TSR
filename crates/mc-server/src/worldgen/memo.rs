//! Thread-safe bounded memo cache with per-key once-cells: two threads asking for the same key
//! never compute it twice (the second blocks on the first), and no global lock is held while a
//! value is being computed, so different keys are generated in parallel.

use std::{
    collections::{HashMap, VecDeque},
    hash::Hash,
    sync::{Arc, Mutex, OnceLock},
};

struct State<K, V> {
    map: HashMap<K, Arc<OnceLock<V>>>,
    order: VecDeque<K>,
}

thread_local! {
    /// Cells being computed by the current thread (re-entrant requests compute uncached
    /// instead of deadlocking on their own cell).
    static IN_PROGRESS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct Pop;

impl Drop for Pop {
    fn drop(&mut self) {
        IN_PROGRESS.with(|v| {
            v.borrow_mut().pop();
        });
    }
}

pub struct Memo<K, V> {
    state: Mutex<Option<State<K, V>>>,
    capacity: usize,
}

impl<K: Hash + Eq + Clone, V: Clone> Memo<K, V> {
    pub const fn new(capacity: usize) -> Self {
        Self { state: Mutex::new(None), capacity }
    }

    /// The cached value, computing it with `f` on a miss. `f` must not request the same key
    /// of the same memo again (it would deadlock); requesting other keys / memos is fine.
    pub fn get_or_init(&self, key: K, f: impl FnOnce() -> V) -> V {
        let cell = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let st = guard.get_or_insert_with(|| State { map: HashMap::new(), order: VecDeque::new() });
            match st.map.get(&key) {
                Some(cell) => cell.clone(),
                None => {
                    let cell = Arc::new(OnceLock::new());
                    st.map.insert(key.clone(), cell.clone());
                    st.order.push_back(key);
                    // Evict the oldest finished entries only (never one being computed).
                    let mut tries = st.order.len();
                    while st.order.len() > self.capacity && tries > 0 {
                        tries -= 1;
                        let Some(old) = st.order.pop_front() else { break };
                        if st.map.get(&old).is_some_and(|c| c.get().is_none()) {
                            st.order.push_back(old);
                        } else {
                            st.map.remove(&old);
                        }
                    }
                    cell
                }
            }
        };
        let ptr = Arc::as_ptr(&cell) as usize;
        if cell.get().is_none() && IN_PROGRESS.with(|v| v.borrow().contains(&ptr)) {
            if std::env::var_os("MEMO_DEBUG").is_some() { eprintln!("memo reentry {} {}", std::any::type_name::<K>(), std::any::type_name::<V>()); eprintln!("{}", std::backtrace::Backtrace::force_capture()); }
            return f();
        }
        cell.get_or_init(|| {
            IN_PROGRESS.with(|v| v.borrow_mut().push(ptr));
            let _pop = Pop;
            f()
        })
        .clone()
    }

    /// The cached value if it is already computed.
    pub fn peek(&self, key: &K) -> Option<V> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref()?.map.get(key)?.get().cloned()
    }
}

/// Shared memo for results that depend on the active world's generation seed.
pub(crate) struct SeededMemo<K, V>(Memo<(i64, K), V>);

impl<K: Hash + Eq + Clone, V: Clone> SeededMemo<K, V> {
    pub const fn new(capacity: usize) -> Self {
        Self(Memo::new(capacity))
    }

    pub fn get_or_init(&self, key: K, f: impl FnOnce() -> V) -> V {
        self.0.get_or_init((super::seed(), key), f)
    }

    pub fn peek(&self, key: &K) -> Option<V> {
        self.0.peek(&(super::seed(), key.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn computes_each_key_once_across_threads() {
        static MEMO: Memo<i32, Arc<i32>> = Memo::new(4);
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let v = MEMO.get_or_init(7, || {
                        CALLS.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(30));
                        Arc::new(49)
                    });
                    assert_eq!(*v, 49);
                });
            }
        });
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        for k in 0..10 {
            MEMO.get_or_init(100 + k, || Arc::new(k));
        }
        assert!(MEMO.peek(&7).is_none(), "oldest entry evicted");
    }
}
