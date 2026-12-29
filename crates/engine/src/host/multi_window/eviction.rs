//! Background script eviction controller.
//!
//! Defaults to [`ScriptEvictionPolicy::Never`]: only tiered `trim_memory` cache
//! reclamation and explicit [`SurfaceHandle::evict_script`](embedder::SurfaceHandle::evict_script)
//! destroy scripts. When configured with [`ScriptEvictionPolicy::Lru`], tracks
//! background/detached script contexts in LRU order and selects victims on
//! `Critical` pressure or when background context count exceeds the budget.

use std::collections::VecDeque;
use std::sync::Mutex;

use embedder::{ScriptContextId, ScriptEvictionPolicy};

/// Tracks background/detached `ScriptContextId`s for optional LRU eviction.
pub struct EvictionController {
    policy: ScriptEvictionPolicy,
    background_lru: Mutex<VecDeque<ScriptContextId>>,
}

impl EvictionController {
    pub fn new(policy: ScriptEvictionPolicy) -> Self {
        Self {
            policy,
            background_lru: Mutex::new(VecDeque::new()),
        }
    }

    pub fn policy(&self) -> ScriptEvictionPolicy {
        self.policy
    }

    /// Marks `id` as actively visible/foreground so it is ineligible for background LRU eviction.
    pub fn mark_foreground(&self, id: ScriptContextId) {
        let mut lru = self
            .background_lru
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        lru.retain(|&existing| existing != id);
    }

    /// Marks `id` as backgrounded or detached (most-recently-used at the back).
    pub fn mark_background(&self, id: ScriptContextId) {
        let mut lru = self
            .background_lru
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        lru.retain(|&existing| existing != id);
        lru.push_back(id);
    }

    /// Removes `id` after explicit eviction or close.
    pub fn remove(&self, id: ScriptContextId) {
        let mut lru = self
            .background_lru
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        lru.retain(|&existing| existing != id);
    }

    pub fn background_count(&self) -> usize {
        self.background_lru
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }

    /// Selects least-recently-used background scripts to evict according to `policy`.
    ///
    /// When `force_pressure` is `true` (e.g. `MemoryPressureLevel::Critical` under `Lru`),
    /// evicts down to `max_background_contexts` (or at least 1 oldest background script when
    /// `max_background_contexts == 0`). Under `ScriptEvictionPolicy::Never`, always returns empty.
    pub fn select_victims(&self, force_pressure: bool) -> Vec<ScriptContextId> {
        let ScriptEvictionPolicy::Lru {
            max_background_contexts,
        } = self.policy
        else {
            return Vec::new();
        };
        let mut lru = self
            .background_lru
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut victims = Vec::new();
        while lru.len() > max_background_contexts {
            if let Some(oldest) = lru.pop_front() {
                victims.push(oldest);
            }
        }
        if force_pressure
            && victims.is_empty()
            && max_background_contexts == 0
            && let Some(oldest) = lru.pop_front()
        {
            victims.push(oldest);
        }
        victims
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_policy_never_selects_victims() {
        let ctrl = EvictionController::new(ScriptEvictionPolicy::Never);
        let s1 = ScriptContextId::fresh();
        let s2 = ScriptContextId::fresh();
        ctrl.mark_background(s1);
        ctrl.mark_background(s2);
        assert!(ctrl.select_victims(false).is_empty());
        assert!(ctrl.select_victims(true).is_empty());
    }

    #[test]
    fn lru_policy_evicts_oldest_background_contexts_and_spares_foreground() {
        let ctrl = EvictionController::new(ScriptEvictionPolicy::Lru {
            max_background_contexts: 1,
        });
        let s1 = ScriptContextId::fresh();
        let s2 = ScriptContextId::fresh();
        let s3 = ScriptContextId::fresh();

        ctrl.mark_background(s1);
        ctrl.mark_background(s2);
        ctrl.mark_background(s3);
        // Touching s1 back to foreground spares it from eviction.
        ctrl.mark_foreground(s1);

        let victims = ctrl.select_victims(true);
        assert_eq!(victims, vec![s2]);
        assert_eq!(ctrl.background_count(), 1);
    }
}
