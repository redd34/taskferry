//! .NET delegates that Rust can call later: `Callback<A>` parameters of exported methods.
//!
//! # Protocol
//!
//! For a `Callback<A>` parameter .NET passes three arguments: `state` (a `GCHandle` to the
//! delegate), `call` (a generated `[UnmanagedCallersOnly]` trampoline for the argument shape)
//! and `release` (frees the `GCHandle`). The shim takes ownership of all three as soon as it is
//! entered, before anything can fail, so `release` runs exactly once: when the last clone of
//! the `Callback` is dropped (or right away, if the method returns an error first).
//!
//! `call(state, args)` receives a pointer to the argument's C representation, valid only for
//! the call: `A::Ffi` for one argument, an [`FfiTuple2`] / [`FfiTuple3`] for a tuple, a
//! dummy byte for `()`. Strings are borrowed UTF-8 ([`FfiReadOnlySlice<u8>`]), records and
//! enums are passed as themselves, `bool` as a `u8`.
//!
//! # Threads
//!
//! A callback runs synchronously on the thread that calls it: a Tokio worker, a blocking-pool
//! thread, or the .NET thread inside a synchronous call. .NET attaches unknown threads on
//! first use. The delegate must therefore be thread-safe and should return quickly (it blocks
//! that thread, and a blocked Tokio worker stalls other tasks). A managed exception thrown by
//! a [`Callback`] delegate never reaches Rust: the trampoline catches it and reports it through
//! `RustCallbacks.UnhandledException`; `call` then returns normally. A [`Func`] returns the
//! exception to Rust as an `Err(CallbackError)` instead.
//!
//! An [`AsyncFunc`] is awaited instead: its delegate returns a `ValueTask`, which may finish on
//! any .NET thread; see [`async_func`](AsyncFunc) for the protocol.

use std::ffi::c_void;
use std::marker::PhantomData;
use std::sync::Arc;

use crate::elements::FfiField;
use crate::memory::FfiReadOnlySlice;

mod async_func;
mod func;
pub use async_func::{
    AsyncCompleteFn, AsyncFunc, AsyncFuncCall, AsyncFuncStartFn, AsyncWriteFn, FfiCancelToken,
};
pub use func::{
    CallbackError, CallbackErrorKind, CallbackReturn, FfiSliceSink, FfiStringSink, Func, FuncCallFn,
};

/// `call(state, args)`: invokes the delegate behind `state` with a pointer to the arguments.
pub type CallbackFn = unsafe extern "C" fn(state: *mut c_void, args: *const c_void);

/// `release(state)`: frees the delegate's `GCHandle`. Called exactly once.
pub type ReleaseFn = unsafe extern "C" fn(state: *mut c_void);

/// Arguments a [`Callback`] can pass to .NET (`Action<..>` type arguments).
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be a callback argument",
    label = "not a primitive, bool, String, #[dotnet_export] record / Copy enum, or a tuple of up to 3 of those",
    note = "`Callback<A>` takes A = (), a primitive, bool, String, a #[dotnet_export] record or Copy enum, or a tuple of up to 3 of them"
)]
pub trait CallbackArg {
    /// The C representation .NET reads through the `args` pointer.
    type Ffi;
    /// Calls `f` with the C representation, which may borrow `self`.
    fn with_ffi<R>(&self, f: impl FnOnce(&Self::Ffi) -> R) -> R;
}

/// Primitives, `bool` (one byte, 0 / 1), records and enums are passed as themselves.
impl<T: FfiField + Copy> CallbackArg for T {
    type Ffi = T;
    fn with_ffi<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(self)
    }
}

impl CallbackArg for () {
    type Ffi = u8;
    fn with_ffi<R>(&self, f: impl FnOnce(&u8) -> R) -> R {
        f(&0)
    }
}

/// Borrowed UTF-8, valid only during the call.
impl CallbackArg for String {
    type Ffi = FfiReadOnlySlice<u8>;
    fn with_ffi<R>(&self, f: impl FnOnce(&FfiReadOnlySlice<u8>) -> R) -> R {
        f(&FfiReadOnlySlice {
            ptr: self.as_ptr(),
            len: self.len(),
        })
    }
}

/// C layout of a two-argument callback's arguments.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiTuple2<A, B>(pub A, pub B);

/// C layout of a three-argument callback's arguments.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiTuple3<A, B, C>(pub A, pub B, pub C);

impl<A: CallbackArg, B: CallbackArg> CallbackArg for (A, B)
where
    A::Ffi: Copy,
    B::Ffi: Copy,
{
    type Ffi = FfiTuple2<A::Ffi, B::Ffi>;
    fn with_ffi<R>(&self, f: impl FnOnce(&Self::Ffi) -> R) -> R {
        self.0
            .with_ffi(|a| self.1.with_ffi(|b| f(&FfiTuple2(*a, *b))))
    }
}

impl<A: CallbackArg, B: CallbackArg, C: CallbackArg> CallbackArg for (A, B, C)
where
    A::Ffi: Copy,
    B::Ffi: Copy,
    C::Ffi: Copy,
{
    type Ffi = FfiTuple3<A::Ffi, B::Ffi, C::Ffi>;
    fn with_ffi<R>(&self, f: impl FnOnce(&Self::Ffi) -> R) -> R {
        self.0.with_ffi(|a| {
            self.1
                .with_ffi(|b| self.2.with_ffi(|c| f(&FfiTuple3(*a, *b, *c))))
        })
    }
}

/// The .NET side of a callback; releases it when dropped. `F` is the trampoline's type.
struct Handle<F = CallbackFn> {
    state: *mut c_void,
    call: F,
    release: ReleaseFn,
}

// SAFETY: `state` is a GCHandle (an opaque integer) usable from any thread, and the .NET
// trampolines and release function may be called from any thread (they attach it).
unsafe impl<F> Send for Handle<F> {}
// SAFETY: as above; `call` takes `state` by value and never mutates Rust memory.
unsafe impl<F> Sync for Handle<F> {}

impl<F> Drop for Handle<F> {
    fn drop(&mut self) {
        // SAFETY: `release` is the function .NET passed with `state`; this is the single
        // owner (the last `Arc` clone), so it runs exactly once.
        unsafe { (self.release)(self.state) }
    }
}

/// A .NET delegate (`Action<A>`, `Action<A1, A2>`, `Action` for `Callback<()>`) that Rust may
/// call any number of times, from any thread, for as long as it keeps a clone. The delegate is
/// released when the last clone is dropped. See the [module docs](self) for thread affinity.
pub struct Callback<A> {
    handle: Arc<Handle>,
    // `fn(A)`: the callback never owns an `A`, so it is `Send + Sync` for every `A`.
    _arg: PhantomData<fn(A)>,
}

impl<A> Clone for Callback<A> {
    fn clone(&self) -> Self {
        Self {
            handle: self.handle.clone(),
            _arg: PhantomData,
        }
    }
}

impl<A> std::fmt::Debug for Callback<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Callback")
            .field("state", &self.handle.state)
            .finish()
    }
}

impl<A> Callback<A> {
    /// Takes ownership of a .NET callback (generated shims call this first thing).
    ///
    /// # Safety
    /// `call` must accept `state` and a pointer to an `A::Ffi`, from any thread, until
    /// `release(state)` has been called; `release` must be callable exactly once, from any
    /// thread.
    pub unsafe fn from_raw(state: *mut c_void, call: CallbackFn, release: ReleaseFn) -> Self {
        Self {
            handle: Arc::new(Handle {
                state,
                call,
                release,
            }),
            _arg: PhantomData,
        }
    }
}

impl<A: CallbackArg> Callback<A> {
    /// Calls the delegate synchronously on this thread and waits for it to return.
    /// An exception it throws is reported to .NET's `RustCallbacks.UnhandledException`
    /// instead of reaching Rust.
    pub fn call(&self, arg: A) {
        self.call_ref(&arg)
    }

    fn call_ref(&self, arg: &A) {
        arg.with_ffi(|ffi| {
            // SAFETY: `from_raw` contract: `call` accepts `state` and a pointer to an
            // `A::Ffi`, which lives on this stack frame for the whole call.
            unsafe { (self.handle.call)(self.handle.state, (ffi as *const A::Ffi).cast()) }
        })
    }
}

impl Callback<String> {
    /// [`call`](Callback::call) without allocating a `String`.
    pub fn call_str(&self, s: &str) {
        let ffi = FfiReadOnlySlice {
            ptr: s.as_ptr(),
            len: s.len(),
        };
        // SAFETY: as in `call_ref`; `String::Ffi` is `FfiReadOnlySlice<u8>`, borrowing `s`.
        unsafe {
            (self.handle.call)(
                self.handle.state,
                (&ffi as *const FfiReadOnlySlice<u8>).cast(),
            )
        }
    }
}

impl Callback<()> {
    /// Calls an argument-less delegate (`Action`).
    pub fn invoke(&self) {
        self.call(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Sink {
        sum: AtomicU32,
        texts: Mutex<Vec<String>>,
        released: AtomicUsize,
    }

    unsafe extern "C" fn add_u32(state: *mut c_void, args: *const c_void) {
        // SAFETY: tests pass a `&Sink` as state and a `u32` as args.
        let (sink, v) = unsafe { (&*(state as *const Sink), *(args as *const u32)) };
        sink.sum.fetch_add(v, Ordering::SeqCst);
    }

    unsafe extern "C" fn pair(state: *mut c_void, args: *const c_void) {
        // SAFETY: tests pass a `&Sink` and an `FfiTuple2<u8, FfiReadOnlySlice<u8>>`.
        let (sink, t) = unsafe {
            (
                &*(state as *const Sink),
                &*(args as *const FfiTuple2<u8, FfiReadOnlySlice<u8>>),
            )
        };
        // SAFETY: the slice borrows a live `String` for the duration of the call.
        let text = unsafe { t.1.borrow_str(&()) }.unwrap();
        sink.texts.lock().unwrap().push(format!("{}:{text}", t.0));
    }

    unsafe extern "C" fn release(state: *mut c_void) {
        // SAFETY: as above.
        unsafe { &*(state as *const Sink) }
            .released
            .fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn clones_share_one_release_and_calls_cross_threads() {
        let sink = Box::leak(Box::<Sink>::default());
        let state = sink as *const Sink as *mut c_void;
        // SAFETY: `add_u32` / `release` follow the protocol for `u32` and the leaked sink.
        let cb = unsafe { Callback::<u32>::from_raw(state, add_u32, release) };
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let cb = cb.clone();
                std::thread::spawn(move || (0..1000).for_each(|_| cb.call(1)))
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(sink.sum.load(Ordering::SeqCst), 8000);
        assert_eq!(sink.released.load(Ordering::SeqCst), 0);
        drop(cb);
        assert_eq!(sink.released.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn tuples_and_strings_are_laid_out_in_order() {
        let sink = Box::leak(Box::<Sink>::default());
        let state = sink as *const Sink as *mut c_void;
        // SAFETY: `pair` reads `(bool, String)`'s FFI form: `FfiTuple2<u8, FfiReadOnlySlice<u8>>`.
        let cb = unsafe { Callback::<(bool, String)>::from_raw(state, pair, release) };
        cb.call((true, "héllo".to_owned()));
        cb.call((false, String::new()));
        assert_eq!(*sink.texts.lock().unwrap(), ["1:héllo", "0:"]);
        drop(cb);
        assert_eq!(sink.released.load(Ordering::SeqCst), 1);
    }

    /// Must match `CallbackTests.LayoutParity` in dotnet/Taskferry.Tests.
    #[test]
    fn tuple_layouts() {
        use std::mem::{offset_of, size_of};
        const P: usize = size_of::<usize>();
        type T = FfiTuple3<u8, FfiReadOnlySlice<u8>, i32>;
        assert_eq!(size_of::<T>(), 4 * P);
        assert_eq!(offset_of!(T, 1), P);
        assert_eq!(offset_of!(T, 2), 3 * P);
    }
}
