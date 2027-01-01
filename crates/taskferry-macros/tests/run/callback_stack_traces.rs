//! `CallbackError::stack_trace` of failed `Func` and `AsyncFunc` calls. The fake trampolines write the
//! exception as .NET's `FfiStringSink.SetException` does: the text, then the stack trace if bit 0 of the
//! sink's target is set.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::mpsc;

use taskferry_core::callback::{AsyncCompleteFn, FfiCancelToken, FfiStringSink};
use taskferry_core::panic::set_backtrace_capture;
use taskferry_core::{AsyncFunc, CallbackError, FfiOutcome, FfiOwnedSlice, Func};
use taskferry_macros::dotnet_export;

fn describe(result: Result<u32, CallbackError>) -> String {
    let e = result.unwrap_err();
    format!("{:?}|{e}|{}|{:?}", e.kind, e.message, e.stack_trace())
}

#[dotnet_export]
pub fn describe_sync(f: Func<(), u32>) -> String {
    describe(f.invoke())
}

#[dotnet_export]
pub async fn describe_async(f: AsyncFunc<(), u32>) -> String {
    describe(f.invoke().await)
}

/// C layout of `FfiStringSink`, whose fields are private.
#[repr(C)]
struct Sink {
    target: *mut c_void,
    write: unsafe extern "C" fn(*mut c_void, *const u16, usize),
}

unsafe fn set_exception(error: *mut FfiStringSink) {
    // SAFETY: `error` is the live sink of the call.
    let sink = unsafe { &*error.cast::<Sink>() };
    let set = |text: &str| {
        let units: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: `units` lives until `write` returns.
        unsafe { (sink.write)(sink.target, units.as_ptr(), units.len()) };
    };
    set("Demo.E: boom");
    if sink.target as usize & 1 != 0 {
        set("   at Demo.Run()");
    }
}

unsafe extern "C" fn throws(
    _: *mut c_void,
    _: *const c_void,
    _: *mut c_void,
    error: *mut FfiStringSink,
) -> u8 {
    // SAFETY: `error` is the live sink of this call.
    unsafe { set_exception(error) };
    1
}

unsafe extern "C" fn cancelled(_: *mut c_void, _: *mut c_void, error: *mut FfiStringSink) -> u8 {
    // SAFETY: `error` is the live sink of this call.
    unsafe { set_exception(error) };
    2
}

unsafe extern "C" fn start_cancelled(
    _: *mut c_void,
    _: *const c_void,
    ctx: *mut c_void,
    complete: AsyncCompleteFn,
    _: *mut FfiCancelToken,
) {
    // SAFETY: completes the call exactly once.
    unsafe { complete(ctx, cancelled, std::ptr::null_mut()) };
}

unsafe extern "C" fn release(_: *mut c_void) {}

/// Takes the string out of a successful outcome.
unsafe fn take_string(outcome: *const FfiOutcome<FfiOwnedSlice<u8>>) -> String {
    // SAFETY: the UTF-8 buffer is read once and then freed exactly once.
    unsafe {
        let s = (*outcome).value.assume_init_ref();
        let text = std::slice::from_raw_parts(s.ptr, s.len).to_vec();
        (s.drop_fn)(s.ptr, s.len, s.cap);
        String::from_utf8(text).unwrap()
    }
}

unsafe extern "C" fn record_string(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: `state` is one boxed Sender; the outcome is a successful FfiOutcome<FfiString>.
    unsafe {
        let tx = Box::from_raw(state as *mut mpsc::Sender<String>);
        let _ = tx.send(take_string(outcome.cast()));
    }
}

fn main() {
    let null = std::ptr::null_mut();
    for (capture, trace) in [(false, "None"), (true, r#"Some("   at Demo.Run()")"#), (false, "None")] {
        set_backtrace_capture(capture);
        // SAFETY: every call follows the shim ABI (out-pointers to local storage, fake trampolines that
        // follow the `Func` / `AsyncFunc` protocol).
        unsafe {
            let mut out = MaybeUninit::<FfiOutcome<FfiOwnedSlice<u8>>>::uninit();
            __tfy_fn__describe_sync(null, throws, release, out.as_mut_ptr());
            assert_eq!(
                take_string(out.as_ptr()),
                format!("Exception|.NET callback threw Demo.E: boom|Demo.E: boom|{trace}")
            );

            let (tx, rx) = mpsc::channel::<String>();
            let st = Box::into_raw(Box::new(tx)) as *mut c_void;
            __tfy_fn__describe_async(null, start_cancelled, release, std::ptr::null_mut(), st, record_string);
            assert_eq!(
                rx.recv().unwrap(),
                format!("Cancelled|.NET callback was cancelled: Demo.E: boom|Demo.E: boom|{trace}")
            );
        }
    }
}
