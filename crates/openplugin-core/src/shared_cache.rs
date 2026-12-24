//! Large tables that all instances of a plugin share.

use std::sync::{Arc, Mutex, PoisonError, Weak};

/// Tables built once and shared by every instance in the process, for as long as one of them holds
/// them: 40 instances of a plugin with a 2 MB table then use 2 MB, not 80. It lives in a `static`.
///
/// Call [`get_or_build`](Self::get_or_build) in [`Plugin::prepare`](crate::Plugin::prepare), never
/// in `process`: it locks and allocates. The plugin keeps the [`Arc`] and lets it go only in
/// `prepare` or when it is dropped, because the last owner frees the table.
///
/// ```
/// use openplugin_core::SharedCache;
/// use std::sync::Arc;
/// static SINES: SharedCache<Vec<f32>> = SharedCache::new();
/// // The key holds everything the table depends on; here only its length.
/// let table = |len: u64| SINES.get_or_build(len, || (0..len).map(|i| (i as f32).sin()).collect());
/// let (a, b) = (table(1024), table(1024));
/// assert!(Arc::ptr_eq(&a, &b));
/// ```
pub struct SharedCache<T: Send + Sync> {
    entries: Mutex<Vec<(u64, Weak<T>)>>,
}

impl<T: Send + Sync> SharedCache<T> {
    /// An empty cache.
    pub const fn new() -> Self {
        Self { entries: Mutex::new(Vec::new()) }
    }

    /// The table for `key`, built with `make` when no instance holds it. Make the key from
    /// everything the table depends on, such as the bits of the sample rate. Another caller waits
    /// while `make` runs, so a table is never built twice; `make` must not use the same cache.
    pub fn get_or_build(&self, key: u64, make: impl FnOnce() -> T) -> Arc<T> {
        // A panic in `make` leaves the list as it was, so a poisoned lock is safe to take over.
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|(_, table)| table.strong_count() > 0);
        if let Some(table) = entries.iter().find(|(k, _)| *k == key).and_then(|(_, table)| table.upgrade()) {
            return table;
        }
        let table = Arc::new(make());
        entries.push((key, Arc::downgrade(&table)));
        table
    }
}

impl<T: Send + Sync> Default for SharedCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;

    #[test]
    fn one_table_per_key_until_the_last_owner_is_gone() {
        let cache = SharedCache::new();
        let a = cache.get_or_build(1, || vec![1]);
        assert!(Arc::ptr_eq(&a, &cache.get_or_build(1, || vec![2])));
        let other = cache.get_or_build(2, || vec![3]);
        assert!(!Arc::ptr_eq(&a, &other));
        drop(a);
        assert_eq!(*cache.get_or_build(1, || vec![4]), [4], "built again");
        assert_eq!(cache.entries.lock().unwrap().len(), 2, "the dead entry is gone");
    }

    #[test]
    fn two_threads_build_one_table() {
        let (cache, built, start) = (SharedCache::new(), AtomicUsize::new(0), Barrier::new(2));
        let get = || {
            start.wait();
            cache.get_or_build(7, || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                built.fetch_add(1, Ordering::SeqCst)
            })
        };
        let (a, b) = std::thread::scope(|s| {
            let (a, b) = (s.spawn(get), s.spawn(get));
            (a.join().unwrap(), b.join().unwrap())
        });
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(built.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_panic_in_make_leaves_the_cache_usable() {
        let cache = SharedCache::new();
        let kept = cache.get_or_build(1, || 1);
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cache.get_or_build(2, || panic!("make"))));
        assert!(failed.is_err());
        assert!(Arc::ptr_eq(&kept, &cache.get_or_build(1, || 9)));
        assert_eq!(*cache.get_or_build(2, || 2), 2);
    }
}
