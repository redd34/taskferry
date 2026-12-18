//! `AsyncFunc<A, R>` parameters, called the way .NET calls them: a fake `start` trampoline that
//! completes at once (inside `start`) or later from another thread.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use taskferry_core::callback::{AsyncCompleteFn, FfiCancelToken, FfiStringSink};
use taskferry_core::{AsyncFunc, FfiOutcome, RustResult};
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Waiter;

#[dotnet_export]
impl Waiter {
    pub fn new() -> Self {
        Waiter
    }

    pub async fn twice_async(&self, v: u32, f: AsyncFunc<u32, u32>) -> RustResult<u32> {
        Ok(f.call(v).await? * 2)
    }

    /// A synchronous method may take one too (and start the call itself).
    pub fn start_now(&self, v: u32, f: AsyncFunc<u32, u32>) {
        drop(f.call(v));
    }
}

#[dotnet_export]
pub async fn plus_one_async(v: u32, f: AsyncFunc<u32, u32>) -> RustResult<u32> {
    Ok(f.call(v).await? + 1)
}

static RELEASED: AtomicUsize = AtomicUsize::new(0);
static TOKENS: AtomicUsize = AtomicUsize::new(0);
static CANCELLED: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn release(_: *mut c_void) {
    RELEASED.fetch_add(1, Ordering::SeqCst);
}

unsafe extern "C" fn release_token(_: *mut c_void, cancel: u8) {
    TOKENS.fetch_add(1, Ordering::SeqCst);
    CANCELLED.fetch_add(usize::from(cancel), Ordering::SeqCst);
}

/// Writes the `u32` behind `source` plus 10.
unsafe extern "C" fn write(source: *mut c_void, ret: *mut c_void, _: *mut FfiStringSink) -> u8 {
    // SAFETY: `source` is a live `u32`, `ret` a `u32` slot (the `AsyncFunc<_, u32>` shape).
    unsafe { *ret.cast::<u32>() = *source.cast::<u32>() + 10 };
    0
}

/// Even arguments complete inside `start`; odd ones hand out a token and complete on a thread.
unsafe extern "C" fn start(
    _: *mut c_void,
    args: *const c_void,
    ctx: *mut c_void,
    complete: AsyncCompleteFn,
    token: *mut FfiCancelToken,
) {
    // SAFETY: `args` is a `u32` alive for this call; `token` the live out-parameter.
    let mut v = unsafe { *args.cast::<u32>() };
    if v % 2 == 0 {
        // SAFETY: completes the call exactly once; `v` outlives `complete`.
        unsafe { complete(ctx, write, (&mut v as *mut u32).cast()) };
        return;
    }
    // SAFETY: as above.
    unsafe {
        *token = FfiCancelToken {
            state: std::ptr::null_mut(),
            release: Some(release_token),
        }
    };
    struct Ctx(*mut c_void);
    // SAFETY: `complete` may be called from any thread.
    unsafe impl Send for Ctx {}
    let ctx = Ctx(ctx);
    std::thread::spawn(move || {
        let ctx = ctx;
        // SAFETY: completes the call exactly once; `v` outlives `complete`.
        unsafe { complete(ctx.0, write, (&mut v as *mut u32).cast()) };
    });
}

unsafe extern "C" fn record_u32(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: `state` is one boxed Sender; the outcome is FfiOutcome<u32>-shaped.
    let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<u32>) };
    let o = unsafe { &*(outcome as *const FfiOutcome<u32>) };
    let _ = tx.send(unsafe { o.value.assume_init() });
}

fn main() {
    let null = std::ptr::null_mut();
    // SAFETY: every call follows the shim ABI (live handle, out-pointers to local storage, fake
    // trampolines that follow the `AsyncFunc` protocol).
    unsafe {
        let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
        __tfy_Waiter__new(out.as_mut_ptr());
        let this = out.assume_init().value.assume_init();

        for (v, expected) in [(4, 28), (5, 30)] {
            let (tx, rx) = mpsc::channel::<u32>();
            let st = Box::into_raw(Box::new(tx)) as *mut c_void;
            __tfy_Waiter__twice_async(this, v, null, start, release, std::ptr::null_mut(), st, record_u32);
            assert_eq!(rx.recv().unwrap(), expected);
        }
        let (tx, rx) = mpsc::channel::<u32>();
        let st = Box::into_raw(Box::new(tx)) as *mut c_void;
        __tfy_fn__plus_one_async(7, null, start, release, std::ptr::null_mut(), st, record_u32);
        assert_eq!(rx.recv().unwrap(), 18);

        // Started and dropped at once: its token is cancelled.
        let mut out = MaybeUninit::<FfiOutcome<u8>>::uninit();
        __tfy_Waiter__start_now(this, 9, null, start, release, out.as_mut_ptr());
        assert_eq!(RELEASED.load(Ordering::SeqCst), 4);
        assert_eq!(TOKENS.load(Ordering::SeqCst), 3);
        assert_eq!(CANCELLED.load(Ordering::SeqCst), 1);
    }
}
