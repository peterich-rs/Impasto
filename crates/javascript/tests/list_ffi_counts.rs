#![cfg(feature = "ffi-counters")]
#![allow(clippy::expect_used, reason = "FFI counter test harness")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use impasto::session::{FrameTime, Metrics, Session};
use impasto::ui::text::MonoShaper;
use impasto_javascript::session::JsSession;
use impasto_javascript::session::ffi_counters;

struct CountingAlloc;

static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static DEALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static LIVE_BYTES: AtomicU64 = AtomicU64::new(0);

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[expect(
    unsafe_code,
    reason = "counting wrapper delegating to std::alloc::System"
)]
// SAFETY: delegates every allocation call directly to `std::alloc::System` with identical layout invariants.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        LIVE_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        LIVE_BYTES.fetch_sub(layout.size() as u64, Ordering::Relaxed);
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        if new_size >= layout.size() {
            LIVE_BYTES.fetch_add((new_size - layout.size()) as u64, Ordering::Relaxed);
        } else {
            LIVE_BYTES.fetch_sub((layout.size() - new_size) as u64, Ordering::Relaxed);
        }
        // SAFETY: delegates directly to the system allocator.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[derive(Clone, Copy, Debug)]
struct AllocSnap {
    allocs: u64,
    deallocs: u64,
    live_bytes: u64,
}

impl AllocSnap {
    fn now() -> Self {
        Self {
            allocs: ALLOC_COUNT.load(Ordering::Relaxed),
            deallocs: DEALLOC_COUNT.load(Ordering::Relaxed),
            live_bytes: LIVE_BYTES.load(Ordering::Relaxed),
        }
    }

    fn alloc_delta(self, base: Self) -> u64 {
        self.allocs.saturating_sub(base.allocs)
    }

    fn dealloc_delta(self, base: Self) -> u64 {
        self.deallocs.saturating_sub(base.deallocs)
    }

    fn live_delta(self, base: Self) -> i64 {
        let now = i64::try_from(self.live_bytes).unwrap_or(i64::MAX);
        let then = i64::try_from(base.live_bytes).unwrap_or(i64::MAX);
        now.saturating_sub(then)
    }
}

fn tsx(source: &str) -> String {
    impasto_javascript::bundler::compile_module(Path::new("list-ffi.tsx"), source)
        .expect("compile TSX")
        .code
}

fn open(source: &str, name: &str) -> JsSession {
    let mut s = JsSession::open(
        &tsx(source),
        name,
        MonoShaper::default(),
        Box::new(|_, _| {}),
    )
    .expect("open session");
    s.metrics(&Metrics::new(390.0, 844.0, 2.0));
    s
}

fn pump(s: &mut JsSession, start_ms: f64, frames: u32) {
    for i in 0..frames {
        let _ = s.frame(FrameTime::at(start_ms + f64::from(i) * 16.0));
    }
}

#[test]
fn list_ffi_counter_matrix() {
    // 1. Initial mount (200 items)
    ffi_counters::reset();
    let a0 = AllocSnap::now();
    let mut s1 = open(
        r#"
        import { List, Text, mount } from "impasto";
        const data = Array.from({ length: 200 }, (_, i) => ({ id: "k" + i }));
        mount(() => <List style={{ width: 390, height: 844 }}
            items={data} key={x => x.id} estimatedItemHeight={32}
            renderItem={x => <Text style={{ height: 32 }}>{x().id}</Text>}
        />);
        "#,
        "s1-mount-200.js",
    );
    pump(&mut s1, 0.0, 3);
    let f1 = ffi_counters::snapshot();
    let a1 = AllocSnap::now();
    let m1 = s1.js_memory_detail().expect("mem");
    let slots1 = s1.ffi_reactive_slots();
    println!(
        "[1] initial_mount_200: dup_val={} free_val={} free_val_rt={} dup_atom={} val_to_atom={} free_atom={} free_atom_rt={} rust_alloc={} rust_dealloc={} rust_live_delta={} js_atoms={} js_objs={} reactive_slots={slots1:?}",
        f1.dup_value,
        f1.free_value,
        f1.free_value_rt,
        f1.dup_atom,
        f1.value_to_atom,
        f1.free_atom,
        f1.free_atom_rt,
        a1.alloc_delta(a0),
        a1.dealloc_delta(a0),
        a1.live_delta(a0),
        m1.atom_count,
        m1.obj_count
    );
    assert!(s1.take_faults().is_empty());
    drop(s1);

    // 2. items + key full rescan (200 -> 1,000 items)
    let mut s2 = open(
        r#"
        import { List, Text, mount, signal } from "impasto";
        const mk = n => Array.from({ length: n }, (_, i) => ({ id: "row-" + i }));
        const rows = signal(mk(200));
        mount(() => <List style={{ width: 390, height: 844 }}
            items={rows()} key={x => x.id} estimatedItemHeight={32}
            renderItem={x => <Text style={{ height: 32 }}>{x().id}</Text>}
        />);
        globalThis.grow = () => rows.set(mk(1000));
        "#,
        "s2-rescan-key.js",
    );
    pump(&mut s2, 0.0, 3);
    ffi_counters::reset();
    let a2_base = AllocSnap::now();
    s2.ffi_eval("grow()").expect("grow");
    pump(&mut s2, 64.0, 2);
    let f2 = ffi_counters::snapshot();
    let a2 = AllocSnap::now();
    let m2 = s2.js_memory_detail().expect("mem");
    let slots2 = s2.ffi_reactive_slots();
    let dup_per_item = f2.dup_value as f64 / 1000.0;
    println!(
        "[2] items_key_rescan_200_to_1000: dup_val={} (per_item={dup_per_item:.2}) val_to_atom={} rust_alloc={} rust_live_delta={} js_atoms={} reactive_slots={slots2:?}",
        f2.dup_value,
        f2.value_to_atom,
        a2.alloc_delta(a2_base),
        a2.live_delta(a2_base),
        m2.atom_count
    );
    assert!(s2.take_faults().is_empty());
    assert!(
        dup_per_item < 2.0,
        "unexpectedly high dup_value per item on items+key rescan: {dup_per_item}"
    );
    drop(s2);

    // 3. items + key + itemType + span full rescan (200 -> 1,000 items)
    let mut s3 = open(
        r#"
        import { List, Text, mount, signal } from "impasto";
        const mk = n => Array.from({ length: n }, (_, i) => ({ id: "t-" + i, k: i % 3 === 0 ? "h" : "c", s: i % 3 === 0 ? 2 : 1 }));
        const rows = signal(mk(200));
        mount(() => <List style={{ width: 390, height: 844 }}
            columns={2} items={rows()} key={x => x.id}
            itemType={x => x.k} span={x => x.s} estimatedItemHeight={32}
            renderItem={x => <Text style={{ height: 32 }}>{x().id}</Text>}
        />);
        globalThis.grow = () => rows.set(mk(1000));
        "#,
        "s3-rescan-typed.js",
    );
    pump(&mut s3, 0.0, 3);
    ffi_counters::reset();
    let a3_base = AllocSnap::now();
    s3.ffi_eval("grow()").expect("grow");
    pump(&mut s3, 64.0, 2);
    let f3 = ffi_counters::snapshot();
    let a3 = AllocSnap::now();
    let slots3 = s3.ffi_reactive_slots();
    println!(
        "[3] items_key_type_span_200_to_1000: dup_val={} val_to_atom={} rust_alloc={} rust_live_delta={} reactive_slots={slots3:?}",
        f3.dup_value,
        f3.value_to_atom,
        a3.alloc_delta(a3_base),
        a3.live_delta(a3_base)
    );
    assert!(s3.take_faults().is_empty());
    drop(s3);

    // 4. ListStore initial init + incremental set/insert/remove/move
    let mut s4 = open(
        r#"
        import { List, Text, createListStore, mount } from "impasto";
        const store = createListStore(Array.from({ length: 200 }, (_, i) => ({ id: i, v: i })));
        mount(() => <List style={{ width: 390, height: 844 }}
            store={store} estimatedItemHeight={32}
            renderItem={x => <Text style={{ height: 32 }}>{x().v}</Text>}
        />);
        globalThis.doSet = () => store.update(5, { id: 5, v: 999 });
        globalThis.doMut = () => {
            store.insert(2, { id: 500, v: 500 });
            store.move(0, 10);
            store.remove(4, 1);
        };
        "#,
        "s4-store.js",
    );
    pump(&mut s4, 0.0, 3);
    let _ = s4.run_js_gc();
    let m4_base = s4.js_memory_detail().expect("mem");
    let slots4_base = s4.ffi_reactive_slots();
    ffi_counters::reset();
    let a4_set_base = AllocSnap::now();
    s4.ffi_eval("doSet()").expect("store.update");
    pump(&mut s4, 64.0, 1);
    let f4_set = ffi_counters::snapshot();
    let a4_set = AllocSnap::now();
    let m4_set = s4.js_memory_detail().expect("mem");
    let slots4_set = s4.ffi_reactive_slots();
    println!(
        "[4a] store_steady_set: dup_val={} free_val={} free_val_rt={} val_to_atom={} rust_alloc={} js_atoms_delta={} reactive_slots_delta={}",
        f4_set.dup_value,
        f4_set.free_value,
        f4_set.free_value_rt,
        f4_set.value_to_atom,
        a4_set.alloc_delta(a4_set_base),
        i64::try_from(m4_set.atom_count).unwrap_or(0)
            - i64::try_from(m4_base.atom_count).unwrap_or(0),
        i64::try_from(slots4_set.0).unwrap_or(0) - i64::try_from(slots4_base.0).unwrap_or(0),
    );
    assert_eq!(slots4_set.0, slots4_base.0, "steady-state set added slots");

    ffi_counters::reset();
    let a4_mut_base = AllocSnap::now();
    s4.ffi_eval("doMut()").expect("store insert/move/remove");
    pump(&mut s4, 80.0, 2);
    let f4_mut = ffi_counters::snapshot();
    let a4_mut = AllocSnap::now();
    println!(
        "[4b] store_insert_move_remove: dup_val={} free_val={} free_val_rt={} rust_alloc={}",
        f4_mut.dup_value,
        f4_mut.free_value,
        f4_mut.free_value_rt,
        a4_mut.alloc_delta(a4_mut_base),
    );
    assert!(s4.take_faults().is_empty());
    drop(s4);

    // 5. Range async pagination window slide
    let mut s5 = open(
        r#"
        import { List, Text, createScrollController, mount, signal } from "impasto";
        const ctrl = createScrollController();
        const total = signal(1000);
        mount(() => <List style={{ width: 390, height: 320 }}
            controller={ctrl}
            itemCount={total()}
            queryRange={(offset, limit) => Array.from({ length: limit }, (_, i) => ({ id: "p-" + (offset + i) }))}
            key={x => x.id}
            estimatedItemHeight={32}
            renderItem={x => <Text style={{ height: 32 }}>{x().id}</Text>}
        />);
        globalThis.slide = y => ctrl.scrollTo(0, y, false);
        "#,
        "s5-range.js",
    );
    pump(&mut s5, 0.0, 3);
    let _ = s5.run_js_gc();
    ffi_counters::reset();
    s5.ffi_eval("slide(1600)").expect("slide out");
    pump(&mut s5, 64.0, 3);
    s5.ffi_eval("slide(0)").expect("slide back");
    pump(&mut s5, 112.0, 3);
    let _ = s5.run_js_gc();
    let f5 = ffi_counters::snapshot();
    println!(
        "[5] range_window_slide: dup_atom={} val_to_atom={} free_atom={} free_atom_rt={} net_live_atoms={}",
        f5.dup_atom,
        f5.value_to_atom,
        f5.free_atom,
        f5.free_atom_rt,
        f5.net_live_atoms(),
    );
    assert_eq!(
        f5.net_live_atoms(),
        0,
        "range window slide leaked atoms: {f5:?}"
    );
    assert!(s5.take_faults().is_empty());
    drop(s5);

    // 6. Mid-update exception rollback, component unmount, and VM teardown/recreation.
    // Note: `Value::from_raw` and `JS_SetProperty`/`JS_DefinePropertyValue` release their
    // consumed refs directly inside QuickJS/rquickjs rather than through our wrapper hooks,
    // and `JS_NewAtomLen` acquires atoms outside `dup_atom`/`value_to_atom`. We therefore
    // verify exact round-over-round symmetry (zero cumulative drift), exact reactive slot
    // reclamation against a no-list baseline, and clean `JS_FreeRuntime` teardown.
    let mut s_base = open(
        r#"import { Text, View, mount } from "impasto"; mount(() => <View><Text>done</Text></View>);"#,
        "s6-baseline.js",
    );
    pump(&mut s_base, 0.0, 2);
    s_base.ffi_collect_garbage().expect("gc");
    let baseline_slots = s_base.ffi_reactive_slots();
    drop(s_base);

    let mut round_deltas = Vec::new();
    for round in 0..2 {
        ffi_counters::reset();
        let a_round_base = AllocSnap::now();
        let mut s6 = open(
            r#"
            import { List, Text, View, mount, signal } from "impasto";
            const show = signal(true);
            const rows = signal(Array.from({ length: 40 }, (_, i) => ({ id: "r" + i, bad: false })));
            mount(() => <View>{() => show() ? <List style={{ width: 390, height: 320 }}
                items={rows()}
                key={x => x.id}
                itemType={x => { if (x.bad) throw new Error("mid-update boom"); return "row"; }}
                estimatedItemHeight={24}
                renderItem={x => <Text style={{ height: 24 }}>{x().id}</Text>}
            /> : <Text>done</Text>}</View>);
            globalThis.fail = () => rows.set(Array.from({ length: 40 }, (_, i) => ({ id: "n" + i, bad: i === 20 })));
            globalThis.unmount = () => show.set(false);
            "#,
            &format!("s6-teardown-{round}.js"),
        );
        pump(&mut s6, 0.0, 3);
        s6.ffi_eval("fail()").expect("queue fail");
        pump(&mut s6, 48.0, 1);
        let faults = s6.take_faults();
        assert!(
            faults.iter().any(|f| f.message.contains("mid-update boom")),
            "round {round}: expected mid-update boom, got {faults:?}"
        );
        s6.ffi_eval("unmount()").expect("unmount");
        pump(&mut s6, 64.0, 2);
        s6.ffi_collect_garbage().expect("gc");
        let slots6 = s6.ffi_reactive_slots();
        let live_objs = s6.js_memory_detail().expect("mem").obj_count;
        drop(s6);
        let f6 = ffi_counters::snapshot();
        let a6 = AllocSnap::now();
        println!(
            "[6.{round}] rollback_unmount_teardown: dup_val={} free_val={} free_val_rt={} dup_atom={} val_to_atom={} free_atom={} free_atom_rt={} net_val_delta={} net_atom_delta={} rust_alloc={} rust_live_delta={} pre_drop_js_objs={} pre_drop_reactive_slots={slots6:?} baseline_slots={baseline_slots:?}",
            f6.dup_value,
            f6.free_value,
            f6.free_value_rt,
            f6.dup_atom,
            f6.value_to_atom,
            f6.free_atom,
            f6.free_atom_rt,
            f6.net_live_values(),
            f6.net_live_atoms(),
            a6.alloc_delta(a_round_base),
            a6.live_delta(a_round_base),
            live_objs,
        );
        assert_eq!(
            slots6.0,
            baseline_slots.0 + 3,
            "unexpected leaked reactive slots after unmount+GC (expected only show+rows signals + dynamic child slot over baseline)"
        );
        round_deltas.push((f6.net_live_values(), f6.net_live_atoms()));
    }
    assert_eq!(
        round_deltas[0], round_deltas[1],
        "cumulative FFI refcount drift across VM teardown/recreation: {round_deltas:?}"
    );

    // 7. Filtered ListStore: toggle filter, incremental mutations, unmount + GC + VM teardown.
    let mut filter_round_deltas = Vec::new();
    for round in 0..2 {
        ffi_counters::reset();
        let a_round_base = AllocSnap::now();
        let mut s7 = open(
            r#"
            import { List, Text, View, createListStore, mount, signal } from "impasto";
            const store = createListStore(
                Array.from({ length: 60 }, (_, i) => ({ id: i, active: i % 2 === 0 }))
            );
            const show = signal(true);
            const filterMode = signal("active");
            const activeFilter = () => {
                const m = filterMode();
                if (m === "active") return (item) => item.active;
                if (m === "inactive") return (item) => !item.active;
                return null;
            };
            mount(() => <View>{() => show() ? <List style={{ width: 390, height: 320 }}
                store={store}
                filter={activeFilter()}
                estimatedItemHeight={24}
                renderItem={x => <Text style={{ height: 24 }}>{x().id}</Text>}
            /> : <Text>done</Text>}</View>);
            globalThis.stepFilter = () => {
                store.push({ id: 100, active: true }, { id: 101, active: false });
                store.update(1, { id: 1, active: true });
                store.update(0, { id: 0, active: false });
                filterMode.set("inactive");
            };
            globalThis.clearFilter = () => filterMode.set("all");
            globalThis.unmount = () => show.set(false);
            "#,
            &format!("s7-store-filter-{round}.js"),
        );
        pump(&mut s7, 0.0, 3);
        s7.ffi_eval("stepFilter()").expect("stepFilter");
        pump(&mut s7, 48.0, 2);
        s7.ffi_eval("clearFilter()").expect("clearFilter");
        pump(&mut s7, 80.0, 2);
        s7.ffi_eval("unmount()").expect("unmount");
        pump(&mut s7, 112.0, 2);
        s7.ffi_collect_garbage().expect("gc");
        let slots7 = s7.ffi_reactive_slots();
        let live_objs = s7.js_memory_detail().expect("mem").obj_count;
        let faults = s7.take_faults();
        assert!(faults.is_empty(), "round {round} faults: {faults:?}");
        drop(s7);
        let f7 = ffi_counters::snapshot();
        let a7 = AllocSnap::now();
        println!(
            "[7.{round}] filtered_store_teardown: dup_val={} free_val={} free_val_rt={} dup_atom={} val_to_atom={} free_atom={} free_atom_rt={} net_val_delta={} net_atom_delta={} rust_alloc={} rust_live_delta={} pre_drop_js_objs={} pre_drop_reactive_slots={slots7:?} baseline_slots={baseline_slots:?}",
            f7.dup_value,
            f7.free_value,
            f7.free_value_rt,
            f7.dup_atom,
            f7.value_to_atom,
            f7.free_atom,
            f7.free_atom_rt,
            f7.net_live_values(),
            f7.net_live_atoms(),
            a7.alloc_delta(a_round_base),
            a7.live_delta(a_round_base),
            live_objs,
        );
        assert_eq!(
            slots7.0,
            baseline_slots.0 + 3,
            "unexpected leaked reactive slots after filtered store unmount+GC"
        );
        filter_round_deltas.push((f7.net_live_values(), f7.net_live_atoms()));
    }
    assert_eq!(
        filter_round_deltas[0], filter_round_deltas[1],
        "cumulative FFI refcount drift across filtered store VM teardown/recreation: {filter_round_deltas:?}"
    );
}
