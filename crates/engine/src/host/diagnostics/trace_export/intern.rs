//! Perfetto incremental string, category, annotation, and source-location interning tables.

use std::collections::HashMap;

use crate::host::diagnostics::pftrace::{
    DebugAnnotationName, EventCategory, EventName, InternedData, SourceLocation,
};

pub(super) struct InternTable {
    categories: HashMap<String, u64>,
    names: HashMap<String, u64>,
    annotations: HashMap<String, u64>,
    locations: HashMap<(String, String, u32), u64>,
    pending: InternedData,
}

impl InternTable {
    pub(super) fn new() -> Self {
        Self {
            categories: HashMap::new(),
            names: HashMap::new(),
            annotations: HashMap::new(),
            locations: HashMap::new(),
            pending: InternedData::default(),
        }
    }

    pub(super) fn category(&mut self, name: &str) -> u64 {
        if let Some(&iid) = self.categories.get(name) {
            return iid;
        }
        let iid = (self.categories.len() + 1) as u64;
        self.categories.insert(name.to_owned(), iid);
        self.pending.event_categories.push(EventCategory {
            iid: Some(iid),
            name: Some(name.to_owned()),
        });
        iid
    }

    pub(super) fn name(&mut self, name: &str) -> u64 {
        if let Some(&iid) = self.names.get(name) {
            return iid;
        }
        let iid = (self.names.len() + 1) as u64;
        self.names.insert(name.to_owned(), iid);
        self.pending.event_names.push(EventName {
            iid: Some(iid),
            name: Some(name.to_owned()),
        });
        iid
    }

    pub(super) fn annotation(&mut self, name: &str) -> u64 {
        if let Some(&iid) = self.annotations.get(name) {
            return iid;
        }
        let iid = (self.annotations.len() + 1) as u64;
        self.annotations.insert(name.to_owned(), iid);
        self.pending
            .debug_annotation_names
            .push(DebugAnnotationName {
                iid: Some(iid),
                name: Some(name.to_owned()),
            });
        iid
    }

    pub(super) fn source_location(&mut self, file: &str, function: &str, line: u32) -> u64 {
        let key = (file.to_owned(), function.to_owned(), line);
        if let Some(&iid) = self.locations.get(&key) {
            return iid;
        }
        let iid = (self.locations.len() + 1) as u64;
        self.locations.insert(key, iid);
        self.pending.source_locations.push(SourceLocation {
            iid: Some(iid),
            file_name: Some(file.to_owned()),
            function_name: Some(function.to_owned()),
            line_number: Some(line),
        });
        iid
    }

    pub(super) fn take_pending(&mut self) -> Option<InternedData> {
        if self.pending.event_categories.is_empty()
            && self.pending.event_names.is_empty()
            && self.pending.debug_annotation_names.is_empty()
            && self.pending.source_locations.is_empty()
        {
            return None;
        }
        Some(std::mem::take(&mut self.pending))
    }
}
