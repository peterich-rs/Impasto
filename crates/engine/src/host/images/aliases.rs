//! Reverse lookups used to wake a window when a provider-owned texture changes.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct AliasIndex {
    targets: HashMap<Arc<str>, Arc<str>>,
    sources: HashMap<Arc<str>, HashSet<Arc<str>>>,
}

impl AliasIndex {
    pub(crate) fn bind(&mut self, source: Arc<str>, target: Arc<str>) {
        self.remove(&source);
        self.targets
            .insert(Arc::clone(&source), Arc::clone(&target));
        self.sources.entry(target).or_default().insert(source);
    }

    pub(crate) fn remove(&mut self, source: &str) {
        if let Some(target) = self.targets.remove(source)
            && let Some(uris) = self.sources.get_mut(&target)
        {
            uris.remove(source);
            if uris.is_empty() {
                self.sources.remove(&target);
            }
        }
    }

    pub(crate) fn sources(&self, target: &str) -> impl Iterator<Item = &Arc<str>> {
        self.sources.get(target).into_iter().flatten()
    }

    pub(crate) fn sources_snapshot(&self, target: &str) -> Vec<Arc<str>> {
        self.sources(target).cloned().collect()
    }

    pub(crate) fn target(&self, source: &str) -> Option<&str> {
        self.targets.get(source).map(AsRef::as_ref)
    }
}
