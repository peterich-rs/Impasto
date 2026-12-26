//! Bounded two-generation cache map that avoids full-wipe capacity cliffs.

use std::borrow::Borrow;
use std::hash::Hash;

use rustc_hash::FxHashMap;

/// Bounded two-generation map (`hot` + `cold`, each capped at `HALF_CAP`).
///
/// Lookups check `hot` first; hits in `cold` promote the entry into `hot`.
/// When `hot` reaches `HALF_CAP`, `hot` is demoted to `cold` (replacing the prior
/// `cold` generation) and `hot` is cleared while retaining capacity. Frequently
/// accessed entries are continuously promoted and survive capacity rotation without
/// a full-wipe cliff.
#[derive(Debug)]
pub(crate) struct TwoGenMap<K, V, const HALF_CAP: usize = 2048> {
    hot: FxHashMap<K, V>,
    cold: FxHashMap<K, V>,
}

impl<K, V, const HALF_CAP: usize> Default for TwoGenMap<K, V, HALF_CAP> {
    fn default() -> Self {
        Self {
            hot: FxHashMap::default(),
            cold: FxHashMap::default(),
        }
    }
}

impl<K: Eq + Hash, V, const HALF_CAP: usize> TwoGenMap<K, V, HALF_CAP> {
    /// Looks up `k`, promoting it from `cold` into `hot` on a cold-generation hit.
    pub(crate) fn get<Q>(&mut self, k: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        if self.hot.contains_key(k) {
            return self.hot.get(k);
        }
        let (key, value) = self.cold.remove_entry(k)?;
        if self.hot.len() >= HALF_CAP {
            self.rotate();
        }
        self.hot.insert(key, value);
        self.hot.get(k)
    }

    /// Looks up `(key, value)` for `k`, promoting it from `cold` into `hot` on a hit.
    pub(crate) fn get_key_value<Q>(&mut self, k: &Q) -> Option<(&K, &V)>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        if self.hot.contains_key(k) {
            return self.hot.get_key_value(k);
        }
        let (key, value) = self.cold.remove_entry(k)?;
        if self.hot.len() >= HALF_CAP {
            self.rotate();
        }
        self.hot.insert(key, value);
        self.hot.get_key_value(k)
    }

    /// Inserts `(k, v)` into `hot`, rotating generations if `hot` is at capacity.
    pub(crate) fn insert(&mut self, k: K, v: V) {
        if let Some(slot) = self.hot.get_mut(&k) {
            *slot = v;
            return;
        }
        self.cold.remove(&k);
        if self.hot.len() >= HALF_CAP {
            self.rotate();
        }
        self.hot.insert(k, v);
    }

    /// Retains entries matching `f` across both generations.
    pub(crate) fn retain(&mut self, mut f: impl FnMut(&K, &mut V) -> bool) {
        self.hot.retain(&mut f);
        self.cold.retain(f);
    }

    /// Clears both generations while preserving allocated table capacity.
    pub(crate) fn clear(&mut self) {
        self.hot.clear();
        self.cold.clear();
    }

    /// Total cached entries across `hot` and `cold` (at most `2 * HALF_CAP`).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.hot.len() + self.cold.len()
    }

    /// Whether both generations are empty.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.hot.is_empty() && self.cold.is_empty()
    }

    #[inline]
    fn rotate(&mut self) {
        std::mem::swap(&mut self.hot, &mut self.cold);
        self.hot.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::TwoGenMap;

    #[test]
    fn hot_entries_survive_rotation_across_capacity_without_full_wipe() {
        let mut map: TwoGenMap<u32, u32, 2048> = TwoGenMap::default();
        // Seed 64 hot entries.
        for k in 0..64 {
            map.insert(k, k * 10);
        }
        // Stream 4,200 distinct cold keys while periodically touching the 64 hot entries.
        for i in 0..4_200u32 {
            map.insert(10_000 + i, i);
            if i % 1024 == 0 {
                for k in 0..64 {
                    assert_eq!(map.get(&k), Some(&(k * 10)));
                }
            }
        }
        // Capacity stays bounded at <= 2 * HALF_CAP (4096), and every hot entry survived!
        assert!(map.len() <= 4096);
        for k in 0..64 {
            assert_eq!(map.get(&k), Some(&(k * 10)), "hot key {k} was evicted");
        }
    }

    #[test]
    fn retain_and_clear_apply_to_both_generations() {
        let mut map: TwoGenMap<u32, u32, 4> = TwoGenMap::default();
        for k in 0..6 {
            map.insert(k, k);
        }
        assert_eq!(map.len(), 6);
        map.retain(|k, _| k % 2 == 0);
        assert_eq!(map.len(), 3);
        assert_eq!(map.get(&0), Some(&0));
        assert_eq!(map.get(&1), None);
        assert_eq!(map.get(&4), Some(&4));
        map.clear();
        assert_eq!(map.len(), 0);
    }
}
