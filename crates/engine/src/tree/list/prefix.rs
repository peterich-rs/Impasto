//! Fenwick prefix of row heights. Index 0 of the tree is unused.
//! `sum(k)` is the first `k` heights.

/// Largest power of two that is `<= n`. Zero when `n` is zero.
pub fn highest_power_of_two(n: usize) -> usize {
    n.checked_ilog2().map_or(0, |shift| 1 << shift)
}

#[derive(Clone, Debug, Default)]
pub struct PrefixHeights {
    len: usize,
    estimate: f32,
    trailing_gap: f32,
    values: Vec<f32>,
    // Keep prefix sums in f64 so large cumulative scroll offsets never mask small rows.
    tree: Vec<f64>,
}

impl PrefixHeights {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn height_at(&self, index: usize) -> f32 {
        if index < self.len && self.values.is_empty() {
            return if index + 1 == self.len {
                self.estimate - self.trailing_gap
            } else {
                self.estimate
            };
        }
        self.values.get(index).copied().unwrap_or(0.0)
    }

    #[cfg(test)]
    pub fn rebuild(&mut self, heights: &[f32]) {
        self.rebuild_from(heights.iter().copied());
    }

    pub(super) fn rebuild_from(&mut self, heights: impl ExactSizeIterator<Item = f32>) {
        self.len = heights.len();
        self.trailing_gap = 0.0;
        self.values.clear();
        self.values.extend(heights);
        self.reindex();
    }

    pub(super) fn reset_estimate(&mut self, count: usize, estimate: f32) {
        self.reset_estimate_with_gap(count, estimate, 0.0);
    }

    pub(super) fn reset_estimate_with_gap(&mut self, count: usize, estimate: f32, gap: f32) {
        self.len = count;
        self.estimate = estimate;
        self.trailing_gap = gap;
        self.values.clear();
        self.tree.clear();
    }

    pub(super) fn rebuild_estimated(
        &mut self,
        count: usize,
        estimate: f32,
        measured: impl Iterator<Item = (usize, f32)>,
    ) {
        self.reset_estimate(count, estimate);
        let mut deviations = measured
            .filter(|&(_, extent)| extent != estimate)
            .peekable();
        if deviations.peek().is_some() {
            self.values.resize(count, estimate);
            for (index, extent) in deviations {
                self.values[index] = extent;
            }
            self.reindex();
        }
    }

    pub(super) fn is_uniform(&self) -> bool {
        self.values.is_empty()
    }

    /// Append estimated rows without rebuilding the measured part of the Fenwick tree.
    pub(super) fn extend_estimated(&mut self, count: usize) {
        debug_assert!(count >= self.len);
        if !self.is_uniform() {
            self.values.resize(count, self.estimate);
            for index in self.len + 1..=count {
                let start = index - index.isolate_lowest_one();
                let block = self.sum_f64(index - 1) - self.sum_f64(start);
                self.tree.push(block + f64::from(self.estimate));
            }
        }
        self.len = count;
    }

    fn reindex(&mut self) {
        self.tree.clear();
        let count = self.values.len();
        self.tree.reserve(count + 1);
        self.tree.push(0.0);
        self.tree
            .extend(self.values.iter().map(|&height| f64::from(height)));
        for even in (2..=count).step_by(2) {
            // The odd entry always has the adjacent even entry as its parent.
            self.tree[even] += self.tree[even - 1];
            let parent = even + even.isolate_lowest_one();
            if parent <= count {
                self.tree[parent] += self.tree[even];
            }
        }
    }

    /// Point-update the height at `index` by `delta`.
    pub fn add(&mut self, index: usize, delta: f32) {
        if index >= self.len || delta == 0.0 {
            return;
        }
        if self.values.is_empty() {
            self.values.resize(self.len, self.estimate);
            if self.trailing_gap != 0.0
                && let Some(last) = self.values.last_mut()
            {
                *last -= self.trailing_gap;
            }
            self.trailing_gap = 0.0;
            self.reindex();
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
    #[allow(
        clippy::cast_precision_loss,
        reason = "a list length is bounded by u32, representable exactly in f64"
    )]
    pub(super) fn sum_f64(&self, mut k: usize) -> f64 {
        if self.values.is_empty() {
            let clamped = k.min(self.len);
            if clamped == 0 {
                return 0.0;
            }
            let base = f64::from(self.estimate) * clamped as f64;
            return if clamped == self.len {
                base - f64::from(self.trailing_gap)
            } else {
                base
            };
        }
        let mut total = 0.0f64;
        while k > 0 {
            total += self.prefix_block(k);
            k -= k.isolate_lowest_one();
        }
        total
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "a list length is bounded by u32, representable exactly in f64"
    )]
    fn prefix_block(&self, index: usize) -> f64 {
        if self.values.is_empty() && index <= self.len {
            f64::from(self.estimate) * index.isolate_lowest_one() as f64
        } else {
            self.tree.get(index).copied().unwrap_or(0.0)
        }
    }

    pub(super) fn total_f64(&self) -> f64 {
        self.sum_f64(self.len)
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
        self.sum(self.len)
    }

    /// Largest `i` in `0..=len` whose prefix is `<= target`.
    /// An offset past the total height returns `len`.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "uniform index is bounded by self.len"
    )]
    pub(super) fn find_index_f64(&self, target: f64) -> usize {
        if self.values.is_empty() {
            if self.len == 0 || target < 0.0 {
                return 0;
            }
            if self.total_f64() <= target {
                return self.len;
            }
            if self.estimate <= 0.0 {
                return 0;
            }
            let mut idx = ((target / f64::from(self.estimate)).floor() as usize).min(self.len - 1);
            while idx < self.len && self.sum_f64(idx + 1) <= target {
                idx += 1;
            }
            while idx > 0 && self.sum_f64(idx) > target {
                idx -= 1;
            }
            return idx;
        }
        let mut index = 0usize;
        let mut bit = highest_power_of_two(self.len);
        let mut acc = 0.0f64;
        while bit != 0 {
            let next = index + bit;
            let node = self.prefix_block(next);
            if next <= self.len && acc + node <= target {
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
