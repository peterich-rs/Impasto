//! Cross-list and per-type cell pool for `<List>`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use impasto::ui::tree::list::ListAxis;
use rustc_hash::FxHashMap;

use super::super::js::{self, Ctx, FromJs, IntoJs, Object, Value};
use super::super::kernel::{ClassBuilder, ClassToken, EdgeSlot, InstanceHandle};
use super::super::*;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum PoolTypeKey {
    Default,
    Str(String),
    Number(u64),
    BigInt(String),
}

pub(super) struct PooledCell {
    pub(super) root: reactive::Owner,
    pub(super) viewport_id: Rc<Cell<impasto::ui::NodeId>>,
    pub(super) index_signal: EdgeSlot,
    pub(super) version_signal: EdgeSlot,
    pub(super) node_val: EdgeSlot,
    pub(super) node: impasto::ui::NodeId,
}

pub(super) struct AdoptedCell<'js> {
    pub(super) root: reactive::Owner,
    pub(super) viewport_id: Rc<Cell<impasto::ui::NodeId>>,
    pub(super) index_signal: Value<'js>,
    pub(super) version_signal: Value<'js>,
    pub(super) node: impasto::ui::NodeId,
}

pub(super) struct ListPoolData {
    max_per_type: u16,
    owner: Option<reactive::Owner>,
    disposed: Cell<bool>,
    buckets: RefCell<FxHashMap<(PoolTypeKey, ListAxis), Vec<PooledCell>>>,
}

impl ListPoolData {
    pub(super) fn max_per_type(&self) -> u16 {
        self.max_per_type
    }

    pub(super) fn owner(&self) -> Option<reactive::Owner> {
        self.owner
    }

    pub(super) fn take<'js>(
        &self,
        key: &PoolTypeKey,
        axis: ListAxis,
        ctx: &Ctx<'js>,
        edges: &mut kernel::EdgeMut<'_>,
    ) -> js::Result<Option<AdoptedCell<'js>>> {
        if self.disposed.get() {
            return Ok(None);
        }
        let mut buckets = self.buckets.borrow_mut();
        let Some(bucket) = buckets.get_mut(&(key.clone(), axis)) else {
            return Ok(None);
        };
        while let Some(cell) = bucket.pop() {
            let index_signal = edges.get(ctx, cell.index_signal)?;
            let version_signal = edges.get(ctx, cell.version_signal)?;
            let _node_val = edges.get(ctx, cell.node_val)?;
            edges.remove(ctx, cell.index_signal)?;
            edges.remove(ctx, cell.version_signal)?;
            edges.remove(ctx, cell.node_val)?;
            if reactive::is_owner_live(ctx, cell.root) {
                return Ok(Some(AdoptedCell {
                    root: cell.root,
                    viewport_id: cell.viewport_id,
                    index_signal,
                    version_signal,
                    node: cell.node,
                }));
            }
        }
        Ok(None)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "pools cell handles without intermediate wrapper"
    )]
    pub(super) fn put(
        &self,
        ctx: &Ctx<'_>,
        edges: &mut kernel::EdgeMut<'_>,
        key: PoolTypeKey,
        axis: ListAxis,
        root: reactive::Owner,
        viewport_id: Rc<Cell<impasto::ui::NodeId>>,
        index_val: &Value<'_>,
        version_val: &Value<'_>,
        node_val: &Value<'_>,
        node: impasto::ui::NodeId,
    ) -> js::Result<bool> {
        if self.disposed.get() || !reactive::is_owner_live(ctx, root) {
            return Ok(false);
        }
        if let Some(owner) = self.owner
            && !reactive::is_owner_live(ctx, owner)
        {
            return Ok(false);
        }
        let mut buckets = self.buckets.borrow_mut();
        let bucket = buckets.entry((key, axis)).or_default();
        if bucket.len() >= usize::from(self.max_per_type) {
            return Ok(false);
        }
        let index_signal = edges.push(ctx, index_val)?;
        let version_signal = edges.push(ctx, version_val)?;
        let node_slot = edges.push(ctx, node_val)?;
        bucket.push(PooledCell {
            root,
            viewport_id,
            index_signal,
            version_signal,
            node_val: node_slot,
            node,
        });
        Ok(true)
    }

    /// Inside `instance.borrow_mut`: drains `buckets`, removes all `EdgeSlot`s, returns `Vec<reactive::Owner>`.
    fn drain_owners(
        &self,
        ctx: &Ctx<'_>,
        edges: &mut kernel::EdgeMut<'_>,
    ) -> js::Result<Vec<reactive::Owner>> {
        let drained = std::mem::take(&mut *self.buckets.borrow_mut());
        let mut owners = Vec::new();
        for (_, bucket) in drained {
            for cell in bucket {
                edges.remove(ctx, cell.index_signal)?;
                edges.remove(ctx, cell.version_signal)?;
                edges.remove(ctx, cell.node_val)?;
                owners.push(cell.root);
            }
        }
        Ok(owners)
    }
}

pub(in crate::session::player::vm) fn install(ctx: &Ctx<'_>) -> js::Result<()> {
    ClassBuilder::<ListPoolData>::new("ListPool")
        .method("maxPerType", |ctx, instance, _| {
            instance.borrow(ctx, |pool, _| pool.max_per_type.into_js(ctx))
        })
        .method("clear", |ctx, instance, _| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let owners =
                    instance.borrow_mut(ctx, |pool, edges| pool.drain_owners(ctx, edges))?;
                super::dispose_cells(&host, ctx, owners)?;
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .build(ctx)?;
    Ok(())
}

pub(in crate::session::player::vm) fn create<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    options: Option<Value<'js>>,
) -> js::Result<Value<'js>> {
    let mut max_per_type: u16 = 16;
    if let Some(options) = options
        && !options.is_undefined()
        && !options.is_null()
    {
        let obj = Object::from_js(ctx, options)?;
        if let Some(raw) = obj.get::<_, Option<f64>>("maxPerType")? {
            if !raw.is_finite() || raw < 1.0 {
                return Err(type_error(ctx, "ListPool maxPerType must be >= 1"));
            }
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "clamped to 1..=256"
            )]
            {
                max_per_type = raw.min(256.0) as u16;
            }
        }
    }
    let owner = reactive::owner_handle(ctx)?;
    let token = ClassToken::<ListPoolData>::of(ctx)?;
    let pool = token.instantiate(
        ctx,
        ListPoolData {
            max_per_type,
            owner,
            disposed: Cell::new(false),
            buckets: RefCell::default(),
        },
    )?;
    if owner.is_some() {
        let cleanup = bound_fn(ctx, std::slice::from_ref(&pool), move |ctx, _, _, data| {
            let host = host_from_ctx(ctx)?;
            if let Some(handle) = ClassToken::<ListPoolData>::of(ctx)?.instance(ctx, &data[0]) {
                let owners = handle.borrow_mut(ctx, |pool, edges| {
                    pool.disposed.set(true);
                    pool.drain_owners(ctx, edges)
                })?;
                super::dispose_cells(&host, ctx, owners)?;
            }
            Ok(Value::new_undefined(ctx.clone()))
        })?;
        reactive::on_cleanup(ctx, &cleanup)?;
    }
    let _ = host;
    Ok(pool)
}

pub(super) fn from_value<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> js::Result<Option<InstanceHandle<ListPoolData>>> {
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    let token = ClassToken::<ListPoolData>::of(ctx)?;
    let handle = token
        .instance(ctx, value)
        .ok_or_else(|| type_error(ctx, "expected a ListPool"))?;
    Ok(Some(handle))
}
