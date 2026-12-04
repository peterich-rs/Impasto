use std::cell::{Cell, RefCell};
use std::rc::Rc;

use engine::reactive::{CallResult, Eval, Graph};

type Cleanup = Rc<dyn Fn(&Graph<RustEval>)>;
type Func = Rc<dyn Fn(&Graph<RustEval>, Option<i32>) -> CallResult<i32, Cleanup>>;

#[derive(Clone, Copy)]
struct RustEval;

thread_local! {
    static FREED: Cell<Vec<i32>> = const { Cell::new(Vec::new()) };
    static EFFECT_CALLS: Cell<u32> = const { Cell::new(0) };
}

impl Eval for RustEval {
    type Value = i32;
    type Func = Func;
    type Cleanup = Cleanup;

    fn dup(self, value: &i32) -> i32 {
        *value
    }

    fn free(self, value: i32) {
        FREED.with(|freed| {
            let mut values = freed.take();
            values.push(value);
            freed.set(values);
        });
    }

    fn call(self, graph: &Graph<Self>, func: &Func, prev: Option<i32>) -> CallResult<i32, Cleanup> {
        func(graph, prev)
    }

    fn effect(
        self,
        graph: &Graph<Self>,
        func: &Func,
        prev: Option<i32>,
    ) -> CallResult<i32, Cleanup> {
        EFFECT_CALLS.with(|calls| calls.set(calls.get() + 1));
        self.call(graph, func, prev)
    }

    fn same(self, a: &i32, b: &i32) -> bool {
        a == b
    }

    fn run_cleanup(self, graph: &Graph<Self>, cleanup: Cleanup) {
        cleanup(graph);
    }
}

fn effect(run: impl Fn(&Graph<RustEval>) -> Option<Cleanup> + 'static) -> Func {
    Rc::new(move |graph, prev| {
        if let Some(prev) = prev {
            RustEval.free(prev);
        }
        CallResult::Value {
            value: None,
            cleanup: run(graph),
        }
    })
}

fn compute(run: impl Fn(&Graph<RustEval>) -> i32 + 'static) -> Func {
    Rc::new(move |graph, prev| {
        if let Some(prev) = prev {
            RustEval.free(prev);
        }
        CallResult::Value {
            value: Some(run(graph)),
            cleanup: None,
        }
    })
}

#[test]
fn paint_effect_waits_for_paint_flush() {
    let graph = Graph::<RustEval>::new();
    let calls = Rc::new(Cell::new(0));
    let count = Rc::clone(&calls);
    let paint = graph.create_paint_effect(effect(move |graph| {
        assert!(graph.is_painting());
        count.set(count.get() + 1);
        None
    }));
    assert!(graph.has_paints());
    assert!(!graph.has_updates());
    assert!(!graph.is_painting());
    assert_eq!(graph.get(RustEval, paint), None);
    graph.run_updates(RustEval);
    assert_eq!(calls.get(), 0);
    assert_eq!(graph.take_update_count(), 0);
    graph.run_paints(RustEval);
    graph.run_paints(RustEval);
    assert_eq!(calls.get(), 1);
    assert_eq!(EFFECT_CALLS.with(Cell::get), 1);
    assert!(!graph.has_paints());
    assert!(!graph.has_updates());
    assert!(!graph.is_painting());
    assert_eq!(graph.take_update_count(), 0);
}

#[test]
fn signal_changes_only_schedule_paints() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    let values = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&values);
    graph.create_paint_effect(effect(move |graph| {
        seen.borrow_mut().push(graph.get(RustEval, source));
        None
    }));
    graph.run_paints(RustEval);
    assert_eq!(*values.borrow(), [Some(1)]);
    assert!(graph.set(RustEval, source, 2));
    assert!(graph.has_paints());
    assert!(!graph.has_updates());
    graph.run_updates(RustEval);
    assert_eq!(*values.borrow(), [Some(1)]);
    graph.run_paints(RustEval);
    assert_eq!(*values.borrow(), [Some(1), Some(2)]);
    assert!(!graph.has_paints());
}

#[test]
fn paint_owner_runs_before_children_and_disposes_them_on_rerun() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    let log = Rc::new(RefCell::new(Vec::new()));
    let runs = Rc::clone(&log);
    let parent = graph.create_paint_effect(effect(move |graph| {
        graph.get(RustEval, source);
        runs.borrow_mut().push("parent");
        let owner = graph.owner();
        let child_runs = Rc::clone(&runs);
        graph.create_paint_effect(effect(move |graph| {
            assert_eq!(graph.owner().and_then(|id| graph.owner_parent(id)), owner);
            graph.get(RustEval, source);
            child_runs.borrow_mut().push("child");
            let cleanup = Rc::clone(&child_runs);
            Some(Rc::new(move |_| cleanup.borrow_mut().push("child cleanup")))
        }));
        None
    }));
    graph.run_paints(RustEval);
    assert_eq!(*log.borrow(), ["parent", "child"]);
    assert!(!graph.has_paints());
    graph.set(RustEval, source, 2);
    graph.run_paints(RustEval);
    assert_eq!(
        *log.borrow(),
        ["parent", "child", "child cleanup", "parent", "child"]
    );
    graph.dispose(RustEval, parent);
    assert_eq!(log.borrow().last(), Some(&"child cleanup"));
    assert!(!graph.has_paints());
    assert!(!graph.has_updates());
}

#[test]
fn paint_flush_leaves_ordinary_effects_pending() {
    let graph = Graph::<RustEval>::new();
    let log = Rc::new(RefCell::new(Vec::new()));
    let tracked = Rc::clone(&log);
    graph.create_tracked_effect(effect(move |_| {
        tracked.borrow_mut().push("tracked");
        None
    }));
    let render_compute = Rc::clone(&log);
    let render_effect = Rc::clone(&log);
    graph.render_effect(
        RustEval,
        compute(move |_| {
            render_compute.borrow_mut().push("compute");
            1
        }),
        effect(move |_| {
            render_effect.borrow_mut().push("render");
            None
        }),
        true,
    );
    let paint = Rc::clone(&log);
    graph.create_paint_effect(effect(move |_| {
        paint.borrow_mut().push("paint");
        None
    }));
    graph.run_paints(RustEval);
    assert_eq!(*log.borrow(), ["paint"]);
    assert!(graph.has_updates());
    assert!(!graph.has_paints());
    graph.run_updates(RustEval);
    assert_eq!(*log.borrow(), ["paint", "compute", "render", "tracked"]);
    assert!(!graph.has_updates());
}

#[test]
fn paint_writes_are_rejected_and_freed() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    assert!(!graph.set(RustEval, source, 1));
    assert!(!graph.take_paint_blocked());
    assert_eq!(FREED.with(Cell::take), [1]);
    graph.create_paint_effect(effect(move |graph| {
        assert!(graph.is_painting());
        assert!(!graph.set(RustEval, source, 2));
        assert!(!graph.set(RustEval, source, 1));
        assert_eq!(graph.get(RustEval, source), Some(1));
        None
    }));
    graph.run_paints(RustEval);
    assert_eq!(FREED.with(Cell::take), [2, 1]);
    assert_eq!(graph.get(RustEval, source), Some(1));
    assert!(!graph.has_paints());
    assert!(!graph.has_updates());
    assert!(graph.take_paint_blocked());
    assert!(!graph.take_paint_blocked());
    assert!(graph.set(RustEval, source, 3));
    assert_eq!(graph.get(RustEval, source), Some(3));
    assert!(!graph.take_paint_blocked());
}

#[test]
fn paint_flush_defers_new_ordinary_computations() {
    let graph = Graph::<RustEval>::new();
    let calls = Rc::new(Cell::new(0));
    let count = Rc::clone(&calls);
    graph.create_paint_effect(effect(move |graph| {
        assert!(graph.is_painting());
        let tracked = Rc::clone(&count);
        graph.create_tracked_effect(effect(move |_| {
            tracked.set(tracked.get() + 1);
            None
        }));
        let render_compute = Rc::clone(&count);
        let render_effect = Rc::clone(&count);
        graph.create_render_effect(
            RustEval,
            compute(move |_| {
                render_compute.set(render_compute.get() + 1);
                1
            }),
            effect(move |_| {
                render_effect.set(render_effect.get() + 1);
                None
            }),
        );
        graph.run_updates(RustEval);
        graph.batch(RustEval, |_| {});
        graph.run_paints(RustEval);
        assert!(graph.is_painting());
        assert_eq!(count.get(), 0);
        None
    }));
    graph.run_paints(RustEval);
    assert_eq!(calls.get(), 0);
    assert!(graph.has_updates());
    assert!(!graph.has_paints());
    assert!(!graph.is_painting());
    graph.run_updates(RustEval);
    assert_eq!(calls.get(), 3);
    assert!(!graph.has_updates());
}

#[test]
fn paint_reads_refresh_memos_and_respect_equality() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    let calls = Rc::new(Cell::new(0));
    let count = Rc::clone(&calls);
    let parity = graph.create_memo(compute(move |graph| {
        count.set(count.get() + 1);
        graph.get(RustEval, source).unwrap_or(0) % 2
    }));
    let values = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&values);
    graph.create_paint_effect(effect(move |graph| {
        seen.borrow_mut().push(graph.get(RustEval, parity));
        None
    }));
    graph.run_paints(RustEval);
    assert_eq!(*values.borrow(), [Some(1)]);
    assert_eq!(calls.get(), 1);
    graph.set(RustEval, source, 3);
    assert!(graph.has_paints());
    assert!(!graph.has_updates());
    graph.run_updates(RustEval);
    assert_eq!(calls.get(), 1);
    graph.run_paints(RustEval);
    assert_eq!(calls.get(), 2);
    assert_eq!(*values.borrow(), [Some(1)]);
    assert!(!graph.has_paints());
    graph.set(RustEval, source, 4);
    graph.run_paints(RustEval);
    assert_eq!(*values.borrow(), [Some(1), Some(0)]);
    assert!(!graph.has_paints());
}

#[test]
fn owner_disposal_drops_paint_effects_and_clears_dependencies() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    let log = Rc::new(RefCell::new(Vec::new()));
    let root = graph.open_root();
    let held = Rc::new(());
    let released = Rc::downgrade(&held);
    let cleanups = Rc::clone(&log);
    let paint = graph.run_with_owner(Some(root), |graph| {
        graph.create_paint_effect(effect(move |graph| {
            let _held = &held;
            graph.get(RustEval, source);
            let registered = Rc::clone(&cleanups);
            graph.on_cleanup(Rc::new(move |_| registered.borrow_mut().push("registered")));
            let child = Rc::clone(&cleanups);
            graph.create_root(RustEval, |graph| {
                graph.on_cleanup(Rc::new(move |_| child.borrow_mut().push("child")));
            });
            let returned = Rc::clone(&cleanups);
            Some(Rc::new(move |_| returned.borrow_mut().push("returned")))
        }))
    });
    assert_eq!(graph.owner_parent(paint), Some(root));
    graph.run_paints(RustEval);
    graph.set(RustEval, source, 2);
    assert!(graph.has_paints());
    graph.dispose(RustEval, root);
    assert_eq!(*log.borrow(), ["child", "registered", "returned"]);
    assert!(released.upgrade().is_none());
    assert!(!graph.is_live(paint));
    assert!(!graph.has_paints());
    assert!(graph.set(RustEval, source, 3));
    assert!(!graph.has_paints());
    graph.run_paints(RustEval);
    assert_eq!(*log.borrow(), ["child", "registered", "returned"]);
}

#[test]
fn disposing_unrun_paint_resets_the_reused_slot_phase() {
    let graph = Graph::<RustEval>::new();
    let paint = graph.create_paint_effect(effect(|_| panic!("disposed paint must not run")));
    let cleaned = Rc::new(Cell::new(false));
    let cleanup = Rc::clone(&cleaned);
    graph.run_with_owner(Some(paint), |graph| {
        graph.on_cleanup(Rc::new(move |_| cleanup.set(true)));
    });
    graph.dispose(RustEval, paint);
    assert!(cleaned.get());
    assert!(!graph.is_live(paint));
    assert!(!graph.has_paints());
    let calls = Rc::new(Cell::new(0));
    let count = Rc::clone(&calls);
    graph.create_tracked_effect(effect(move |_| {
        count.set(count.get() + 1);
        None
    }));
    assert!(graph.has_updates());
    assert!(!graph.has_paints());
    graph.run_paints(RustEval);
    assert_eq!(calls.get(), 0);
    graph.run_updates(RustEval);
    assert_eq!(calls.get(), 1);
}

#[test]
fn paint_rerun_cleanup_cannot_write_signals() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    let target = graph.create_signal(10);
    graph.create_paint_effect(effect(move |graph| {
        graph.get(RustEval, source);
        Some(Rc::new(move |graph| {
            assert!(graph.is_painting());
            assert!(!graph.set(RustEval, target, 20));
        }))
    }));
    graph.run_paints(RustEval);
    assert!(!graph.take_paint_blocked());
    graph.set(RustEval, source, 2);
    FREED.with(Cell::take);
    graph.run_paints(RustEval);
    assert_eq!(graph.get(RustEval, target), Some(10));
    assert_eq!(FREED.with(Cell::take), [20]);
    assert!(graph.take_paint_blocked());
    assert!(!graph.take_paint_blocked());
}

#[test]
fn recycled_paint_child_waits_for_outer_owner_through_intervening_root() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(0);
    let spare = graph.open_root();
    let child = Rc::new(Cell::new(None));
    let old_child = Rc::clone(&child);
    let runs = Rc::new(Cell::new(0));
    let child_runs = Rc::clone(&runs);
    let parent = graph.create_paint_effect(effect(move |graph| {
        if graph.get(RustEval, source) == Some(0) {
            graph.create_root(RustEval, |graph| {
                graph.dispose(RustEval, spare);
                let child_runs = Rc::clone(&child_runs);
                old_child.set(Some(graph.create_paint_effect(effect(move |graph| {
                    graph.get(RustEval, source);
                    child_runs.set(child_runs.get() + 1);
                    None
                }))));
            });
        }
        None
    }));
    assert!(graph.has_paints());
    assert!(!graph.has_updates());
    graph.run_paints(RustEval);
    let child = child.get().unwrap();
    assert!((child.to_raw() & u64::from(u32::MAX)) < parent.to_raw() & u64::from(u32::MAX));
    assert_eq!(runs.get(), 1);
    assert!(!graph.has_paints());
    assert!(!graph.has_updates());
    graph.set(RustEval, source, 1);
    assert!(graph.has_paints());
    assert!(!graph.has_updates());
    graph.run_updates(RustEval);
    assert!(graph.has_paints());
    graph.run_paints(RustEval);
    assert_eq!(runs.get(), 1);
    assert!(!graph.is_live(child));
    assert!(!graph.has_paints());
    assert!(!graph.has_updates());
}

#[test]
fn equal_render_compute_keeps_effect_children_and_both_kinds_of_cleanup() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    let child_source = graph.create_signal(0);
    let root = graph.open_root();
    let owner = Rc::new(Cell::new(None));
    let effect_owner = Rc::clone(&owner);
    let events = Rc::new(RefCell::new(Vec::new()));
    let body_events = Rc::clone(&events);
    graph.run_with_owner(Some(root), |graph| {
        graph.create_render_effect(
            RustEval,
            compute(move |graph| graph.get(RustEval, source).unwrap() % 2),
            effect(move |graph| {
                effect_owner.set(graph.owner());
                body_events.borrow_mut().push("effect");
                let e = Rc::clone(&body_events);
                graph.on_cleanup(Rc::new(move |_| e.borrow_mut().push("registered")));
                let e = Rc::clone(&body_events);
                graph.create_paint_effect(effect(move |graph| {
                    graph.get(RustEval, child_source);
                    e.borrow_mut().push("paint");
                    None
                }));
                let e = Rc::clone(&body_events);
                Some(Rc::new(move |_| e.borrow_mut().push("returned")))
            }),
        );
    });
    let late_events = Rc::clone(&events);
    graph.run_with_owner(owner.get(), |graph| {
        graph.on_cleanup(Rc::new(move |_| late_events.borrow_mut().push("late")));
    });
    graph.run_paints(RustEval);
    graph.set(RustEval, source, 3);
    graph.run_updates(RustEval);
    assert_eq!(*events.borrow(), ["effect", "paint"]);
    assert!(!graph.has_updates());
    graph.set(RustEval, child_source, 1);
    assert!(graph.has_paints());
    graph.run_paints(RustEval);
    assert_eq!(*events.borrow(), ["effect", "paint", "paint"]);
    graph.set(RustEval, source, 4);
    graph.run_updates(RustEval);
    assert_eq!(
        *events.borrow(),
        [
            "effect",
            "paint",
            "paint",
            "late",
            "registered",
            "returned",
            "effect"
        ]
    );
    assert!(graph.has_paints());
    graph.dispose(RustEval, root);
    assert!(!graph.has_paints());
}

#[test]
fn failed_effect_can_run_again_and_reentrant_cleanup_prevents_dead_calls() {
    for cleanup_in_compute in [false, true] {
        let graph = Graph::<RustEval>::new();
        let root = graph.open_root();
        let source = graph.create_signal(0);
        let calls = Rc::new(Cell::new(0));
        let applied = Rc::clone(&calls);
        let compute = compute(move |graph| {
            let value = graph.get(RustEval, source).unwrap();
            if value == 1 && cleanup_in_compute {
                graph.on_cleanup(Rc::new(move |graph| graph.dispose(RustEval, root)));
            }
            value
        });
        let apply: Func = Rc::new(move |graph, prev| {
            let value = prev.unwrap();
            applied.set(applied.get() + 1);
            match value {
                0 => CallResult::Failed,
                1 if !cleanup_in_compute => CallResult::Value {
                    value: None,
                    cleanup: Some(Rc::new(move |graph| graph.dispose(RustEval, root))),
                },
                1 => CallResult::Value {
                    value: None,
                    cleanup: None,
                },
                _ => {
                    graph.create_signal(value);
                    panic!("a disposed effect body must not run");
                }
            }
        });
        graph.run_with_owner(Some(root), |graph| {
            graph.create_render_effect(RustEval, compute, apply)
        });
        assert_eq!(calls.get(), 1);
        graph.set(RustEval, source, 1);
        graph.run_updates(RustEval);
        assert_eq!(calls.get(), 2);
        graph.set(RustEval, source, 2);
        graph.run_updates(RustEval);
        assert_eq!(calls.get(), 2);
        assert_eq!(graph.node_count(), 1);
        assert!(!graph.has_updates());
        assert!(!graph.has_paints());
    }
}

#[test]
fn cross_phase_update_child_under_dirty_paint_owner_defers_until_paint_disposes_it() {
    let graph = Graph::<RustEval>::new();
    let paint_sig = graph.create_signal(0);
    let update_sig = graph.create_signal(0);
    let child_runs = Rc::new(Cell::new(0));
    let keep_child = Rc::new(Cell::new(true));

    let k = Rc::clone(&keep_child);
    let runs = Rc::clone(&child_runs);
    graph.create_paint_effect(effect(move |graph| {
        let _ = graph.get(RustEval, paint_sig);
        if k.get() {
            let child_count = Rc::clone(&runs);
            graph.create_tracked_effect(effect(move |graph| {
                let _ = graph.get(RustEval, update_sig);
                child_count.set(child_count.get() + 1);
                None
            }));
        }
        None
    }));

    graph.run_paints(RustEval);
    graph.run_updates(RustEval);
    assert_eq!(child_runs.get(), 1);

    // Dirty BOTH the Paint owner and its Update child; stop creating the child next paint.
    keep_child.set(false);
    graph.set(RustEval, paint_sig, 1);
    graph.set(RustEval, update_sig, 1);

    // Update child must defer while its Paint owner is dirty.
    graph.run_updates(RustEval);
    assert_eq!(child_runs.get(), 1);
    assert!(graph.has_updates());

    // Paint flush settles the Paint owner, disposing the Update child.
    graph.run_paints(RustEval);
    assert_eq!(child_runs.get(), 1);
    assert!(!graph.has_updates());
    assert!(!graph.has_paints());
}

#[test]
fn cross_phase_paint_child_defers_while_update_owner_is_dirty_and_runs_if_owner_survives() {
    let graph = Graph::<RustEval>::new();
    let update_sig = graph.create_signal(0);
    let paint_sig = graph.create_signal(0);
    let paint_child_runs = Rc::new(Cell::new(0));
    let runs = Rc::clone(&paint_child_runs);

    graph.create_render_effect(
        RustEval,
        compute(move |graph| graph.get(RustEval, update_sig).unwrap() % 2),
        effect(move |graph| {
            let count = Rc::clone(&runs);
            graph.create_paint_effect(effect(move |graph| {
                let _ = graph.get(RustEval, paint_sig);
                count.set(count.get() + 1);
                None
            }));
            None
        }),
    );

    graph.run_paints(RustEval);
    assert_eq!(paint_child_runs.get(), 1);

    // Dirty the Update RenderEffect (0 -> 2 keeps value % 2 == 0) AND the Paint child.
    graph.set(RustEval, update_sig, 2);
    graph.set(RustEval, paint_sig, 1);

    // Paint flush sees the Update owner is dirty -> defers the Paint child.
    graph.run_paints(RustEval);
    assert_eq!(paint_child_runs.get(), 1);
    assert!(graph.has_paints());

    // Update flush recomputes 2 % 2 == 0 (unchanged), so effect body does not re-run
    // and the Paint child survives.
    graph.run_updates(RustEval);
    assert!(!graph.has_updates());
    assert!(graph.has_paints());

    // Next paint flush runs the preserved deferred Paint child.
    graph.run_paints(RustEval);
    assert_eq!(paint_child_runs.get(), 2);
    assert!(!graph.has_paints());
}
