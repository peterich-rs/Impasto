//! The graph's scheduling on a plain Rust host: numbers as values,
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
    scheduled: u32,
}

// SAFETY: one graph per thread; the module's borrows are short.
unsafe impl Host for Test {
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
    fn call(self, f: &Func, prev: i64, _token: AsyncToken) -> CallOutcome<i64> {
        let out = f(prev);
        // SAFETY: a short borrow.
        if std::mem::take(&mut unsafe { self.graph() }.data.suspend) {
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
/// freed slot, only computations have sources, and no slot is free twice.
fn check_links() {
    let g = graph();
    for (id, n) in g.nodes.iter().enumerate() {
        if n.kind == Kind::Free {
            continue;
        }
        let id = u32::try_from(id).expect("test slot ID");
        assert!(
            n.is_computation() || n.sources.is_empty(),
            "{:?} {id} has sources",
            n.kind
        );
        for (i, &(s, slot)) in n.sources.iter().enumerate() {
            let back = g.nodes[s as usize].observers.get(slot as usize);
            assert_eq!(
                back,
                Some(&(id, u32::try_from(i).expect("test edge index"))),
                "{id} reads {s}"
            );
        }
        for (i, &(o, slot)) in n.observers.iter().enumerate() {
            assert_ne!(
                g.nodes[o as usize].kind,
                Kind::Free,
                "{id} is read by freed {o}"
            );
            let back = g.nodes[o as usize].sources.get(slot as usize);
            assert_eq!(
                back,
                Some(&(id, u32::try_from(i).expect("test edge index"))),
                "{id} is read by {o}"
            );
        }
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

/// Signal updates with one or many bindings, with setup and disposal
/// outside the samples. Run both revisions with the same test:
/// `cargo test --release -p reactive --lib bench_reactive_updates -- --ignored --nocapture`.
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
        for sample in &mut samples {
            let start = Instant::now();
            for _ in 0..writes {
                value += 1;
                flush_with(Test, || set(source, black_box(value)));
            }
            *sample = start.elapsed().as_nanos() / writes as u128;
        }
        assert_eq!(last.get(), value);
        assert_eq!(
            calls.get(),
            observers * (usize::try_from(value).expect("positive test value") + 1)
        );
        assert!(!graph().data.runaway);
        samples.sort_unstable();
        eprintln!(
            "reactive {observers} observers: min / median {} / {} ns per write ({} ns per observer)",
            samples[0],
            samples[3],
            samples[3] / observers as u128,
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
        assert!(graph().has_paints());
    });
    assert_eq!(child_runs.get(), 1);
    assert!(graph().has_deferred());

    run_paints(Test);
    assert_eq!(child_runs.get(), 1);
    flush(Test);
    assert_eq!(child_runs.get(), 2);
    assert!(!graph().has_deferred());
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
    assert_eq!(graph().nodes[node as usize].sources.len(), 2);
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
