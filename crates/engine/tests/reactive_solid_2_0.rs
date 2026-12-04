//! Observable behavior of the synchronous Solid 2.0.0 APIs Impasto supports.
//!
//! The QuickJS adapter also runs `fixtures/probe.mjs` against the recorded
//! Solid 2.0.0 order in `fixtures/order.txt`.

use std::cell::Cell;
use std::rc::Rc;

use engine::reactive::{CallResult, Eval, Graph, Id};

type GraphRun = Rc<dyn Fn(&Graph<RustEval>) -> i32>;
type Cleanup = Rc<dyn Fn()>;
type EffectRun = Rc<dyn Fn(i32) -> Option<Cleanup>>;
type TrackedRun = Rc<dyn Fn(&Graph<RustEval>) -> Option<Cleanup>>;

enum Func {
    Memo(GraphRun),
    /// Render effect, first phase. Subscribes and returns the value the effect
    /// phase receives.
    Compute(GraphRun),
    /// Render effect, second phase. Untracked. Receives the compute value.
    Effect(EffectRun),
    /// Tracked effect. Subscribes and returns its own cleanup.
    Tracked(TrackedRun),
}

#[derive(Clone, Copy)]
struct RustEval;

impl Eval for RustEval {
    type Value = i32;
    type Func = Func;
    type Cleanup = Rc<dyn Fn()>;

    fn dup(self, value: &i32) -> i32 {
        *value
    }

    fn free(self, _value: i32) {}

    fn call(
        self,
        graph: &Graph<Self>,
        func: &Func,
        prev: Option<i32>,
    ) -> CallResult<i32, Rc<dyn Fn()>> {
        match func {
            Func::Memo(run) => {
                let produced = run(graph);
                CallResult::Value {
                    value: Some(produced),
                    cleanup: None,
                }
            }
            Func::Compute(run) => {
                let produced = run(graph);
                CallResult::Value {
                    value: Some(produced),
                    cleanup: None,
                }
            }
            Func::Effect(run) => CallResult::Value {
                value: None,
                cleanup: run(prev.unwrap_or(0)),
            },
            Func::Tracked(run) => {
                let cleanup = run(graph);
                CallResult::Value {
                    value: None,
                    cleanup,
                }
            }
        }
    }

    fn same(self, a: &i32, b: &i32) -> bool {
        a == b
    }

    fn run_cleanup(self, _graph: &Graph<Self>, cleanup: Rc<dyn Fn()>) {
        cleanup();
    }
}

thread_local! {
    static LOG: Cell<Vec<String>> = const { Cell::new(Vec::new()) };
}

fn log(line: impl Into<String>) {
    LOG.with(|log| {
        let mut lines = log.take();
        lines.push(line.into());
        log.set(lines);
    });
}

fn take_log() -> Vec<String> {
    LOG.with(|log| log.take())
}

#[test]
fn signal_read_and_write() {
    let graph = Graph::<RustEval>::new();
    let id = graph.create_signal(1);
    assert_eq!(graph.get(RustEval, id), Some(1));
    assert!(graph.set(RustEval, id, 2));
    assert_eq!(graph.get(RustEval, id), Some(2));
    assert!(!graph.set(RustEval, id, 2));
}

#[test]
fn owner_is_the_root_while_it_runs() {
    let graph = Graph::<RustEval>::new();
    let mut seen = None;
    let root = graph.create_root(RustEval, |graph| {
        seen = graph.owner();
    });
    assert_eq!(seen, Some(root));
    assert_eq!(graph.owner(), None);
}

#[test]
fn cleanup_runs_on_dispose_latest_first() {
    let graph = Graph::<RustEval>::new();
    let root = graph.create_root(RustEval, |graph| {
        graph.on_cleanup(Rc::new(|| log("first")) as Rc<dyn Fn()>);
        graph.on_cleanup(Rc::new(|| log("second")) as Rc<dyn Fn()>);
    });
    assert!(take_log().is_empty());
    graph.dispose(RustEval, root);
    assert_eq!(take_log(), ["second", "first"]);
}

#[test]
fn child_cleanup_runs_before_the_owner_cleanup() {
    let graph = Graph::<RustEval>::new();
    let root = graph.create_root(RustEval, |graph| {
        graph.on_cleanup(Rc::new(|| log("owner")) as Rc<dyn Fn()>);
        let _child = graph.create_root(RustEval, |graph| {
            graph.on_cleanup(Rc::new(|| log("child")) as Rc<dyn Fn()>);
        });
    });
    graph.dispose(RustEval, root);
    assert_eq!(take_log(), ["child", "owner"]);
}

#[test]
fn run_with_owner_attaches_cleanup_to_that_owner() {
    let graph = Graph::<RustEval>::new();
    let root = graph.create_root(RustEval, |_| {});
    graph.run_with_owner(Some(root), |graph| {
        graph.on_cleanup(Rc::new(|| log("owned")) as Rc<dyn Fn()>);
    });
    graph.on_cleanup(Rc::new(|| log("outside")) as Rc<dyn Fn()>);
    graph.dispose(RustEval, root);
    assert_eq!(take_log(), ["owned"]);
}

#[test]
fn disposed_id_cannot_be_read() {
    let graph = Graph::<RustEval>::new();
    let root = graph.create_root(RustEval, |_| {});
    let id = {
        let mut created = Id::from_raw(0);
        graph.run_with_owner(Some(root), |graph| {
            created = graph.create_signal(1);
        });
        created
    };
    graph.dispose(RustEval, root);
    assert_eq!(graph.get(RustEval, id), None);
    assert!(!graph.set(RustEval, id, 9));
}

#[test]
fn untrack_reads_without_a_subscription() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    let read = graph.untrack(|graph| graph.get(RustEval, source));
    assert_eq!(read, Some(1));
    assert!(graph.set(RustEval, source, 4));
    assert_eq!(graph.get(RustEval, source), Some(4));
}

fn memo(run: impl Fn(&Graph<RustEval>) -> i32 + 'static) -> Func {
    Func::Memo(Rc::new(run))
}

fn render(
    compute: impl Fn(&Graph<RustEval>) -> i32 + 'static,
    effect: impl Fn(i32) -> Option<Rc<dyn Fn()>> + 'static,
) -> (Func, Func) {
    (
        Func::Compute(Rc::new(compute)),
        Func::Effect(Rc::new(effect)),
    )
}

fn tracked(run: impl Fn(&Graph<RustEval>) -> Option<Rc<dyn Fn()>> + 'static) -> Func {
    Func::Tracked(Rc::new(run))
}

#[test]
fn memo_caches_until_its_source_changes() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    let derived = graph.create_memo(memo(move |graph| {
        log("memo");
        graph.get(RustEval, source).unwrap_or(0) + 1
    }));
    assert_eq!(graph.get(RustEval, derived), Some(2));
    assert_eq!(graph.get(RustEval, derived), Some(2));
    assert_eq!(take_log(), ["memo"]);
    graph.set(RustEval, source, 4);
    assert_eq!(graph.get(RustEval, derived), Some(5));
    assert_eq!(take_log(), ["memo"]);
}

#[test]
fn render_effect_runs_before_tracked_effect() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    graph.create_tracked_effect(tracked(move |graph| {
        log(format!(
            "tracked {}",
            graph.get(RustEval, source).unwrap_or(0)
        ));
        None
    }));
    // Compute subscribes. The effect phase sees the value and does not subscribe.
    let (compute, effect) = render(
        move |graph| graph.get(RustEval, source).unwrap_or(0),
        |value| {
            log(format!("render {value}"));
            None
        },
    );
    graph.create_render_effect(RustEval, compute, effect);
    // The render effect ran both phases during creation. The tracked effect waits.
    assert_eq!(take_log(), ["render 1"]);
    graph.run_updates(RustEval);
    assert_eq!(take_log(), ["tracked 1"]);
    // A write outside a flush updates on its own, render effect first.
    graph.set(RustEval, source, 2);
    assert!(take_log().is_empty());
    graph.run_updates(RustEval);
    assert_eq!(take_log(), ["render 2", "tracked 2"]);
}

#[test]
fn untrack_inside_a_memo_does_not_subscribe() {
    let graph = Graph::<RustEval>::new();
    let tracked = graph.create_signal(1);
    let ignored = graph.create_signal(10);
    let derived = graph.create_memo(memo(move |graph| {
        let extra = graph.untrack(|graph| graph.get(RustEval, ignored).unwrap_or(0));
        graph.get(RustEval, tracked).unwrap_or(0) + extra
    }));
    assert_eq!(graph.get(RustEval, derived), Some(11));
    graph.set(RustEval, ignored, 100);
    graph.run_updates(RustEval);
    assert_eq!(graph.get(RustEval, derived), Some(11));
    graph.set(RustEval, tracked, 2);
    assert_eq!(graph.get(RustEval, derived), Some(102));
}

#[test]
fn batch_notifies_once() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(0);
    let (compute, effect) = render(
        move |graph| graph.get(RustEval, source).unwrap_or(0),
        |value| {
            log(format!("{value}"));
            None
        },
    );
    graph.create_render_effect(RustEval, compute, effect);
    take_log();
    graph.batch(RustEval, |_| {});
    // Nothing was written, so the effect does not rerun.
    assert!(take_log().is_empty());
    // Two writes inside one batch notify once, with the last value.
    graph.batch(RustEval, |graph| {
        graph.set(RustEval, source, 1);
        graph.set(RustEval, source, 2);
    });
    assert_eq!(take_log(), ["2"]);
}

#[test]
fn effect_cleanup_runs_before_the_next_run() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    let (compute, effect) = render(
        move |graph| graph.get(RustEval, source).unwrap_or(0),
        |value| {
            log(format!("run {value}"));
            Some(Rc::new(move || log(format!("cleanup {value}"))) as Rc<dyn Fn()>)
        },
    );
    graph.create_render_effect(RustEval, compute, effect);
    assert_eq!(take_log(), ["run 1"]);
    graph.set(RustEval, source, 2);
    assert!(take_log().is_empty());
    graph.run_updates(RustEval);
    assert_eq!(take_log(), ["cleanup 1", "run 2"]);
}

#[test]
fn memo_equality_stops_downstream_notifications() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(1);
    let parity = graph.create_memo(memo(move |graph| {
        graph.get(RustEval, source).unwrap_or(0) % 2
    }));
    let (compute, effect) = render(
        move |graph| graph.get(RustEval, parity).unwrap_or(0),
        |value| {
            log(value.to_string());
            None
        },
    );
    graph.create_render_effect(RustEval, compute, effect);
    take_log();
    graph.set(RustEval, source, 3);
    graph.run_updates(RustEval);
    assert!(take_log().is_empty());
}

#[test]
fn rerun_disposes_owned_children_and_registered_cleanup() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(0);
    graph.create_tracked_effect(tracked(move |graph| {
        graph.get(RustEval, source);
        graph.create_root(RustEval, |graph| {
            graph.on_cleanup(Rc::new(|| log("child")) as Rc<dyn Fn()>)
        });
        graph.on_cleanup(Rc::new(|| log("cleanup")) as Rc<dyn Fn()>);
        None
    }));
    graph.run_updates(RustEval);
    graph.set(RustEval, source, 1);
    graph.run_updates(RustEval);
    assert_eq!(take_log(), ["child", "cleanup"]);
}

#[test]
fn recycled_render_child_waits_for_dirty_memo_owner() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(0);
    let spare = graph.open_root();
    let child_id = Rc::new(Cell::new(None));
    let child = Rc::clone(&child_id);
    let parent = graph.create_memo(memo(move |graph| {
        let value = graph.get(RustEval, source).unwrap();
        if value == 0 {
            graph.dispose(RustEval, spare);
            let child = Rc::clone(&child);
            let (compute, apply) = render(
                move |graph| {
                    child.set(graph.owner());
                    log("child compute");
                    graph.get(RustEval, source).unwrap()
                },
                |_| {
                    log("child effect");
                    None
                },
            );
            graph.create_render_effect(RustEval, compute, apply);
        }
        value
    }));
    assert_eq!(graph.get(RustEval, parent), Some(0));
    assert!(
        (child_id.get().unwrap().to_raw() & u64::from(u32::MAX))
            < parent.to_raw() & u64::from(u32::MAX)
    );
    assert_eq!(take_log(), ["child compute", "child effect"]);
    assert!(!graph.has_updates());
    assert!(!graph.has_paints());
    graph.set(RustEval, source, 1);
    assert!(graph.has_updates());
    assert!(!graph.has_paints());
    graph.run_updates(RustEval);
    assert!(take_log().is_empty());
    assert!(!graph.is_live(child_id.get().unwrap()));
    assert!(!graph.has_updates());
    assert!(!graph.has_paints());
}

#[test]
fn render_child_waits_for_dirty_tracked_owner_but_survives_unchanged_check() {
    for owner_changes in [false, true] {
        let graph = Graph::<RustEval>::new();
        let source = graph.create_signal(1);
        let parity = graph.create_memo(memo(move |graph| graph.get(RustEval, source).unwrap() % 2));
        let spare_child = graph.open_root();
        let first_run = Cell::new(true);
        graph.create_tracked_effect(tracked(move |graph| {
            graph.get(RustEval, if owner_changes { source } else { parity });
            log("owner");
            if first_run.replace(false) {
                graph.create_root(RustEval, |graph| {
                    graph.dispose(RustEval, spare_child);
                    let (compute, apply) = render(
                        move |graph| {
                            log("child compute");
                            graph.get(RustEval, source).unwrap()
                        },
                        |_| {
                            log("child effect");
                            None
                        },
                    );
                    graph.create_render_effect(RustEval, compute, apply);
                });
            }
            None
        }));
        assert!(graph.has_updates());
        assert!(!graph.has_paints());
        graph.run_updates(RustEval);
        assert_eq!(take_log(), ["owner", "child compute", "child effect"]);
        assert!(!graph.has_updates());
        assert!(!graph.has_paints());
        graph.set(RustEval, source, 3);
        assert!(graph.has_updates());
        assert!(!graph.has_paints());
        graph.run_updates(RustEval);
        if owner_changes {
            assert_eq!(take_log(), ["owner"]);
        } else {
            assert_eq!(take_log(), ["child compute", "child effect"]);
        }
        assert!(!graph.has_updates());
        assert!(!graph.has_paints());
    }
}

#[test]
fn dirty_check_stops_after_first_changed_memo() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(0);
    let first = graph.create_memo(memo(move |graph| graph.get(RustEval, source).unwrap()));
    let second = graph.create_memo(memo(move |graph| {
        log("second");
        graph.get(RustEval, source).unwrap()
    }));
    graph.create_tracked_effect(tracked(move |graph| {
        if graph.get(RustEval, first) == Some(0) {
            graph.get(RustEval, second);
        }
        None
    }));
    graph.run_updates(RustEval);
    assert_eq!(take_log(), ["second"]);
    graph.set(RustEval, source, 1);
    assert!(graph.has_updates());
    graph.run_updates(RustEval);
    assert!(take_log().is_empty());
    assert!(!graph.has_updates());
    assert_eq!(graph.get(RustEval, second), Some(1));
    assert_eq!(take_log(), ["second"]);
}

#[test]
fn runaway_flush_stops_at_the_limit_and_other_signals_still_work() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(0);
    let other = graph.create_signal(0);
    graph.create_tracked_effect(tracked(move |graph| {
        let value = graph.get(RustEval, source).unwrap();
        graph.set(RustEval, source, value + 1);
        None
    }));
    graph.run_updates(RustEval);
    assert!(graph.take_cycle_exceeded());
    assert_eq!(graph.get(RustEval, source), Some(100));
    assert!(!graph.has_updates());
    assert!(!graph.has_paints());
    assert!(!graph.is_painting());
    assert_eq!(graph.owner(), None);
    graph.run_updates(RustEval);
    assert!(!graph.take_cycle_exceeded());
    assert_eq!(graph.get(RustEval, source), Some(100));
    let (compute, apply) = render(
        move |graph| graph.get(RustEval, other).unwrap(),
        |value| {
            log(value.to_string());
            None
        },
    );
    graph.create_render_effect(RustEval, compute, apply);
    assert_eq!(take_log(), ["0"]);
    graph.set(RustEval, other, 1);
    graph.run_updates(RustEval);
    assert_eq!(take_log(), ["1"]);
}

#[test]
fn context_skip_links_follow_nested_roots_and_late_registration() {
    let graph = Graph::<RustEval>::new();
    let outer = graph.open_root();
    let mut middle = outer;
    let mut inner = outer;
    let mut leaf = outer;
    graph.run_with_owner(Some(outer), |graph| {
        middle = graph.open_root();
        graph.run_with_owner(Some(middle), |graph| inner = graph.open_root());
    });
    assert_eq!(graph.context_owner(inner), None);
    graph.mark_context(outer);
    assert_eq!(graph.context_owner(inner), Some(outer));
    assert_eq!(graph.context_owner(outer), None);
    graph.mark_context(middle);
    graph.run_with_owner(Some(inner), |graph| leaf = graph.create_signal(0));
    assert_eq!(graph.context_owner(leaf), Some(middle));
    assert_eq!(graph.context_owner(middle), Some(outer));
    graph.dispose(RustEval, middle);
    let reused = graph.run_with_owner(Some(outer), Graph::open_root);
    assert_eq!(graph.context_owner(leaf), None);
    assert_eq!(graph.context_owner(reused), Some(outer));
}

#[test]
fn sibling_effects_keep_their_relative_order_when_invalidated_together() {
    let graph = Graph::<RustEval>::new();
    let source = graph.create_signal(0);
    for name in ["first", "second"] {
        graph.create_tracked_effect(tracked(move |graph| {
            graph.get(RustEval, source);
            log(name);
            None
        }));
    }
    graph.run_updates(RustEval);
    assert_eq!(take_log(), ["first", "second"]);
    graph.set(RustEval, source, 1);
    graph.run_updates(RustEval);
    assert_eq!(take_log(), ["first", "second"]);
}

#[test]
fn disposing_root_retires_queued_children_before_sibling_cleanups_flush() {
    let child_runs = Rc::new(Cell::new(0));
    let g = Rc::new(Graph::<RustEval>::new());
    let g_cleanup = Rc::clone(&g);
    let runs_child = Rc::clone(&child_runs);
    let root = g.create_root(RustEval, |graph| {
        graph.create_tracked_effect(tracked(move |_| {
            runs_child.set(runs_child.get() + 1);
            None
        }));
        let cleanup_graph = Rc::clone(&g_cleanup);
        graph.on_cleanup(Rc::new(move || {
            cleanup_graph.batch(RustEval, |_| {});
        }));
    });
    g.dispose(RustEval, root);
    assert_eq!(child_runs.get(), 0);
    assert!(!g.has_updates());
}

#[test]
fn pending_render_body_skips_when_earlier_pending_body_dirties_its_tracked_owner() {
    let g = Rc::new(Graph::<RustEval>::new());
    let s_shared = g.create_signal(0);
    let s_owner = g.create_signal(0);
    let second_applied = Rc::new(Cell::new(0));
    let g1 = Rc::clone(&g);
    let second_runs = Rc::clone(&second_applied);
    let r1_effect: EffectRun = Rc::new(move |val| {
        if val == 1 {
            g1.set(RustEval, s_owner, 1);
        }
        None
    });
    g.create_render_effect(
        RustEval,
        Func::Compute(Rc::new(move |graph| graph.get(RustEval, s_shared).unwrap())),
        Func::Effect(r1_effect),
    );
    g.create_tracked_effect(tracked(move |graph| {
        let gate = graph.get(RustEval, s_owner).unwrap();
        if gate == 0 {
            let applied = Rc::clone(&second_runs);
            graph.render_effect(
                RustEval,
                Func::Compute(Rc::new(move |graph| graph.get(RustEval, s_shared).unwrap())),
                Func::Effect(Rc::new(move |val| {
                    applied.set(applied.get() + 10 + val);
                    None
                })),
                true,
            );
        }
        None
    }));
    g.run_updates(RustEval);
    assert_eq!(second_applied.get(), 10);

    g.set(RustEval, s_shared, 1);
    g.run_updates(RustEval);
    // First pending body dirtied `s_owner`, so second pending body must NOT run for 1.
    assert_eq!(second_applied.get(), 10);
    assert!(!g.has_updates());
}

#[test]
fn ten_thousand_and_ten_thousand_one_independent_effects_complete_without_fault() {
    for count in [10_000usize, 10_001usize] {
        let graph = Graph::<RustEval>::new();
        let source = graph.create_signal(1);
        let ran = Rc::new(Cell::new(0usize));
        for _ in 0..count {
            let ran_cell = Rc::clone(&ran);
            graph.create_tracked_effect(tracked(move |graph| {
                let _ = graph.get(RustEval, source);
                ran_cell.set(ran_cell.get() + 1);
                None
            }));
        }
        graph.run_updates(RustEval);
        assert!(!graph.take_cycle_exceeded());
        assert!(!graph.has_updates());
        assert_eq!(ran.get(), count);

        ran.set(0);
        graph.set(RustEval, source, 2);
        graph.run_updates(RustEval);
        assert!(!graph.take_cycle_exceeded());
        assert!(!graph.has_updates());
        assert_eq!(ran.get(), count);
    }
}

#[test]
fn runaway_cycle_halts_cyclic_node_without_dropping_independent_siblings() {
    let graph = Graph::<RustEval>::new();
    let cycle = graph.create_signal(0);
    let sibling_sig = graph.create_signal(0);
    let sibling_seen = Rc::new(Cell::new(-1));
    let render_seen = Rc::new(Cell::new(-1));

    graph.create_tracked_effect(tracked(move |graph| {
        let value = graph.get(RustEval, cycle).unwrap();
        graph.set(RustEval, cycle, value + 1);
        None
    }));
    let seen_clone = Rc::clone(&sibling_seen);
    graph.create_tracked_effect(tracked(move |graph| {
        seen_clone.set(graph.get(RustEval, sibling_sig).unwrap());
        None
    }));
    let r_seen = Rc::clone(&render_seen);
    graph.create_render_effect(
        RustEval,
        Func::Compute(Rc::new(move |graph| {
            graph.get(RustEval, sibling_sig).unwrap()
        })),
        Func::Effect(Rc::new(move |val| {
            r_seen.set(val);
            None
        })),
    );

    graph.batch(RustEval, |graph| {
        graph.set(RustEval, sibling_sig, 42);
    });
    assert!(graph.take_cycle_exceeded());
    assert_eq!(graph.get(RustEval, cycle), Some(100));
    assert_eq!(sibling_seen.get(), 42);
    assert_eq!(render_seen.get(), 42);
    assert!(!graph.has_updates());
}
