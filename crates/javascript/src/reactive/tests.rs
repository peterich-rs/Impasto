//! The graph's scheduling on a plain Rust backend: numbers as values,
//! closures as computations.

#![allow(
    unsafe_code,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test graph and assertions"
)]

use std::{
    cell::{Cell, RefCell, UnsafeCell},
    rc::Rc,
};

use super::*;
use crate::reactive::graph::TrackResult;

#[derive(Clone, Copy)]
struct Test;

type Func = Rc<dyn Fn(i64) -> Option<i64>>;

thread_local! {
    static GRAPH: UnsafeCell<Graph<Test>> = UnsafeCell::new(Graph::new(TestData::default()));
}

#[derive(Default)]
struct TestData {
    runaway: bool,
    abort: bool,
    suspend: bool,
    pending: bool,
    last_token: Option<AsyncToken>,
    scheduled: u32,
    call_depth: u32,
    max_call_depth: u32,
}

// SAFETY: one graph per thread; the module's borrows are short.
unsafe impl Backend for Test {
    type Value = i64;
    type Func = Func;
    type Equals = fn(i64, i64) -> bool;
    type Cleanup = Box<dyn FnOnce()>;
    type Context = (u32, i64);
    type Data = TestData;

    unsafe fn graph<'a>(self) -> &'a mut Graph<Self> {
        // SAFETY: the thread's graph lives as long as the thread.
        GRAPH.with(|g| unsafe { &mut *g.get() })
    }
    fn empty() -> i64 {
        0
    }
    fn dup(self, v: &i64) -> i64 {
        *v
    }
    fn free(self, _: i64) {}
    fn dup_func(self, f: &Func) -> Func {
        Rc::clone(f)
    }
    fn free_func(self, _: Func) {}
    fn dup_equals(self, e: &Self::Equals) -> Self::Equals {
        *e
    }
    fn free_equals(self, _: Self::Equals) {}
    fn call(self, f: &Func, prev: i64, token: AsyncToken) -> CallOutcome<i64> {
        struct DepthGuard;
        impl Drop for DepthGuard {
            fn drop(&mut self) {
                // SAFETY: short borrow on single-threaded test backend.
                let data = &mut unsafe { Test.graph() }.data;
                data.call_depth = data.call_depth.saturating_sub(1);
            }
        }
        {
            // SAFETY: short borrow before calling user closure.
            let data = &mut unsafe { self.graph() }.data;
            data.call_depth += 1;
            if data.call_depth > data.max_call_depth {
                data.max_call_depth = data.call_depth;
            }
        }
        let _depth = DepthGuard;
        let out = f(prev);
        // SAFETY: a short borrow.
        let data = &mut unsafe { self.graph() }.data;
        if std::mem::take(&mut data.pending) {
            data.last_token = Some(token);
            return CallOutcome::Pending;
        }
        if std::mem::take(&mut data.suspend) {
            return CallOutcome::Suspended;
        }
        match out {
            Some(v) => CallOutcome::Value(v),
            None => CallOutcome::Failed,
        }
    }
    fn same(self, a: &i64, b: &i64) -> bool {
        a == b
    }
    fn truthy(self, v: &i64) -> bool {
        *v != 0
    }
    fn custom_changed(self, e: &Self::Equals, prev: i64, next: &i64) -> bool {
        !e(prev, *next)
    }
    fn run_cleanup(self, f: Box<dyn FnOnce()>) {
        f();
    }
    fn free_cleanup(self, _: Box<dyn FnOnce()>) {}
    fn should_abort(self) -> bool {
        // SAFETY: a short borrow.
        unsafe { self.graph() }.data.abort
    }
    fn runaway(self) {
        // SAFETY: a short borrow.
        unsafe { self.graph() }.data.runaway = true;
    }
    fn schedule_flush(self) {
        // SAFETY: a short borrow.
        unsafe { self.graph() }.data.scheduled += 1;
    }
}

fn graph() -> &'static mut Graph<Test> {
    // SAFETY: tests take short borrows.
    unsafe { Test.graph() }
}

fn signal(v: i64) -> u32 {
    graph().signal(v, Equals::Default)
}

fn get(id: u32) -> i64 {
    read(Test, id)
}

fn set(id: u32, v: i64) {
    write(Test, id, v);
}

fn func(f: impl Fn(i64) -> i64 + 'static) -> Func {
    Rc::new(move |prev| Some(f(prev)))
}

fn computed(f: impl Fn() -> i64 + 'static) -> u32 {
    memo(Test, func(move |_| f()), 0, Equals::Default, false)
}

fn render_effect(f: impl Fn() + 'static) -> u32 {
    effect(
        Test,
        Kind::Effect,
        func(move |_| {
            f();
            0
        }),
        0,
    )
}

fn user_effect(f: impl Fn() + 'static) -> u32 {
    effect(
        Test,
        Kind::UserEffect,
        func(move |_| {
            f();
            0
        }),
        0,
    )
}

#[test]
fn render_binding_releases_dependency_free_callbacks_and_keeps_cleanups() {
    let capture = Rc::new(12);
    let cleaned = Rc::new(Cell::new(false));
    let (owner, ()) = with_root(Test, || {
        let borrowed = Rc::clone(&capture);
        let cleanup = Rc::clone(&cleaned);
        render_binding(
            Test,
            func(move |_| {
                let cleanup = Rc::clone(&cleanup);
                assert!(
                    g(Test)
                        .on_cleanup(Box::new(move || cleanup.set(true)))
                        .is_ok()
                );
                *borrowed
            }),
        );
    });
    assert_eq!(
        Rc::strong_count(&capture),
        1,
        "the initial run retained its callback"
    );
    assert!(!cleaned.get(), "cleanup ran before owner disposal");
    dispose_owner(Test, owner);
    assert!(
        cleaned.get(),
        "owner disposal must run the original cleanup"
    );
}

#[test]
fn a_diamond_runs_each_memo_once_per_write() {
    let a = signal(1);
    let runs = Rc::new(Cell::new(0));
    let b = computed(move || get(a) + 1);
    let c = computed(move || get(a) * 2);
    let d = {
        let runs = Rc::clone(&runs);
        computed(move || {
            runs.set(runs.get() + 1);
            get(b) + get(c)
        })
    };
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&seen);
    render_effect(move || log.borrow_mut().push(get(d)));
    set(a, 2);
    flush(Test);
    set(a, 3);
    flush(Test);
    assert_eq!(*seen.borrow(), [4, 7, 10]);
    assert_eq!(runs.get(), 3, "once at first, once per write");
}

#[test]
fn a_batch_runs_effects_once_at_its_end() {
    let a = signal(1);
    let b = signal(1);
    let runs = Rc::new(Cell::new(0));
    let r = Rc::clone(&runs);
    render_effect(move || {
        get(a);
        get(b);
        r.set(r.get() + 1);
    });
    flush_with(Test, || {
        set(a, 2);
        set(b, 2);
    });
    assert_eq!(runs.get(), 2);
}

#[test]
fn equal_writes_and_equal_memos_stop_there() {
    let a = signal(1);
    let parity = computed(move || get(a) % 2);
    let runs = Rc::new(Cell::new(0));
    let r = Rc::clone(&runs);
    render_effect(move || {
        get(parity);
        r.set(r.get() + 1);
    });
    set(a, 1);
    flush(Test);
    assert_eq!(runs.get(), 1, "an equal write notifies no one");
    set(a, 3);
    flush(Test);
    assert_eq!(runs.get(), 1, "a memo that stays equal stops the change");
    set(a, 4);
    flush(Test);
    assert_eq!(runs.get(), 2);
}

#[test]
fn user_effects_run_after_render_effects() {
    let a = signal(0);
    let order = Rc::new(RefCell::new(Vec::new()));
    let o = Rc::clone(&order);
    user_effect(move || o.borrow_mut().push(("user", get(a))));
    let o = Rc::clone(&order);
    render_effect(move || o.borrow_mut().push(("render", get(a))));
    flush(Test);
    order.borrow_mut().clear();
    set(a, 1);
    flush(Test);
    assert_eq!(*order.borrow(), [("render", 1), ("user", 1)]);
}

#[test]
fn cleanups_run_before_a_rerun_and_on_dispose() {
    let a = signal(0);
    let log = Rc::new(RefCell::new(Vec::new()));
    let l = Rc::clone(&log);
    let (root, ()) = with_root(Test, || {
        render_effect(move || {
            let v = get(a);
            let l = Rc::clone(&l);
            let _ = graph().on_cleanup(Box::new(move || l.borrow_mut().push(v)));
        });
    });
    set(a, 1);
    flush(Test);
    assert_eq!(*log.borrow(), [0]);
    dispose_owner(Test, root);
    assert_eq!(*log.borrow(), [0, 1]);
    set(a, 2);
    flush(Test);
    assert_eq!(*log.borrow(), [0, 1], "a disposed effect runs no more");
}

#[test]
fn a_root_disposed_with_another_owner_goes_before_what_that_owner_made() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let on_cleanup = |log: &Rc<RefCell<Vec<&'static str>>>, what: &'static str| {
        let l = Rc::clone(log);
        let _ = graph().on_cleanup(Box::new(move || l.borrow_mut().push(what)));
    };
    // The keeper and what it made (a memo the root reads).
    let (keeper, state) = with_root(Test, || {
        on_cleanup(&log, "keeper");
        computed(|| 1)
    });
    let t = signal(0);
    let reads = Rc::new(RefCell::new(Vec::new()));
    let (root, ()) = with_root(Test, || {
        on_cleanup(&log, "root");
        let reads = Rc::clone(&reads);
        render_effect(move || {
            let disposed = graph().disposed(state);
            reads.borrow_mut().push((get(t), disposed));
        });
    });
    dispose_with(Test, root, keeper);
    // One that went on its own is no longer the keeper's to dispose: its
    // slot, reused, is another node's.
    let (gone, ()) = with_root(Test, || on_cleanup(&log, "gone"));
    dispose_with(Test, gone, keeper);
    dispose_owner(Test, gone);
    let (reused, ()) = with_root(Test, || on_cleanup(&log, "reused"));
    assert_eq!(reused, gone, "the slot is reused");
    log.borrow_mut().clear();

    dispose_owner(Test, keeper);
    assert_eq!(*log.borrow(), ["root", "keeper"], "the root first");
    assert!(graph().disposed(root));
    assert!(!graph().disposed(reused));
    set(t, 1);
    flush(Test);
    assert_eq!(
        *reads.borrow(),
        [(0, false)],
        "its effect never saw the memo gone"
    );
    dispose_owner(Test, reused);
}

#[test]
fn an_owner_disposes_what_it_made_when_it_runs_again() {
    let show = signal(1);
    let inner = signal(0);
    let inner_runs = Rc::new(Cell::new(0));
    let r = Rc::clone(&inner_runs);
    render_effect(move || {
        if get(show) != 0 {
            let r = Rc::clone(&r);
            render_effect(move || {
                get(inner);
                r.set(r.get() + 1);
            });
        }
    });
    set(inner, 1);
    flush(Test);
    assert_eq!(inner_runs.get(), 2);
    set(show, 0);
    flush(Test);
    set(inner, 2);
    flush(Test);
    assert_eq!(inner_runs.get(), 2, "the inner effect went with its run");
}

#[test]
fn stale_owners_run_before_a_child_queued_first() {
    let (outer, middle, inner) = (signal(0), signal(0), signal(0));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let cleaned = Rc::new(Cell::new(0));
    let log = Rc::clone(&seen);
    let cleanups = Rc::clone(&cleaned);
    let (root, ()) = with_root(Test, || {
        render_effect(move || {
            log.borrow_mut().push(("outer", get(outer)));
            let log = Rc::clone(&log);
            let cleanups = Rc::clone(&cleanups);
            render_effect(move || {
                log.borrow_mut().push(("middle", get(middle)));
                let log = Rc::clone(&log);
                let cleanups = Rc::clone(&cleanups);
                render_effect(move || {
                    log.borrow_mut().push(("inner", get(inner)));
                    let cleanups = Rc::clone(&cleanups);
                    let _ = graph().on_cleanup(Box::new(move || {
                        cleanups.set(cleanups.get() + 1);
                    }));
                });
            });
        });
    });
    seen.borrow_mut().clear();
    // The child is first in the effect queue, but both owners must run
    // before it. Their reruns dispose it and make its replacement once.
    set(inner, 1);
    set(middle, 1);
    set(outer, 1);
    flush(Test);
    assert_eq!(*seen.borrow(), [("outer", 1), ("middle", 1), ("inner", 1)]);
    assert_eq!(cleaned.get(), 1);
    check_links();
    dispose_owner(Test, root);
    assert_eq!(cleaned.get(), 2);
    check_links();
}

#[test]
fn untracked_reads_make_no_edge() {
    let a = signal(0);
    let runs = Rc::new(Cell::new(0));
    let r = Rc::clone(&runs);
    render_effect(move || {
        untracked(Test, || get(a));
        r.set(r.get() + 1);
    });
    set(a, 1);
    flush(Test);
    assert_eq!(runs.get(), 1);
}

#[test]
fn context_passes_to_what_is_made_under_its_owner() {
    let found = Rc::new(Cell::new(None));
    let f = Rc::clone(&found);
    with_root(Test, || {
        let _ = graph().provide((7, 42));
        let (_, ()) = with_root(Test, || {
            let mut frame = graph().context();
            while let Some(fr) = frame {
                if fr.data.0 == 7 {
                    f.set(Some(fr.data.1));
                    break;
                }
                frame = fr.parent.clone();
            }
        });
    });
    assert_eq!(found.get(), Some(42));
}

#[test]
fn an_effect_that_keeps_writing_what_it_reads_runs_away() {
    let a = signal(0);
    render_effect(move || {
        let v = get(a);
        set(a, v + 1);
    });
    flush(Test);
    assert!(graph().data.runaway);
}

#[test]
fn rounds_do_not_add_up_to_a_runaway() {
    let a = signal(0);
    render_effect(move || {
        get(a);
    });
    // Each flush is a round of its own: together they run the effect more
    // than `MAX_RUNS` times, none of them runs away.
    for v in 1..=MAX_RUNS as i64 + 10 {
        set(a, v);
        flush(Test);
    }
    assert!(!graph().data.runaway);
}

#[test]
fn handles_free_signals_and_reuse_slots_with_new_generations() {
    let a = signal(5);
    let generation = graph().generation(a);
    if let Some(held) = graph().drop_handle(a) {
        held.free(Test);
    }
    assert!(!graph().live(a, generation, u32::MAX));
    let b = signal(6);
    assert_eq!(b, a, "the slot is reused");
    assert!(graph().live(b, graph().generation(b), u32::MAX));
    assert_ne!(graph().generation(b), generation);
}

/// The graph's links hold: every edge has its back edge, no edge names a
/// freed slot, only computations have sources, no slot is free twice,
/// no node is left tracking, no duplicate sources, `active_observers` matches
/// active observer edges, `tracking_depth == 0`, `speculative_memo_edges == 0`,
/// and `logical_cache` is `Inactive`.
fn check_links() {
    let g = graph();
    assert_eq!(g.tracking_depth, 0, "tracking_depth leaked");
    assert_eq!(g.speculative_memo_edges, 0, "speculative_memo_edges leaked");
    assert!(
        matches!(g.logical_cache, LogicalCache::Inactive),
        "logical_cache leaked"
    );
    g.edges.assert_global_invariants();
    for (id, n) in g.nodes.iter().enumerate() {
        if n.kind == Kind::Free {
            continue;
        }
        let id = u32::try_from(id).expect("test slot ID");
        assert!(
            !ActiveEdges::is_tracking(&n.edges),
            "{:?} {id} left tracking",
            n.kind
        );
        assert!(!n.is_verifying(), "{:?} {id} left verifying", n.kind);
        if !g.in_round() {
            assert!(
                !n.sched.in_queue(),
                "{:?} {id} left in_queue while idle",
                n.kind
            );
        }
        if !g.scheduler.has_pending_work() {
            assert!(
                !n.sched.in_pending(),
                "{:?} {id} left in_pending while idle",
                n.kind
            );
        }
        assert!(
            n.is_computation() || !g.edges.has_sources(g.nodes.as_slice(), id),
            "{:?} {id} has sources",
            n.kind
        );
        g.edges.assert_invariants(g.nodes.as_slice(), id);
        let mut expected_active_observers = 0u32;
        let mut obs_cursor = Default::default();
        while let Some((o, _)) = g
            .edges
            .next_observer(g.nodes.as_slice(), id, &mut obs_cursor)
        {
            assert_ne!(
                g.nodes[o as usize].kind,
                Kind::Free,
                "{id} is read by freed {o}"
            );
            if g.nodes[o as usize].is_active() {
                expected_active_observers += 1;
            }
        }
        assert_eq!(
            n.active_observers, expected_active_observers,
            "{:?} {id} active_observers mismatch",
            n.kind
        );
    }
    let mut expected_pending_async = 0u32;
    let mut expected_pending_trackers = 0u32;
    for n in &g.nodes {
        if n.async_state != AsyncState::Ready {
            expected_pending_async += 1;
        }
        if n.tracks_pending() {
            expected_pending_trackers += 1;
        }
    }
    assert_eq!(
        g.pending_async_nodes, expected_pending_async,
        "pending_async_nodes out of sync with full node scan"
    );
    assert_eq!(
        g.pending_trackers, expected_pending_trackers,
        "pending_trackers out of sync with full node scan"
    );
    {
        let mut expected_total = 0u32;
        let mut expected_active = 0u32;
        for n in &g.nodes {
            if n.kind == Kind::Memo
                && !n.is_disposed()
                && ActiveScheduler::dirty_state(&n.sched) == DirtyState::Dirty
            {
                expected_total += 1;
                if n.is_active() {
                    expected_active += 1;
                }
            }
        }
        assert_eq!(
            g.scheduler.dirty_counts(),
            (expected_total, expected_active),
            "dirty_counts (total, active) out of sync with full node scan"
        );
    }
    let mut free = g.free.clone();
    free.sort_unstable();
    free.dedup();
    assert_eq!(free.len(), g.free.len(), "a slot freed twice: {:?}", g.free);
}

#[test]
fn a_computation_disposed_while_it_runs_is_left_with_no_edges() {
    let show = signal(1);
    let (a, b, c) = (signal(0), signal(0), signal(0));
    // Another reader of `c`, before the effect below in its list.
    render_effect(move || {
        get(c);
    });
    with_root(Test, || {
        computed(move || {
            if get(show) != 0 {
                render_effect(move || {
                    let _ = graph().on_cleanup(Box::new(move || {
                        get(a);
                        get(b);
                        get(c);
                    }));
                    // Closes the branch it runs in: it is disposed, its
                    // cleanup reads while it is still the listener.
                    set(show, 0);
                });
            }
            0
        });
    });
    // Its slot is reused, and the first effect leaves `c`'s readers.
    flush(Test);
    signal(0);
    set(c, 1);
    flush(Test);
    check_links();
}

#[test]
fn a_memo_read_while_it_is_disposed_does_not_run_again() {
    let s = signal(0);
    let other = signal(0);
    let runs = Rc::new(Cell::new(0));
    let r = Rc::clone(&runs);
    with_root(Test, || {
        let outer = computed(move || {
            get(s);
            let me = Rc::new(Cell::new(NONE));
            let m = Rc::clone(&me);
            let r = Rc::clone(&r);
            let inner = memo(
                Test,
                func(move |_| {
                    r.set(r.get() + 1);
                    get(s);
                    get(other);
                    let m = Rc::clone(&m);
                    render_effect(move || {
                        let m = Rc::clone(&m);
                        // Reads the memo that owns it when it goes.
                        let _ = graph().on_cleanup(Box::new(move || {
                            get(m.get());
                        }));
                    });
                    0
                }),
                0,
                Equals::Default,
                false,
            );
            me.set(inner);
            get(inner)
        });
        render_effect(move || {
            get(outer);
        });
    });
    // The outer memo runs first and disposes the stale inner one.
    set(s, 1);
    flush(Test);
    assert_eq!(runs.get(), 2, "once at first, once made again");
    check_links();
}

#[test]
fn an_owner_disposed_again_by_its_cleanups_is_freed_once() {
    let close = signal(0);
    let root = Rc::new(Cell::new(NONE));
    let r = Rc::clone(&root);
    render_effect(move || {
        if get(close) != 0 {
            dispose_owner(Test, r.get());
        }
    });
    let (id, ()) = with_root(Test, || {
        render_effect(move || {
            let _ = graph().on_cleanup(Box::new(move || set(close, 1)));
        });
    });
    root.set(id);
    dispose_owner(Test, id);
    flush(Test);
    check_links();
}

#[test]
fn a_memo_whose_handle_goes_while_it_is_disposed_is_freed_once() {
    let a = signal(0);
    let me = Rc::new(Cell::new(NONE));
    let m = Rc::clone(&me);
    let (root, ()) = with_root(Test, || {
        let id = memo(
            Test,
            func(move |_| {
                get(a);
                let m = Rc::clone(&m);
                // A JS memo's object is finalized when a cleanup frees the
                // last reference to it.
                let _ = graph().on_cleanup(Box::new(move || {
                    if let Some(held) = graph().drop_handle(m.get()) {
                        held.free(Test);
                    }
                }));
                0
            }),
            0,
            Equals::Default,
            true,
        );
        me.set(id);
    });
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn a_computation_disposed_in_a_nested_run_tracks_nothing_after() {
    let items = signal(1);
    let other = signal(0);
    let row = Rc::new(Cell::new(NONE));
    with_root(Test, || {
        // A list's memo: a row (a root) for its item, the last row goes.
        computed(move || {
            let n = get(items);
            dispose_owner(Test, row.get());
            // The row's item and index signals.
            signal(n);
            signal(0);
            let row = Rc::clone(&row);
            with_root(Test, || {
                row.set(graph().owner());
                if n == 1 {
                    render_effect(move || {
                        // The list runs again in this write and disposes
                        // the row; the effect is the listener again after,
                        // and its slot holds the new row's index signal.
                        set(items, 2);
                        get(other);
                    });
                }
            });
            0
        });
    });
    flush(Test);
    check_links();
}

#[test]
fn compacting_gives_back_the_slots_of_a_tree_that_is_gone() {
    let kept = signal(1);
    let many: Vec<u32> = (0..5000).map(signal).collect();
    let last = *many.last().unwrap();
    let last_generation = graph().generation(last);
    // One in the middle stays: the slots after it go, those before stay free.
    let middle = many[100];
    for &id in &many {
        if id != middle
            && let Some(held) = graph().drop_handle(id)
        {
            held.free(Test);
        }
    }
    graph().compact();
    assert_eq!(graph().slots(), (2, middle as usize + 1));
    assert_eq!(get(kept), 1);
    assert_eq!(get(middle), 100);
    // A handle of a dropped slot never names the node made in its place.
    assert!(!graph().live(last, last_generation, u32::MAX));
    // Freed slots are reused lowest first.
    let next = signal(7);
    assert!(next < middle);
    if let Some(held) = graph().drop_handle(middle) {
        held.free(Test);
    }
    graph().compact();
    let mut made: Vec<u32> = (0..(last as i64 + 1)).map(signal).collect();
    made.sort_unstable();
    let again = made.iter().copied().find(|&id| id == last).unwrap();
    assert_ne!(graph().generation(again), last_generation);
    assert!(!graph().live(last, last_generation, u32::MAX));
    check_links();
}

/// A root made under an owner that is disposed before it keeps naming the
/// owner's slot; once the slot is reused by a node made under the root, the
/// root's `owner` link closes a loop. A write then must not hang `runTop`.
#[test]
fn a_root_whose_owner_went_does_not_loop_through_its_reused_slot() {
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&done);
    std::thread::spawn(move || {
        let tick = signal(0);
        let mut root = NONE;
        // The owner: a computation the root is made under (not owned by it).
        let owner = render_effect(|| {});
        with_owner(Test, owner, || {
            root = with_root(Test, || ()).0;
        });
        // The owner goes; the root does not.
        dispose(Test, owner);
        // A computation made under the root takes the owner's freed slot.
        let effect = with_owner(Test, root, || {
            render_effect(move || {
                get(tick);
            })
        });
        assert_eq!(effect, owner, "the freed slot is reused");
        assert_eq!(
            graph().parent(effect),
            root,
            "the slot's new node is under the root"
        );
        set(tick, 1);
        flush(Test);
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    for _ in 0..50 {
        if done.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("runTop looped through the root's stale owner");
}

/// A memo whose function fails, as an effect's: what reads it hears of the
/// next change of what it read, and keeps the last value meanwhile.
#[test]
fn a_memo_that_failed_once_still_tells_its_readers_of_changes() {
    let a = signal(0);
    let m = memo(
        Test,
        Rc::new(move |_| {
            let v = get(a);
            (v != 1).then_some(v * 10)
        }),
        0,
        Equals::Default,
        false,
    );
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&seen);
    render_effect(move || log.borrow_mut().push(get(m)));
    set(a, 1);
    flush(Test);
    assert_eq!(get(m), 0, "a failed run keeps the last value");
    set(a, 2);
    flush(Test);
    set(a, 3);
    flush(Test);
    assert_eq!(*seen.borrow(), vec![0, 20, 30]);
}

/// The same through a memo that reads the failed one.
#[test]
fn a_memo_that_failed_once_still_updates_the_memos_that_read_it() {
    let a = signal(0);
    let m = memo(
        Test,
        Rc::new(move |_| {
            let v = get(a);
            (v != 1).then_some(v)
        }),
        0,
        Equals::Default,
        false,
    );
    let n = computed(move || get(m) + 100);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&seen);
    user_effect(move || log.borrow_mut().push(get(n)));
    flush(Test);
    set(a, 1);
    flush(Test);
    set(a, 2);
    flush(Test);
    assert_eq!(*seen.borrow(), vec![100, 102]);
}

fn reset_activation_visits() {
    graph::ACTIVATION_VISITS.with(|c| c.set(0));
}

fn activation_visits() -> u64 {
    graph::ACTIVATION_VISITS.with(Cell::get)
}

fn reset_logical_activation_visits() {
    graph::LOGICAL_ACTIVATION_VISITS.with(|c| c.set(0));
}

fn logical_activation_visits() -> u64 {
    graph::LOGICAL_ACTIVATION_VISITS.with(Cell::get)
}

fn percentile_ns(sorted: &[u64], pct: usize) -> u64 {
    assert!(!sorted.is_empty());
    let idx = ((sorted.len() - 1) * pct) / 100;
    sorted[idx]
}

fn run_raw_sample_bench(
    label: &str,
    rounds: usize,
    samples_per_round: usize,
    mut warmup: impl FnMut(),
    mut step: impl FnMut(),
) {
    use std::time::Instant;

    for _ in 0..32 {
        warmup();
    }

    let mut p50s = Vec::with_capacity(rounds);
    let mut p95s = Vec::with_capacity(rounds);
    let mut p99s = Vec::with_capacity(rounds);
    let mut raw = Vec::with_capacity(samples_per_round);

    for _ in 0..rounds {
        raw.clear();
        for _ in 0..samples_per_round {
            let start = Instant::now();
            step();
            let elapsed = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
            raw.push(elapsed);
        }
        raw.sort_unstable();
        p50s.push(percentile_ns(&raw, 50));
        p95s.push(percentile_ns(&raw, 95));
        p99s.push(percentile_ns(&raw, 99));
    }

    p50s.sort_unstable();
    p95s.sort_unstable();
    p99s.sort_unstable();
    let mid = rounds / 2;
    eprintln!(
        "{label}: P50={} ns ({}..{}), P95={} ns ({}..{}), P99={} ns ({}..{})",
        p50s[mid],
        p50s[0],
        p50s[rounds - 1],
        p95s[mid],
        p95s[0],
        p95s[rounds - 1],
        p99s[mid],
        p99s[0],
        p99s[rounds - 1],
    );
}

/// Signal updates with one or many bindings, with setup and disposal
/// outside the samples. Run both revisions with the same test:
/// `cargo test --release -p impasto-reactive --lib bench_reactive_updates -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_reactive_updates() {
    use std::{hint::black_box, time::Instant};

    for observers in [1, 32, 1024] {
        let calls = Rc::new(Cell::new(0usize));
        let last = Rc::new(Cell::new(0));
        let (root, source) = with_root(Test, || {
            let source = graph().owned_signal(0, Equals::Default);
            for _ in 0..observers {
                let calls = Rc::clone(&calls);
                let last = Rc::clone(&last);
                render_effect(move || {
                    last.set(black_box(get(source)));
                    calls.set(calls.get() + 1);
                });
            }
            source
        });
        let mut value = 0i64;
        for _ in 0..256 {
            value += 1;
            flush_with(Test, || set(source, value));
        }
        let writes = (500_000 / observers).max(1000);
        let mut samples = [0u128; 7];
        let mut raw_p50 = [0u64; 7];
        let mut raw_p95 = [0u64; 7];
        let mut raw_p99 = [0u64; 7];
        let raw_samples = (writes / 4).clamp(256, 2048);
        let mut raw = Vec::with_capacity(raw_samples);
        for round in 0..samples.len() {
            let start = Instant::now();
            for _ in 0..writes {
                value += 1;
                flush_with(Test, || set(source, black_box(value)));
            }
            samples[round] = start.elapsed().as_nanos() / writes as u128;

            raw.clear();
            for _ in 0..raw_samples {
                value += 1;
                let t0 = Instant::now();
                flush_with(Test, || set(source, black_box(value)));
                raw.push(u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX));
            }
            raw.sort_unstable();
            raw_p50[round] = percentile_ns(&raw, 50);
            raw_p95[round] = percentile_ns(&raw, 95);
            raw_p99[round] = percentile_ns(&raw, 99);
        }
        assert_eq!(last.get(), value);
        assert_eq!(
            calls.get(),
            observers * (usize::try_from(value).expect("positive test value") + 1)
        );
        assert!(!graph().data.runaway);
        samples.sort_unstable();
        raw_p50.sort_unstable();
        raw_p95.sort_unstable();
        raw_p99.sort_unstable();
        eprintln!(
            "reactive {observers} observers: min / median {} / {} ns per write ({} ns per observer) | raw P50/P95/P99={} / {} / {} ns",
            samples[0],
            samples[3],
            samples[3] / observers as u128,
            raw_p50[3],
            raw_p95[3],
            raw_p99[3],
        );
        dispose_owner(Test, root);
        check_links();
    }
}

/// Raw-sample P50/P95/P99 reactive benchmark matrix covering observers, computed
/// fan-out, deep chains, dynamic branch toggles, and repeated reads.
/// Run with:
/// `cargo test --release -p impasto-reactive --lib bench_reactive_matrix -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_reactive_matrix() {
    use std::hint::black_box;

    let rounds = 6usize;

    // 1. RenderEffect subscribers (1 / 32 / 1024).
    for observers in [1usize, 32, 1024] {
        let last = Rc::new(Cell::new(0));
        let (root, source) = with_root(Test, || {
            let source = graph().owned_signal(0, Equals::Default);
            for _ in 0..observers {
                let last = Rc::clone(&last);
                render_effect(move || {
                    last.set(black_box(get(source)));
                });
            }
            source
        });
        let value = Cell::new(0i64);
        let samples = (4000 / observers.max(1)).clamp(500, 4000);
        let label = format!("render_effect[{observers}]");
        run_raw_sample_bench(
            &label,
            rounds,
            samples,
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(source, black_box(next)));
            },
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(source, black_box(next)));
            },
        );
        dispose_owner(Test, root);
        check_links();
    }

    // 2a. 100 computed -> 100 effects (single write).
    {
        let last = Rc::new(Cell::new(0));
        let (root, source) = with_root(Test, || {
            let s = graph().owned_signal(0, Equals::Default);
            for i in 0..100_i64 {
                let m = computed(move || get(s) + i);
                let last = Rc::clone(&last);
                render_effect(move || {
                    last.set(black_box(get(m)));
                });
            }
            s
        });
        let value = Cell::new(0i64);
        run_raw_sample_bench(
            "computed_effect[100]_single_write",
            rounds,
            1000,
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(source, black_box(next)));
            },
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(source, black_box(next)));
            },
        );
        dispose_owner(Test, root);
        check_links();
    }

    // 2b. 100 computed -> 100 effects (64 batched writes).
    {
        let last = Rc::new(Cell::new(0));
        let (root, signals) = with_root(Test, || {
            let mut sigs = Vec::with_capacity(100);
            for i in 0..100_i64 {
                let s = graph().owned_signal(i, Equals::Default);
                sigs.push(s);
                let m = computed(move || get(s) * 2);
                let last = Rc::clone(&last);
                render_effect(move || {
                    last.set(black_box(get(m)));
                });
            }
            sigs
        });
        let value = Cell::new(0i64);
        run_raw_sample_bench(
            "computed_effect[100]_batched_64",
            rounds,
            500,
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || {
                    for &s in &signals[..64] {
                        set(s, black_box(next));
                    }
                });
            },
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || {
                    for &s in &signals[..64] {
                        set(s, black_box(next));
                    }
                });
            },
        );
        dispose_owner(Test, root);
        check_links();
    }

    // 3. Deep memo chain (8 / 32 / 128 / 512).
    for depth in [8usize, 32, 128, 512] {
        let last = Rc::new(Cell::new(0));
        let (root, source) = with_root(Test, || {
            let s = graph().owned_signal(0, Equals::Default);
            let leaf = (0..depth).fold(s, |prev, _| computed(move || get(prev) + 1));
            let last = Rc::clone(&last);
            render_effect(move || {
                last.set(black_box(get(leaf)));
            });
            s
        });
        let value = Cell::new(0i64);
        let samples = (200_000 / depth).clamp(400, 4000);
        let label = format!("deep_memo_chain[{depth}]");
        run_raw_sample_bench(
            &label,
            rounds,
            samples,
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(source, black_box(next)));
            },
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(source, black_box(next)));
            },
        );
        dispose_owner(Test, root);
        check_links();
    }

    // 4. Dynamic 2-branch toggle (`cond ? a() : b()`).
    {
        let last = Rc::new(Cell::new(0));
        let (root, cond) = with_root(Test, || {
            let cond = graph().owned_signal(0, Equals::Default);
            let a = graph().owned_signal(10, Equals::Default);
            let b = graph().owned_signal(20, Equals::Default);
            let last = Rc::clone(&last);
            render_effect(move || {
                let v = if get(cond) != 0 { get(a) } else { get(b) };
                last.set(black_box(v));
            });
            cond
        });
        let value = Cell::new(0i64);
        run_raw_sample_bench(
            "dynamic_2_branch_toggle",
            rounds,
            4000,
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(cond, black_box(next & 1)));
            },
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(cond, black_box(next & 1)));
            },
        );
        dispose_owner(Test, root);
        check_links();
    }

    // 5a. Repeated reads: consecutive `a() + a()` (8x repeated per write).
    {
        let last = Rc::new(Cell::new(0));
        let (root, a) = with_root(Test, || {
            let a = graph().owned_signal(0, Equals::Default);
            let last = Rc::clone(&last);
            render_effect(move || {
                let mut sum = 0i64;
                for _ in 0..8 {
                    sum += get(a);
                }
                last.set(black_box(sum));
            });
            a
        });
        let value = Cell::new(0i64);
        run_raw_sample_bench(
            "repeated_reads_consecutive_8x",
            rounds,
            4000,
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(a, black_box(next)));
            },
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(a, black_box(next)));
            },
        );
        dispose_owner(Test, root);
        check_links();
    }

    // 5b. Repeated reads: non-consecutive 64-source repeated reads (2 passes over 64 signals).
    {
        let last = Rc::new(Cell::new(0));
        let (root, first) = with_root(Test, || {
            let sigs: Vec<u32> = (0..64)
                .map(|i| graph().owned_signal(i, Equals::Default))
                .collect();
            let first = sigs[0];
            let last = Rc::clone(&last);
            render_effect(move || {
                let mut sum = 0i64;
                for _ in 0..2 {
                    for &s in &sigs {
                        sum += get(s);
                    }
                }
                last.set(black_box(sum));
            });
            first
        });
        let value = Cell::new(0i64);
        run_raw_sample_bench(
            "repeated_reads_nonconsecutive_64x2",
            rounds,
            2000,
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(first, black_box(next)));
            },
            || {
                let next = value.get() + 1;
                value.set(next);
                flush_with(Test, || set(first, black_box(next)));
            },
        );
        dispose_owner(Test, root);
        check_links();
    }
}

#[test]
fn paints_track_and_run_only_in_the_paint_phase() {
    let source = signal(1);
    let values = Rc::new(RefCell::new(Vec::new()));
    let (root, paint) = with_root(Test, || {
        let values = Rc::clone(&values);
        paint_effect(
            Test,
            func(move |_| {
                assert!(graph().is_painting());
                values.borrow_mut().push(get(source));
                0
            }),
            0,
        )
    });
    assert_eq!(graph().kind(paint), Kind::Paint);
    assert_eq!(graph().parent(paint), root);
    assert!(graph().has_paints());
    assert!(values.borrow().is_empty());

    run_paints(Test);
    assert_eq!(*values.borrow(), [1]);
    assert!(!graph().is_painting());
    assert!(!graph().has_paints());

    set(source, 2);
    set(source, 3);
    assert_eq!(*values.borrow(), [1]);
    run_paints(Test);
    assert_eq!(*values.borrow(), [1, 3]);
}

#[test]
fn paints_ignore_reused_slots_even_after_compaction() {
    for compact in [false, true] {
        let (root, paint) = with_root(Test, || {
            paint_effect(Test, func(|_| panic!("disposed paint ran")), 0)
        });
        let old = graph().generation(paint);
        dispose_owner(Test, root);
        if compact {
            graph().compact();
        }
        // Reuse both slots, including the one named by the stale paint entry.
        let values = Rc::new(Cell::new(0));
        let (_, replacement) = with_root(Test, || {
            let values = Rc::clone(&values);
            paint_effect(
                Test,
                func(move |_| {
                    values.set(values.get() + 1);
                    0
                }),
                0,
            )
        });
        if replacement != paint {
            assert!(!graph().live(paint, old, u32::MAX));
        } else {
            assert_ne!(graph().generation(replacement), old);
        }
        run_paints(Test);
        assert_eq!(values.get(), 1);
    }
}

#[test]
fn writes_during_paint_are_blocked_and_the_flag_is_consumed() {
    let source = signal(7);
    paint_effect(
        Test,
        func(move |_| {
            set(source, 99);
            0
        }),
        0,
    );
    run_paints(Test);
    assert_eq!(get(source), 7);
    assert!(graph().take_paint_blocked());
    assert!(!graph().take_paint_blocked());
    set(source, 8);
    assert_eq!(get(source), 8);
}

#[test]
fn lazy_memo_reads_during_paint_succeed_without_blocking() {
    let source = signal(2);
    let derived = memo(
        Test,
        func(move |_| get(source) * 10),
        0,
        Equals::Default,
        false,
    );
    // Update the signal while the memo has no active observers yet so it stays stale.
    set(source, 5);
    let painted = Rc::new(RefCell::new(Vec::new()));
    let painted_ref = Rc::clone(&painted);
    paint_effect(
        Test,
        func(move |_| {
            painted_ref.borrow_mut().push(get(derived));
            0
        }),
        0,
    );
    run_paints(Test);
    assert_eq!(*painted.borrow(), [50]);
    assert!(!graph().take_paint_blocked());
}

#[test]
fn a_panicking_paint_releases_the_phase_flag() {
    paint_effect(Test, func(|_| panic!("paint callback panics")), 0);
    assert!(std::panic::catch_unwind(|| run_paints(Test)).is_err());
    assert!(!graph().is_painting());
}

#[test]
fn companions_and_owner_checks_stay_in_bounds_after_compact() {
    let (owner, _) = with_root(Test, || 0);
    let mut roots = Vec::new();
    for _ in 0..8 {
        let (r, _) = with_root(Test, || 0);
        dispose_with(Test, r, owner);
        roots.push(r);
    }
    let truncated = roots[7];
    for r in roots {
        dispose_owner(Test, r);
    }
    graph().compact();
    assert!(!graph().is_live_owner(truncated));
    // Re-growing companions past capacity triggers `retain` over previously truncated IDs.
    for _ in 0..16 {
        let (r, _) = with_root(Test, || 0);
        dispose_with(Test, r, owner);
    }
    dispose_owner(Test, owner);
}

#[test]
fn aborted_updates_effects_and_paints_recover_on_next_turn() {
    let trigger = signal(0);
    let unrelated = signal(10);
    let log = Rc::new(RefCell::new(Vec::new()));
    let paint_log = Rc::new(RefCell::new(Vec::new()));
    let (root, _) = with_root(Test, || {
        let derived = memo(
            Test,
            func(move |_| get(trigger) * 2),
            0,
            Equals::Default,
            false,
        );
        let log1 = Rc::clone(&log);
        effect(
            Test,
            Kind::Effect,
            func(move |_| {
                let v = get(trigger);
                if v == 1 {
                    graph().data.abort = true;
                }
                log1.borrow_mut().push(("first", v));
                0
            }),
            0,
        );
        let log2 = Rc::clone(&log);
        effect(
            Test,
            Kind::UserEffect,
            func(move |_| {
                log2.borrow_mut().push(("second", get(derived)));
                0
            }),
            0,
        );
        let p1 = Rc::clone(&paint_log);
        paint_effect(
            Test,
            func(move |_| {
                p1.borrow_mut().push(1);
                graph().data.abort = true;
                0
            }),
            0,
        );
        let p2 = Rc::clone(&paint_log);
        paint_effect(
            Test,
            func(move |_| {
                p2.borrow_mut().push(2);
                0
            }),
            0,
        );
    });
    log.borrow_mut().clear();
    paint_log.borrow_mut().clear();

    // Abort mid-effect flush; second effect must stay deferred without preventing later updates.
    set(trigger, 1);
    flush(Test);
    assert!(graph().has_deferred());
    assert_eq!(*log.borrow(), [("first", 1)]);

    // Recover on the next turn without disposing the root.
    graph().data.abort = false;
    flush(Test);
    assert!(!graph().has_deferred());
    assert_eq!(*log.borrow(), [("first", 1), ("second", 2)]);

    // Subsequent writes continue to notify all observers normally.
    set(trigger, 2);
    flush(Test);
    assert_eq!(
        *log.borrow(),
        [("first", 1), ("second", 2), ("first", 2), ("second", 4)]
    );

    // Aborted paint pass preserves unrun paint callbacks for the next pass.
    run_paints(Test);
    assert_eq!(*paint_log.borrow(), [1]);
    assert!(graph().has_paints());
    graph().data.abort = false;
    run_paints(Test);
    assert_eq!(*paint_log.borrow(), [1, 2]);
    assert!(!graph().has_paints());

    // Aborting inside the memo update drain also preserves unrun memos and their downstream effects.
    let src = signal(0);
    let m1_log = Rc::new(RefCell::new(Vec::new()));
    let m2_log = Rc::new(RefCell::new(Vec::new()));
    let (r2, _) = with_root(Test, || {
        let l1 = Rc::clone(&m1_log);
        let m1 = memo(
            Test,
            func(move |_| {
                let v = get(src);
                if v == 1 {
                    graph().data.abort = true;
                }
                l1.borrow_mut().push(v);
                v
            }),
            0,
            Equals::Default,
            false,
        );
        let l2 = Rc::clone(&m2_log);
        let m2 = memo(
            Test,
            func(move |_| {
                let v = get(src) + 100;
                l2.borrow_mut().push(v);
                v
            }),
            0,
            Equals::Default,
            false,
        );
        effect(
            Test,
            Kind::UserEffect,
            func(move |_| {
                let _ = (get(m1), get(m2));
                0
            }),
            0,
        );
    });
    m1_log.borrow_mut().clear();
    m2_log.borrow_mut().clear();
    set(src, 1);
    flush(Test);
    assert_eq!(*m1_log.borrow(), [1]);
    assert!(m2_log.borrow().is_empty());
    assert!(graph().has_deferred());

    graph().data.abort = false;
    flush(Test);
    assert!(!graph().has_deferred());
    assert_eq!(*m2_log.borrow(), [101]);
    set(src, 2);
    flush(Test);
    assert_eq!(*m1_log.borrow(), [1, 2]);
    assert_eq!(*m2_log.borrow(), [101, 102]);
    dispose_owner(Test, r2);

    set(unrelated, 11);
    flush(Test);
    dispose_owner(Test, root);
}

#[test]
fn cross_phase_update_child_under_dirty_paint_owner_defers_until_paint_disposes_it() {
    let paint_source = signal(0);
    let update_source = signal(0);
    let child_runs = Rc::new(Cell::new(0));
    let runs = Rc::clone(&child_runs);
    paint_effect(
        Test,
        func(move |_| {
            if get(paint_source) == 0 {
                let runs = Rc::clone(&runs);
                render_effect(move || {
                    get(update_source);
                    runs.set(runs.get() + 1);
                });
            }
            0
        }),
        0,
    );
    run_paints(Test);
    assert_eq!(child_runs.get(), 1);

    set(paint_source, 1);
    set(update_source, 1);
    flush(Test);
    assert_eq!(child_runs.get(), 1);
    assert!(graph().has_deferred());

    run_paints(Test);
    flush(Test);
    assert_eq!(child_runs.get(), 1);
    assert!(!graph().has_deferred());
    assert!(!graph().has_paints());
}

#[test]
fn cross_phase_paint_child_defers_while_update_owner_is_dirty_and_runs_if_owner_survives() {
    let update_source = signal(0);
    let paint_source = signal(0);
    let parity = computed(move || get(update_source) % 2);
    let paint_child_runs = Rc::new(Cell::new(0));
    let runs = Rc::clone(&paint_child_runs);
    render_effect(move || {
        get(parity);
        let runs = Rc::clone(&runs);
        paint_effect(
            Test,
            func(move |_| {
                get(paint_source);
                runs.set(runs.get() + 1);
                0
            }),
            0,
        );
    });
    run_paints(Test);
    assert_eq!(paint_child_runs.get(), 1);

    flush_with(Test, || {
        set(update_source, 2);
        set(paint_source, 1);
        run_paints(Test);
        assert_eq!(paint_child_runs.get(), 1);
        assert!(graph().has_paints());
    });

    assert!(graph().has_paints());
    run_paints(Test);
    assert_eq!(paint_child_runs.get(), 2);
    assert!(!graph().has_paints());
}

#[test]
fn deferred_update_child_resumes_after_unchanged_paint_dependency() {
    let paint_source = signal(0);
    let update_source = signal(0);
    let parity = computed(move || get(paint_source) % 2);
    let child_runs = Rc::new(Cell::new(0));
    let runs = Rc::clone(&child_runs);
    paint_effect(
        Test,
        func(move |_| {
            get(parity);
            let runs = Rc::clone(&runs);
            render_effect(move || {
                get(update_source);
                runs.set(runs.get() + 1);
            });
            0
        }),
        0,
    );
    run_paints(Test);
    assert_eq!(child_runs.get(), 1);

    flush_with(Test, || {
        set(paint_source, 2);
        set(update_source, 1);
        run_paints(Test);
        assert!(!graph().has_paints());
    });
    // Under direct invalidation, unchanged `parity` does not spuriously queue the paint owner,
    // so the update child runs cleanly at the end of `flush_with` without waiting for paint.
    assert_eq!(child_runs.get(), 2);
    assert!(!graph().has_deferred());
    assert!(!graph().has_paints());
}

#[test]
fn paint_owned_upstream_memo_updates_and_redraws_the_paint() {
    let source = signal(1);
    let painted = Rc::new(Cell::new(0));
    let seen = Rc::clone(&painted);
    paint_effect(
        Test,
        func(move |_| {
            let derived = computed(move || get(source) * 10);
            seen.set(get(derived));
            0
        }),
        0,
    );
    run_paints(Test);
    assert_eq!(painted.get(), 10);
    assert!(!graph().has_paints());

    set(source, 2);
    flush(Test);
    assert!(!graph().has_deferred());
    run_paints(Test);
    assert_eq!(painted.get(), 20);
    assert!(!graph().has_deferred());
    assert!(!graph().has_paints());
}

#[test]
fn writes_auto_batch_and_schedule_flush_once() {
    let a = signal(0);
    let b = signal(0);
    let runs = Rc::new(Cell::new(0));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let r = Rc::clone(&runs);
    let log = Rc::clone(&seen);
    render_effect(move || {
        r.set(r.get() + 1);
        log.borrow_mut().push((get(a), get(b)));
    });
    assert_eq!(runs.get(), 1);
    graph().data.scheduled = 0;

    set(a, 1);
    set(a, 2);
    set(b, 3);
    assert_eq!(graph().data.scheduled, 1);
    assert_eq!(runs.get(), 1, "effects wait until flush");
    assert!(graph().has_pending());

    flush(Test);
    assert_eq!(runs.get(), 2);
    assert_eq!(*seen.borrow(), [(0, 0), (2, 3)]);
    assert!(!graph().has_pending());

    set(b, 4);
    assert_eq!(graph().data.scheduled, 2);
    flush(Test);
    assert_eq!(runs.get(), 3);
    assert_eq!(*seen.borrow(), [(0, 0), (2, 3), (2, 4)]);
}

#[test]
fn lazy_memo_reads_reflect_writes_before_flush_without_running_effects() {
    let a = signal(1);
    let b = computed(move || get(a) + 1);
    let c = computed(move || get(a) * 2);
    let d_runs = Rc::new(Cell::new(0));
    let d = {
        let d_runs = Rc::clone(&d_runs);
        computed(move || {
            d_runs.set(d_runs.get() + 1);
            get(b) + get(c)
        })
    };
    let eff_runs = Rc::new(Cell::new(0));
    let eff_seen = Rc::new(RefCell::new(Vec::new()));
    let r = Rc::clone(&eff_runs);
    let s = Rc::clone(&eff_seen);
    render_effect(move || {
        r.set(r.get() + 1);
        s.borrow_mut().push(get(d));
    });
    assert_eq!((d_runs.get(), eff_runs.get()), (1, 1));

    // Multi-hop PENDING chain (`a -> b/c -> d`) pulls latest without running effect.
    set(a, 2);
    assert_eq!(get(a), 2);
    assert_eq!(get(d), 7);
    assert_eq!(d_runs.get(), 2);
    assert_eq!(eff_runs.get(), 1);

    // Repeated write + lazy read before flush updates cleanly each time.
    set(a, 3);
    assert_eq!(get(d), 10);
    assert_eq!(d_runs.get(), 3);
    assert_eq!(eff_runs.get(), 1);

    flush(Test);
    assert_eq!(eff_runs.get(), 2);
    assert_eq!(*eff_seen.borrow(), [4, 10]);
}

#[test]
fn flush_with_runs_synchronously_without_scheduling_extra_flush() {
    let a = signal(0);
    let b = signal(0);
    let runs = Rc::new(Cell::new(0));
    let r = Rc::clone(&runs);
    render_effect(move || {
        let _ = (get(a), get(b));
        r.set(r.get() + 1);
    });
    graph().data.scheduled = 0;

    let result = flush_with(Test, || {
        set(a, 1);
        set(b, 2);
        assert_eq!(runs.get(), 1);
        42
    });
    assert_eq!(result, 42);
    assert_eq!(runs.get(), 2);
    assert_eq!(graph().data.scheduled, 0);
    assert!(!graph().has_pending());
}

#[test]
fn standalone_user_effect_defers_until_flush() {
    let a = signal(1);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&seen);
    graph().data.scheduled = 0;

    user_effect(move || log.borrow_mut().push(get(a)));
    assert!(seen.borrow().is_empty());
    assert_eq!(graph().data.scheduled, 1);
    assert!(graph().has_pending());

    set(a, 2);
    assert!(seen.borrow().is_empty());
    assert_eq!(graph().data.scheduled, 1);

    flush(Test);
    assert_eq!(*seen.borrow(), [2]);
    assert!(!graph().has_pending());
}

#[test]
fn flush_count_tracks_only_non_empty_flushes() {
    let a = signal(0);
    let (owner, ()) = with_root(Test, || {
        user_effect(move || {
            get(a);
        });
    });
    with_owner(Test, owner, || {
        user_effect(move || {
            get(a);
        });
    });
    render_effect(move || {
        get(a);
    });
    assert_eq!(graph().take_flush_count(), 0);

    flush(Test);
    flush_with(Test, || {});
    assert_eq!(graph().take_flush_count(), 0);

    set(a, 1);
    set(a, 2);
    assert_eq!(graph().take_flush_count(), 0);

    flush(Test);
    assert_eq!(graph().take_flush_count(), 1);
    flush(Test);
    assert_eq!(graph().take_flush_count(), 0);

    set(a, 2);
    flush(Test);
    assert_eq!(graph().take_flush_count(), 0);

    flush_with(Test, || {
        set(a, 3);
        set(a, 4);
    });
    assert_eq!(graph().take_flush_count(), 1);
}

#[test]
fn deep_dependency_chains_invalidate_and_refresh_without_stack_recursion() {
    let source = signal(1);
    let (root, leaf) = with_root(Test, || {
        (0..10_000).fold(source, |parent, _| {
            let node = computed(move || get(parent) + 1);
            let _ = get(node);
            node
        })
    });
    flush_with(Test, || {
        set(source, 2);
        assert_eq!(get(leaf), 10_002);
    });
    dispose_owner(Test, root);
    assert_eq!(graph().slots().0, 1);
}

#[test]
fn lazy_memo_skips_unobserved_runs_and_activates_on_subscription() {
    let source = signal(1);
    let runs = Rc::new(Cell::new(0));
    let r = Rc::clone(&runs);
    let doubled = computed(move || {
        r.set(r.get() + 1);
        get(source) * 2
    });
    assert_eq!(runs.get(), 0, "lazy memo must not run at creation");

    let scheduled_before = graph().data.scheduled;
    set(source, 2);
    assert_eq!(runs.get(), 0, "unobserved memo does not run on write");
    assert_eq!(
        graph().data.scheduled,
        scheduled_before,
        "unobserved memo does not schedule a flush"
    );

    assert_eq!(get(doubled), 4, "first read computes lazily");
    assert_eq!(runs.get(), 1);

    set(source, 3);
    flush(Test);
    assert_eq!(
        runs.get(),
        1,
        "still unobserved after direct read: flush does not eagerly recompute"
    );
    assert_eq!(get(doubled), 6, "subsequent direct read pulls latest value");
    assert_eq!(runs.get(), 2);

    // Subscribing via an effect activates push scheduling; disposing deactivates it.
    let seen = Rc::new(RefCell::new(Vec::new()));
    let (root, ()) = with_root(Test, || {
        let seen = Rc::clone(&seen);
        render_effect(move || seen.borrow_mut().push(get(doubled)));
    });
    assert_eq!(*seen.borrow(), [6]);
    assert_eq!(runs.get(), 2, "reading clean memo reuses cache");

    set(source, 4);
    flush(Test);
    assert_eq!(*seen.borrow(), [6, 8]);
    assert_eq!(runs.get(), 3);

    dispose_owner(Test, root);
    let scheduled_after_dispose = graph().data.scheduled;
    set(source, 5);
    flush(Test);
    assert_eq!(
        runs.get(),
        3,
        "after observer disposal, memo returns to lazy mode"
    );
    assert_eq!(graph().data.scheduled, scheduled_after_dispose);
    assert_eq!(get(doubled), 10);
    assert_eq!(runs.get(), 4);
}

#[test]
fn deep_owner_chains_dispose_children_before_parents() {
    let root = graph().root();
    let count = Rc::new(Cell::new(0));
    let mut owner = root;
    for depth in 0..10_000 {
        graph().set_owner(owner);
        owner = graph().computation(Kind::Effect, func(|_| 0), 0);
        graph().set_owner(owner);
        let count = Rc::clone(&count);
        assert!(
            graph()
                .on_cleanup(Box::new(move || {
                    assert_eq!(count.get(), 9_999 - depth);
                    count.set(count.get() + 1);
                }))
                .is_ok()
        );
    }
    dispose_owner(Test, root);
    assert_eq!(count.get(), 10_000);
    assert_eq!(graph().slots().0, 0);
}

#[test]
fn unwinding_restores_owner_listener_and_update_round() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let source = signal(1);
    let result = Rc::new(Cell::new(0));
    let (root, _) = with_root(Test, || {
        let result = Rc::clone(&result);
        user_effect(move || result.set(get(source)));
    });
    assert_eq!(result.get(), 1);

    assert!(
        catch_unwind(|| flush_with(Test, || {
            set(source, 2);
            with_root_under(Test, root, || untracked(Test, || panic!("callback failed")));
        }))
        .is_err()
    );
    assert_eq!(graph().owner(), NONE);
    flush(Test);
    assert_eq!(result.get(), 2);

    let callback: Func = Rc::new(|_| panic!("computation failed"));
    let node = with_owner(Test, root, || {
        graph().computation(Kind::Memo, Rc::clone(&callback), 0)
    });
    assert!(catch_unwind(AssertUnwindSafe(|| update_computation(Test, node))).is_err());
    assert_eq!(Rc::strong_count(&callback), 2);
    assert_eq!(graph().owner(), NONE);
    assert_eq!(graph().listener, NONE);

    set(source, 3);
    flush(Test);
    assert_eq!(result.get(), 3);
    dispose_owner(Test, root);
}

#[test]
fn repeated_nonconsecutive_reads_share_one_dependency_edge() {
    let (left, right) = (signal(1), signal(2));
    let node = computed(move || get(left) + get(right) + get(left));
    assert_eq!(get(node), 4);
    assert_eq!(
        graph()
            .edges
            .source_ids(graph().nodes.as_slice(), node)
            .len(),
        2
    );
    set(left, 3);
    assert_eq!(get(node), 8);
}

#[test]
fn sibling_effect_survives_effect_panic() {
    let source = signal(0);
    let observed = Rc::new(Cell::new(0));
    with_root(Test, || {
        user_effect(move || {
            if get(source) == 1 {
                panic!("first effect failed");
            }
        });
        let observed = Rc::clone(&observed);
        user_effect(move || observed.set(get(source)));
    });
    set(source, 1);
    let scheduled_before = graph().data.scheduled;
    assert!(std::panic::catch_unwind(|| flush(Test)).is_err());
    assert_eq!(graph().data.scheduled, scheduled_before + 1);
    flush(Test);
    assert_eq!(observed.get(), 1);
    set(source, 2);
    flush(Test);
    assert_eq!(observed.get(), 2);
}

#[test]
fn settled_memo_resuspending_notifies_probe_pending_observer() {
    let branch = signal(0);
    let pending_seen = Rc::new(RefCell::new(Vec::new()));
    let (root, _) = with_root(Test, || {
        let m = memo(
            Test,
            func(move |_| {
                let b = get(branch);
                if b == 1 {
                    graph().data.suspend = true;
                }
                b * 10
            }),
            0,
            Equals::Default,
            false,
        );
        let seen = Rc::clone(&pending_seen);
        user_effect(move || {
            let (val, is_pending) = probe_pending(Test, || get(m));
            seen.borrow_mut().push((val, is_pending));
        });
    });
    assert_eq!(*pending_seen.borrow(), [(0, false)]);

    set(branch, 1);
    flush(Test);
    assert_eq!(*pending_seen.borrow(), [(0, false), (0, true)]);

    set(branch, 2);
    flush(Test);
    assert_eq!(*pending_seen.borrow(), [(0, false), (0, true), (20, false)]);
    dispose_owner(Test, root);
}

#[test]
fn abort_in_update_round_reschedules_flush() {
    let trigger = signal(0);
    let observed = Rc::new(Cell::new(0));
    let (root, _) = with_root(Test, || {
        let m1 = memo(
            Test,
            func(move |_| {
                let v = get(trigger);
                if v == 1 {
                    graph().data.abort = true;
                }
                v
            }),
            0,
            Equals::Default,
            false,
        );
        let observed = Rc::clone(&observed);
        user_effect(move || {
            observed.set(get(m1));
        });
    });
    assert_eq!(observed.get(), 0);

    let scheduled_before = graph().data.scheduled;
    set(trigger, 1);
    assert_eq!(graph().data.scheduled, scheduled_before + 1);
    flush(Test);
    assert!(graph().has_deferred());
    assert_eq!(graph().data.scheduled, scheduled_before + 2);

    graph().data.abort = false;
    flush(Test);
    assert!(!graph().has_deferred());
    assert_eq!(observed.get(), 1);
    dispose_owner(Test, root);
}

#[test]
fn dynamic_branch_switch_reuses_prefix_and_deactivates_dropped_tail() {
    let cond = signal(1);
    let shared = signal(10);
    let a = signal(1);
    let b = signal(2);
    let runs = Rc::new(Cell::new(0));
    let out = Rc::new(Cell::new(0));
    let (root, eff) = with_root(Test, || {
        let runs = Rc::clone(&runs);
        let out = Rc::clone(&out);
        render_effect(move || {
            runs.set(runs.get() + 1);
            let s = get(shared);
            let c = get(cond);
            let tail = if c != 0 { get(a) } else { get(b) };
            out.set(s + tail);
        })
    });
    assert_eq!((runs.get(), out.get()), (1, 11));
    assert_eq!(graph().nodes[shared as usize].active_observers, 1);
    assert_eq!(graph().nodes[a as usize].active_observers, 1);
    assert_eq!(graph().nodes[b as usize].active_observers, 0);
    let first_source = || {
        graph()
            .edges
            .source_ids(graph().nodes.as_slice(), eff)
            .first()
            .copied()
    };
    assert_eq!(first_source(), Some(shared));

    set(cond, 0);
    flush(Test);
    assert_eq!((runs.get(), out.get()), (2, 12));
    assert_eq!(first_source(), Some(shared));
    assert_eq!(graph().nodes[a as usize].active_observers, 0);
    assert_eq!(graph().nodes[b as usize].active_observers, 1);

    set(a, 99);
    flush(Test);
    assert_eq!(runs.get(), 2, "dropped branch must not retrigger effect");

    set(cond, 1);
    flush(Test);
    assert_eq!((runs.get(), out.get()), (3, 109));
    assert_eq!(first_source(), Some(shared));
    assert_eq!(graph().nodes[a as usize].active_observers, 1);
    assert_eq!(graph().nodes[b as usize].active_observers, 0);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn reordered_dependencies_preserve_first_read_source_order() {
    let order = signal(0);
    let a = signal(1);
    let b = signal(2);
    let c = signal(3);
    let (root, eff) = with_root(Test, || {
        render_effect(move || match get(order) {
            0 => {
                let _ = (get(a), get(b), get(c));
            }
            1 => {
                let _ = (get(c), get(a), get(b), get(a));
            }
            _ => {
                let _ = (get(c), get(b), get(a));
            }
        })
    });
    let sources_of =
        |id: u32| -> Vec<u32> { graph().edges.source_ids(graph().nodes.as_slice(), id) };
    assert_eq!(sources_of(eff), [order, a, b, c]);

    set(order, 1);
    flush(Test);
    assert_eq!(sources_of(eff), [order, c, a, b]);

    set(order, 2);
    flush(Test);
    assert_eq!(sources_of(eff), [order, c, b, a]);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn write_to_unread_previous_dependency_during_rerun_does_not_retrigger() {
    let flag = signal(0);
    let old_dep = signal(10);
    let runs = Rc::new(Cell::new(0));
    let (root, eff) = with_root(Test, || {
        let runs = Rc::clone(&runs);
        render_effect(move || {
            runs.set(runs.get() + 1);
            if get(flag) == 0 {
                get(old_dep);
            } else {
                set(old_dep, 99);
            }
        })
    });
    assert_eq!(runs.get(), 1);
    assert_eq!(
        graph()
            .edges
            .observer_ids(graph().nodes.as_slice(), old_dep)
            .len(),
        1
    );

    set(flag, 1);
    flush(Test);
    assert_eq!(
        runs.get(),
        2,
        "writing unread previous dependency must not retrigger"
    );
    assert_eq!(get(old_dep), 99);
    assert_eq!(
        graph()
            .edges
            .source_ids(graph().nodes.as_slice(), eff)
            .len(),
        1
    );
    assert!(
        !graph()
            .edges
            .has_observers(graph().nodes.as_slice(), old_dep)
    );
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn disposing_confirmed_source_mid_run_keeps_tail_unconfirmed() {
    let phase = signal(0);
    let (a_owner, a) = with_root(Test, || graph().owned_signal(1, Equals::Default));
    let b = signal(2);
    let c = signal(3);
    let runs = Rc::new(Cell::new(0));
    let saw_tail_confirmed = Rc::new(Cell::new(true));
    let (root, eff) = with_root(Test, || {
        let runs = Rc::clone(&runs);
        let saw_tail_confirmed = Rc::clone(&saw_tail_confirmed);
        render_effect(move || {
            runs.set(runs.get() + 1);
            let p = get(phase);
            if p == 0 {
                get(a);
                get(b);
                get(c);
            } else {
                get(a);
                get(b);
                dispose_owner(Test, a_owner);
                let me = graph().listener();
                let confirmed = graph()
                    .edges
                    .is_source_confirmed(graph().nodes.as_slice(), me, c)
                    .expect("c still in speculative tail");
                saw_tail_confirmed.set(confirmed);
                // Mutating unconfirmed tail `c` must not retrigger this effect.
                set(c, 99);
            }
        })
    });
    assert_eq!(runs.get(), 1);

    set(phase, 1);
    flush(Test);
    assert!(!saw_tail_confirmed.get(), "c must remain unconfirmed");
    assert_eq!(runs.get(), 2);
    assert_eq!(
        graph()
            .edges
            .source_ids(graph().nodes.as_slice(), eff)
            .len(),
        2
    );
    assert!(!graph().edges.has_observers(graph().nodes.as_slice(), c));
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn disposing_nonlast_confirmed_source_repairs_backlinks() {
    let phase = signal(0);
    let (a_owner, a) = with_root(Test, || graph().owned_signal(1, Equals::Default));
    let b = signal(2);
    let c = signal(3);
    // Keep extra observers on a, b, and c so backlink swap-remove indices are non-trivial.
    let (extra_root, _) = with_root(Test, || {
        render_effect(move || {
            let _ = (get(a), get(b), get(c));
        });
    });
    let runs = Rc::new(Cell::new(0));
    let (root, eff) = with_root(Test, || {
        let runs = Rc::clone(&runs);
        render_effect(move || {
            runs.set(runs.get() + 1);
            if get(phase) == 0 {
                // Arrange sources as [A, B, C, phase] then reorder on phase == 1.
                let _ = (get(a), get(b), get(c));
            } else {
                // Read [A, B | C] explicitly by reading A then B, leaving C unconfirmed.
                get(a);
                get(b);
                // Verify A is not the last confirmed source before destroying it.
                let me = graph().listener();
                let g = graph();
                assert_eq!(
                    g.edges.is_source_confirmed(g.nodes.as_slice(), me, a),
                    Some(true)
                );
                assert_eq!(
                    g.edges.is_source_confirmed(g.nodes.as_slice(), me, b),
                    Some(true)
                );
                assert_eq!(
                    g.edges.is_source_confirmed(g.nodes.as_slice(), me, c),
                    Some(false)
                );
                dispose_owner(Test, a_owner);
                // Mid-run backlinks for B and C must remain exact.
                let g = graph();
                g.edges.assert_invariants(g.nodes.as_slice(), me);
                assert_eq!(
                    g.edges.is_source_confirmed(g.nodes.as_slice(), me, b),
                    Some(true)
                );
                assert_eq!(
                    g.edges.is_source_confirmed(g.nodes.as_slice(), me, c),
                    Some(false)
                );
                set(c, 123);
            }
        })
    });
    assert_eq!(runs.get(), 1);
    set(phase, 1);
    flush(Test);
    assert_eq!(runs.get(), 2);
    assert_eq!(
        graph()
            .edges
            .source_ids(graph().nodes.as_slice(), eff)
            .len(),
        2
    );
    check_links();
    dispose_owner(Test, root);
    dispose_owner(Test, extra_root);
    check_links();
}

#[test]
fn nested_lazy_memo_sharing_source_does_not_break_outer_dedup() {
    let s = signal(1);
    let t = signal(10);
    let inner_runs = Rc::new(Cell::new(0));
    let outer_runs = Rc::new(Cell::new(0));
    let (root, (inner, outer, out)) = with_root(Test, || {
        let inner = {
            let inner_runs = Rc::clone(&inner_runs);
            computed(move || {
                inner_runs.set(inner_runs.get() + 1);
                get(s) + get(t)
            })
        };
        let outer = {
            let outer_runs = Rc::clone(&outer_runs);
            computed(move || {
                outer_runs.set(outer_runs.get() + 1);
                let first = get(s);
                let mid = get(inner);
                let again = get(s);
                first + mid + again
            })
        };
        let out = Rc::new(Cell::new(0));
        let out_c = Rc::clone(&out);
        render_effect(move || out_c.set(get(outer)));
        (inner, outer, out)
    });
    assert_eq!(out.get(), 13);
    assert_eq!((inner_runs.get(), outer_runs.get()), (1, 1));
    assert_eq!(
        graph()
            .edges
            .source_ids(graph().nodes.as_slice(), inner)
            .len(),
        2
    );
    assert_eq!(
        graph()
            .edges
            .source_ids(graph().nodes.as_slice(), outer)
            .len(),
        2
    );

    set(s, 2);
    flush(Test);
    assert_eq!(out.get(), 16);
    assert_eq!((inner_runs.get(), outer_runs.get()), (2, 2));
    check_links();

    // Update `t` and read `outer` lazily while `inner` must rerun mid-outer tracking.
    set(t, 20);
    assert_eq!(get(outer), 26);
    flush(Test);
    assert_eq!(out.get(), 26);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn deep_memo_chain_update_performs_zero_activation_traversals() {
    let source = signal(0);
    let last = Rc::new(Cell::new(0));
    let (root, ()) = with_root(Test, || {
        let leaf = (0..512).fold(source, |prev, _| computed(move || get(prev) + 1));
        let last = Rc::clone(&last);
        render_effect(move || last.set(get(leaf)));
    });
    flush(Test);
    assert_eq!(last.get(), 512);

    // Warm up steady-state updates.
    for v in 1..=2 {
        set(source, v);
        flush(Test);
    }

    reset_activation_visits();
    for v in 3..=7 {
        set(source, v);
        flush(Test);
    }
    assert_eq!(
        activation_visits(),
        0,
        "steady-state deep chain updates must perform zero activation/deactivation visits"
    );
    assert_eq!(last.get(), 519);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn abandoned_memo_does_not_run_after_branch_write() {
    let enabled = signal(1);
    let source = signal(0);
    let runs = Rc::new(Cell::new(0));
    let (root, value) = with_root(Test, || {
        let runs = Rc::clone(&runs);
        let value = computed(move || {
            runs.set(runs.get() + 1);
            get(source)
        });
        render_effect(move || {
            if get(enabled) != 0 {
                get(value);
            } else {
                set(source, 1);
            }
        });
        value
    });
    assert_eq!(runs.get(), 1);
    assert_eq!(get(value), 0);

    graph().data.scheduled = 0;
    let _ = graph().take_flush_count();
    flush_with(Test, || set(enabled, 0));
    assert_eq!(
        runs.get(),
        1,
        "abandoned memo must not rerun when writing its source in the else branch"
    );
    assert_eq!(graph().data.scheduled, 0);
    assert_eq!(graph().take_flush_count(), 1);

    // No spurious follow-up flush remains queued.
    flush(Test);
    assert_eq!(graph().take_flush_count(), 0);
    assert_eq!(runs.get(), 1);

    // Direct lazy read still computes the latest value.
    assert_eq!(get(value), 1);
    assert_eq!(runs.get(), 2);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn nested_flush_during_speculative_tail_isolation() {
    let enabled = signal(1);
    let source = signal(0);
    let other = signal(0);
    let value_runs = Rc::new(Cell::new(0));
    let other_seen = Rc::new(Cell::new(0));
    let (root, (value, outer)) = with_root(Test, || {
        let value = {
            let value_runs = Rc::clone(&value_runs);
            computed(move || {
                value_runs.set(value_runs.get() + 1);
                get(source)
            })
        };
        let other_seen = Rc::clone(&other_seen);
        render_effect(move || {
            other_seen.set(get(other));
        });
        // Trigger `outer` via lazy `get(outer)` outside an update round so `flush_with`
        // runs a true nested update round while `tracking_depth == 1`.
        let outer = computed(move || {
            if get(enabled) != 0 {
                get(value)
            } else {
                set(source, 1);
                flush_with(Test, || set(other, 42));
                99
            }
        });
        (value, outer)
    });
    // Observe `outer` through a second root memo pinned active, then read `outer` directly
    // outside a round after switching `enabled`.
    graph().pin_active(outer);
    assert_eq!(get(outer), 0);
    assert_eq!(value_runs.get(), 1);

    // Write `enabled = 0` without flushing, then pull `outer` directly so `updates` is None
    // and `tracking_depth == 1` when `flush_with` executes inside `outer`.
    set(enabled, 0);
    assert_eq!(get(outer), 99);
    assert_eq!(other_seen.get(), 42);
    assert_eq!(
        value_runs.get(),
        1,
        "nested flush must not run memo sitting only in outer speculative tail"
    );
    assert_eq!(get(value), 1);
    assert_eq!(value_runs.get(), 2);
    graph().unpin_active(outer);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn reentrant_self_rerun_during_clean_node_and_call_keeps_latest_edges() {
    // Part A: self-rerun triggered during `clean_node`.
    {
        let trigger = signal(0);
        let a = signal(1);
        let b = signal(2);
        let c = signal(3);
        let reentered = Rc::new(Cell::new(false));
        let self_id = Rc::new(Cell::new(NONE));
        let (root, m) = with_root(Test, || {
            let reentered = Rc::clone(&reentered);
            let self_id_in = Rc::clone(&self_id);
            let m = computed(move || {
                let reentered = Rc::clone(&reentered);
                let self_id = Rc::clone(&self_id_in);
                let t = get(trigger);
                if t == 0 {
                    let _ = graph().on_cleanup(Box::new(move || {
                        if !reentered.replace(true) {
                            set(trigger, 1);
                            let _ = get(self_id.get());
                        }
                    }));
                    get(a)
                } else {
                    get(b) + get(c)
                }
            });
            self_id.set(m);
            m
        });
        assert_eq!(get(m), 1);
        set(a, 10);
        assert_eq!(get(m), 5);
        let srcs = graph().edges.source_ids(graph().nodes.as_slice(), m);
        assert_eq!(srcs, [trigger, b, c]);
        check_links();
        dispose_owner(Test, root);
    }

    // Part B: self-rerun triggered during `h.call`.
    {
        let mode = signal(0);
        let a = signal(1);
        let b = signal(2);
        let self_id = Rc::new(Cell::new(NONE));
        let (root, m) = with_root(Test, || {
            let self_id_in = Rc::clone(&self_id);
            let m = computed(move || {
                let m = get(mode);
                if m == 1 {
                    set(mode, 2);
                    // Re-enter the same memo while the outer call frame is still active.
                    update_computation(Test, self_id_in.get());
                    // Read `a` in the stale outer frame after inner run already settled `[mode, b]`.
                    return get(a) + 1000;
                }
                if m == 0 { get(a) } else { get(b) }
            });
            self_id.set(m);
            m
        });
        assert_eq!(get(m), 1);
        set(mode, 1);
        assert_eq!(get(m), 2);
        check_links();
        dispose_owner(Test, root);
    }
    check_links();
}

#[test]
fn disposed_memo_with_live_handle_in_cleanup_skips_call_and_clears_edges() {
    let s = signal(1);
    let body_runs = Rc::new(Cell::new(0));
    let root_cell = Rc::new(Cell::new(NONE));
    let (root, m) = with_root(Test, || {
        let body_runs = Rc::clone(&body_runs);
        let root_cell = Rc::clone(&root_cell);
        memo(
            Test,
            func(move |_| {
                body_runs.set(body_runs.get() + 1);
                let v = get(s);
                let root_cell = Rc::clone(&root_cell);
                let _ = graph().on_cleanup(Box::new(move || {
                    dispose_owner(Test, root_cell.get());
                }));
                v * 10
            }),
            0,
            Equals::Default,
            true,
        )
    });
    root_cell.set(root);
    assert_eq!(get(m), 10);
    assert_eq!(body_runs.get(), 1);

    set(s, 2);
    assert_eq!(get(m), 10, "disposed memo keeps its last value for handle");
    assert_eq!(body_runs.get(), 1, "cleanup disposed memo before body");
    assert!(graph().disposed(m));
    assert!(!graph().edges.has_sources(graph().nodes.as_slice(), m));
    assert!(!graph().edges.has_observers(graph().nodes.as_slice(), s));
    check_links();

    if let Some(held) = graph().drop_handle(m) {
        held.free(Test);
    }
    check_links();
}

#[test]
fn panic_mid_computation_keeps_read_prefix_and_truncates_stale_tail() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let do_panic = signal(0);
    let a = signal(1);
    let b = signal(2);
    let c = signal(3);
    let (root, m) = with_root(Test, || {
        computed(move || {
            let p = get(do_panic);
            let va = get(a);
            if p != 0 {
                panic!("mid-computation panic");
            }
            va + get(b) + get(c)
        })
    });
    assert_eq!(get(m), 6);
    assert_eq!(
        graph().edges.source_ids(graph().nodes.as_slice(), m).len(),
        4
    );

    set(do_panic, 1);
    let result = catch_unwind(AssertUnwindSafe(|| get(m)));
    assert!(result.is_err());
    assert_eq!(graph().tracking_depth, 0);
    assert!(!ActiveEdges::is_tracking(&graph().nodes[m as usize].edges));
    let srcs = graph().edges.source_ids(graph().nodes.as_slice(), m);
    assert_eq!(srcs, [do_panic, a]);
    assert!(!graph().edges.has_observers(graph().nodes.as_slice(), b));
    assert!(!graph().edges.has_observers(graph().nodes.as_slice(), c));
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn async_error_ignores_unconfirmed_observers() {
    let flag = signal(1);
    let keep_other = signal(0);
    let source = signal(0);
    let observed_unconfirmed = Rc::new(Cell::new(None));
    let observed_confirmed = Rc::new(Cell::new(None));
    let (root, m) = with_root(Test, || {
        let m = memo(Test, func(move |_| get(source)), 0, Equals::Default, true);
        let generation = graph().generation(m);
        let observed_unconfirmed = Rc::clone(&observed_unconfirmed);
        let observed_confirmed = Rc::clone(&observed_confirmed);
        render_effect(move || {
            if get(flag) != 0 {
                let _ = get(m);
                observed_confirmed.set(Some(graph().is_memo_with_observers(m, generation)));
            } else {
                observed_unconfirmed.set(Some(graph().is_memo_with_observers(m, generation)));
            }
        });
        render_effect(move || {
            if get(keep_other) != 0 {
                let _ = get(m);
            }
        });
        m
    });
    let generation = graph().generation(m);
    assert!(graph().is_memo_with_observers(m, generation));
    assert_eq!(observed_confirmed.get(), Some(true));

    // Only observer abandons `m`: while `m` sits in unconfirmed tail, must report false.
    set(flag, 0);
    flush(Test);
    assert_eq!(observed_unconfirmed.get(), Some(false));
    assert!(!graph().is_memo_with_observers(m, generation));

    // Re-subscribe both observers; abandoning in one while other stays confirmed reports true.
    set(flag, 1);
    set(keep_other, 1);
    flush(Test);
    observed_unconfirmed.set(None);
    set(flag, 0);
    flush(Test);
    assert_eq!(observed_unconfirmed.get(), Some(true));
    assert!(graph().is_memo_with_observers(m, generation));
    check_links();
    dispose_owner(Test, root);
    if let Some(held) = graph().drop_handle(m) {
        held.free(Test);
    }
    check_links();
}

#[test]
fn visit_epoch_wrap_resets_all_marks() {
    let source = signal(0);
    let flag = signal(1);
    let (root, (m_live, m_abandoned, m_mid)) = with_root(Test, || {
        let m_live = computed(move || get(source) + 1);
        render_effect(move || {
            let _ = get(m_live);
        });
        let m_abandoned = computed(move || get(source) + 2);
        let m_mid = computed(move || get(m_abandoned) + 1);
        render_effect(move || {
            if get(flag) != 0 {
                let _ = get(m_mid);
            }
        });
        (m_live, m_abandoned, m_mid)
    });
    flush(Test);
    // Simulate mid-tracking state where the effect watching `m_mid` has `m_mid` in its
    // unconfirmed tail, forcing `has_logical_active_sink` to traverse
    // `m_abandoned -> m_mid -> effect` and advance `visit_epoch`.
    let eff = graph().edges.observer_ids(graph().nodes.as_slice(), m_mid)[0];
    let saved_sources = graph().edges.source_ids(graph().nodes.as_slice(), eff);
    let added = graph()
        .edges
        .enter_speculative_tracking(graph().nodes.as_mut_slice(), eff);
    graph().speculative_memo_edges = graph().speculative_memo_edges.saturating_add(added);
    let max_epoch = 0x7fff_ffff_u32;
    let prev_tag = ((max_epoch - 1) << 1) | 1;
    graph().nodes[m_live as usize].visited_epoch = prev_tag;
    graph().nodes[m_abandoned as usize].visited_epoch = prev_tag;
    graph().visit_epoch = max_epoch - 1;

    assert!(graph().is_logically_active(m_live));
    assert_eq!(graph().visit_epoch, max_epoch);
    // Wrapping from 0x7fff_ffff -> 0 resets all node stamps and advances epoch to 1.
    assert!(!graph().is_logically_active(m_abandoned));
    assert_eq!(graph().visit_epoch, 1);
    assert_eq!(graph().nodes[m_live as usize].visited_epoch, 0);
    assert_eq!(graph().nodes[m_abandoned as usize].visited_epoch, 1 << 1);
    assert!(graph().is_logically_active(m_live));
    assert_eq!(graph().visit_epoch, 2);
    assert_eq!(graph().nodes[m_live as usize].visited_epoch, (2 << 1) | 1);

    for src in saved_sources {
        let re = graph().edges.track(graph().nodes.as_mut_slice(), eff, src);
        if matches!(
            re,
            TrackResult::ReusedSpeculative {
                source_is_memo: true
            }
        ) {
            graph().dec_speculative_memo_edges(1);
        }
    }
    let delta =
        graph()
            .edges
            .finish_tracking(graph().nodes.as_mut_slice(), eff, false, &mut |_| {});
    graph().dec_speculative_memo_edges(delta.dropped_speculative_memos);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn queued_node_reuse_does_not_consume_new_generation() {
    let s = signal(0);
    let (root1, m1) = with_root(Test, || {
        let m1 = computed(move || get(s) + 1);
        render_effect(move || {
            let _ = get(m1);
        });
        m1
    });
    let gen1 = graph().generation(m1);
    // Queue `(m1, gen1)` in `pending_updates`.
    set(s, 1);
    assert!(
        graph()
            .scheduler
            .pending_updates
            .iter()
            .any(|(key, _)| key.id == m1 && key.generation == gen1)
    );
    dispose_owner(Test, root1);

    let m2_runs = Rc::new(Cell::new(0));
    let (root2, m2) = with_root(Test, || {
        let m2_runs = Rc::clone(&m2_runs);
        computed(move || {
            m2_runs.set(m2_runs.get() + 1);
            get(s) + 100
        })
    });
    let gen2 = graph().generation(m2);
    assert_ne!((m1, gen1), (m2, gen2));
    flush(Test);
    assert_eq!(
        m2_runs.get(),
        0,
        "stale queued entry for old generation must not run reused slot"
    );
    check_links();
    dispose_owner(Test, root2);
    check_links();
}

#[test]
fn unchanged_gate_does_not_leave_paint_pending() {
    let source = signal(0);
    let paint_runs = Rc::new(Cell::new(0));
    let (root, (memo_a, memo_b, paint_id)) = with_root(Test, || {
        let memo_a = computed(move || get(source) % 2);
        let memo_b = computed(move || get(memo_a) + 1);
        let paint_runs = Rc::clone(&paint_runs);
        let paint_id = paint_effect(
            Test,
            func(move |_| {
                paint_runs.set(paint_runs.get() + 1);
                get(memo_b)
            }),
            0,
        );
        (memo_a, memo_b, paint_id)
    });
    run_paints(Test);
    assert_eq!(paint_runs.get(), 1);
    assert!(!graph().has_paints());

    // Parity stays 0: Memo A stops the change, Memo B and Paint reset to CLEAN.
    set(source, 2);
    flush(Test);
    run_paints(Test);
    assert_eq!(paint_runs.get(), 1);
    assert!(!graph().has_paints());
    assert_eq!(graph().dirty_state(memo_a), DirtyState::Clean);
    assert_eq!(graph().dirty_state(memo_b), DirtyState::Clean);
    assert_eq!(graph().dirty_state(paint_id), DirtyState::Clean);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn pinned_memo_survives_lazy_pending_strategy() {
    let source = signal(1);
    let runs = Rc::new(Cell::new(0));
    let (root, m) = with_root(Test, || {
        let runs = Rc::clone(&runs);
        computed(move || {
            runs.set(runs.get() + 1);
            get(source) * 10
        })
    });
    assert_eq!(get(m), 10);
    assert_eq!(runs.get(), 1);
    assert!(!graph().edges.has_observers(graph().nodes.as_slice(), m));

    graph().pin_active(m);
    set(source, 2);
    flush(Test);
    assert_eq!(
        runs.get(),
        2,
        "pinned memo with 0 observers must update on push"
    );
    assert_eq!(*graph().value(m), 20);

    graph().unpin_active(m);
    set(source, 3);
    flush(Test);
    assert_eq!(runs.get(), 2, "unpinned memo returns to lazy mode");
    assert_eq!(get(m), 30);
    assert_eq!(runs.get(), 3);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn repinned_memo_resumes_push_updates_single_layer() {
    let source = signal(0);
    let runs = Rc::new(Cell::new(0));
    let (root, m) = with_root(Test, || {
        let runs = Rc::clone(&runs);
        computed(move || {
            runs.set(runs.get() + 1);
            get(source) * 10
        })
    });
    graph().pin_active(m);
    assert_eq!(get(m), 0);
    assert_eq!(runs.get(), 1);

    // Queue `m` while pinned, unpin before flush, then flush.
    set(source, 1);
    graph().unpin_active(m);
    flush(Test);
    assert_eq!(graph().dirty_state(m), DirtyState::Clean);

    // Re-pinning must resume push updates on the next write.
    graph().pin_active(m);
    set(source, 2);
    flush(Test);
    assert_eq!(graph().dirty_state(m), DirtyState::Clean);
    assert_eq!(*graph().value(m), 20);
    assert_eq!(runs.get(), 3);

    graph().unpin_active(m);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn repinned_memo_resumes_push_updates_two_layer() {
    let source = signal(0);
    let m1_runs = Rc::new(Cell::new(0));
    let m2_runs = Rc::new(Cell::new(0));
    let (root, (m1, m2)) = with_root(Test, || {
        let m1_runs = Rc::clone(&m1_runs);
        let m1 = computed(move || {
            m1_runs.set(m1_runs.get() + 1);
            get(source) + 1
        });
        let m2_runs = Rc::clone(&m2_runs);
        let m2 = computed(move || {
            m2_runs.set(m2_runs.get() + 1);
            get(m1) * 10
        });
        (m1, m2)
    });
    graph().pin_active(m2);
    assert_eq!(get(m2), 10);
    assert_eq!((m1_runs.get(), m2_runs.get()), (1, 1));

    // Queue both memos while `m2` is pinned, unpin before flush, then flush.
    set(source, 1);
    graph().unpin_active(m2);
    flush(Test);
    assert_eq!(graph().dirty_state(m1), DirtyState::Clean);
    // Under direct invalidation, `m2` stays lazily Dirty without running while unpinned.
    assert_eq!(graph().dirty_state(m2), DirtyState::Dirty);
    assert_eq!((m1_runs.get(), m2_runs.get()), (2, 1));

    // Re-pinning `m2` must resume push updates through both layers.
    graph().pin_active(m2);
    set(source, 2);
    flush(Test);
    assert_eq!(graph().dirty_state(m1), DirtyState::Clean);
    assert_eq!(graph().dirty_state(m2), DirtyState::Clean);
    assert_eq!(*graph().value(m1), 3);
    assert_eq!(*graph().value(m2), 30);
    assert_eq!((m1_runs.get(), m2_runs.get()), (3, 2));

    graph().unpin_active(m2);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn disposed_observer_does_not_leave_paint_owned_by_memo_stuck() {
    let source = signal(0);
    let paint_runs = Rc::new(Cell::new(0));
    let (root, (m, ext_eff)) = with_root(Test, || {
        let paint_runs = Rc::clone(&paint_runs);
        let m = computed(move || {
            let v = get(source);
            let paint_runs = Rc::clone(&paint_runs);
            paint_effect(
                Test,
                func(move |_| {
                    paint_runs.set(paint_runs.get() + 1);
                    get(source) + v
                }),
                0,
            );
            v
        });
        let ext_eff = render_effect(move || {
            let _ = get(m);
        });
        (m, ext_eff)
    });
    flush(Test);
    run_paints(Test);
    assert_eq!(paint_runs.get(), 1);
    assert!(!graph().has_paints());

    // Queue memo (and its owned paint), then dispose the external observer before flush.
    set(source, 1);
    dispose(Test, ext_eff);
    flush(Test);
    assert_eq!(graph().dirty_state(m), DirtyState::Clean);
    run_paints(Test);
    assert!(
        !graph().has_paints(),
        "paint owned by memo must not stay stuck"
    );
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn effect_write_deep_memo_chain_avoids_quadratic_logical_visits() {
    // Sub-case 1: no unconfirmed Memo tail -> 0 logical activation visits.
    {
        let trigger = signal(0);
        let source = signal(0);
        let last = Rc::new(Cell::new(0));
        let (root, ()) = with_root(Test, || {
            let parity = computed(move || get(source) % 2);
            let leaf = (0..512).fold(parity, |prev, _| computed(move || get(prev) + 1));
            let last = Rc::clone(&last);
            render_effect(move || last.set(get(leaf)));
            render_effect(move || {
                set(source, get(trigger) * 2);
            });
        });
        flush(Test);
        assert_eq!(last.get(), 512);

        reset_logical_activation_visits();
        set(trigger, 1);
        flush(Test);
        assert_eq!(
            logical_activation_visits(),
            0,
            "effect without unconfirmed Memo tail must perform zero logical DFS visits"
        );
        assert_eq!(last.get(), 512);
        check_links();
        dispose_owner(Test, root);
        check_links();
    }

    // Sub-case 2: WITH an unconfirmed Memo tail -> linear O(n) visits, unused_memo does not run.
    {
        let trigger = signal(0);
        let source = signal(0);
        let unused_runs = Rc::new(Cell::new(0));
        let last = Rc::new(Cell::new(0));
        let (root, ()) = with_root(Test, || {
            let parity = computed(move || get(source) % 2);
            let leaf = (0..512).fold(parity, |prev, _| computed(move || get(prev) + 1));
            let last = Rc::clone(&last);
            render_effect(move || last.set(get(leaf)));
            let unused_runs = Rc::clone(&unused_runs);
            let unused_memo = computed(move || {
                unused_runs.set(unused_runs.get() + 1);
                get(source) + 999
            });
            render_effect(move || {
                let t = get(trigger);
                if t == 0 {
                    let _ = get(unused_memo);
                } else {
                    set(source, t * 2);
                }
            });
        });
        flush(Test);
        assert_eq!(unused_runs.get(), 1);
        assert_eq!(last.get(), 512);

        reset_logical_activation_visits();
        set(trigger, 1);
        flush(Test);
        let visits = logical_activation_visits();
        assert!(
            visits <= 600,
            "expected linear O(n) logical activation visits (<= 600), got {visits}"
        );
        assert_eq!(
            unused_runs.get(),
            1,
            "unused_memo in unconfirmed tail must not run"
        );
        assert_eq!(last.get(), 512);
        check_links();
        dispose_owner(Test, root);
        check_links();
    }
}

#[test]
fn effect_queue_generation_reuse_during_same_round() {
    let trigger = signal(0);
    let victim_slot = Rc::new(Cell::new((NONE, 0_u32)));
    let replacement_slot = Rc::new(Cell::new((NONE, 0_u32)));
    let victim_runs = Rc::new(Cell::new(0_u32));
    let replacement_runs = Rc::new(Cell::new(0_u32));
    let replacement_runs_at_sentinel = Rc::new(Cell::new(u32::MAX));
    let root_cell = Rc::new(Cell::new(NONE));

    let root = with_root(Test, || {
        let root_ref = Rc::clone(&root_cell);
        let victim_slot_first = Rc::clone(&victim_slot);
        let replacement_slot_first = Rc::clone(&replacement_slot);
        let replacement_runs_first = Rc::clone(&replacement_runs);
        effect(
            Test,
            Kind::UserEffect,
            func(move |_| {
                if get(trigger) == 1 {
                    let (victim_id, victim_gen) = victim_slot_first.get();
                    dispose(Test, victim_id);
                    let replacement_runs_inner = Rc::clone(&replacement_runs_first);
                    let repl = with_owner(Test, root_ref.get(), || {
                        effect(
                            Test,
                            Kind::UserEffect,
                            func(move |_| {
                                replacement_runs_inner.set(replacement_runs_inner.get() + 1);
                                0
                            }),
                            0,
                        )
                    });
                    let repl_gen = graph().generation(repl);
                    assert_eq!(
                        repl, victim_id,
                        "new user effect should reuse the disposed victim slot"
                    );
                    assert_ne!(
                        repl_gen, victim_gen,
                        "reused slot must carry a bumped generation"
                    );
                    replacement_slot_first.set((repl, repl_gen));
                }
                0
            }),
            0,
        );

        let victim_runs_inner = Rc::clone(&victim_runs);
        let victim = effect(
            Test,
            Kind::UserEffect,
            func(move |_| {
                let _ = get(trigger);
                victim_runs_inner.set(victim_runs_inner.get() + 1);
                0
            }),
            0,
        );
        victim_slot.set((victim, graph().generation(victim)));

        let repl_runs_sentinel = Rc::clone(&replacement_runs);
        let seen_at_sentinel = Rc::clone(&replacement_runs_at_sentinel);
        effect(
            Test,
            Kind::UserEffect,
            func(move |_| {
                if get(trigger) == 1 {
                    seen_at_sentinel.set(repl_runs_sentinel.get());
                }
                0
            }),
            0,
        );
    })
    .0;
    root_cell.set(root);

    flush(Test);
    assert_eq!(victim_runs.get(), 1);
    assert_eq!(replacement_runs.get(), 0);

    // Same-round effect queue contains [first, victim(stale), sentinel].
    // `first` disposes `victim` and creates `replacement` in the same slot;
    // the stale entry must NOT run `replacement` before `sentinel` runs.
    set(trigger, 1);
    flush(Test);

    assert_eq!(victim_runs.get(), 1, "disposed victim must not run again");
    assert_eq!(
        replacement_runs_at_sentinel.get(),
        0,
        "stale queue entry must not run the replacement occupying the reused slot"
    );
    assert_eq!(
        replacement_runs.get(),
        1,
        "replacement should run exactly once in its own subsequent effect batch"
    );
    assert_ne!(replacement_slot.get().0, NONE);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn scheduler_round_empty_queue_still_in_round() {
    let a = signal(0);
    let b = signal(0);
    let saw_memo_in_round = Rc::new(Cell::new(false));
    let saw_memo_queue_empty = Rc::new(Cell::new(false));
    let saw_effect_in_round = Rc::new(Cell::new(false));
    let saw_effect_queue_empty = Rc::new(Cell::new(false));

    let (root, mb) = with_root(Test, || {
        let mb = computed(move || get(b) * 10);
        let saw_memo_in_round = Rc::clone(&saw_memo_in_round);
        let saw_memo_queue_empty = Rc::clone(&saw_memo_queue_empty);
        let m = computed(move || {
            let v = get(a);
            if v == 1 {
                saw_memo_in_round.set(graph().in_round());
                saw_memo_queue_empty.set(!graph().scheduler.has_active_work());
                let before = graph().data.scheduled;
                set(b, 1);
                assert_eq!(
                    graph().data.scheduled,
                    before,
                    "write from memo after queue emptied must join active round"
                );
            }
            v
        });
        render_effect(move || {
            let _ = get(m);
            let _ = get(mb);
        });

        let saw_effect_in_round = Rc::clone(&saw_effect_in_round);
        let saw_effect_queue_empty = Rc::clone(&saw_effect_queue_empty);
        effect(
            Test,
            Kind::UserEffect,
            func(move |_| {
                if get(a) == 1 {
                    saw_effect_in_round.set(graph().in_round());
                    saw_effect_queue_empty.set(!graph().scheduler.has_active_work());
                    let before = graph().data.scheduled;
                    set(b, 2);
                    assert_eq!(
                        graph().data.scheduled,
                        before,
                        "write from user effect in empty round must join active round"
                    );
                }
                0
            }),
            0,
        );
        mb
    });

    flush(Test);
    graph().data.scheduled = 0;
    let _ = graph().take_flush_count();

    flush_with(Test, || set(a, 1));

    assert!(
        saw_memo_in_round.get(),
        "in_round must stay true during memo run"
    );
    assert!(
        saw_memo_queue_empty.get(),
        "memo queue was already empty when sole memo ran"
    );
    assert!(
        saw_effect_in_round.get(),
        "in_round must stay true during effect batch"
    );
    assert!(
        saw_effect_queue_empty.get(),
        "memo queue was empty when user effect ran"
    );
    assert!(!graph().in_round());
    assert_eq!(graph().data.scheduled, 0);
    assert_eq!(graph().take_flush_count(), 1);
    assert_eq!(graph().dirty_state(mb), DirtyState::Clean);
    assert_eq!(get(mb), 20);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn sched_stats_tracks_parity_gate_fanout() {
    const WIDTH: usize = 512;
    let source = signal(0);
    let effect_runs = Rc::new(Cell::new(0_u64));
    let (root, ()) = with_root(Test, || {
        let parity = computed(move || get(source) % 2);
        for i in 0..WIDTH {
            let branch = computed(move || get(parity) + i64::try_from(i).unwrap());
            let effect_runs = Rc::clone(&effect_runs);
            render_effect(move || {
                let _ = get(branch);
                effect_runs.set(effect_runs.get() + 1);
            });
        }
    });
    flush(Test);
    assert_eq!(effect_runs.get(), WIDTH as u64);

    graph::scheduler::reset_sched_stats();
    set(source, 2);
    flush(Test);
    let stats = graph::scheduler::sched_stats();
    eprintln!("parity_gate_fanout[{WIDTH}] DirectFifo stats: {stats:?}");

    assert_eq!(
        effect_runs.get(),
        WIDTH as u64,
        "unchanged parity must not re-run effects"
    );
    assert_eq!(stats.queue_attempts, 1);
    assert_eq!(stats.queue_pushes, 1);
    assert_eq!(stats.queue_pops, 1);
    assert_eq!(stats.upstream_checks, 0);
    assert_eq!(stats.skipped_clean, 0);
    assert_eq!(stats.skipped_disposed, 0);
    assert_eq!(stats.duplicate_queue_entries, 0);

    // Changed parity propagates through all branches and runs every effect once.
    graph::scheduler::reset_sched_stats();
    set(source, 3);
    flush(Test);
    let changed_stats = graph::scheduler::sched_stats();
    eprintln!("parity_gate_fanout[{WIDTH}] DirectFifo changed stats: {changed_stats:?}");
    assert_eq!(effect_runs.get(), (WIDTH * 2) as u64);
    assert_eq!(changed_stats.queue_pushes, 1 + WIDTH as u64);
    assert_eq!(changed_stats.queue_pops, 1 + WIDTH as u64);
    assert_eq!(changed_stats.upstream_checks, 0);

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn unequal_diamond_paths_converge_glitch_free() {
    let flag = signal(0);
    let s = signal(1);
    let x_runs = Rc::new(Cell::new(0_u32));
    let y_runs = Rc::new(Cell::new(0_u32));
    let seen = Rc::new(RefCell::new(Vec::new()));

    let (root, ()) = with_root(Test, || {
        let d1 = computed(move || get(s) + 1);
        let d2 = computed(move || get(d1) + 1);
        let d3 = computed(move || get(d2) + 1);
        let r = computed(move || if get(flag) == 0 { get(s) } else { get(d3) });
        let a = computed(move || get(r) + 10);
        let x_runs = Rc::clone(&x_runs);
        // Read `r` before `a` so `r -> x` is registered directly as a shorter path.
        let x = computed(move || {
            x_runs.set(x_runs.get() + 1);
            get(r) + get(a)
        });
        let y_runs = Rc::clone(&y_runs);
        let y = computed(move || {
            y_runs.set(y_runs.get() + 1);
            get(x) + 100
        });
        let seen = Rc::clone(&seen);
        render_effect(move || seen.borrow_mut().push(get(y)));
    });
    flush(Test);
    assert_eq!(*seen.borrow(), [112]);
    assert_eq!((x_runs.get(), y_runs.get()), (1, 1));

    set(flag, 1);
    flush(Test);
    assert_eq!(*seen.borrow(), [112, 118]);
    assert_eq!((x_runs.get(), y_runs.get()), (2, 2));

    set(s, 2);
    flush(Test);
    assert_eq!(*seen.borrow(), [112, 118, 120]);
    assert_eq!((x_runs.get(), y_runs.get()), (3, 3));

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn diamond_evaluation_is_observer_registration_order_independent() {
    fn run_order(register_x_first: bool) -> Vec<i64> {
        let flag = signal(0);
        let s = signal(1);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (root, ()) = with_root(Test, || {
            let d1 = computed(move || get(s) + 1);
            let d2 = computed(move || get(d1) + 1);
            let d3 = computed(move || get(d2) + 1);
            let r = computed(move || if get(flag) == 0 { get(s) } else { get(d3) });
            let a = computed(move || get(r) + 10);
            let x = computed(move || get(r) + get(a));
            let y = computed(move || get(x) + 100);
            if register_x_first {
                // Force `r.observers` to see `x` before `a`.
                let _ = get(r);
                let _ = get(x);
                let _ = get(a);
            } else {
                // Force `r.observers` to see `a` before `x`.
                let _ = get(a);
                let _ = get(x);
            }
            let seen = Rc::clone(&seen);
            render_effect(move || seen.borrow_mut().push(get(y)));
        });
        flush(Test);
        set(flag, 1);
        flush(Test);
        set(s, 3);
        flush(Test);
        let out = seen.borrow().clone();
        check_links();
        dispose_owner(Test, root);
        check_links();
        out
    }

    let vals_xa = run_order(true);
    let vals_ax = run_order(false);
    assert_eq!(vals_xa, [112, 118, 122]);
    assert_eq!(vals_xa, vals_ax);
}

#[test]
fn dynamic_branch_switch_recomputes_downstream_once_glitch_free() {
    let cond = signal(0);
    let x = signal(1);
    let downstream_runs = Rc::new(Cell::new(0_u32));
    let seen = Rc::new(RefCell::new(Vec::new()));

    let (root, ()) = with_root(Test, || {
        let m1 = computed(move || get(x) + 1);
        let m2 = computed(move || get(m1) + 1);
        let m3 = computed(move || get(m2) + 1);
        // Keep `m1 -> m2 -> m3` active so they are queued in the same batch as `switcher`/`downstream`.
        let _keep_chain = render_effect(move || {
            let _ = get(m3);
        });
        let switcher = computed(move || if get(cond) == 0 { get(x) } else { get(m3) });
        let downstream_runs = Rc::clone(&downstream_runs);
        let downstream = computed(move || {
            downstream_runs.set(downstream_runs.get() + 1);
            get(switcher) + 10
        });
        let seen = Rc::clone(&seen);
        render_effect(move || seen.borrow_mut().push(get(downstream)));
    });
    flush(Test);
    assert_eq!(*seen.borrow(), [11]);
    assert_eq!(downstream_runs.get(), 1);

    flush_with(Test, || {
        set(cond, 1);
        set(x, 2);
    });
    assert_eq!(*seen.borrow(), [11, 15]);
    assert_eq!(
        downstream_runs.get(),
        2,
        "downstream must run once with the final glitch-free value"
    );

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn sparse_deep_chain_10000_updates_without_stack_overflow() {
    const DEPTH: usize = 10_000;
    let chain_sig = signal(0);
    let direct_sig = signal(0);
    let leaf_boost = signal(0);
    let direct_val = Rc::new(Cell::new(0_i64));
    let leaf_val = Rc::new(Cell::new(0_i64));

    let (root, ()) = with_root(Test, || {
        let mut prev = chain_sig;
        for _ in 0..(DEPTH - 1) {
            let m = computed(move || get(prev) + 1);
            let _ = get(m);
            prev = m;
        }
        let leaf = computed(move || get(prev) + 1 + get(leaf_boost));
        let _ = get(leaf);
        let leaf_val = Rc::clone(&leaf_val);
        render_effect(move || leaf_val.set(get(leaf)));

        let direct = computed(move || get(direct_sig) * 2);
        let direct_val = Rc::clone(&direct_val);
        render_effect(move || direct_val.set(get(direct)));
    });
    flush(Test);
    assert_eq!(direct_val.get(), 0);
    assert_eq!(leaf_val.get(), i64::try_from(DEPTH).unwrap());

    flush_with(Test, || {
        set(direct_sig, 5);
        set(leaf_boost, 100);
    });
    assert_eq!(direct_val.get(), 10);
    assert_eq!(leaf_val.get(), i64::try_from(DEPTH).unwrap() + 100);

    // Also update the full 10,000-deep chain to confirm zero stack overflow.
    set(chain_sig, 7);
    flush(Test);
    assert_eq!(leaf_val.get(), i64::try_from(DEPTH).unwrap() + 107);

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn wide_single_level_10000() {
    const WIDTH: usize = 10_000;
    let source = signal(0);
    let hits = Rc::new(Cell::new(0_u64));
    let last_sum = Rc::new(Cell::new(0_i64));

    let (root, ()) = with_root(Test, || {
        for i in 0..WIDTH {
            let offset = i64::try_from(i).unwrap();
            let m = computed(move || get(source) + offset);
            let hits = Rc::clone(&hits);
            let last_sum = Rc::clone(&last_sum);
            render_effect(move || {
                let v = get(m);
                hits.set(hits.get() + 1);
                if offset == 0 || offset == i64::try_from(WIDTH - 1).unwrap() {
                    last_sum.set(last_sum.get() + v);
                }
            });
        }
    });
    flush(Test);
    assert_eq!(hits.get(), WIDTH as u64);
    assert_eq!(last_sum.get(), i64::try_from(WIDTH - 1).unwrap());

    last_sum.set(0);
    graph::scheduler::reset_sched_stats();
    set(source, 7);
    flush(Test);
    let stats = graph::scheduler::sched_stats();
    assert_eq!(hits.get(), (WIDTH * 2) as u64);
    assert_eq!(last_sum.get(), 7 + (7 + i64::try_from(WIDTH - 1).unwrap()));
    assert_eq!(stats.upstream_checks, 0);
    assert!(!graph().in_round());

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn unchanged_parity_gate_skips_downstream_enqueue_and_runs_o1() {
    const WIDTH: usize = 512;
    let source = signal(0);
    let gate_runs = Rc::new(Cell::new(0_u64));
    let downstream_runs = Rc::new(Cell::new(0_u64));
    let effect_runs = Rc::new(Cell::new(0_u64));

    let (root, ()) = with_root(Test, || {
        let gate_runs = Rc::clone(&gate_runs);
        let parity = computed(move || {
            gate_runs.set(gate_runs.get() + 1);
            get(source) % 2
        });
        for i in 0..WIDTH {
            let offset = i64::try_from(i).unwrap();
            let downstream_runs = Rc::clone(&downstream_runs);
            let m = computed(move || {
                downstream_runs.set(downstream_runs.get() + 1);
                get(parity) + offset
            });
            let effect_runs = Rc::clone(&effect_runs);
            render_effect(move || {
                let _ = get(m);
                effect_runs.set(effect_runs.get() + 1);
            });
        }
    });
    flush(Test);
    assert_eq!(gate_runs.get(), 1);
    assert_eq!(downstream_runs.get(), WIDTH as u64);
    assert_eq!(effect_runs.get(), WIDTH as u64);

    gate_runs.set(0);
    downstream_runs.set(0);
    effect_runs.set(0);
    graph::scheduler::reset_sched_stats();
    set(source, 2);
    flush(Test);
    let stats = graph::scheduler::sched_stats();
    assert_eq!(gate_runs.get(), 1);
    assert_eq!(downstream_runs.get(), 0);
    assert_eq!(effect_runs.get(), 0);
    eprintln!(
        "SCHED_STATS parity_gate_width_{WIDTH}: queue_attempts={} queue_pushes={} queue_pops={} skipped_clean={} skipped_disposed={} dup={} upstream_checks={}",
        stats.queue_attempts,
        stats.queue_pushes,
        stats.queue_pops,
        stats.skipped_clean,
        stats.skipped_disposed,
        stats.duplicate_queue_entries,
        stats.upstream_checks,
    );
    assert_eq!(stats.queue_pushes, 1);
    assert_eq!(stats.upstream_checks, 0);

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn diamond_runs_convergence_memo_once_with_zero_upstream_backtrack() {
    let source = signal(1);
    let c_runs = Rc::new(Cell::new(0_u64));
    let seen = Rc::new(RefCell::new(Vec::new()));

    let (root, ()) = with_root(Test, || {
        let a = computed(move || get(source) + 10);
        let b = computed(move || get(source) * 2);
        let c_runs = Rc::clone(&c_runs);
        let c = computed(move || {
            c_runs.set(c_runs.get() + 1);
            get(a) + get(b)
        });
        let seen = Rc::clone(&seen);
        render_effect(move || seen.borrow_mut().push(get(c)));
    });
    flush(Test);
    assert_eq!(*seen.borrow(), [13]);
    assert_eq!(c_runs.get(), 1);

    c_runs.set(0);
    graph::scheduler::reset_sched_stats();
    set(source, 5);
    flush(Test);
    let stats = graph::scheduler::sched_stats();
    assert_eq!(*seen.borrow(), [13, 25]);
    assert_eq!(c_runs.get(), 1);
    assert_eq!(stats.upstream_checks, 0);

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn unequal_diamond_runs_convergence_memo_once() {
    let source = signal(1_i64);
    let d_runs = Rc::new(Cell::new(0_u64));
    let seen = Rc::new(RefCell::new(Vec::new()));

    let (root, ()) = with_root(Test, || {
        let b = computed(move || get(source) + 10);
        let c = computed(move || get(source) * 2);
        let m = computed(move || get(c) * 3);
        let d_runs = Rc::clone(&d_runs);
        let d = computed(move || {
            d_runs.set(d_runs.get() + 1);
            get(b) + get(m)
        });
        let seen = Rc::clone(&seen);
        render_effect(move || seen.borrow_mut().push(get(d)));
    });
    flush(Test);
    assert_eq!(*seen.borrow(), [17]);
    assert_eq!(d_runs.get(), 1);

    for (val, expected) in [(2_i64, 24_i64), (5, 45), (10, 80)] {
        d_runs.set(0);
        set(source, val);
        flush(Test);
        assert_eq!(
            d_runs.get(),
            1,
            "convergence memo D must run exactly once for source={val}"
        );
        assert_eq!(*seen.borrow().last().unwrap(), expected);
    }
    assert_eq!(*seen.borrow(), [17, 24, 45, 80]);

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn pre_flush_pull_through_unmarked_chain_returns_fresh_value() {
    let source = signal(1);
    let (root, (a, b, c)) = with_root(Test, || {
        let a = computed(move || get(source) + 1);
        let b = computed(move || get(a) * 10);
        let c = computed(move || get(b) + 5);
        (a, b, c)
    });
    assert_eq!(get(c), 25);
    check_links();

    // Update source without flushing: pull `c` directly through the chain.
    set(source, 4);
    assert_eq!(graph().dirty_state(a), DirtyState::Dirty);
    assert_eq!(graph().dirty_state(b), DirtyState::Clean);
    assert_eq!(graph().dirty_state(c), DirtyState::Clean);
    assert_eq!(get(c), 55);
    assert_eq!(*graph().value(a), 5);
    assert_eq!(*graph().value(b), 50);
    assert_eq!(*graph().value(c), 55);

    flush(Test);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn stray_dirty_lazy_memo_does_not_force_active_memo_verify() {
    let s1 = signal(1);
    let s2 = signal(10);
    let eff_val = Rc::new(Cell::new(0_i64));
    let (root, (m2, _stray)) = with_root(Test, || {
        let m1 = computed(move || get(s1) + 1);
        let m2 = computed(move || get(m1) * 10);
        let eff_val = Rc::clone(&eff_val);
        render_effect(move || eff_val.set(get(m2)));
        // Create and never activate a stray lazy memo (remains Dirty, inactive).
        let stray = computed(move || get(s2) + 99);
        (m2, stray)
    });
    flush(Test);
    assert_eq!(eff_val.get(), 20);
    // Advance epoch via an unrelated write that settles cleanly, while `stray` stays Dirty.
    set(s2, 20);
    flush(Test);
    check_links();

    graph::scheduler::reset_sched_stats();
    assert_eq!(get(m2), 20);
    let stats = graph::scheduler::sched_stats();
    assert_eq!(
        stats.upstream_checks, 0,
        "stray dirty lazy memo must not force active memo verification"
    );

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn verify_upstream_reentrant_write_invalidates_epoch() {
    let sa = signal(1);
    let sb = signal(0);
    let mutate_sa = Rc::new(Cell::new(false));
    let (root, (a, b, node)) = with_root(Test, || {
        let a = computed(move || get(sa) * 10);
        let mutate_sa = Rc::clone(&mutate_sa);
        let b = computed(move || {
            let v = get(sb);
            if mutate_sa.get() {
                mutate_sa.set(false);
                // Re-entrantly mutate `sa` (upstream of sibling `a`) while returning the same value!
                set(sa, 2);
            }
            v % 2
        });
        let node = computed(move || get(a) + get(b));
        (a, b, node)
    });
    assert_eq!(get(node), 10);
    assert_eq!(*graph().value(a), 10);
    assert_eq!(*graph().value(b), 0);

    // Dirty `b` only; when `verify_upstream(node)` runs `b`, `b` returns unchanged `0`
    // while re-entrantly setting `sa = 2` (dirtying `a` and bumping epoch).
    mutate_sa.set(true);
    set(sb, 2);
    assert_eq!(
        get(node),
        20,
        "node must observe re-entrant mutation of sibling dependency A"
    );
    assert_eq!(*graph().value(a), 20);
    assert_eq!(*graph().value(b), 0);

    flush(Test);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn stale_high_owner_runs_before_direct_signal_child_memo() {
    let base = signal(1);
    let mode = signal(0);
    let child_runs = Rc::new(Cell::new(0_u32));
    let owner_runs = Rc::new(Cell::new(0_u32));
    let out = Rc::new(Cell::new(0_i64));
    let child_slot: Rc<Cell<Option<u32>>> = Rc::new(Cell::new(None));

    let (root, ()) = with_root(Test, || {
        let mid = computed(move || get(base) + 1);
        let gate = computed(move || get(mid));
        let owner_runs = Rc::clone(&owner_runs);
        let child_runs = Rc::clone(&child_runs);
        let child_slot = Rc::clone(&child_slot);
        let out = Rc::clone(&out);
        let owner_memo = computed(move || {
            owner_runs.set(owner_runs.get() + 1);
            let gval = get(gate);
            if gval == 2 {
                // First run creates a child memo directly reading signal `mode`.
                let child_runs = Rc::clone(&child_runs);
                let c = computed(move || {
                    child_runs.set(child_runs.get() + 1);
                    get(mode) + 100
                });
                child_slot.set(Some(c));
                get(c)
            } else {
                // Second run disposes old child and returns a new value directly.
                child_slot.set(None);
                gval * 10
            }
        });
        render_effect(move || out.set(get(owner_memo)));
    });
    flush(Test);
    assert_eq!(out.get(), 100);
    assert_eq!((owner_runs.get(), child_runs.get()), (1, 1));
    let old_child = child_slot.get().expect("child created");

    // Batch updates both `base` (making high-height `owner_memo` stale via `mid -> gate`)
    // and `mode` (direct signal dependency of low-height `old_child`).
    flush_with(Test, || {
        set(base, 5);
        set(mode, 7);
    });
    // `owner_memo` must run first and dispose `old_child`, so `old_child` never re-runs!
    assert_eq!(out.get(), 60);
    assert_eq!(owner_runs.get(), 2);
    assert_eq!(
        child_runs.get(),
        1,
        "stale high owner must run before direct-signal child memo and dispose it first"
    );
    assert!(graph().disposed(old_child) || graph().nodes[old_child as usize].kind == Kind::Free);

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn lazy_dirty_creation_and_disposal_balance_counts() {
    let source = signal(0);
    let (root, (m1, m2)) = with_root(Test, || {
        let m1 = computed(move || get(source) + 1);
        let m2 = computed(move || get(m1) * 2);
        (m1, m2)
    });
    check_links();

    // Activate while dirty, then deactivate while still dirty.
    graph().pin_active(m2);
    check_links();
    graph().unpin_active(m2);
    check_links();

    // Read m1 directly (cleans m1 while inactive), keep m2 dirty.
    assert_eq!(get(m1), 1);
    check_links();

    // Re-dirty m1 while inactive and dispose whole root.
    set(source, 2);
    check_links();
    dispose_owner(Test, root);
    check_links();

    // Create under DISPOSED owner (alloc + immediate dispose).
    let (r2, ()) = with_root(Test, || {});
    dispose_owner(Test, r2);
    with_owner(Test, r2, || {
        let _ = computed(|| 42);
    });
    check_links();
}

#[test]
fn repin_dirty_memo_without_intermediate_read() {
    let source = signal(1);
    let runs = Rc::new(Cell::new(0_u32));
    let (root, m) = with_root(Test, || {
        let runs = Rc::clone(&runs);
        computed(move || {
            runs.set(runs.get() + 1);
            get(source) * 10
        })
    });
    graph().pin_active(m);
    assert_eq!(get(m), 10);
    assert_eq!(runs.get(), 1);

    // Unpin, write while inactive, verify dirty.
    graph().unpin_active(m);
    set(source, 2);
    flush(Test);
    assert_eq!(graph().dirty_state(m), DirtyState::Dirty);
    assert_eq!(runs.get(), 1);

    // Re-pin WITHOUT calling get(m): flush() alone must re-evaluate and clean m!
    graph().pin_active(m);
    flush(Test);
    assert_eq!(graph().dirty_state(m), DirtyState::Clean);
    assert_eq!(*graph().value(m), 20);
    assert_eq!(runs.get(), 2);

    graph().unpin_active(m);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn abort_and_panic_unwind_clear_in_queue_flags_and_preserve_pending() {
    let source = signal(1);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let (root, (m1, m2)) = with_root(Test, || {
        let m1 = computed(move || get(source) + 1);
        let m2 = computed(move || get(m1) * 10);
        let seen = Rc::clone(&seen);
        render_effect(move || seen.borrow_mut().push(get(m2)));
        (m1, m2)
    });
    flush(Test);
    assert_eq!(*seen.borrow(), [20]);

    // 1. Abort before round drains.
    graph().data.abort = true;
    set(source, 2);
    flush(Test);
    assert!(graph().has_pending());
    check_links();

    // Clear abort and verify pending updates complete cleanly.
    graph().data.abort = false;
    flush(Test);
    assert_eq!(*seen.borrow(), [20, 30]);
    assert_eq!(graph().dirty_state(m1), DirtyState::Clean);
    assert_eq!(graph().dirty_state(m2), DirtyState::Clean);
    check_links();

    // 2. Panic unwind inside run_updates must clear FLAG_IN_QUEUE and preserve pending work.
    let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        flush_with(Test, || {
            set(source, 3);
            panic!("simulated backend panic");
        });
    }));
    assert!(panic_res.is_err());
    assert!(!graph().in_round());
    assert!(graph().has_pending());
    check_links();

    flush(Test);
    assert_eq!(*seen.borrow(), [20, 30, 40]);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn outdated_ignores_unrelated_dirty_subgraph() {
    let s1 = signal(1);
    let s2 = signal(10);
    let (root, (m_clean, m_chain, m_other)) = with_root(Test, || {
        let m1 = computed(move || get(s1) + 1);
        let m_chain = computed(move || get(m1) * 10);
        let m_clean = computed(move || get(s1) + 5);
        let m_other = computed(move || get(s2) * 2);
        (m_clean, m_chain, m_other)
    });
    assert_eq!(get(m_clean), 6);
    assert_eq!(get(m_chain), 20);
    assert_eq!(get(m_other), 20);

    // Dirty only the unrelated subgraph `s2 -> m_other`.
    set(s2, 20);
    assert!(graph().outdated(m_other));
    assert!(!graph().outdated(m_clean));
    assert!(
        !graph().outdated(m_chain),
        "outdated() must ignore unrelated dirty subgraphs"
    );

    // Dirtying `s1` makes `m_chain` genuinely outdated.
    set(s1, 2);
    assert!(graph().outdated(m_clean));
    assert!(graph().outdated(m_chain));

    flush(Test);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn notify_pending_observers_with_speculative_tail_avoids_epoch_collision() {
    let tick = signal(0);
    let gate = signal(0);
    let tracker_a_runs = Rc::new(Cell::new(0u32));
    let tracker_b_runs = Rc::new(Cell::new(0u32));
    let tracker_a_pending = Rc::new(RefCell::new(Vec::new()));
    let tracker_b_pending = Rc::new(RefCell::new(Vec::new()));
    let outer_saw_speculative = Rc::new(Cell::new(false));
    let saved_token = Rc::new(Cell::new(None));

    let (root, (async_src, _outer)) = with_root(Test, || {
        let async_src = memo(
            Test,
            func(move |_| {
                let t = get(tick);
                if t == 1 {
                    graph().data.pending = true;
                }
                0
            }),
            0,
            Equals::Default,
            false,
        );
        let left = computed(move || get(async_src));
        let right = computed(move || get(async_src));
        let join = computed(move || get(left) + get(right));
        // Evaluate the intermediate diamond memos outside `probe_pending` so only
        // `tracker_a` and `tracker_b` carry `TRACKS_PENDING`.
        let _ = get(join);

        let a_runs = Rc::clone(&tracker_a_runs);
        let a_pending = Rc::clone(&tracker_a_pending);
        let tracker_a = computed(move || {
            let (val, is_pending) = probe_pending(Test, || get(join));
            a_runs.set(a_runs.get() + 1);
            a_pending.borrow_mut().push(is_pending);
            val
        });
        let wrap_a = computed(move || get(tracker_a));
        render_effect(move || {
            let _ = get(wrap_a);
        });

        let b_runs = Rc::clone(&tracker_b_runs);
        let b_pending = Rc::clone(&tracker_b_pending);
        let tracker_b = computed(move || {
            let (val, is_pending) = probe_pending(Test, || get(join));
            b_runs.set(b_runs.get() + 1);
            b_pending.borrow_mut().push(is_pending);
            val
        });
        let wrap_b = computed(move || get(tracker_b));
        render_effect(move || {
            let _ = get(wrap_b);
        });

        let saw_spec = Rc::clone(&outer_saw_speculative);
        let token_cell = Rc::clone(&saved_token);
        let outer = computed(move || {
            let g = get(gate);
            if g == 1 {
                assert!(
                    graph().speculative_memo_edges > 0,
                    "expected unconfirmed memo tail during outer recomputation"
                );
                saw_spec.set(true);
                let token = token_cell.get().expect("pending async token");
                resolve_async(Test, token, 0);
            }
            let _ = get(async_src);
            g
        });
        render_effect(move || {
            let _ = get(outer);
        });

        (async_src, outer)
    });

    flush(Test);
    assert_eq!(graph().async_state(async_src), AsyncState::Ready);
    assert_eq!(*tracker_a_pending.borrow(), [false]);
    assert_eq!(*tracker_b_pending.borrow(), [false]);
    check_links();

    // Enter PendingRefresh while keeping settled value 0.
    set(tick, 1);
    flush(Test);
    assert_eq!(graph().async_state(async_src), AsyncState::PendingRefresh);
    assert_eq!(graph().pending_async_nodes, 1);
    let token = graph().data.last_token.take().expect("async token");
    saved_token.set(Some(token));
    assert_eq!(*tracker_a_pending.borrow(), [false, true]);
    assert_eq!(*tracker_b_pending.borrow(), [false, true]);
    check_links();

    // Trigger `outer`: while `async_src` is in `outer`'s unconfirmed speculative tail
    // (`speculative_memo_edges > 0`), resolve `async_src` with the same value 0 so
    // `notify_pending_observers` runs both Phase 1 (`visit_epoch`) and Phase 2
    // (`has_logical_active_sink` using a fresh `visit_epoch`) without collision.
    set(gate, 1);
    flush(Test);
    assert!(outer_saw_speculative.get());
    assert_eq!(graph().async_state(async_src), AsyncState::Ready);
    assert_eq!(graph().pending_async_nodes, 0);
    assert_eq!(
        *tracker_a_pending.borrow(),
        [false, true, false],
        "tracker_a must be woken once with is_pending=false"
    );
    assert_eq!(
        *tracker_b_pending.borrow(),
        [false, true, false],
        "tracker_b must be woken once with is_pending=false"
    );
    assert_eq!(tracker_a_runs.get(), 3);
    assert_eq!(tracker_b_runs.get(), 3);
    check_links();

    dispose_owner(Test, root);
    check_links();
}

#[test]
fn edge_cursor_reuse_during_host_callback() {
    let s1 = signal(1);
    let s2 = signal(2);
    let s3 = signal(100);
    let unrelated_sig = signal(999);
    let phase = Rc::new(Cell::new(0_u32));
    let obs_slot = Rc::new(Cell::new(NONE));
    let m2_slot = Rc::new(Cell::new(NONE));
    let m3_slot = Rc::new(Cell::new(NONE));
    let other_slot = Rc::new(Cell::new(NONE));
    let callback_ran = Rc::new(Cell::new(false));
    let unrelated_val = Rc::new(Cell::new(0_i64));

    let (root, (obs, other)) = with_root(Test, || {
        let m1 = {
            let phase = Rc::clone(&phase);
            let obs_slot = Rc::clone(&obs_slot);
            let m2_slot = Rc::clone(&m2_slot);
            let m3_slot = Rc::clone(&m3_slot);
            let other_slot = Rc::clone(&other_slot);
            let callback_ran = Rc::clone(&callback_ran);
            computed(move || {
                let v = get(s1);
                if phase.get() == 1 {
                    phase.set(2);
                    callback_ran.set(true);
                    let obs_id = obs_slot.get();
                    let _m2_id = m2_slot.get();
                    let m3_id = m3_slot.get();
                    let other_id = other_slot.get();
                    // Re-entrantly remove `obs -> m2` (freeing its EdgeArena slot) and
                    // immediately allocate `other -> unrelated_sig` so the freed slot is reused.
                    let g = graph();
                    let obs_active = g.nodes[obs_id as usize].is_active();
                    g.enter_speculative_tracking(obs_id);
                    let me = g.listener();
                    let re = g.edges.track(g.nodes.as_mut_slice(), obs_id, me);
                    if matches!(
                        re,
                        TrackResult::ReusedSpeculative {
                            source_is_memo: true
                        }
                    ) {
                        g.dec_speculative_memo_edges(1);
                    }
                    g.finish_tracking(obs_id, false, obs_active);
                    let _ = g.edges.track(g.nodes.as_mut_slice(), obs_id, m3_id);
                    if g.nodes[obs_id as usize].is_active() {
                        g.activate_upstream(m3_id);
                    }
                    let _ = g
                        .edges
                        .track(g.nodes.as_mut_slice(), other_id, unrelated_sig);
                    if g.nodes[other_id as usize].is_active() {
                        g.activate_upstream(unrelated_sig);
                    }
                }
                v
            })
        };
        let m2 = computed(move || get(s2) * 10);
        let m3 = computed(move || get(s3) + 7);
        m2_slot.set(m2);
        m3_slot.set(m3);
        let obs = computed(move || get(m1) + get(m2));
        obs_slot.set(obs);
        let other = computed(|| 1);
        other_slot.set(other);
        let _ = (get(obs), get(other));
        let uv = Rc::clone(&unrelated_val);
        render_effect(move || {
            uv.set(get(unrelated_sig));
        });
        (obs, other)
    });
    flush(Test);
    assert_eq!(get(obs), 21);
    check_links();

    // Mark `s1` dirty so `verify_upstream(obs, NONE)` enters `m1`'s Backend::call while
    // `obs`'s source cursor is positioned right after `m1` (pointing at `m2`'s edge slot).
    phase.set(1);
    set(s1, 2);
    graph::verify_upstream(Test, obs, NONE);
    assert!(
        callback_ran.get(),
        "m1 callback must run during verify_upstream"
    );
    assert_eq!(
        graph().edges.source_ids(graph().nodes.as_slice(), other),
        [unrelated_sig]
    );
    assert_eq!(
        graph()
            .edges
            .observer_ids(graph().nodes.as_slice(), unrelated_sig)
            .len(),
        2
    );
    let other_active = graph().nodes[other as usize].is_active();
    graph().finish_tracking(other, true, other_active);
    let obs_srcs = graph().edges.source_ids(graph().nodes.as_slice(), obs);
    assert_eq!(obs_srcs.len(), 2);
    assert_eq!(obs_srcs[1], m3_slot.get());
    check_links();

    assert_eq!(get(obs), 22);
    assert_eq!(unrelated_val.get(), 999);
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn self_dependency_does_not_panic_in_edge_projection() {
    let self_id = Rc::new(Cell::new(NONE));
    let (root, m) = with_root(Test, || {
        let self_id_inner = Rc::clone(&self_id);
        let m = computed(move || {
            let id = self_id_inner.get();
            if id != NONE {
                graph().track(id);
            }
            42
        });
        self_id.set(m);
        m
    });
    assert_eq!(get(m), 42);
    let g = graph();
    assert_eq!(g.edges.source_ids(g.nodes.as_slice(), m), [m]);
    assert_eq!(g.edges.observer_ids(g.nodes.as_slice(), m), [m]);
    g.edges.assert_invariants(g.nodes.as_slice(), m);
    g.edges.assert_global_invariants();

    // Explicitly re-track self via DependencyStorage without panicking in `edges_pair_mut`.
    let added = g
        .edges
        .enter_speculative_tracking(g.nodes.as_mut_slice(), m);
    g.speculative_memo_edges = g.speculative_memo_edges.saturating_add(added);
    let res = g.edges.track(g.nodes.as_mut_slice(), m, m);
    assert!(matches!(
        res,
        TrackResult::ReusedSpeculative {
            source_is_memo: true
        }
    ));
    g.dec_speculative_memo_edges(1);
    let delta = g
        .edges
        .finish_tracking(g.nodes.as_mut_slice(), m, false, &mut |_| {});
    g.dec_speculative_memo_edges(delta.dropped_speculative_memos);
    g.edges.assert_invariants(g.nodes.as_slice(), m);
    g.edges.assert_global_invariants();

    // Disposing a self-dependent node must unlink cleanly without panicking or leaking.
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn edge_arena_compaction_and_disposal_preserve_observer_order_and_zero_leak() {
    const EFFECTS: usize = 32;
    const BRANCH_NODES: usize = 200;

    let order = Rc::new(RefCell::new(Vec::new()));
    let (root, (sig, cond)) = with_root(Test, || {
        let sig = signal(0);
        let cond = signal(0);
        let branch_a: Vec<u32> = (0..BRANCH_NODES)
            .map(|i| computed(move || get(sig) + i as i64))
            .collect();
        let branch_b: Vec<u32> = (0..BRANCH_NODES)
            .map(|i| computed(move || get(sig) * 2 + i as i64))
            .collect();
        render_effect(move || {
            if get(cond) == 0 {
                for &m in &branch_a {
                    let _ = get(m);
                }
            } else {
                for &m in &branch_b {
                    let _ = get(m);
                }
            }
        });
        for i in 0..EFFECTS {
            let order = Rc::clone(&order);
            render_effect(move || {
                let _ = get(sig);
                order.borrow_mut().push(i);
            });
        }
        (sig, cond)
    });
    flush(Test);
    let expected: Vec<usize> = (0..EFFECTS).collect();
    assert_eq!(*order.borrow(), expected);

    // Toggle branches repeatedly to churn speculative edges and arena slots.
    for step in 1..=6_i64 {
        set(cond, step & 1);
        flush(Test);
        order.borrow_mut().clear();
        set(sig, step);
        flush(Test);
        assert_eq!(
            *order.borrow(),
            expected,
            "observer execution order drifted on step {step}"
        );
        check_links();
    }

    dispose_owner(Test, root);
    graph().compact();
    assert_eq!(
        graph().edges.arena_stats(),
        (0, 0),
        "EdgeArena must shrink back to 0 active and 0 total slots after disposal + compact"
    );
    check_links();
}

#[test]
fn report_node_and_edge_sizes() {
    println!("size_of::<Node<Test>>() = {}", size_of::<Node<Test>>());
    println!(
        "size_of::<ActiveEdges::NodeEdges>() = {}",
        size_of::<<ActiveEdges as DependencyStorage>::NodeEdges>()
    );
    println!("size_of::<ActiveEdges>() = {}", size_of::<ActiveEdges>());
    println!(
        "size_of::<ActiveScheduler::NodeState>() = {}",
        size_of::<<ActiveScheduler as Scheduler>::NodeState>()
    );
}

#[test]
fn auto_batch_repeated_writes_enqueue_each_memo_once() {
    let (root, (source, last)) = with_root(Test, || {
        let source = signal(0);
        let last = Rc::new(Cell::new(0_i64));
        for i in 0..100_i64 {
            let m = computed(move || get(source) + i);
            let last = Rc::clone(&last);
            render_effect(move || {
                last.set(get(m));
            });
        }
        (source, last)
    });
    flush(Test);
    assert_eq!(last.get(), 99);
    check_links();

    for v in 1..=4_000_i64 {
        set(source, v);
    }
    assert_eq!(
        graph().scheduler.pending_updates.len(),
        100,
        "repeated writes before flush must enqueue each active memo at most once"
    );
    flush(Test);
    assert_eq!(last.get(), 4_099);
    assert!(graph().scheduler.pending_updates.is_empty());
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn pending_memo_pulled_then_invalidated_before_flush() {
    let runs = Rc::new(Cell::new(0_u32));
    let seen = Rc::new(Cell::new(0_i64));
    let (root, (source, m)) = with_root(Test, || {
        let source = signal(0);
        let runs = Rc::clone(&runs);
        let m = computed(move || {
            runs.set(runs.get() + 1);
            get(source) * 10
        });
        let seen = Rc::clone(&seen);
        render_effect(move || {
            seen.set(get(m));
        });
        (source, m)
    });
    flush(Test);
    assert_eq!((runs.get(), get(m), seen.get()), (1, 0, 0));
    check_links();

    // First write enqueues `m` pending with run token 0.
    set(source, 1);
    assert!(graph().has_pending());
    assert!(graph().nodes[m as usize].sched.in_pending());

    // Synchronous pull runs `m`, clears `FLAG_IN_PENDING`, and advances `last_run`.
    assert_eq!(get(m), 10);
    assert_eq!(runs.get(), 2);
    assert!(!graph().nodes[m as usize].sched.in_pending());

    // Second write before flush must re-enqueue `m` with its new run token.
    set(source, 2);
    assert!(graph().nodes[m as usize].sched.in_pending());

    flush(Test);
    assert_eq!((runs.get(), get(m), seen.get()), (3, 20, 20));
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn pending_memo_disposed_and_slot_reused() {
    let s1 = signal(0);
    let m1 = computed(move || get(s1) + 1);
    assert_eq!(get(m1), 1);
    let gen1 = graph().generation(m1);
    graph().pin_active(m1);

    // Enqueue `m1` pending outside a round.
    set(s1, 1);
    assert!(graph().nodes[m1 as usize].sched.in_pending());

    // Create `s2` before disposing `m1` so `m2` pops `m1`'s freed slot from `free`.
    let s2 = signal(0);
    // Dispose `m1` directly so its slot is pushed onto the top of `free`.
    dispose(Test, m1);

    let m2_runs = Rc::new(Cell::new(0_u32));
    let m2 = {
        let m2_runs = Rc::clone(&m2_runs);
        computed(move || {
            m2_runs.set(m2_runs.get() + 1);
            get(s2) * 10
        })
    };
    assert_eq!(m2, m1, "expected m2 to reuse m1's freed slot");
    assert_ne!(graph().generation(m2), gen1);
    assert_eq!(get(m2), 0);
    assert_eq!(m2_runs.get(), 1);
    graph().pin_active(m2);

    // Enqueue `m2` in the reused slot while stale `(m1, gen1)` is still in `pending_updates`.
    set(s2, 2);
    assert!(graph().nodes[m2 as usize].sched.in_pending());

    flush(Test);
    assert_eq!(m2_runs.get(), 2);
    assert_eq!(get(m2), 20);
    check_links();

    dispose(Test, m2);
    check_links();
}

#[test]
fn verify_upstream_self_dependency_terminates_cleanly() {
    let m_slot = Rc::new(Cell::new(NONE));
    let (root, (m, s, lazy)) = with_root(Test, || {
        let m_inner = Rc::clone(&m_slot);
        let m = computed(move || {
            let id = m_inner.get();
            if id != NONE {
                graph().track(id);
            }
            1
        });
        m_slot.set(m);
        let s = signal(0);
        let lazy = computed(move || get(s) + 10);
        (m, s, lazy)
    });
    assert_eq!(get(m), 1);
    assert_eq!(get(lazy), 10);

    // Dirty an unrelated lazy memo so `dirty_total_memos > 0` and `epoch` advances.
    set(s, 1);
    assert_eq!(get(m), 1);
    assert!(!graph().nodes[m as usize].is_verifying());
    assert_eq!(get(lazy), 11);

    dispose_owner(Test, root);
    check_links();
}

#[test]
fn verify_upstream_two_node_cycle_terminates_cleanly() {
    let a_slot = Rc::new(Cell::new(NONE));
    let b_slot = Rc::new(Cell::new(NONE));
    let phase = Rc::new(Cell::new(0_u8));
    let (root, (a, b, s, lazy)) = with_root(Test, || {
        let toggle = signal(0);
        let b_inner = Rc::clone(&b_slot);
        let phase_a = Rc::clone(&phase);
        let a = computed(move || {
            let _ = get(toggle);
            if phase_a.get() >= 1 {
                let b_id = b_inner.get();
                if b_id != NONE {
                    graph().track(b_id);
                }
            }
            10
        });
        a_slot.set(a);
        let a_inner = Rc::clone(&a_slot);
        let b = computed(move || {
            let a_id = a_inner.get();
            if a_id != NONE {
                graph().track(a_id);
            }
            20
        });
        b_slot.set(b);
        let _ = (get(a), get(b));
        // Close the `a -> b -> a` cycle.
        phase.set(1);
        set(toggle, 1);
        assert_eq!(get(a), 10);
        assert_eq!(get(b), 20);
        let s = signal(0);
        let lazy = computed(move || get(s) + 1);
        let _ = get(lazy);
        (a, b, s, lazy)
    });

    // Trigger `verify_upstream` on the cyclic pair via an unrelated dirty memo.
    set(s, 1);
    assert_eq!(get(a), 10);
    assert_eq!(get(b), 20);
    assert!(!graph().nodes[a as usize].is_verifying());
    assert!(!graph().nodes[b as usize].is_verifying());
    assert_eq!(get(lazy), 2);

    dispose_owner(Test, root);
    check_links();
}

#[test]
fn verify_upstream_dynamic_branch_cycle_terminates_cleanly() {
    let a_slot = Rc::new(Cell::new(NONE));
    let (root, (a, b, c, s, lazy)) = with_root(Test, || {
        let switch = signal(0);
        let a_for_c = Rc::clone(&a_slot);
        let c = computed(move || {
            if get(switch) != 0 {
                let a_id = a_for_c.get();
                if a_id != NONE {
                    graph().track(a_id);
                }
            }
            3
        });
        let b = computed(move || get(c) + 1);
        let a = computed(move || get(b) + 1);
        a_slot.set(a);
        assert_eq!(get(a), 5);
        // Dynamically close `a -> b -> c -> a`.
        set(switch, 1);
        assert_eq!(get(c), 3);
        let s = signal(0);
        let lazy = computed(move || get(s) * 2);
        assert_eq!(get(lazy), 0);
        (a, b, c, s, lazy)
    });

    set(s, 5);
    assert_eq!(get(a), 5);
    assert_eq!(get(b), 4);
    assert_eq!(get(c), 3);
    assert!(!graph().nodes[a as usize].is_verifying());
    assert!(!graph().nodes[b as usize].is_verifying());
    assert!(!graph().nodes[c as usize].is_verifying());
    assert_eq!(get(lazy), 10);

    dispose_owner(Test, root);
    check_links();
}

#[test]
fn verify_upstream_reentrant_host_preserves_visiting_state() {
    let outer_slot = Rc::new(Cell::new(NONE));
    let nested_checked = Rc::new(Cell::new(false));
    let saw_outer_verifying_before = Rc::new(Cell::new(false));
    let saw_outer_verifying_after = Rc::new(Cell::new(false));
    let sb = signal(0);
    let sc = signal(10);
    let sx = signal(0);
    let phase = Rc::new(Cell::new(0_u8));
    let (root, (outer, c, lazy)) = with_root(Test, || {
        let mid_c = computed(move || get(sc) + 1);
        let c = computed(move || get(mid_c) + 1);
        let outer_for_b = Rc::clone(&outer_slot);
        let nested_checked_b = Rc::clone(&nested_checked);
        let before_b = Rc::clone(&saw_outer_verifying_before);
        let after_b = Rc::clone(&saw_outer_verifying_after);
        let phase_b = Rc::clone(&phase);
        let b = computed(move || {
            let v = get(sb);
            if phase_b.get() == 1 {
                let outer_id = outer_for_b.get();
                before_b.set(graph().nodes[outer_id as usize].is_verifying());
                // Nested `verify_upstream(c)` and re-entrant probe of `outer` (untracked to avoid cycle edges).
                untracked(Test, || {
                    let _ = get(c);
                    let _ = get(outer_id);
                    graph::verify_upstream(Test, outer_id, NONE);
                });
                after_b.set(graph().nodes[outer_id as usize].is_verifying());
                nested_checked_b.set(true);
            }
            v
        });
        let outer = computed(move || get(b) + 100);
        outer_slot.set(outer);
        let lazy = computed(move || get(sx) + 1);
        (outer, c, lazy)
    });
    assert_eq!(get(outer), 100);
    assert_eq!(get(c), 12);
    assert_eq!(get(lazy), 1);

    phase.set(1);
    set(sb, 5);
    set(sx, 1);
    graph::verify_upstream(Test, outer, NONE);
    assert!(
        nested_checked.get(),
        "b's callback must run during verify_upstream"
    );
    assert!(
        saw_outer_verifying_before.get(),
        "outer must be marked VERIFYING while verifying upstream b"
    );
    assert!(
        saw_outer_verifying_after.get(),
        "nested verify_upstream must preserve outer's VERIFYING flag"
    );
    assert!(
        !graph().nodes[outer as usize].is_verifying(),
        "outer's VERIFYING flag must be cleared on return"
    );
    assert!(!graph().nodes[c as usize].is_verifying());
    check_links();
    assert_eq!(get(outer), 105);
    assert_eq!(get(lazy), 2);
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn verify_upstream_panic_unwind_restores_visiting_flags() {
    let sb = signal(0);
    let sx = signal(0);
    let should_panic = Rc::new(Cell::new(false));
    let outer_slot = Rc::new(Cell::new(NONE));
    let mid_slot = Rc::new(Cell::new(NONE));
    let saw_verifying_on_panic = Rc::new(Cell::new(false));
    let (root, (outer, mid, b, lazy)) = with_root(Test, || {
        let should_panic_b = Rc::clone(&should_panic);
        let outer_b = Rc::clone(&outer_slot);
        let mid_b = Rc::clone(&mid_slot);
        let saw_b = Rc::clone(&saw_verifying_on_panic);
        let b = computed(move || {
            let v = get(sb);
            if should_panic_b.get() {
                let outer_id = outer_b.get();
                let mid_id = mid_b.get();
                saw_b.set(
                    graph().nodes[outer_id as usize].is_verifying()
                        && graph().nodes[mid_id as usize].is_verifying(),
                );
                panic!("simulated verify_upstream panic");
            }
            v
        });
        let mid = computed(move || get(b) + 1);
        let outer = computed(move || get(mid) + 10);
        outer_slot.set(outer);
        mid_slot.set(mid);
        let lazy = computed(move || get(sx) + 1);
        (outer, mid, b, lazy)
    });
    assert_eq!(get(outer), 11);
    assert_eq!(get(lazy), 1);

    should_panic.set(true);
    set(sb, 5);
    set(sx, 1);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        graph::verify_upstream(Test, outer, NONE);
    }));
    assert!(res.is_err());
    assert!(
        saw_verifying_on_panic.get(),
        "outer and mid must be marked VERIFYING when upstream b panics"
    );
    assert!(!graph().nodes[outer as usize].is_verifying());
    assert!(!graph().nodes[mid as usize].is_verifying());
    assert!(!graph().nodes[b as usize].is_verifying());
    check_links();

    // Subsequent writes and reads recover cleanly.
    should_panic.set(false);
    set(sb, 6);
    assert_eq!(get(outer), 17);
    assert_eq!(get(lazy), 2);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn dual_chain_512_linear_upstream_checks() {
    let source = signal(0);
    let out_a = Rc::new(Cell::new(0_i64));
    let out_b = Rc::new(Cell::new(0_i64));
    let (root, ()) = with_root(Test, || {
        let leaf_a = (0..512).fold(source, |prev, _| computed(move || get(prev) + 1));
        let leaf_b = (0..512).fold(source, |prev, _| computed(move || get(prev) + 1));
        let oa = Rc::clone(&out_a);
        let ob = Rc::clone(&out_b);
        render_effect(move || oa.set(get(leaf_a)));
        render_effect(move || ob.set(get(leaf_b)));
    });
    flush(Test);
    assert_eq!((out_a.get(), out_b.get()), (512, 512));

    graph::scheduler::reset_sched_stats();
    flush_with(Test, || set(source, 7));
    let stats = graph::scheduler::sched_stats();
    assert_eq!((out_a.get(), out_b.get()), (519, 519));
    assert_eq!(
        stats.upstream_checks, 0,
        "dual active 512-chain must not trigger quadratic upstream re-verification; stats={stats:?}"
    );

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn width_by_depth_multi_chain_linear_scaling() {
    for &width in &[1_usize, 2, 8, 32] {
        for &depth in &[8_usize, 32, 128] {
            let source = signal(0);
            let sum = Rc::new(Cell::new(0_i64));
            let (root, ()) = with_root(Test, || {
                for _ in 0..width {
                    let leaf = (0..depth).fold(source, |prev, _| computed(move || get(prev) + 1));
                    let sum = Rc::clone(&sum);
                    render_effect(move || sum.set(sum.get() + get(leaf)));
                }
            });
            flush(Test);
            sum.set(0);

            graph::scheduler::reset_sched_stats();
            flush_with(Test, || set(source, 5));
            let stats = graph::scheduler::sched_stats();
            let expected = (width as i64) * (depth as i64 + 5);
            assert_eq!(sum.get(), expected, "width={width} depth={depth}");
            assert_eq!(
                stats.upstream_checks, 0,
                "width={width} depth={depth} must have 0 upstream_checks; stats={stats:?}"
            );

            check_links();
            dispose_owner(Test, root);
            check_links();
        }
    }
}

#[test]
fn reverse_order_batch_write_bounded_call_depth() {
    for &depth in &[16_usize, 32, 64, 128, 512] {
        let out = Rc::new(Cell::new(0_i64));
        let (root, signals) = with_root(Test, || {
            let mut sigs = Vec::with_capacity(depth);
            let mut prev_memo: Option<u32> = None;
            for _ in 0..depth {
                let s = signal(1);
                sigs.push(s);
                let m = match prev_memo {
                    None => computed(move || get(s)),
                    Some(prev) => computed(move || get(s) + get(prev)),
                };
                // Prime iteratively during setup to avoid debug stack depth on initial build.
                let _ = get(m);
                prev_memo = Some(m);
            }
            let leaf = prev_memo.expect("non-empty chain");
            let out = Rc::clone(&out);
            render_effect(move || out.set(get(leaf)));
            sigs
        });
        flush(Test);
        assert_eq!(out.get(), depth as i64);

        graph().data.max_call_depth = 0;
        flush_with(Test, || {
            for &s in signals.iter().rev() {
                set(s, 2);
            }
        });
        let max_depth = graph().data.max_call_depth;
        assert_eq!(out.get(), (depth as i64) * 2);
        assert_eq!(
            max_depth, 1,
            "reverse-order batch write of depth={depth} must keep Backend call nesting at 1, got {max_depth}"
        );

        check_links();
        dispose_owner(Test, root);
        for s in signals {
            if let Some(held) = graph().drop_handle(s) {
                held.free(Test);
            }
        }
        check_links();
    }
}

#[test]
fn reverse_order_mixed_gap_batch_write_bounded_call_depth() {
    const DEPTH: usize = 128;
    let out = Rc::new(Cell::new(0_i64));
    let (root, signals) = with_root(Test, || {
        let mut sigs = Vec::with_capacity(DEPTH);
        let mut prev_memo: Option<u32> = None;
        for _ in 0..DEPTH {
            let s = signal(1);
            sigs.push(s);
            let m = match prev_memo {
                None => computed(move || get(s)),
                Some(prev) => computed(move || get(s) + get(prev)),
            };
            let _ = get(m);
            prev_memo = Some(m);
        }
        let leaf = prev_memo.expect("non-empty chain");
        let out = Rc::clone(&out);
        render_effect(move || out.set(get(leaf)));
        sigs
    });
    flush(Test);
    assert_eq!(out.get(), DEPTH as i64);

    // Write every second signal in reverse order so intermediate memos sit Clean/Check between Dirty memos.
    graph().data.max_call_depth = 0;
    flush_with(Test, || {
        for idx in (0..DEPTH).rev().step_by(2) {
            set(signals[idx], 3);
        }
    });
    let max_depth = graph().data.max_call_depth;
    assert_eq!(out.get(), (DEPTH as i64) + ((DEPTH / 2) as i64) * 2);
    assert_eq!(
        max_depth, 1,
        "mixed-gap reverse batch must keep Backend call depth at 1, got {max_depth}"
    );

    check_links();
    dispose_owner(Test, root);
    for s in signals {
        if let Some(held) = graph().drop_handle(s) {
            held.free(Test);
        }
    }
    check_links();
}

#[test]
fn lazy_dynamic_branch_semantics_invariant_across_depths() {
    for &depth in &[0_usize, 7, 8, 9, 16, 128] {
        // Case A: direct signal branch condition with outer dirty lazy wrappers.
        let branch = signal(1);
        let x = signal(10);
        let heavy_runs = Rc::new(Cell::new(0_u32));
        let (root_a, leaf_a) = with_root(Test, || {
            let hr = Rc::clone(&heavy_runs);
            let heavy = computed(move || {
                hr.set(hr.get() + 1);
                get(x) * 2
            });
            let query = computed(move || if get(branch) > 0 { get(heavy) } else { -1 });
            (0..depth).fold(query, |p, _| computed(move || get(p) + get(branch)))
        });
        assert_eq!(get(leaf_a), 20 + depth as i64);
        assert_eq!(heavy_runs.get(), 1);
        set(branch, 0);
        set(x, 99);
        assert_eq!(get(leaf_a), -1);
        assert_eq!(
            heavy_runs.get(),
            1,
            "direct lazy branch switch at depth={depth} must not execute abandoned memo"
        );
        check_links();
        dispose_owner(Test, root_a);

        // Case B: memo branch condition with clean/check lazy wrappers (verifies early-stop-on-dirty
        // AND O(1) Backend call depth on indirect lazy chains).
        let branch_b = signal(1);
        let x_b = signal(10);
        let heavy_runs_b = Rc::new(Cell::new(0_u32));
        let (root_b, leaf_b) = with_root(Test, || {
            let m_branch = computed(move || i64::from(get(branch_b) > 0));
            let hr = Rc::clone(&heavy_runs_b);
            let heavy = computed(move || {
                hr.set(hr.get() + 1);
                get(x_b) * 2
            });
            let query = computed(move || if get(m_branch) != 0 { get(heavy) } else { -1 });
            (0..depth).fold(query, |p, _| computed(move || get(p) + 1))
        });
        assert_eq!(get(leaf_b), 20 + depth as i64);
        assert_eq!(heavy_runs_b.get(), 1);
        set(branch_b, 0);
        set(x_b, 99);
        graph().data.max_call_depth = 0;
        assert_eq!(get(leaf_b), -1 + depth as i64);
        assert_eq!(
            heavy_runs_b.get(),
            1,
            "memo-gated lazy branch switch at depth={depth} must not execute abandoned memo"
        );
        assert_eq!(
            graph().data.max_call_depth,
            1,
            "indirect lazy chain at depth={depth} must verify iteratively with call depth 1"
        );
        check_links();
        dispose_owner(Test, root_b);
    }
    check_links();
}

#[test]
fn lazy_abandoned_branch_side_effects_never_run_at_deep_nesting() {
    for &depth in &[0_usize, 8, 16] {
        // 1. Abandoned branch that fails when `x == 99`.
        let branch = signal(1);
        let x = signal(10);
        let fail_runs = Rc::new(Cell::new(0_u32));
        let (root_fail, leaf_fail) = with_root(Test, || {
            let fr = Rc::clone(&fail_runs);
            let heavy = memo(
                Test,
                Rc::new(move |_| {
                    fr.set(fr.get() + 1);
                    let v = get(x);
                    if v == 99 { None } else { Some(v * 2) }
                }),
                0,
                Equals::Default,
                false,
            );
            let query = computed(move || if get(branch) > 0 { get(heavy) } else { -1 });
            (0..depth).fold(query, |p, _| computed(move || get(p) + get(branch)))
        });
        assert_eq!(get(leaf_fail), 20 + depth as i64);
        assert_eq!(fail_runs.get(), 1);
        set(branch, 0);
        set(x, 99);
        assert_eq!(get(leaf_fail), -1);
        assert_eq!(
            fail_runs.get(),
            1,
            "failing abandoned branch at depth={depth} must not execute"
        );
        dispose_owner(Test, root_fail);

        // 2. Abandoned branch that suspends (async pending) when `x == 99`.
        let branch_p = signal(1);
        let x_p = signal(10);
        let async_runs = Rc::new(Cell::new(0_u32));
        let (root_async, (heavy_async, leaf_async)) = with_root(Test, || {
            let ar = Rc::clone(&async_runs);
            let heavy = computed(move || {
                ar.set(ar.get() + 1);
                let v = get(x_p);
                if v == 99 {
                    graph().data.pending = true;
                }
                v * 2
            });
            let query = computed(move || if get(branch_p) > 0 { get(heavy) } else { -1 });
            let leaf = (0..depth).fold(query, |p, _| computed(move || get(p) + get(branch_p)));
            (heavy, leaf)
        });
        assert_eq!(get(leaf_async), 20 + depth as i64);
        assert_eq!(async_runs.get(), 1);
        set(branch_p, 0);
        set(x_p, 99);
        assert!(matches!(
            read_outcome(Test, leaf_async),
            ReadOutcome::Value(-1)
        ));
        assert_eq!(graph().async_state(heavy_async), AsyncState::Ready);
        assert_eq!(
            async_runs.get(),
            1,
            "async pending abandoned branch at depth={depth} must not execute or suspend"
        );
        dispose_owner(Test, root_async);

        // 3. Abandoned branch that creates an owned resource/cleanup when `x == 99`.
        let branch_r = signal(1);
        let x_r = signal(10);
        let resources_created = Rc::new(Cell::new(0_u32));
        let cleanups_run = Rc::new(Cell::new(0_u32));
        let (root_res, leaf_res) = with_root(Test, || {
            let rc = Rc::clone(&resources_created);
            let cr = Rc::clone(&cleanups_run);
            let heavy = computed(move || {
                let v = get(x_r);
                if v == 99 {
                    rc.set(rc.get() + 1);
                    let cr_inner = Rc::clone(&cr);
                    let _ = graph().on_cleanup(Box::new(move || cr_inner.set(cr_inner.get() + 1)));
                }
                v * 2
            });
            let query = computed(move || if get(branch_r) > 0 { get(heavy) } else { -1 });
            (0..depth).fold(query, |p, _| computed(move || get(p) + get(branch_r)))
        });
        assert_eq!(get(leaf_res), 20 + depth as i64);
        assert_eq!(resources_created.get(), 0);
        set(branch_r, 0);
        set(x_r, 99);
        assert_eq!(get(leaf_res), -1);
        assert_eq!(
            resources_created.get(),
            0,
            "abandoned branch at depth={depth} must not create resources"
        );
        dispose_owner(Test, root_res);
        assert_eq!(cleanups_run.get(), 0);
    }
    check_links();
}

#[test]
fn explicit_refresh_updates_indirect_dependents_at_depths_2_8_32() {
    for &depth in &[2_usize, 8, 32] {
        // Lazy chain: explicit `update_computation` on clean root memo must invalidate all indirect readers.
        let (root_lazy, (source, out)) = with_root(Test, || {
            let source = memo(
                Test,
                Rc::new(|prev| Some(prev + 1)),
                0,
                Equals::Default,
                false,
            );
            let out = (0..depth).fold(source, |prev, _| computed(move || get(prev) + 1));
            (source, out)
        });
        let expected_base = 1 + depth as i64;
        assert_eq!(get(out), expected_base);

        update_computation(Test, source);
        assert_eq!(
            get(out),
            expected_base + 1,
            "lazy chain depth={depth} must return fresh value on first indirect read after update_computation"
        );

        // Repeat explicit refresh after an unrelated signal write and verification.
        let unrelated = signal(0);
        let unrelated_memo = computed(move || get(unrelated) + 1);
        assert_eq!(get(unrelated_memo), 1);
        set(unrelated, 1);
        assert_eq!(get(out), expected_base + 1);
        update_computation(Test, source);
        assert_eq!(
            get(out),
            expected_base + 2,
            "lazy chain depth={depth} must return fresh value after verified epoch + update_computation"
        );
        dispose_owner(Test, root_lazy);

        // Active chain: explicit `update_computation` on clean root memo must update pre-flush pull and flush effect.
        let seen = Rc::new(Cell::new(0_i64));
        let (root_active, (source_a, out_a)) = with_root(Test, || {
            let source = memo(
                Test,
                Rc::new(|prev| Some(prev + 1)),
                0,
                Equals::Default,
                false,
            );
            let out = (0..depth).fold(source, |prev, _| computed(move || get(prev) + 1));
            let seen = Rc::clone(&seen);
            render_effect(move || seen.set(get(out)));
            (source, out)
        });
        flush(Test);
        assert_eq!(seen.get(), expected_base);

        update_computation(Test, source_a);
        assert_eq!(
            get(out_a),
            expected_base + 1,
            "active chain depth={depth} pre-flush pull must see explicit refresh"
        );
        flush(Test);
        assert_eq!(seen.get(), expected_base + 1);

        update_computation(Test, source_a);
        flush(Test);
        assert_eq!(
            seen.get(),
            expected_base + 2,
            "active chain depth={depth} flush must propagate explicit refresh to sink"
        );
        dispose_owner(Test, root_active);
    }
    check_links();
}

#[test]
fn stable_upstream_tail_change_avoids_quadratic_backtrack() {
    for &depth in &[32_usize, 128, 512] {
        // Part A: single dirty tail memo on top of a deep stable memo prefix must be O(1) (0 upstream checks).
        let stable = signal(10);
        let tail = signal(0);
        let out = Rc::new(Cell::new(0_i64));
        let (root_a, ()) = with_root(Test, || {
            let prefix = (0..depth).fold(stable, |prev, _| {
                let m = computed(move || get(prev) + 1);
                let _ = get(m);
                m
            });
            let final_memo = computed(move || get(prefix) + get(tail));
            let out = Rc::clone(&out);
            render_effect(move || out.set(get(final_memo)));
        });
        flush(Test);
        assert_eq!(out.get(), 10 + depth as i64);

        for step in 1..=4_i64 {
            graph::scheduler::reset_sched_stats();
            flush_with(Test, || set(tail, step));
            let stats = graph::scheduler::sched_stats();
            assert_eq!(out.get(), 10 + depth as i64 + step);
            assert_eq!(
                stats.upstream_checks, 0,
                "single dirty tail memo at depth={depth} step={step} must perform 0 upstream_checks; stats={stats:?}"
            );
            assert_eq!(
                stats.memo_recomputations, 1,
                "stable prefix at depth={depth} must not recompute; stats={stats:?}"
            );
        }
        dispose_owner(Test, root_a);

        // Part B: multiple dirty memos (tail_a, tail_b sharing the stable prefix + unrelated dirty memo)
        // must verify the stable prefix at most ONCE in O(depth), never O(depth^2).
        let stable_b = signal(10);
        let tail_b = signal(0);
        let unrelated = signal(0);
        let out_b1 = Rc::new(Cell::new(0_i64));
        let out_b2 = Rc::new(Cell::new(0_i64));
        let out_u = Rc::new(Cell::new(0_i64));
        let (root_b, ()) = with_root(Test, || {
            let prefix = (0..depth).fold(stable_b, |prev, _| {
                let m = computed(move || get(prev) + 1);
                let _ = get(m);
                m
            });
            let final_1 = computed(move || get(prefix) + get(tail_b));
            let final_2 = computed(move || get(prefix) + get(tail_b) * 2);
            let u_memo = computed(move || get(unrelated) * 3);
            let o1 = Rc::clone(&out_b1);
            let o2 = Rc::clone(&out_b2);
            let ou = Rc::clone(&out_u);
            render_effect(move || o1.set(get(final_1)));
            render_effect(move || o2.set(get(final_2)));
            render_effect(move || ou.set(get(u_memo)));
        });
        flush(Test);
        assert_eq!(
            (out_b1.get(), out_b2.get(), out_u.get()),
            (10 + depth as i64, 10 + depth as i64, 0)
        );

        graph::scheduler::reset_sched_stats();
        flush_with(Test, || {
            set(tail_b, 5);
            set(unrelated, 7);
        });
        let stats = graph::scheduler::sched_stats();
        assert_eq!(
            (out_b1.get(), out_b2.get(), out_u.get()),
            (10 + depth as i64 + 5, 10 + depth as i64 + 10, 21)
        );
        assert!(
            stats.upstream_checks <= depth as u64 + 4,
            "multi-dirty tail memo at depth={depth} must stay O(depth), got upstream_checks={} (stats={stats:?})",
            stats.upstream_checks
        );
        assert_eq!(
            stats.memo_recomputations, 3,
            "only final_1, final_2, and u_memo may recompute; stats={stats:?}"
        );
        dispose_owner(Test, root_b);
    }
    check_links();
}

#[test]
fn verify_upstream_per_frame_skip_caches_independent_subtree_and_guards_ignored_node() {
    const DEPTH: usize = 32;
    let stable = signal(1);
    let dyn_sig = signal(10);
    let unrelated = signal(0);
    let (root, (prefix, ignored_memo, target, lazy_u)) = with_root(Test, || {
        let prefix = (0..DEPTH).fold(stable, |prev, _| {
            let m = computed(move || get(prev) + 1);
            let _ = get(m);
            m
        });
        let ignored_memo = computed(move || get(dyn_sig) * 2);
        let target = computed(move || get(prefix) + get(ignored_memo));
        let lazy_u = computed(move || get(unrelated) + 1);
        (prefix, ignored_memo, target, lazy_u)
    });
    assert_eq!(get(target), 1 + DEPTH as i64 + 20);
    assert_eq!(get(lazy_u), 1);

    // Bump epoch with an unrelated dirty memo + dirty `ignored_memo`.
    set(unrelated, 1);
    set(dyn_sig, 50);

    // First verify ignoring `ignored_memo`: `prefix` subtree is independent of `ignored_memo`
    // so it gets verified and cached; `target` encountered `ignored_memo` so it must NOT be stamped verified.
    graph::scheduler::reset_sched_stats();
    graph::verify_upstream(Test, target, ignored_memo);
    let first_stats = graph::scheduler::sched_stats();
    assert!(
        first_stats.upstream_checks <= DEPTH as u64 + 4,
        "first verify must stay linear; stats={first_stats:?}"
    );

    // Second check of `prefix` in the same epoch must hit cached `verified_at` (0 checks).
    graph::scheduler::reset_sched_stats();
    assert!(!is_dependency_invalidated(Test, prefix));
    let second_stats = graph::scheduler::sched_stats();
    assert_eq!(
        second_stats.upstream_checks, 0,
        "independent prefix subtree must reuse verification in same epoch; stats={second_stats:?}"
    );

    // `target` encountered `ignored_memo`, so `target` was NOT falsely verified and still detects invalidation.
    assert!(is_dependency_invalidated(Test, target));
    assert_eq!(get(target), 1 + DEPTH as i64 + 100);
    assert_eq!(get(lazy_u), 2);

    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn failed_memo_retry_and_external_memo_write_invalidate_verified_downstream() {
    let fail_flag = Rc::new(Cell::new(true));
    let other = signal(0);
    let (root, (m_fail, _mid, outer, lazy)) = with_root(Test, || {
        let ff = Rc::clone(&fail_flag);
        let m_fail = memo(
            Test,
            Rc::new(move |_| if ff.get() { None } else { Some(42) }),
            0,
            Equals::Default,
            false,
        );
        let mid = computed(move || get(m_fail) + 1);
        let outer = computed(move || get(mid) + 10);
        let lazy = computed(move || get(other) + 1);
        (m_fail, mid, outer, lazy)
    });
    // Prime `outer`: `m_fail` fails on first run (keeps 0), `mid` = 1, `outer` = 11.
    assert_eq!(get(outer), 11);
    assert_eq!(get(lazy), 1);

    // Trigger an unrelated write and verify `outer` at the current epoch.
    set(other, 1);
    assert_eq!(get(outer), 11);

    // Now allow `m_fail` to succeed and retry it directly.
    fail_flag.set(false);
    assert_eq!(get(m_fail), 42);
    // `outer` must see the failed-memo recovery even before `flush()`.
    assert_eq!(get(outer), 53);

    // Direct external `write()` on `m_fail` must also invalidate verified downstream `outer`.
    write(Test, m_fail, 100);
    assert_eq!(get(outer), 111);

    flush(Test);
    check_links();
    dispose_owner(Test, root);
    check_links();
}

#[test]
fn reentrant_signal_write_during_memo_prevents_stale_verified_stamp() {
    let sa = signal(1);
    let sb = signal(10);
    let trigger_reentrant = Rc::new(Cell::new(false));
    let (root, (m_b, outer)) = with_root(Test, || {
        let m_a = computed(move || get(sa) * 10);
        let trig = Rc::clone(&trigger_reentrant);
        let m_b = computed(move || {
            let v = get(sb);
            if trig.replace(false) {
                set(sa, 2);
            }
            v
        });
        let outer = computed(move || get(m_a) + get(m_b));
        (m_b, outer)
    });
    assert_eq!(get(outer), 20);

    // Reading `m_b` after writing `sb` will re-entrantly write `sa = 2` while `outer` runs.
    trigger_reentrant.set(true);
    set(sb, 20);
    // `outer` reads `m_a` (10) first, then `m_b` (20, which writes `sa = 2`!).
    // Because `sa = 2` bumped `epoch`, `outer` must NOT stamp `verified_at` as current;
    // the very next read of `outer` must observe `m_a = 20` -> `outer = 40`!
    let _ = get(outer);
    assert_eq!(get(outer), 40);
    assert_eq!(get(m_b), 20);

    flush(Test);
    check_links();
    dispose_owner(Test, root);
    check_links();
}
