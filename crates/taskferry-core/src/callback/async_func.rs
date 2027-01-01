//! `AsyncFunc<A, R>`: .NET async delegates that Rust awaits (C#
//! `Func<.., CancellationToken, ValueTask<R>>`).
//!
//! # Protocol
//!
//! Like [`Func`](super::Func), an `AsyncFunc<A, R>` parameter is passed as `(state, start,
//! release)` and the delegate is released exactly once, when the last clone drops. A call is
//! three steps:
//!
//! 1. **Start.** [`AsyncFunc::call`] allocates the call's result slot (the sending half of a
//!    oneshot channel, boxed) and calls the trampoline
//!    `start(state, args, ctx, complete, token)` ([`AsyncFuncStartFn`]): `args` as for a
//!    `Func`, valid only during `start`; `ctx` the boxed slot; `complete` Rust's completion
//!    function for `R`; `token` an [`FfiCancelToken`] that .NET may fill in. The trampoline
//!    invokes the delegate with a `CancellationToken`.
//! 2. **Complete.** When the delegate's `ValueTask` has finished (at once, inside `start`, or
//!    later on any .NET thread), .NET calls `complete(ctx, write, source)` exactly once.
//!    `complete` takes the slot back, calls `write(source, ret, error)` ([`AsyncWriteFn`])
//!    exactly once, which writes the result through `ret` exactly as a `Func` trampoline does
//!    (see [`CallbackReturn`]) and returns 0, or writes `"<exception type>: <message>"` into
//!    `error` (with the stack trace if asked to, as a `Func` trampoline does) and returns 1 (the
//!    task faulted) or 2 (it was cancelled), then sends the result and wakes the awaiting task.
//!    No Rust user code runs on the .NET thread.
//! 3. **Release the token.** If the call did not complete inside `start`, .NET has filled in
//!    `token` (a handle to the `CancellationTokenSource`). Rust owns it and calls
//!    `token.release(token.state, cancel)` exactly once: with `cancel = 0` once the result
//!    arrived, or `cancel = 1` when the [`AsyncFuncCall`] is dropped first, which cancels the
//!    delegate's token. The `complete` that follows a drop is still safe: the slot is owned by
//!    .NET until then, and the result is dropped with it.
//!
//! .NET never touches the token handle after `start` returns, and Rust never touches the
//! slot after passing it to `start`, so neither side needs a lock: each pointer has one owner
//! at a time and is freed by it exactly once.

use std::ffi::c_void;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures::channel::oneshot;

use super::func::receive_status;
use super::{CallbackArg, CallbackError, CallbackErrorKind, CallbackReturn, FfiStringSink};
use super::{Handle, ReleaseFn};
use crate::memory::FfiReadOnlySlice;

/// `start(state, args, ctx, complete, token)`: invokes the `AsyncFunc` delegate behind `state`
/// (protocol: the comment at the top of `callback/async_func.rs`).
pub type AsyncFuncStartFn = unsafe extern "C" fn(
    state: *mut c_void,
    args: *const c_void,
    ctx: *mut c_void,
    complete: AsyncCompleteFn,
    token: *mut FfiCancelToken,
);

/// `complete(ctx, write, source)`: Rust's completion function, called by .NET exactly once per
/// started call.
pub type AsyncCompleteFn =
    unsafe extern "C" fn(ctx: *mut c_void, write: AsyncWriteFn, source: *mut c_void);

/// `write(source, ret, error) -> status`: .NET's writer for a finished delegate task, called by
/// Rust exactly once, inside `complete`. Status 0: the value was written through `ret`; 1: the
/// task faulted, 2: it was cancelled (the exception's text is in `error`).
pub type AsyncWriteFn =
    unsafe extern "C" fn(source: *mut c_void, ret: *mut c_void, error: *mut FfiStringSink) -> u8;

/// The `CancellationTokenSource` of a pending [`AsyncFunc`] call, filled in by .NET's `start`
/// when the delegate did not finish synchronously (`release` stays null otherwise). Rust calls
/// `release(state, cancel)` exactly once. Layout: two pointers.
#[repr(C)]
pub struct FfiCancelToken {
    pub state: *mut c_void,
    pub release: Option<unsafe extern "C" fn(state: *mut c_void, cancel: u8)>,
}

/// The result slot handed to .NET as `ctx`.
type Slot<R> = oneshot::Sender<Result<R, CallbackError>>;

/// Rust's `complete` for `R`.
///
/// # Safety
/// `ctx` is a `Box<Slot<R>>` from [`AsyncFunc::call`] (with the same `R`) not completed yet;
/// `write` and `source` follow [`AsyncWriteFn`]'s contract for `R`.
unsafe extern "C" fn complete<R: CallbackReturn>(
    ctx: *mut c_void,
    write: AsyncWriteFn,
    source: *mut c_void,
) {
    // SAFETY: `ctx` is the boxed slot `call` leaked; .NET passes it back exactly once, so this
    // is its only owner from here on.
    let slot = unsafe { Box::from_raw(ctx.cast::<Slot<R>>()) };
    // SAFETY: caller contract: `write` accepts `source` with the live `ret` / `error` pointers
    // `receive_status` passes, and writes `R`'s C form through `ret` when it returns 0.
    let result = receive_status::<R>(|ret, error| unsafe { write(source, ret, error) });
    // The call may have been dropped already: the result is dropped here then.
    let _ = slot.send(result);
}

/// A .NET async delegate that Rust awaits: C# `Func<A, CancellationToken, ValueTask<R>>`
/// (`Func<A1, A2, CancellationToken, ValueTask<R>>` for a tuple `A`,
/// `Func<CancellationToken, ValueTask<R>>` for `A = ()`; `ValueTask` for `R = ()`). Arguments,
/// return values, cloning and release work as for [`Func`](super::Func); see the
/// comment at the top of `callback/async_func.rs` for the protocol.
///
/// [`call`](Self::call) invokes the delegate at once (its synchronous part runs on the calling
/// thread) and returns a future of its result. Dropping that future before it resolves
/// cancels the delegate's `CancellationToken`.
pub struct AsyncFunc<A, R> {
    handle: Arc<Handle<AsyncFuncStartFn>>,
    // `fn(A) -> R`: the callback never owns an `A` or an `R`, so it is `Send + Sync`.
    _sig: PhantomData<fn(A) -> R>,
}

impl<A, R> Clone for AsyncFunc<A, R> {
    fn clone(&self) -> Self {
        Self {
            handle: self.handle.clone(),
            _sig: PhantomData,
        }
    }
}

impl<A, R> std::fmt::Debug for AsyncFunc<A, R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AsyncFunc")
            .field("state", &self.handle.state)
            .finish()
    }
}

impl<A, R> AsyncFunc<A, R> {
    /// Takes ownership of a .NET async callback (generated shims call this first thing).
    ///
    /// # Safety
    /// `start` must accept `state`, a pointer to an `A::Ffi` (valid only during the call), a
    /// context, the `complete` function for `R` and a live [`FfiCancelToken`], from any thread,
    /// until `release(state)` has been called; it must arrange for `complete(ctx, write,
    /// source)` to be called exactly once (inside `start` or later, from any thread), with a
    /// `write` that follows [`AsyncWriteFn`]'s contract for `R`, and either leave the token's
    /// `release` null or make `release(token.state, _)` callable exactly once from any thread.
    /// `release` must be callable exactly once, from any thread.
    pub unsafe fn from_raw(
        state: *mut c_void,
        start: AsyncFuncStartFn,
        release: ReleaseFn,
    ) -> Self {
        Self {
            handle: Arc::new(Handle {
                state,
                call: start,
                release,
            }),
            _sig: PhantomData,
        }
    }
}

impl<A: CallbackArg, R: CallbackReturn> AsyncFunc<A, R> {
    /// Invokes the delegate now and returns a future of its result: an `Err` if it threw
    /// (synchronously or in its task), its task was cancelled, or it returned a value Rust cannot
    /// represent. Dropping the future first cancels the delegate's `CancellationToken`.
    pub fn call(&self, arg: A) -> AsyncFuncCall<R> {
        arg.with_ffi(|ffi| self.start((ffi as *const A::Ffi).cast()))
    }

    /// `args` points to an `A::Ffi` that stays alive for the call.
    fn start(&self, args: *const c_void) -> AsyncFuncCall<R> {
        let (slot, result) = oneshot::channel::<Result<R, CallbackError>>();
        let ctx = Box::into_raw(Box::new(slot)).cast::<c_void>();
        let mut token = FfiCancelToken {
            state: std::ptr::null_mut(),
            release: None,
        };
        // SAFETY: `from_raw` contract: `start` accepts `state`, `args` (alive until it returns),
        // the boxed slot whose ownership passes to .NET until `complete::<R>` takes it back, and
        // `token`, which lives on this stack until `start` returns.
        unsafe {
            (self.handle.call)(self.handle.state, args, ctx, complete::<R>, &mut token);
        }
        AsyncFuncCall { result, token }
    }
}

impl<R: CallbackReturn> AsyncFunc<String, R> {
    /// [`call`](AsyncFunc::call) without allocating a `String` (the text is only borrowed while
    /// the delegate is invoked).
    pub fn call_str(&self, s: &str) -> AsyncFuncCall<R> {
        let ffi = FfiReadOnlySlice {
            ptr: s.as_ptr(),
            len: s.len(),
        };
        self.start((&ffi as *const FfiReadOnlySlice<u8>).cast())
    }
}

impl<R: CallbackReturn> AsyncFunc<(), R> {
    /// Calls an argument-less delegate (`Func<CancellationToken, ValueTask<R>>`).
    pub fn invoke(&self) -> AsyncFuncCall<R> {
        self.call(())
    }
}

/// A pending [`AsyncFunc`] call. Resolves to the delegate's result; dropping it before then
/// cancels the delegate's `CancellationToken` (the late result is discarded).
#[must_use = "dropping the call cancels the delegate's CancellationToken"]
pub struct AsyncFuncCall<R> {
    result: oneshot::Receiver<Result<R, CallbackError>>,
    token: FfiCancelToken,
}

// SAFETY: the token's `state` is an opaque handle (a GCHandle) whose `release` .NET allows from
// any thread; the receiver is `Send` when `R` is.
unsafe impl<R: Send> Send for AsyncFuncCall<R> {}

impl<R> AsyncFuncCall<R> {
    /// Releases the token handle, if .NET gave one; at most once (`release` is taken).
    fn release_token(&mut self, cancel: bool) {
        if let Some(release) = self.token.release.take() {
            // SAFETY: `start`'s contract: `release` accepts the token's `state` exactly once,
            // from any thread; `take` above makes this the only call.
            unsafe { release(self.token.state, u8::from(cancel)) };
        }
    }
}

impl<R> std::fmt::Debug for AsyncFuncCall<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AsyncFuncCall").finish_non_exhaustive()
    }
}

impl<R> Future for AsyncFuncCall<R> {
    type Output = Result<R, CallbackError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // `AsyncFuncCall` is `Unpin` (a receiver and two pointers).
        let this = self.get_mut();
        let result = std::task::ready!(Pin::new(&mut this.result).poll(cx));
        this.release_token(false);
        Poll::Ready(result.unwrap_or_else(|oneshot::Canceled| {
            // Unreachable while .NET keeps its contract: the slot is only dropped after `send`.
            Err(CallbackError {
                kind: CallbackErrorKind::Cancelled,
                message: "the .NET call was abandoned without a result".into(),
                stack_trace: None,
            })
        }))
    }
}

impl<R> Drop for AsyncFuncCall<R> {
    fn drop(&mut self) {
        // A no-op once the result arrived (released in `poll`) or when the delegate finished
        // inside `start` (no token); otherwise the call is abandoned: cancel the delegate.
        self.release_token(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// What the fake .NET side did, per test (passed as the delegate's `state`).
    #[derive(Default)]
    struct Fake {
        /// `(ctx, source)` of calls the test completes itself.
        parked: Mutex<Vec<Parked>>,
        released: AtomicUsize,
        cancelled: AtomicUsize,
        delegate_released: AtomicUsize,
    }

    /// A started call's `(ctx, source)`; pointers (not integers) keep their provenance for Miri.
    struct Parked(*mut c_void, *mut u32);
    // SAFETY: the test hands each parked call to exactly one thread, which completes it.
    unsafe impl Send for Parked {}

    /// A pointer moved to another thread.
    struct SendPtr(*mut c_void);
    // SAFETY: `complete` may be called from any thread.
    unsafe impl Send for SendPtr {}

    fn fake() -> &'static Fake {
        Box::leak(Box::default())
    }

    unsafe fn fake_of(state: *mut c_void) -> &'static Fake {
        // SAFETY: every test passes a leaked `Fake` as `state`.
        unsafe { &*state.cast::<Fake>() }
    }

    unsafe extern "C" fn release_delegate(state: *mut c_void) {
        // SAFETY: as in `fake_of`.
        unsafe { fake_of(state) }
            .delegate_released
            .fetch_add(1, Ordering::SeqCst);
    }

    /// The token's `state` is the `Fake` too.
    unsafe extern "C" fn release_token(state: *mut c_void, cancel: u8) {
        // SAFETY: as in `fake_of`.
        let fake = unsafe { fake_of(state) };
        fake.released.fetch_add(1, Ordering::SeqCst);
        fake.cancelled
            .fetch_add(usize::from(cancel), Ordering::SeqCst);
    }

    unsafe fn give_token(state: *mut c_void, token: *mut FfiCancelToken) {
        // SAFETY: `token` is the live out-parameter Rust passed.
        unsafe {
            *token = FfiCancelToken {
                state,
                release: Some(release_token),
            }
        };
    }

    /// Writes the `u32` behind `source` doubled; odd values "throw", 13 is "cancelled".
    unsafe extern "C" fn write_double(
        source: *mut c_void,
        ret: *mut c_void,
        error: *mut FfiStringSink,
    ) -> u8 {
        // SAFETY: `source` points to a `u32`, `ret` is a `u32` slot, `error` a live sink.
        unsafe {
            let v = *source.cast::<u32>();
            if v % 2 == 1 {
                let (text, status) = match v {
                    13 => ("System.OperationCanceledException: gone", STATUS_CANCELLED),
                    _ => ("System.Exception: odd", 1),
                };
                let text: Vec<u16> = text.encode_utf16().collect();
                ((*error).write)((*error).target, text.as_ptr(), text.len());
                return status;
            }
            *ret.cast::<u32>() = v * 2;
            0
        }
    }

    use super::super::func::STATUS_CANCELLED;

    /// Completes inside `start` (the argument is the source), without a token.
    unsafe extern "C" fn start_sync(
        _: *mut c_void,
        args: *const c_void,
        ctx: *mut c_void,
        complete: AsyncCompleteFn,
        _: *mut FfiCancelToken,
    ) {
        // SAFETY: `Func<u32, ..>`: `args` is a `u32` alive for this call; the source is read
        // inside `complete`.
        unsafe { complete(ctx, write_double, args.cast_mut()) }
    }

    /// Hands out a token and completes on another thread (source: a boxed copy of the argument).
    unsafe extern "C" fn start_thread(
        state: *mut c_void,
        args: *const c_void,
        ctx: *mut c_void,
        complete: AsyncCompleteFn,
        token: *mut FfiCancelToken,
    ) {
        // SAFETY: `args` is a `u32`; `token` the live out-parameter.
        let v = unsafe {
            give_token(state, token);
            *args.cast::<u32>()
        };
        let ctx = SendPtr(ctx);
        std::thread::spawn(move || {
            std::thread::yield_now();
            let ctx = ctx;
            let mut v = v;
            // SAFETY: completes the started call exactly once; `v` outlives `complete`.
            unsafe { complete(ctx.0, write_double, (&mut v as *mut u32).cast()) };
        });
    }

    /// Hands out a token and parks the call (its argument boxed as the source) for the test.
    unsafe extern "C" fn start_parked(
        state: *mut c_void,
        args: *const c_void,
        ctx: *mut c_void,
        _: AsyncCompleteFn,
        token: *mut FfiCancelToken,
    ) {
        // SAFETY: `args` is a `u32`; `token` the live out-parameter.
        let source = unsafe {
            give_token(state, token);
            Box::into_raw(Box::new(*args.cast::<u32>()))
        };
        // SAFETY: as in `fake_of`.
        let fake = unsafe { fake_of(state) };
        fake.parked.lock().unwrap().push(Parked(ctx, source));
    }

    /// Completes a parked call for `R` and frees its source.
    fn finish_parked<R: CallbackReturn>(Parked(ctx, source): Parked, write: AsyncWriteFn) {
        // SAFETY: the parked call is completed exactly once (it was removed from the list),
        // with the `complete` for the `R` it was started with; the source is the boxed argument.
        unsafe {
            complete::<R>(ctx, write, source.cast());
            drop(Box::from_raw(source));
        }
    }

    fn func<A, R>(fake: &'static Fake, start: AsyncFuncStartFn) -> AsyncFunc<A, R> {
        let state = (fake as *const Fake).cast_mut().cast();
        // SAFETY: the fake trampolines follow the protocol for `u32` arguments and the
        // returns each test uses.
        unsafe { AsyncFunc::from_raw(state, start, release_delegate) }
    }

    #[test]
    fn synchronous_completion_needs_no_token() {
        let fake = fake();
        let f = func::<u32, u32>(fake, start_sync);
        assert_eq!(block_on(f.call(21 * 2)), Ok(84));
        let err = block_on(f.clone().call(3)).unwrap_err();
        assert_eq!(
            (err.kind, err.message.as_str()),
            (CallbackErrorKind::Exception, "System.Exception: odd")
        );
        let err = block_on(f.call(13)).unwrap_err();
        assert_eq!(err.kind, CallbackErrorKind::Cancelled);
        assert_eq!(err.message, "System.OperationCanceledException: gone");
        // A finished call that was never polled needs nothing either.
        drop(f.call(2));
        assert_eq!(fake.released.load(Ordering::SeqCst), 0);
        drop(f);
        assert_eq!(fake.delegate_released.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn completion_from_another_thread_releases_the_token_uncancelled() {
        let fake = fake();
        let f = func::<u32, u32>(fake, start_thread);
        let rounds = if cfg!(miri) { 4 } else { 200 };
        for i in 0..rounds {
            assert_eq!(block_on(f.call(2 * i)), Ok(4 * i));
        }
        assert_eq!(
            block_on(f.call(5)).unwrap_err().kind,
            CallbackErrorKind::Exception
        );
        assert_eq!(fake.released.load(Ordering::SeqCst), rounds as usize + 1);
        assert_eq!(fake.cancelled.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn drop_before_completion_cancels_then_late_completion_is_discarded() {
        let fake = fake();
        let f = func::<u32, String>(fake, start_parked);
        let call = f.call(7);
        assert_eq!(fake.released.load(Ordering::SeqCst), 0);
        drop(call);
        assert_eq!(fake.released.load(Ordering::SeqCst), 1);
        assert_eq!(fake.cancelled.load(Ordering::SeqCst), 1);
        drop(f);
        // The late result (a Rust-owned String) is written and dropped: Miri checks for leaks.
        let parked = fake.parked.lock().unwrap().pop().unwrap();
        finish_parked::<String>(parked, write_text);
        assert_eq!(fake.delegate_released.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn completion_racing_drop_is_exactly_once() {
        let fake = fake();
        let f = func::<u32, String>(fake, start_parked);
        let rounds = if cfg!(miri) { 8 } else { 1000 };
        for i in 0..rounds {
            let call = f.call(i);
            let parked = fake.parked.lock().unwrap().pop().unwrap();
            let finisher = std::thread::spawn(move || finish_parked::<String>(parked, write_text));
            if i % 2 == 0 {
                drop(call);
            } else {
                assert_eq!(block_on(call), Ok(format!("v{i}")));
            }
            finisher.join().unwrap();
        }
        assert_eq!(fake.released.load(Ordering::SeqCst), rounds as usize);
        // Every dropped call was cancelled unless its result had arrived and been polled: only
        // dropped (even) rounds can cancel.
        assert!(fake.cancelled.load(Ordering::SeqCst) <= rounds as usize / 2);
    }

    /// `String` (and `Option<String>` / `Vec<String>` sinks): writes `"v<n>"` for the `u32` source.
    unsafe extern "C" fn write_text(
        source: *mut c_void,
        ret: *mut c_void,
        _: *mut FfiStringSink,
    ) -> u8 {
        // SAFETY: `source` is a `u32`; `ret` a live string sink.
        unsafe {
            let text: Vec<u16> = format!("v{}", *source.cast::<u32>())
                .encode_utf16()
                .collect();
            let sink = &*ret.cast::<FfiStringSink>();
            (sink.write)(sink.target, text.as_ptr(), text.len());
        }
        0
    }

    /// Writes nothing (`()`, or `None` for an `Option` sink).
    unsafe extern "C" fn write_nothing(
        _: *mut c_void,
        _: *mut c_void,
        _: *mut FfiStringSink,
    ) -> u8 {
        0
    }

    /// `bool`: the source's low byte (so 2 is an invalid `bool`); `Option<bool>`: tag 1, then that.
    unsafe extern "C" fn write_byte(
        source: *mut c_void,
        ret: *mut c_void,
        _: *mut FfiStringSink,
    ) -> u8 {
        // SAFETY: `source` is a `u32`; `ret` a one-byte slot.
        unsafe { *ret.cast::<u8>() = *source.cast::<u32>() as u8 };
        0
    }

    unsafe extern "C" fn write_some_byte(
        source: *mut c_void,
        ret: *mut c_void,
        _: *mut FfiStringSink,
    ) -> u8 {
        // SAFETY: `source` is a `u32`; `ret` an `FfiOption<bool>` slot (two bytes).
        unsafe {
            *ret.cast::<u8>() = 1;
            *ret.cast::<u8>().add(1) = *source.cast::<u32>() as u8;
        }
        0
    }

    /// `Vec<u32>` / `Option<Vec<u32>>`: `[source, source + 1]` through the slice sink.
    unsafe extern "C" fn write_pair(
        source: *mut c_void,
        ret: *mut c_void,
        _: *mut FfiStringSink,
    ) -> u8 {
        // SAFETY: `source` is a `u32`; `ret` a live slice sink; `items` lives until `write` returns.
        unsafe {
            let v = *source.cast::<u32>();
            let items = [v, v + 1];
            let sink = &*ret.cast::<super::super::FfiSliceSink>();
            (sink.write)(sink.target, items.as_ptr().cast(), items.len());
        }
        0
    }

    /// Parks a call for `R`, then completes it with `write` from another thread.
    fn round_trip<R: CallbackReturn + Send + 'static>(
        fake: &'static Fake,
        v: u32,
        write: AsyncWriteFn,
    ) -> Result<R, CallbackError> {
        let call = func::<u32, R>(fake, start_parked).call(v);
        let parked = fake.parked.lock().unwrap().pop().unwrap();
        std::thread::spawn(move || finish_parked::<R>(parked, write))
            .join()
            .unwrap();
        block_on(call)
    }

    #[test]
    fn every_return_form() {
        let fake = fake();
        assert_eq!(round_trip::<()>(fake, 0, write_nothing), Ok(()));
        assert_eq!(round_trip::<u32>(fake, 4, write_double), Ok(8));
        assert_eq!(round_trip::<bool>(fake, 1, write_byte), Ok(true));
        assert_eq!(
            round_trip::<bool>(fake, 2, write_byte).unwrap_err().kind,
            CallbackErrorKind::InvalidReturn
        );
        assert_eq!(round_trip::<String>(fake, 9, write_text), Ok("v9".into()));
        assert_eq!(
            round_trip::<Option<bool>>(fake, 0, write_some_byte),
            Ok(Some(false))
        );
        assert_eq!(
            round_trip::<Option<String>>(fake, 0, write_nothing),
            Ok(None)
        );
        assert_eq!(
            round_trip::<Option<String>>(fake, 3, write_text),
            Ok(Some("v3".into()))
        );
        assert_eq!(
            round_trip::<Vec<String>>(fake, 1, write_text),
            Ok(vec!["v1".into()])
        );
        assert_eq!(round_trip::<Vec<u32>>(fake, 5, write_pair), Ok(vec![5, 6]));
        assert_eq!(
            round_trip::<Option<Vec<u32>>>(fake, 0, write_nothing),
            Ok(None)
        );
        assert_eq!(
            round_trip::<Option<Vec<u32>>>(fake, 1, write_pair),
            Ok(Some(vec![1, 2]))
        );
        assert_eq!(fake.released.load(Ordering::SeqCst), 12);
        assert_eq!(fake.cancelled.load(Ordering::SeqCst), 0);
        assert_eq!(fake.delegate_released.load(Ordering::SeqCst), 12);
    }

    /// Must match `AsyncCallbackTests.LayoutParity` in dotnet/Taskferry.Tests.
    #[test]
    fn cancel_token_layout() {
        use std::mem::{offset_of, size_of};
        const P: usize = size_of::<usize>();
        assert_eq!(size_of::<FfiCancelToken>(), 2 * P);
        assert_eq!(offset_of!(FfiCancelToken, release), P);
    }

    #[test]
    fn calls_are_send_and_static() {
        fn assert_send<T: Send + 'static>(_: &T) {}
        let fake = fake();
        let f = func::<String, Vec<String>>(fake, start_parked_string);
        let call = f.call_str("borrowed only during start");
        assert_send(&call);
        assert_send(&f);
        drop(f);
        drop(call);
        let parked = fake.parked.lock().unwrap().pop().unwrap();
        finish_parked::<Vec<String>>(parked, write_nothing);
        assert_eq!(fake.cancelled.load(Ordering::SeqCst), 1);
    }

    /// `start_parked` for a `String` argument: parks a dummy `u32` source.
    unsafe extern "C" fn start_parked_string(
        state: *mut c_void,
        args: *const c_void,
        ctx: *mut c_void,
        complete: AsyncCompleteFn,
        token: *mut FfiCancelToken,
    ) {
        // SAFETY: `args` is a borrowed UTF-8 slice, alive for this call.
        let text = unsafe { (*args.cast::<FfiReadOnlySlice<u8>>()).borrow_str(&()) }.unwrap();
        assert_eq!(text, "borrowed only during start");
        let zero = 0u32;
        // SAFETY: forwards the same live pointers; `start_parked` only reads a `u32` from `args`.
        unsafe { start_parked(state, (&zero as *const u32).cast(), ctx, complete, token) }
    }
}
