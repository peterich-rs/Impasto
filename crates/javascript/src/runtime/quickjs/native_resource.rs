//! Native module resources stay on the runtime owner thread.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use rustc_hash::FxHashMap;

use rquickjs::class::Trace;
use rquickjs::function::{Rest, This};
use rquickjs::object::Property;
use rquickjs::{Class, Ctx, Exception, Function, JsLifetime, Result, Value};

use crate::runtime::resources::next_id;
use impasto::abi::{CancelToken, NativeResource};

use super::codec::{decode_args_with, encode};

#[derive(Default)]
pub(crate) struct ResourceTable {
    entries: RefCell<FxHashMap<u64, Rc<RefCell<Entry>>>>,
    pending_removals: Cell<Vec<u64>>,
}

struct Entry {
    value: Box<dyn NativeResource>,
    cancel: CancelToken,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl ResourceTable {
    pub fn close(&self) {
        let entries = std::mem::take(&mut *self.entries.borrow_mut());
        self.pending_removals.take();
        drop(entries);
    }

    pub fn open<'js>(
        self: &Rc<Self>,
        ctx: &Ctx<'js>,
        cap: usize,
        create: impl FnOnce() -> std::result::Result<Box<dyn NativeResource>, String>,
    ) -> Result<Value<'js>> {
        self.drain_removals();
        if self.entries.borrow().len() >= cap {
            return Err(Exception::throw_range(
                ctx,
                "native resource limit exceeded",
            ));
        }
        let id = next_id()
            .ok_or_else(|| Exception::throw_range(ctx, "native resource IDs exhausted"))?;
        let value = native_call(ctx, create)?;
        let methods = native_call(ctx, || Ok(value.methods()))?;
        let lease = Lease {
            id,
            table: Rc::clone(self),
        };
        let object = Class::instance(ctx.clone(), NativeHandle { lease })?.into_value();
        let properties = object
            .as_object()
            .ok_or_else(|| Exception::throw_type(ctx, "resource is not an object"))?;
        for &name in methods {
            let function = Function::new(
                ctx.clone(),
                move |This(handle): This<Class<'js, NativeHandle>>,
                      ctx: Ctx<'js>,
                      args: Rest<Value<'js>>| {
                    NativeHandle::invoke(handle, ctx, name, args.0)
                },
            )?;
            properties.prop(name, Property::from(function).enumerable())?;
        }
        self.drain_removals();
        self.entries.borrow_mut().insert(
            id,
            Rc::new(RefCell::new(Entry {
                value,
                cancel: CancelToken::default(),
            })),
        );
        Ok(object)
    }

    fn remove(&self, id: u64) {
        let Ok(mut entries) = self.entries.try_borrow_mut() else {
            let mut pending = self.pending_removals.take();
            pending.push(id);
            self.pending_removals.set(pending);
            return;
        };
        let removed = entries.remove(&id);
        drop(entries);
        self.drain_removals();
        drop(removed);
    }

    fn drain_removals(&self) {
        let pending = self.pending_removals.take();
        if pending.is_empty() {
            return;
        }
        let Ok(mut entries) = self.entries.try_borrow_mut() else {
            self.pending_removals.set(pending);
            return;
        };
        let removed: Vec<_> = pending
            .into_iter()
            .filter_map(|id| entries.remove(&id))
            .collect();
        drop(entries);
        drop(removed);
    }

    fn entry(&self, id: u64) -> Option<Rc<RefCell<Entry>>> {
        self.drain_removals();
        self.entries.borrow().get(&id).cloned()
    }
}

struct Lease {
    id: u64,
    table: Rc<ResourceTable>,
}

#[expect(
    unsafe_code,
    reason = "native data is independent of the QuickJS context lifetime"
)]
// SAFETY: the lease owns only native Rust state, independent of the JS lifetime.
unsafe impl<'js> JsLifetime<'js> for Lease {
    type Changed<'to> = Self;
}

impl Drop for Lease {
    fn drop(&mut self) {
        // A plugin resource may have a panicking destructor. Finalizers cannot unwind.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.table.remove(self.id);
        }));
    }
}

#[derive(Trace, JsLifetime)]
#[rquickjs::class(rename = "NativeResource")]
struct NativeHandle {
    #[qjs(skip_trace)]
    lease: Lease,
}

#[rquickjs::methods]
impl NativeHandle {
    fn close(&self) {
        self.lease.table.remove(self.lease.id);
    }

    fn call<'js>(
        This(handle): This<Class<'js, Self>>,
        ctx: Ctx<'js>,
        method: String,
        Rest(args): Rest<Value<'js>>,
    ) -> Result<Value<'js>> {
        Self::invoke(handle, ctx, &method, args)
    }
}

impl NativeHandle {
    fn invoke<'js>(
        handle: Class<'js, Self>,
        ctx: Ctx<'js>,
        method: &str,
        args: Vec<Value<'js>>,
    ) -> Result<Value<'js>> {
        let (table, id) = {
            let handle = handle.try_borrow()?;
            (Rc::clone(&handle.lease.table), handle.lease.id)
        };
        let entry = || {
            table
                .entry(id)
                .ok_or_else(|| Exception::throw_type(&ctx, "native resource is closed"))
        };
        let (dispatch, typed) = {
            let entry = entry()?;
            let mut entry = entry
                .try_borrow_mut()
                .map_err(|_| Exception::throw_type(&ctx, "native resource is in use"))?;
            let Entry { value, cancel } = &mut *entry;
            native_call(&ctx, || {
                let typed = value.methods().contains(&method);
                Ok((value.method(method, cancel), typed))
            })?
        };
        if let Some(dispatch) = dispatch {
            return super::binder::call_resource(&ctx, dispatch, args);
        }
        let args = decode_args_with(&ctx, args, typed)?;
        let value = {
            let entry = entry()?;
            let mut entry = entry
                .try_borrow_mut()
                .map_err(|_| Exception::throw_type(&ctx, "native resource is in use"))?;
            let Entry { value, cancel } = &mut *entry;
            native_call(&ctx, || value.call(method, &args, cancel))?
        };
        encode(&ctx, &value)
    }
}

pub(super) fn native_call<T>(
    ctx: &Ctx<'_>,
    work: impl FnOnce() -> std::result::Result<T, String>,
) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .map_err(|_| Exception::throw_type(ctx, "native callback panicked"))?
        .map_err(|message| Exception::throw_type(ctx, &message))
}

#[cfg(test)]
mod tests {
    use super::*;

    use impasto::abi::PluginValue;

    struct Resource;
    impl NativeResource for Resource {
        fn call(
            &mut self,
            _: &str,
            _: &[PluginValue],
            _: &CancelToken,
        ) -> std::result::Result<PluginValue, String> {
            Ok(PluginValue::Null)
        }
    }

    #[test]
    fn lease_drop_defers_removal_while_entries_are_borrowed() {
        let table = Rc::new(ResourceTable::default());
        let cancel = CancelToken::default();
        table.entries.borrow_mut().insert(
            1,
            Rc::new(RefCell::new(Entry {
                value: Box::new(Resource),
                cancel: cancel.clone(),
            })),
        );

        let entries = table.entries.borrow();
        drop(Lease {
            id: 1,
            table: Rc::clone(&table),
        });
        assert!(entries.contains_key(&1));
        assert!(!cancel.is_cancelled());
        drop(entries);

        assert!(table.entry(1).is_none());
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn invoking_a_resource_allows_another_resource_to_close() -> Result<()> {
        struct Closer {
            lease: Option<Lease>,
            sibling: CancelToken,
        }

        impl NativeResource for Closer {
            fn call(
                &mut self,
                _: &str,
                _: &[PluginValue],
                _: &CancelToken,
            ) -> std::result::Result<PluginValue, String> {
                drop(self.lease.take());
                Ok(PluginValue::Bool(self.sibling.is_cancelled()))
            }
        }

        let runtime = crate::runtime::Runtime::builder()
            .build_unstarted()
            .map_err(|_| rquickjs::Error::Unknown)?;
        runtime.extension().with(|ctx| {
            let table = Rc::new(ResourceTable::default());
            let id = next_id().ok_or(rquickjs::Error::Unknown)?;
            let sibling = CancelToken::default();
            table.entries.borrow_mut().insert(
                id,
                Rc::new(RefCell::new(Entry {
                    value: Box::new(Resource),
                    cancel: sibling.clone(),
                })),
            );
            let resource = table.open(&ctx, 2, || {
                Ok(Box::new(Closer {
                    lease: Some(Lease {
                        id,
                        table: Rc::clone(&table),
                    }),
                    sibling,
                }))
            })?;
            ctx.globals().set("resource", resource)?;
            assert!(ctx.eval::<bool, _>("resource.call('closeSibling')")?);
            Ok(())
        })
    }
}
