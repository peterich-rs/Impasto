//! Key diffing and engine driver diff application for `<List>`.

use std::collections::VecDeque;

use engine::tree::list::{DriverId, ListDiff};
use rustc_hash::FxHashMap;

use super::super::js;
use super::super::*;
use super::bind::{bind_existing, write_slot_index};
use super::state::ItemKey;

pub(super) fn diff_keys(previous: &[ItemKey], next: &[ItemKey]) -> Option<ListDiff> {
    let same = |(left, right): (&ItemKey, &ItemKey)| left.id() == right.id();
    let prefix = previous
        .iter()
        .zip(next)
        .take_while(|&(left, right)| same((left, right)))
        .count();
    if prefix == previous.len() && prefix == next.len() {
        return None;
    }
    let suffix = previous[prefix..]
        .iter()
        .rev()
        .zip(next[prefix..].iter().rev())
        .take_while(|&(left, right)| same((left, right)))
        .count();
    let old_end = previous.len() - suffix;
    let new_end = next.len() - suffix;
    let u32 = engine::cast::u32_from_usize;
    let splice = ListDiff::Splice {
        at: u32(prefix),
        removed: u32(old_end - prefix),
        added: u32(new_end - prefix),
        new_len: u32(next.len()),
    };
    if old_end == prefix || new_end == prefix {
        return Some(splice);
    }
    let mut available = FxHashMap::<_, VecDeque<_>>::default();
    for (index, key) in previous.iter().enumerate().take(old_end).skip(prefix) {
        available.entry(key.id()).or_default().push_back(u32(index));
    }
    let middle: Vec<_> = next[prefix..new_end]
        .iter()
        .map(|key| {
            available
                .get_mut(&key.id())
                .and_then(VecDeque::pop_front)
                .unwrap_or(u32::MAX)
        })
        .collect();
    if middle.iter().all(|&index| index == u32::MAX) {
        return Some(splice);
    }
    Some(ListDiff::Map {
        old_indices: (0..u32(prefix))
            .chain(middle)
            .chain(u32(old_end)..u32(previous.len()))
            .collect(),
    })
}

pub(super) fn apply_driver_diff<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    driver: DriverId,
    diff: ListDiff,
) -> js::Result<()> {
    let shifts = Rc::new(RefCell::new(Vec::new()));
    host.enqueue(Op::ListApplyDiff {
        id: driver,
        diff: Box::new(diff),
        shifts: Rc::clone(&shifts),
    });
    host.commit_pending()
        .map_err(|error| type_error(ctx, &error.to_string()))?;
    for (slot, index) in shifts.take() {
        let type_id = node::with_list(ctx, viewport, |list, _| {
            Ok(list.cell(slot).map_or(0, |c| c.type_id))
        })?
        .unwrap_or(0);
        let existing = bind_existing(viewport, host, ctx, slot, index, type_id)?;
        if let Some((_, signal)) = existing {
            write_slot_index(ctx, viewport, &signal, slot, index)?;
        }
    }
    Ok(())
}
