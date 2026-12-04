//! Fenwick prefix of row heights. Index 0 of the tree is unused.
//! `sum(k)` is the first `k` heights.

/// Largest power of two that is `<= n`. Zero when `n` is zero.
pub fn highest_power_of_two(n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    let mut bit = 1usize;
    while bit.saturating_mul(2) <= n {
        bit = bit.saturating_mul(2);
    }
    bit
}

#[derive(Clone, Debug, Default)]
pub struct PrefixHeights {
    values: Vec<f32>,
    // Keep prefix sums in f64 so large cumulative scroll offsets never mask small rows.
    tree: Vec<f64>,
}

impl PrefixHeights {
    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn height_at(&self, index: usize) -> f32 {
        self.values.get(index).copied().unwrap_or(0.0)
    }

    pub fn rebuild(&mut self, heights: &[f32]) {
        self.values.clear();
        self.values.extend_from_slice(heights);
        self.reindex();
    }

    fn reindex(&mut self) {
        self.tree.clear();
        let count = self.values.len();
        self.tree.reserve(count + 1);
        self.tree.push(0.0);
        self.tree
            .extend(self.values.iter().map(|&height| f64::from(height)));
        for i in 1..=count {
            let parent = i + i.isolate_lowest_one();
            if parent <= count {
                self.tree[parent] += self.tree[i];
            }
        }
    }

    /// Point-update the height at `index` by `delta`.
    pub fn add(&mut self, index: usize, delta: f32) {
        if index >= self.values.len() || delta == 0.0 {
            return;
        }
        let previous = self.values[index];
        self.values[index] += delta;
        let tree_delta = f64::from(self.values[index]) - f64::from(previous);
        if tree_delta != 0.0 {
            self.add_delta(index, tree_delta);
        }
    }

    fn add_delta(&mut self, index: usize, delta: f64) {
        let mut cursor = index + 1;
        while cursor < self.tree.len() {
            self.tree[cursor] += delta;
            cursor += cursor.isolate_lowest_one();
        }
    }

    /// Sum of the first `k` items in `f64`. `k` counts from 1.
    pub(super) fn sum_f64(&self, mut k: usize) -> f64 {
        let mut total = 0.0f64;
        while k > 0 {
            total += self.tree.get(k).copied().unwrap_or(0.0);
            k -= k.isolate_lowest_one();
        }
        total
    }

    pub(super) fn total_f64(&self) -> f64 {
        self.sum_f64(self.values.len())
    }

    /// Sum of the first `k` items. `k` counts from 1.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "prefix sums are computed in f64 and returned in f32 layout coordinates"
    )]
    pub fn sum(&self, k: usize) -> f32 {
        self.sum_f64(k) as f32
    }

    pub fn item_start(&self, index: usize) -> f32 {
        self.sum(index)
    }

    pub fn total(&self) -> f32 {
        self.sum(self.values.len())
    }

    /// Largest `i` in `0..=len` whose prefix is `<= target`.
    /// An offset past the total height returns `len`.
    pub(super) fn find_index_f64(&self, target: f64) -> usize {
        let mut index = 0usize;
        let mut bit = highest_power_of_two(self.values.len());
        let mut acc = 0.0f64;
        while bit != 0 {
            let next = index + bit;
            let node = self.tree.get(next).copied().unwrap_or(0.0);
            if next <= self.values.len() && acc + node <= target {
                index = next;
                acc += node;
            }
            bit /= 2;
        }
        index
    }

    /// Largest `i` in `0..=len` whose prefix is `<= target`.
    /// An offset past the total height returns `len`.
    pub fn find_index(&self, target: f32) -> usize {
        self.find_index_f64(f64::from(target))
    }
}
