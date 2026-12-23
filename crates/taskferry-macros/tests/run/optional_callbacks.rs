//! `Option<Callback<A>>`, `Option<Func<A, R>>` and `Option<AsyncFunc<A, R>>` parameters, called the way
//! .NET calls them: a null state is `None`, whose trampoline and release function are never called.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;

use taskferry_core::callback::{AsyncCompleteFn, FfiCancelToken, FfiStringSink};
use taskferry_core::memory::CODE_ERROR;
use taskferry_core::{AsyncFunc, Callback, FfiOutcome, Func, RustError, RustResult};
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Probe;

#[dotnet_export]
impl Probe {
    pub fn new() -> Self {
        Probe
    }

    /// 1 for `cb`, 2 for `f` (its result is added), or an error when `fail` is set.
    pub fn sync(
        &self,
        fail: bool,
        cb: Option<Callback<u32>>,
        f: Option<Func<u32, u32>>,
    ) -> RustResult<u32> {
        if fail {
            return Err(RustError::new("failed"));
        }
        if let Some(cb) = &cb {
            cb.call(5);
        }
        let mapped = f.as_ref().map_or(Ok(0), |f| f.call(10))?;
        Ok(mapped + u32::from(cb.is_some()) + 2 * u32::from(f.is_some()))
    }

    pub async fn later_async(&self, f: Option<AsyncFunc<u32, u32>>) -> RustResult<u32> {
        tokio::task::yield_now().await;
        match f {
            Some(f) => Ok(f.call(10).await?),
            None => Ok(0),
        }
    }
}

static SUM: AtomicU32 = AtomicU32::new(0);
static RELEASED: AtomicUsize = AtomicUsize::new(0);

fn check_state(state: *mut c_void) {
    // Unwinding out of an `extern "C"` function aborts, so a failure here fails the test.
    assert!(!state.is_null(), "called for `None`");
}

unsafe extern "C" fn release(state: *mut c_void) {
    check_state(state);
    RELEASED.fetch_add(1, Ordering::SeqCst);
}

unsafe extern "C" fn add(state: *mut c_void, args: *const c_void) {
    check_state(state);
    // SAFETY: `args` is a `u32` (the `Callback<u32>` shape).
    SUM.fetch_add(unsafe { *args.cast::<u32>() }, Ordering::SeqCst);
}

unsafe extern "C" fn double(
    state: *mut c_void,
    args: *const c_void,
    ret: *mut c_void,
    _: *mut FfiStringSink,
) -> u8 {
    check_state(state);
    // SAFETY: `args` is a `u32`, `ret` a `u32` slot (the `Func<u32, u32>` shape).
    unsafe { *ret.cast::<u32>() = *args.cast::<u32>() * 2 };
    0
}

unsafe extern "C" fn write(source: *mut c_void, ret: *mut c_void, _: *mut FfiStringSink) -> u8 {
    // SAFETY: `source` is a live `u32`, `ret` a `u32` slot (the `AsyncFunc<_, u32>` shape).
    unsafe { *ret.cast::<u32>() = *source.cast::<u32>() * 3 };
    0
}

unsafe extern "C" fn start(
    state: *mut c_void,
    args: *const c_void,
    ctx: *mut c_void,
    complete: AsyncCompleteFn,
    _: *mut FfiCancelToken,
) {
    check_state(state);
    // SAFETY: completes the call exactly once; `args` is a `u32` that outlives `complete`.
    unsafe { complete(ctx, write, args.cast_mut()) };
}

unsafe extern "C" fn record_u32(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: `state` is one boxed Sender; the outcome is FfiOutcome<u32>-shaped.
    let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<u32>) };
    let o = unsafe { &*(outcome as *const FfiOutcome<u32>) };
    let _ = tx.send(unsafe { o.value.assume_init() });
}

fn main() {
    let none = std::ptr::null_mut();
    let mut delegate = 0u8;
    let some = (&mut delegate as *mut u8).cast::<c_void>();
    let released = || RELEASED.load(Ordering::SeqCst);

    // SAFETY: every call follows the shim ABI (live handle, out-pointers to local storage, trampolines
    // for the parameters' shapes).
    unsafe {
        let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
        __tfy_Probe__new(out.as_mut_ptr());
        let this = out.assume_init().value.assume_init();

        for (cb, f, expected, releases) in [
            (none, none, 0, 0),
            (some, none, 1, 1),
            (none, some, 22, 1),
            (some, some, 23, 2),
        ] {
            let before = released();
            let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
            __tfy_Probe__sync(this, 0, cb, add, release, f, double, release, out.as_mut_ptr());
            assert_eq!(out.assume_init().value.assume_init(), expected);
            assert_eq!(released() - before, releases);

            // A failing call releases the same delegates.
            let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
            __tfy_Probe__sync(this, 1, cb, add, release, f, double, release, out.as_mut_ptr());
            assert_eq!(out.assume_init().error().unwrap().code, CODE_ERROR);
            assert_eq!(released() - before, 2 * releases);
        }
        assert_eq!(SUM.load(Ordering::SeqCst), 10);

        for (f, expected, releases) in [(none, 0, 0), (some, 30, 1)] {
            let before = released();
            let (tx, rx) = mpsc::channel::<u32>();
            let st = Box::into_raw(Box::new(tx)) as *mut c_void;
            __tfy_Probe__later_async(this, f, start, release, std::ptr::null_mut(), st, record_u32);
            assert_eq!(rx.recv().unwrap(), expected);
            assert_eq!(released() - before, releases);
        }
    }
}
