//! Key diffing and engine driver diff application for `<List>`.

use std::collections::VecDeque;

use impasto::ui::tree::list::{DriverId, ListDiff};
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
    let u32 = impasto::ui::cast::u32_from_usize;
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

#[inline]
fn projection_len(proj: Option<&[u32]>, raw_len: u32) -> usize {
    match proj {
        Some(slice) => slice.len(),
        None => raw_len as usize,
    }
}

#[inline]
fn projection_at(proj: Option<&[u32]>, index: usize) -> u32 {
    match proj {
        Some(slice) => slice[index],
        None => impasto::ui::cast::u32_from_usize(index),
    }
}

/// Diffs two strictly ascending raw-index projections (`None` = identity `0..raw_len`).
/// Uses linear two-pointer matching with zero hash maps or key allocations so surviving rows
/// preserve their mounted `SlotCell` and DOM subtrees across filter transitions.
pub(super) fn diff_sorted_projection(
    old_proj: Option<&[u32]>,
    old_raw_len: u32,
    new_proj: Option<&[u32]>,
    new_raw_len: u32,
) -> Option<ListDiff> {
    let old_len = projection_len(old_proj, old_raw_len);
    let new_len = projection_len(new_proj, new_raw_len);

    let common_min = old_len.min(new_len);
    let mut prefix = 0;
    while prefix < common_min && projection_at(old_proj, prefix) == projection_at(new_proj, prefix)
    {
        prefix += 1;
    }
    if prefix == old_len && prefix == new_len {
        return None;
    }

    let mut suffix = 0;
    let rem_min = (old_len - prefix).min(new_len - prefix);
    while suffix < rem_min
        && projection_at(old_proj, old_len - 1 - suffix)
            == projection_at(new_proj, new_len - 1 - suffix)
    {
        suffix += 1;
    }
    let old_end = old_len - suffix;
    let new_end = new_len - suffix;
    let u32 = impasto::ui::cast::u32_from_usize;
    let splice = ListDiff::Splice {
        at: u32(prefix),
        removed: u32(old_end - prefix),
        added: u32(new_end - prefix),
        new_len: u32(new_len),
    };
    if old_end == prefix || new_end == prefix {
        return Some(splice);
    }

    let mut old_indices = Vec::with_capacity(new_len);
    old_indices.extend(0..u32(prefix));
    let mut oi = prefix;
    let mut ni = prefix;
    let mut any_reused = false;
    while ni < new_end {
        let nv = projection_at(new_proj, ni);
        while oi < old_end && projection_at(old_proj, oi) < nv {
            oi += 1;
        }
        if oi < old_end && projection_at(old_proj, oi) == nv {
            old_indices.push(u32(oi));
            any_reused = true;
            oi += 1;
        } else {
            old_indices.push(u32::MAX);
        }
        ni += 1;
    }
    if !any_reused {
        return Some(splice);
    }
    old_indices.extend(u32(old_end)..u32(old_len));
    Some(ListDiff::Map { old_indices })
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
