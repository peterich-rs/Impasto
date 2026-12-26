//! Bounded O(1) slot-index doubly linked LRU cache shared across raster caches.

use std::borrow::Borrow;
use std::hash::Hash;

use rustc_hash::FxHashMap;

const LRU_NONE: usize = usize::MAX;

struct LruNode<K, V> {
    key: Option<K>,
    prev: usize,
    next: usize,
    bytes: usize,
    entry: Option<V>,
}

/// O(1) slot-index doubly linked LRU cache with entry-count and byte budgets.
pub(crate) struct IndexedLru<K, V> {
    map: FxHashMap<K, usize>,
    slots: Vec<LruNode<K, V>>,
    free: Vec<usize>,
    head: usize,
    tail: usize,
    max_entries: usize,
    max_bytes: usize,
    bytes: usize,
}

impl<K: Eq + Hash + Clone, V> IndexedLru<K, V> {
    pub(crate) fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            map: FxHashMap::default(),
            slots: Vec::new(),
            free: Vec::new(),
            head: LRU_NONE,
            tail: LRU_NONE,
            max_entries,
            max_bytes,
            bytes: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.map.contains_key(key)
    }

    pub(crate) fn clear(&mut self) -> usize {
        let count = self.map.len();
        self.map.clear();
        self.slots.clear();
        self.free.clear();
        self.head = LRU_NONE;
        self.tail = LRU_NONE;
        self.bytes = 0;
        count
    }

    fn unlink(&mut self, idx: usize) {
        let prev = self.slots[idx].prev;
        let next = self.slots[idx].next;
        if prev != LRU_NONE {
            self.slots[prev].next = next;
        } else {
            self.head = next;
        }
        if next != LRU_NONE {
            self.slots[next].prev = prev;
        } else {
            self.tail = prev;
        }
        self.slots[idx].prev = LRU_NONE;
        self.slots[idx].next = LRU_NONE;
    }

    fn push_front(&mut self, idx: usize) {
        self.slots[idx].prev = LRU_NONE;
        self.slots[idx].next = self.head;
        if self.head != LRU_NONE {
            self.slots[self.head].prev = idx;
        } else {
            self.tail = idx;
        }
        self.head = idx;
    }

    fn promote(&mut self, idx: usize) {
        if self.head == idx {
            return;
        }
        self.unlink(idx);
        self.push_front(idx);
    }

    pub(crate) fn peek<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let &idx = self.map.get(key)?;
        self.slots[idx].entry.as_ref()
    }

    pub(crate) fn get<Q>(&mut self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let &idx = self.map.get(key)?;
        self.promote(idx);
        self.slots[idx].entry.as_ref()
    }

    pub(crate) fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let &idx = self.map.get(key)?;
        self.promote(idx);
        self.slots[idx].entry.as_mut()
    }

    pub(crate) fn touch<Q>(&mut self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let Some(&idx) = self.map.get(key) else {
            return false;
        };
        self.promote(idx);
        true
    }

    pub(crate) fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let idx = self.map.remove(key)?;
        let old_bytes = self.slots[idx].bytes;
        let _ = self.slots[idx].key.take();
        let entry = self.slots[idx].entry.take();
        self.unlink(idx);
        self.bytes = self.bytes.saturating_sub(old_bytes);
        self.free.push(idx);
        entry
    }

    pub(crate) fn retain(&mut self, f: impl FnMut(&K, &mut V) -> bool) {
        self.retain_with_evict(f, |_, _| {});
    }

    pub(crate) fn retain_with_evict(
        &mut self,
        mut f: impl FnMut(&K, &mut V) -> bool,
        mut on_evict: impl FnMut(K, V),
    ) {
        let mut cursor = self.head;
        while cursor != LRU_NONE {
            let next = self.slots[cursor].next;
            let slot = &mut self.slots[cursor];
            let keep = match (slot.key.as_ref(), slot.entry.as_mut()) {
                (Some(k), Some(v)) => f(k, v),
                _ => false,
            };
            if !keep {
                let old_bytes = self.slots[cursor].bytes;
                let old_key = self.slots[cursor].key.take();
                let old_entry = self.slots[cursor].entry.take();
                self.unlink(cursor);
                if let Some(k) = old_key {
                    self.map.remove(&k);
                    self.bytes = self.bytes.saturating_sub(old_bytes);
                    self.free.push(cursor);
                    if let Some(v) = old_entry {
                        on_evict(k, v);
                    }
                } else {
                    self.bytes = self.bytes.saturating_sub(old_bytes);
                    self.free.push(cursor);
                }
            }
            cursor = next;
        }
    }

    fn evict_oldest(&mut self) -> Option<(K, V)> {
        let idx = self.tail;
        if idx == LRU_NONE {
            return None;
        }
        let key = self.slots[idx].key.take()?;
        let old_bytes = self.slots[idx].bytes;
        let entry = self.slots[idx].entry.take();
        self.unlink(idx);
        self.map.remove(&key);
        self.bytes = self.bytes.saturating_sub(old_bytes);
        self.free.push(idx);
        entry.map(|value| (key, value))
    }

    /// Inserts `value` if it fits within entry-count and byte budgets.
    ///
    /// Returns `Some(evicted_count)` when accepted, or `None` if rejected due to budget limits.
    pub(crate) fn insert(
        &mut self,
        key: K,
        value: V,
        entry_bytes: usize,
        mut on_evict: impl FnMut(K, V),
    ) -> Option<u32> {
        if self.max_entries == 0 || entry_bytes > self.max_bytes {
            return None;
        }
        if let Some(idx) = self.map.remove(&key) {
            let old_bytes = self.slots[idx].bytes;
            let old_key = self.slots[idx].key.take();
            let old_entry = self.slots[idx].entry.take();
            self.unlink(idx);
            self.bytes = self.bytes.saturating_sub(old_bytes);
            self.free.push(idx);
            if let (Some(k), Some(old)) = (old_key, old_entry) {
                on_evict(k, old);
            }
        }
        let mut evicted = 0u32;
        while self.map.len() >= self.max_entries
            || self.bytes.saturating_add(entry_bytes) > self.max_bytes
        {
            let Some((old_key, old_value)) = self.evict_oldest() else {
                break;
            };
            on_evict(old_key, old_value);
            evicted = evicted.saturating_add(1);
        }
        let node = LruNode {
            key: Some(key.clone()),
            prev: LRU_NONE,
            next: LRU_NONE,
            bytes: entry_bytes,
            entry: Some(value),
        };
        let idx = if let Some(reused) = self.free.pop() {
            self.slots[reused] = node;
            reused
        } else {
            let idx = self.slots.len();
            self.slots.push(node);
            idx
        };
        self.push_front(idx);
        self.map.insert(key, idx);
        self.bytes = self.bytes.saturating_add(entry_bytes);
        Some(evicted)
    }
}

#[cfg(test)]
mod tests {
    use super::IndexedLru;

    #[test]
    fn evicts_least_recently_used_and_respects_byte_budget() {
        let mut lru = IndexedLru::new(3, 10);
        let mut evicted = Vec::new();
        assert_eq!(lru.insert("a", 1, 4, |k, v| evicted.push((k, v))), Some(0));
        assert_eq!(lru.insert("b", 2, 4, |k, v| evicted.push((k, v))), Some(0));
        // Touch "a" so "b" becomes LRU.
        assert_eq!(lru.get(&"a"), Some(&1));
        // Inserting "c" (4 bytes) exceeds byte budget 10 (4+4+4=12) -> evicts "b".
        assert_eq!(lru.insert("c", 3, 4, |k, v| evicted.push((k, v))), Some(1));
        assert_eq!(evicted, vec![("b", 2)]);
        assert_eq!(lru.bytes(), 8);
        assert_eq!(lru.len(), 2);

        // Retain removes "a" and updates bytes.
        lru.retain(|&k, _| k != "a");
        assert_eq!(lru.len(), 1);
        assert_eq!(lru.bytes(), 4);
        assert_eq!(lru.peek(&"a"), None);
        assert_eq!(lru.peek(&"c"), Some(&3));
    }
}
