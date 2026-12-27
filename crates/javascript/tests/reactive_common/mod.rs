#![allow(
    dead_code,
    reason = "shared test backend helpers may be used selectively by integration test crates"
)]

use std::{cell::UnsafeCell, rc::Rc};

use impasto_javascript::reactive::{
    AsyncToken, Backend, CallOutcome, Equals, Graph, Kind, effect, memo, paint_effect, read, write,
};

#[derive(Clone, Copy)]
pub struct TestBackend;

pub type Func = Rc<dyn Fn(i64) -> Option<i64>>;

thread_local! {
    static GRAPH: UnsafeCell<Graph<TestBackend>> =
        UnsafeCell::new(Graph::new(TestData::default()));
}

#[derive(Default)]
pub struct TestData {
    pub runaway: bool,
    pub abort: bool,
    pub pending: bool,
    pub last_token: Option<AsyncToken>,
    pub scheduled: u32,
}

#[expect(
    unsafe_code,
    reason = "TestBackend::graph projects the thread-local graph via UnsafeCell"
)]
// SAFETY: one graph per thread; all borrows inside this module and impasto_reactive are short and non-overlapping across backend calls.
unsafe impl Backend for TestBackend {
    type Value = i64;
    type Func = Func;
    type Equals = fn(i64, i64) -> bool;
    type Cleanup = Box<dyn FnOnce()>;
    type Context = (u32, i64);
    type Data = TestData;

    unsafe fn graph<'a>(self) -> &'a mut Graph<Self> {
        // SAFETY: the thread-local graph lives for the duration of the thread and is only borrowed briefly.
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
        let out = f(prev);
        // SAFETY: short borrow with no backend call in scope.
        let data = &mut unsafe { self.graph() }.data;
        if std::mem::take(&mut data.pending) {
            data.last_token = Some(token);
            return CallOutcome::Pending;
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
        // SAFETY: short borrow with no backend call in scope.
        unsafe { self.graph() }.data.abort
    }

    fn runaway(self) {
        // SAFETY: short borrow with no backend call in scope.
        unsafe { self.graph() }.data.runaway = true;
    }

    fn schedule_flush(self) {
        // SAFETY: short borrow with no backend call in scope.
        unsafe { self.graph() }.data.scheduled += 1;
    }
}

#[expect(unsafe_code, reason = "access the thread-local graph for test setup")]
pub fn graph() -> &'static mut Graph<TestBackend> {
    // SAFETY: tests perform only short borrows before invoking backend-reentrant operations.
    unsafe { TestBackend.graph() }
}

pub fn reset_graph() {
    let g = graph();
    g.free_all(TestBackend);
    *g = Graph::new(TestData::default());
}

pub fn signal(v: i64) -> u32 {
    graph().signal(v, Equals::Default)
}

pub fn get(id: u32) -> i64 {
    read(TestBackend, id)
}

pub fn set(id: u32, v: i64) {
    write(TestBackend, id, v);
}

pub fn func(f: impl Fn(i64) -> i64 + 'static) -> Func {
    Rc::new(move |prev| Some(f(prev)))
}

pub fn computed(f: impl Fn() -> i64 + 'static) -> u32 {
    memo(TestBackend, func(move |_| f()), 0, Equals::Default, false)
}

pub fn render_effect(f: impl Fn() + 'static) -> u32 {
    effect(
        TestBackend,
        Kind::Effect,
        func(move |_| {
            f();
            0
        }),
        0,
    )
}

pub fn user_effect(f: impl Fn() + 'static) -> u32 {
    effect(
        TestBackend,
        Kind::UserEffect,
        func(move |_| {
            f();
            0
        }),
        0,
    )
}

pub fn paint(f: impl Fn() + 'static) -> u32 {
    paint_effect(
        TestBackend,
        func(move |_| {
            f();
            0
        }),
        0,
    )
}

pub fn has_pending() -> bool {
    graph().has_pending()
}

pub fn has_deferred() -> bool {
    graph().has_deferred()
}

pub fn has_paints() -> bool {
    graph().has_paints()
}

pub fn assert_idle() {
    assert!(!has_pending(), "expected no pending updates or effects");
    assert!(!has_deferred(), "expected no deferred updates or effects");
    assert!(!has_paints(), "expected no queued paints");
}
