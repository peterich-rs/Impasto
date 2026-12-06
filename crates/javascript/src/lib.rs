//! JavaScript execution, compilation, and host integration.

pub mod host;

#[cfg(feature = "runtime")]
pub mod compiler;

#[cfg(feature = "runtime")]
pub mod runtime;

#[cfg(feature = "runtime")]
pub mod standard;

#[cfg(feature = "runtime")]
#[expect(unsafe_code, reason = "inspects the QuickJS value tag")]
fn is_exception(value: rquickjs::qjs::JSValue) -> bool {
    // SAFETY: Reading a value tag never accesses its payload.
    unsafe { rquickjs::qjs::JS_IsException(value) }
}
