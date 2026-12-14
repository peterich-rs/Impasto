#![cfg(feature = "runtime")]
#![allow(
    clippy::expect_used,
    reason = "test assertions identify the failed step"
)]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use impasto_javascript::runtime::{ErrorKind, ModuleOutcome, Runtime, RuntimeLimits};

#[test]
fn execution_entry_has_a_budget() {
    if let Ok(entry) = std::env::var("IMPASTO_TEST_BUDGET_ENTRY") {
        run_budget_case(&entry);
        return;
    }
    let executable = std::env::current_exe().expect("test executable");
    for entry in ["eval", "timer", "module", "job", "listener"] {
        let mut child = Command::new(&executable)
            .args(["--exact", "execution_entry_has_a_budget", "--nocapture"])
            .env("IMPASTO_TEST_BUDGET_ENTRY", entry)
            .stdin(Stdio::null())
            .spawn()
            .expect("spawn budget test");
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().expect("child status") {
                assert!(status.success(), "{entry} budget probe failed");
                break;
            }
            if started.elapsed() >= Duration::from_secs(5) {
                child.kill().expect("kill over-budget child");
                child.wait().expect("wait for killed child");
                panic!("{entry} did not interrupt");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn run_budget_case(entry: &str) {
    let limits = RuntimeLimits {
        eval_budget_ms: 50,
        callback_budget_ms: 30,
        ..RuntimeLimits::default()
    };
    let reports = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let mut runtime = Runtime::builder()
        .limits(limits)
        .log({
            let reports = std::rc::Rc::clone(&reports);
            move |_, message| reports.borrow_mut().push(message.to_owned())
        })
        .module("loop", "await Promise.resolve(); for (;;) {}")
        .build()
        .expect("runtime");
    let interrupted = match entry {
        "eval" => {
            runtime
                .eval_script("for (;;) {}", "eval")
                .expect_err("interrupt")
                .message
        }
        "timer" => {
            runtime
                .eval_script("setTimeout(() => { for (;;) {} }, 0)", "timer")
                .expect("timer");
            runtime.drive(0).expect_err("interrupt").message
        }
        "module" => {
            let ticket = runtime.start_module("loop").expect("module ticket");
            match runtime.drive(0) {
                Err(error) => error.message,
                Ok(_) => match runtime.take_module_result(ticket).expect("result") {
                    Some(ModuleOutcome::Rejected(error)) => error.message,
                    _ => panic!("module must reject"),
                },
            }
        }
        "job" => {
            runtime
                .eval_script("Promise.resolve().then(() => { for (;;) {} })", "job")
                .expect("job");
            match runtime.drive(0) {
                Err(error) => error.message,
                Ok(_) => reports.borrow().join("\n"),
            }
        }
        "listener" => {
            runtime
                .listen("m", "e", "() => { for (;;) {} }")
                .expect("listener");
            let error = runtime
                .emit_listener("m", "e", "text")
                .expect_err("interrupt");
            assert_eq!(error.kind, ErrorKind::Script);
            error.message
        }
        _ => panic!("unknown budget entry"),
    };
    assert!(
        interrupted.contains("interrupted"),
        "{entry}: {interrupted}"
    );
    runtime
        .eval_script("globalThis.running = true;", "recovered")
        .expect("runtime recovers");
}

#[test]
fn nested_execution_cannot_extend_parent_budget() {
    let runtime = Runtime::builder()
        .limits(RuntimeLimits {
            eval_budget_ms: 400,
            callback_budget_ms: 30,
            ..RuntimeLimits::default()
        })
        .build()
        .expect("runtime");
    let extension = runtime.extension();
    {
        let _outer = extension.budget("listener", 7);
        {
            let _inner = extension.budget("eval", 0);
            let start = impasto_javascript::runtime::thread_cpu_ms();
            while impasto_javascript::runtime::thread_cpu_ms() - start < 45 {
                std::hint::spin_loop();
            }
            assert!(extension.past_deadline());
            extension.with(|ctx| {
                let err = ctx.eval::<(), _>("for (;;) {}").unwrap_err();
                assert!(err.is_exception());
                let caught = ctx.catch();
                assert!(impasto_javascript::runtime::extension::is_uncatchable_error(&caught));
            });
            assert!(extension.was_interrupted());
        }
        assert!(extension.was_interrupted());
        assert!(extension.past_deadline());
    }
    assert!(!extension.past_deadline());
    assert!(!extension.was_interrupted());
}

#[cfg(unix)]
#[test]
fn sleeping_does_not_exhaust_thread_cpu_budget() {
    let runtime = Runtime::builder()
        .limits(RuntimeLimits {
            callback_budget_ms: 30,
            ..RuntimeLimits::default()
        })
        .build()
        .expect("runtime");
    let extension = runtime.extension();
    let _budget = extension.budget("listener", 0);
    std::thread::sleep(Duration::from_millis(60));
    assert!(!extension.past_deadline());
    assert!(!extension.was_interrupted());
}

#[test]
fn uncatchable_errors_and_throw_interrupted_cannot_be_caught_in_js() {
    let runtime = Runtime::builder()
        .limits(RuntimeLimits {
            eval_budget_ms: 50,
            callback_budget_ms: 30,
            ..RuntimeLimits::default()
        })
        .build()
        .expect("runtime");
    thread_local! {
        static TEST_RUNTIME: std::cell::RefCell<Option<Runtime>> = const { std::cell::RefCell::new(None) };
    }
    struct ClearRuntime;
    impl Drop for ClearRuntime {
        fn drop(&mut self) {
            TEST_RUNTIME.with(|slot| slot.borrow_mut().take());
        }
    }
    TEST_RUNTIME.with(|slot| *slot.borrow_mut() = Some(runtime));
    let _clear = ClearRuntime;
    TEST_RUNTIME.with(|slot| {
        let borrow = slot.borrow();
        let runtime = borrow.as_ref().expect("runtime");
        let extension = runtime.extension();
        {
            let _budget = extension.budget("eval", 0);
            extension.with(|ctx| {
                let err = ctx.eval::<(), _>("throw new Error('ordinary');").unwrap_err();
                assert!(err.is_exception());
                let caught = ctx.catch();
                assert!(!impasto_javascript::runtime::extension::is_uncatchable_error(
                    &caught
                ));
            });
            assert!(!extension.was_interrupted());
        }
        {
            let _budget = extension.budget("callback", 1);
            extension.with(|ctx| {
                let trigger = rquickjs::Function::new(ctx.clone(), |ctx: rquickjs::Ctx<'_>| {
                    let err = TEST_RUNTIME.with(|slot| {
                        slot.borrow()
                            .as_ref()
                            .expect("runtime")
                            .extension()
                            .throw_interrupted(&ctx)
                    });
                    Err::<(), _>(err)
                })
                .expect("trigger");
                ctx.globals().set("__trigger", trigger).expect("set trigger");
                let err = ctx
                    .eval::<(), _>("globalThis.__caught = false; try { __trigger(); } catch (e) { globalThis.__caught = true; }")
                    .unwrap_err();
                assert!(err.is_exception());
                let caught_flag: bool = ctx.globals().get("__caught").expect("read __caught");
                assert!(!caught_flag, "JS try/catch must not catch throw_interrupted");
                let exc = ctx.catch();
                assert!(impasto_javascript::runtime::extension::is_uncatchable_error(&exc));
            });
            assert!(extension.was_interrupted());
        }
        assert!(!extension.was_interrupted());
    });
}

#[test]
fn copy_buffer_or_typed_array_handles_tampered_prototypes_and_rejects_dataview() {
    let runtime = Runtime::builder().build().expect("runtime");
    let extension = runtime.extension();
    let _budget = extension.budget("eval", 0);
    extension.with(|ctx| {
        let buffer_val: rquickjs::Value = ctx
            .eval("new Uint8Array([1, 2, 3, 4]).buffer")
            .expect("arraybuffer");
        assert_eq!(
            impasto_javascript::runtime::extension::copy_buffer_or_typed_array(&ctx, &buffer_val)
                .expect("copy arraybuffer"),
            Some(vec![1, 2, 3, 4])
        );

        let sub_val: rquickjs::Value = ctx
            .eval(
                r#"(() => {
                    const view = new Uint8Array([10, 11, 12, 13]).subarray(1, 3);
                    Object.defineProperty(Uint8Array.prototype, "buffer", { get() { throw new Error("tampered"); } });
                    return view;
                })()"#,
            )
            .expect("tampered subarray");
        assert_eq!(
            impasto_javascript::runtime::extension::copy_buffer_or_typed_array(&ctx, &sub_val)
                .expect("copy tampered typed array"),
            Some(vec![11, 12])
        );

        let dv_val: rquickjs::Value = ctx
            .eval("new DataView(new ArrayBuffer(4))")
            .expect("dataview");
        assert_eq!(
            impasto_javascript::runtime::extension::copy_buffer_or_typed_array(&ctx, &dv_val)
                .expect("reject dataview"),
            None
        );

        let resizable: rquickjs::Value = ctx
            .eval(
                r#"(() => {
                    const ab = new ArrayBuffer(4, { maxByteLength: 16 });
                    new Uint8Array(ab).set([1, 2, 3, 4]);
                    globalThis.__resizableAb = ab;
                    return ab;
                })()"#,
            )
            .expect("resizable arraybuffer");
        let fixed = impasto_javascript::runtime::extension::fixed_byte_view(&ctx, resizable)
            .expect("fixed byte view");
        ctx.eval::<(), _>(
            "__resizableAb.resize(16); new Uint8Array(__resizableAb).set([9, 9, 9, 9], 4);",
        )
        .expect("grow resizable buffer");
        assert_eq!(
            fixed
                .as_object()
                .get::<_, usize>("byteLength")
                .expect("byteLength"),
            4
        );
        assert_eq!(fixed.as_raw().expect("raw").len(), 4);
        assert_eq!(
            impasto_javascript::runtime::extension::copy_buffer_or_typed_array(&ctx, fixed.as_value())
                .expect("copy fixed view"),
            Some(vec![1, 2, 3, 4])
        );

        let empty_resizable: rquickjs::Value = ctx
            .eval(
                r#"(() => {
                    const ab = new ArrayBuffer(0, { maxByteLength: 16 });
                    globalThis.__emptyResizableAb = ab;
                    return ab;
                })()"#,
            )
            .expect("empty resizable arraybuffer");
        let fixed_empty = impasto_javascript::runtime::extension::fixed_byte_view(&ctx, empty_resizable)
            .expect("fixed zero-byte view");
        ctx.eval::<(), _>("__emptyResizableAb.resize(8);")
            .expect("grow empty resizable buffer");
        assert_eq!(
            fixed_empty
                .as_object()
                .get::<_, usize>("byteLength")
                .expect("empty byteLength"),
            0
        );
        assert_eq!(fixed_empty.as_raw().expect("empty raw").len(), 0);
    });
}

#[test]
fn copy_bytes_and_f64_into_handle_views_rab_oob_detach_and_shared() {
    use impasto_javascript::standard::StandardProfile;

    let runtime = Runtime::builder()
        .standard(StandardProfile)
        .build()
        .expect("runtime");
    let extension = runtime.extension();
    let _budget = extension.budget("eval", 0);
    extension.with(|ctx| {
        let mut bytes = Vec::new();
        let mut floats = Vec::new();

        // 1. Fixed ArrayBuffer & non-zero byteOffset TypedArray
        let ab: rquickjs::Value = ctx
            .eval("new Uint8Array([5, 6, 7, 8]).buffer")
            .expect("ab");
        assert!(
            impasto_javascript::runtime::extension::copy_bytes_into(&ctx, &ab, 16, "limit", &mut bytes)
                .expect("copy ab")
        );
        assert_eq!(bytes, vec![5, 6, 7, 8]);

        let sub: rquickjs::Value = ctx
            .eval("new Uint8Array([10, 20, 30, 40, 50]).subarray(2, 4)")
            .expect("sub");
        assert!(
            impasto_javascript::runtime::extension::copy_bytes_into(&ctx, &sub, 16, "limit", &mut bytes)
                .expect("copy sub")
        );
        assert_eq!(bytes, vec![30, 40]);

        let f64_sub: rquickjs::TypedArray<'_, f64> = ctx
            .eval("new Float64Array([1.5, 2.5, 3.5, 4.5]).subarray(1, 3)")
            .expect("f64 sub");
        impasto_javascript::runtime::extension::copy_f64_typed_array_into(&ctx, &f64_sub, &mut floats)
            .expect("copy f64 sub");
        assert_eq!(floats, vec![2.5, 3.5]);

        // Unaligned Float64Array view over non-multiple-of-8 offset via RAB / byteOffset=4?
        // JS Float64Array enforces byteOffset % 8 == 0, so also test empty 0-len Float64Array.
        let f64_empty: rquickjs::TypedArray<'_, f64> =
            ctx.eval("new Float64Array(0)").expect("f64 empty");
        impasto_javascript::runtime::extension::copy_f64_typed_array_into(&ctx, &f64_empty, &mut floats)
            .expect("copy f64 empty");
        assert!(floats.is_empty());

        // 2. DataView: rejected by copy_bytes_into, accepted by TextDecoder
        let dv: rquickjs::Value = ctx
            .eval("new DataView(new Uint8Array([104, 105, 33]).buffer, 1, 2)")
            .expect("dv");
        assert!(
            !impasto_javascript::runtime::extension::copy_bytes_into(&ctx, &dv, 16, "limit", &mut bytes)
                .expect("reject dv")
        );
        let decoded: String = ctx
            .eval("new TextDecoder().decode(new DataView(new Uint8Array([104, 105, 33]).buffer, 1, 2))")
            .expect("decode dataview");
        assert_eq!(decoded, "i!");

        // 3. Length-tracking Resizable ArrayBuffer: grow, shrink, and OOB
        let rab_view: rquickjs::Value = ctx
            .eval(
                r#"(() => {
                    const ab = new ArrayBuffer(2, { maxByteLength: 16 });
                    new Uint8Array(ab).set([65, 66]);
                    globalThis.__rab = ab;
                    return new Uint8Array(ab);
                })()"#,
            )
            .expect("rab tracking view");
        assert!(
            impasto_javascript::runtime::extension::copy_bytes_into(
                &ctx,
                &rab_view,
                16,
                "limit",
                &mut bytes,
            )
            .expect("copy initial rab")
        );
        assert_eq!(bytes, vec![65, 66]);

        // Grow RAB: length-tracking view must see the grown bytes (`[65, 66, 67, 68, 69, 70]`)
        ctx.eval::<(), _>(
            "__rab.resize(6); new Uint8Array(__rab).set([67, 68, 69, 70], 2); globalThis.__rabFixed = new Uint8Array(__rab, 4, 2);",
        )
        .expect("grow rab");
        assert!(
            impasto_javascript::runtime::extension::copy_bytes_into(
                &ctx,
                &rab_view,
                16,
                "limit",
                &mut bytes,
            )
            .expect("copy grown rab")
        );
        assert_eq!(bytes, vec![65, 66, 67, 68, 69, 70]);
        let decoded_rab: String = ctx
            .eval("new TextDecoder().decode(new Uint8Array(__rab))")
            .expect("decode grown rab");
        assert_eq!(decoded_rab, "ABCDEF");

        // Shrink RAB: length-tracking view shrinks; fixed offset-4 view goes OOB!
        ctx.eval::<(), _>("__rab.resize(3);").expect("shrink rab");
        assert!(
            impasto_javascript::runtime::extension::copy_bytes_into(
                &ctx,
                &rab_view,
                16,
                "limit",
                &mut bytes,
            )
            .expect("copy shrunk rab")
        );
        assert_eq!(bytes, vec![65, 66, 67]);
        let fixed_oob: rquickjs::Value = ctx.eval("__rabFixed").expect("oob view");
        assert!(
            impasto_javascript::runtime::extension::copy_bytes_into(
                &ctx,
                &fixed_oob,
                16,
                "limit",
                &mut bytes,
            )
            .is_err()
        );
        assert!(
            ctx.eval::<String, _>("new TextDecoder().decode(__rabFixed)")
                .is_err()
        );

        // 4. Detached ArrayBuffer & TypedArray
        let detached: rquickjs::Value = ctx
            .eval(
                r#"(() => {
                    const ab = new ArrayBuffer(4);
                    const ta = new Uint8Array(ab);
                    structuredClone(ab, { transfer: [ab] });
                    return ta;
                })()"#,
            )
            .expect("detached ta");
        assert!(
            impasto_javascript::runtime::extension::copy_bytes_into(
                &ctx,
                &detached,
                16,
                "limit",
                &mut bytes,
            )
            .is_err()
        );
        assert!(
            ctx.eval::<String, _>(
                "(() => { const ab = new ArrayBuffer(4); const ta = new Uint8Array(ab); structuredClone(ab, { transfer: [ab] }); return new TextDecoder().decode(ta); })()"
            )
            .is_err()
        );

        // 5. SharedArrayBuffer rejection (if SharedArrayBuffer is enabled in QuickJS)
        let has_sab: bool = ctx
            .eval("typeof SharedArrayBuffer === 'function'")
            .expect("check sab");
        if has_sab {
            let sab_view: rquickjs::Value = ctx
                .eval("new Uint8Array(new SharedArrayBuffer(4))")
                .expect("sab view");
            assert!(
                impasto_javascript::runtime::extension::copy_bytes_into(
                    &ctx,
                    &sab_view,
                    16,
                    "limit",
                    &mut bytes,
                )
                .is_err()
            );
            assert!(
                ctx.eval::<String, _>("new TextDecoder().decode(new SharedArrayBuffer(4))")
                    .is_err()
            );
        }

        // 6. crypto.getRandomValues on resizable ArrayBuffer
        let grv_len: usize = ctx
            .eval(
                r#"(() => {
                    const ab = new ArrayBuffer(4, { maxByteLength: 16 });
                    const ta = new Uint8Array(ab);
                    ab.resize(8);
                    return crypto.getRandomValues(ta).byteLength;
                })()"#,
            )
            .expect("grv rab");
        assert_eq!(grv_len, 8);
    });
}
