//! `Func<A, R>`: .NET delegates that return a value to Rust (C# `Func<.., R>`).
//!
//! # Protocol
//!
//! Like [`Callback`](super::Callback), a `Func<A, R>` parameter is passed as `(state, call,
//! release)` and released exactly once. The trampoline has a different signature
//! ([`FuncCallFn`]): `call(state, args, ret, error) -> status`.
//!
//! * `args` is the same argument pointer as for a `Callback<A>`.
//! * `ret` is where the trampoline writes the value on success: `R` itself for primitives,
//!   records and enums, a `u8` (0 / 1) for `bool`, an [`FfiStringSink`] for `String`, an
//!   unused byte for `()`. Rust validates what was written (enum discriminants, `bool`).
//! * Status 0 is success. Any other status means the delegate threw: the trampoline has written
//!   `"<exception type>: <message>"` into `error` and nothing through `ret`. Rust returns that as
//!   a [`CallbackError`]; the exception is *not* raised on `RustCallbacks.UnhandledException`
//!   (it is handled: Rust sees it).
//!
//! # Strings
//!
//! Strings returned from .NET (and exception texts) go through an [`FfiStringSink`]: .NET
//! calls Rust's `write` with the C# string's UTF-16 characters while they are pinned, and Rust
//! copies them into a `String` it owns. No buffer is allocated by one side and freed by the
//! other.

use std::ffi::c_void;
use std::marker::PhantomData;
use std::sync::Arc;

use super::{CallbackArg, Handle, ReleaseFn};
use crate::elements::FfiField;
use crate::memory::FfiReadOnlySlice;

/// `call(state, args, ret, error) -> status`: invokes the `Func` delegate behind `state`
/// (see the [module docs](self)).
pub type FuncCallFn = unsafe extern "C" fn(
    state: *mut c_void,
    args: *const c_void,
    ret: *mut c_void,
    error: *mut FfiStringSink,
) -> u8;

/// A Rust `String` that .NET fills from a C# `string`: the value of a `Func<.., String>` and
/// the exception text of a failed [`Func`] call. During the call .NET invokes
/// `write(target, chars, len)` with UTF-16 characters (the last write wins); Rust owns the
/// `String`. Layout: two pointers.
#[repr(C)]
pub struct FfiStringSink {
    target: *mut c_void,
    write: unsafe extern "C" fn(target: *mut c_void, chars: *const u16, len: usize),
}

impl FfiStringSink {
    /// A sink writing into `target`, which must outlive every use of the sink.
    fn new(target: &mut String) -> Self {
        Self {
            target: (target as *mut String).cast(),
            write: write_utf16,
        }
    }
}

/// Replaces the `String` behind `target` with `chars` (lone surrogates become U+FFFD).
///
/// # Safety
/// `target` comes from [`FfiStringSink::new`] and is still alive and not otherwise borrowed;
/// `chars` points to `len` readable UTF-16 code units (or `len` is 0).
unsafe extern "C" fn write_utf16(target: *mut c_void, chars: *const u16, len: usize) {
    let units: &[u16] = if len == 0 {
        &[]
    } else {
        // SAFETY: .NET passes a pinned `string`'s characters, `len` of them, alive for this call
        // (`char` is 2-byte aligned).
        unsafe { std::slice::from_raw_parts(chars, len) }
    };
    // SAFETY: `target` is the `&mut String` the sink was made from; its Rust owner does not
    // touch it until the trampoline (the only caller of `write`) has returned.
    unsafe { *target.cast::<String>() = String::from_utf16_lossy(units) };
}

/// Why a [`Func`] call produced no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CallbackErrorKind {
    /// The delegate threw.
    Exception,
    /// The delegate returned a value Rust cannot accept (an enum value without a Rust variant).
    InvalidReturn,
}

/// A failed [`Func`] call. Converts into a [`RustError`](crate::RustError) with `?`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CallbackError {
    pub kind: CallbackErrorKind,
    /// For [`Exception`](CallbackErrorKind::Exception): `"<exception type>: <message>"`.
    pub message: String,
}

impl std::fmt::Display for CallbackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            CallbackErrorKind::Exception => write!(f, ".NET callback threw {}", self.message),
            CallbackErrorKind::InvalidReturn => {
                write!(
                    f,
                    ".NET callback returned an invalid value: {}",
                    self.message
                )
            }
        }
    }
}

impl std::error::Error for CallbackError {}

mod sealed {
    pub trait Sealed {}
}

/// Values a [`Func`] can return from .NET (`R` in `Func<A, R>`): `()`, a primitive, `bool`,
/// `String`, or a `#[dotnet_export]` record / Copy enum. Sealed: the generated C# trampoline
/// must write exactly what [`receive`](Self::receive) expects.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be returned by a .NET callback",
    label = "not (), a primitive, bool, String, or a #[dotnet_export] record / Copy enum",
    note = "`Func<A, R>` takes R = (), a primitive, bool, String, or a #[dotnet_export] record or Copy enum"
)]
pub trait CallbackReturn: sealed::Sealed + Sized {
    /// Runs `call` with the `ret` pointer for the trampoline, then reads (and validates) the
    /// value if `call` succeeded.
    #[doc(hidden)]
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError>;
}

/// Primitives, records and enums: written in place, then validated ([`FfiField::validate`]).
impl<T: FfiField + Copy> sealed::Sealed for T {}
impl<T: FfiField + Copy> CallbackReturn for T {
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError> {
        let mut slot = std::mem::MaybeUninit::<T>::uninit();
        call(slot.as_mut_ptr().cast())?;
        // SAFETY: on success the trampoline has written a whole value through `ret` with the
        // C# mirror's layout (`Func::from_raw` contract): the non-padding bytes are initialized.
        unsafe { T::validate(slot.as_ptr()) }.map_err(|e| CallbackError {
            kind: CallbackErrorKind::InvalidReturn,
            message: e.message,
        })?;
        // SAFETY: initialized and validated above.
        Ok(unsafe { slot.assume_init() })
    }
}

/// Written as a byte, 0 or 1.
impl sealed::Sealed for bool {}
impl CallbackReturn for bool {
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError> {
        let mut byte = u8::MAX;
        call((&mut byte as *mut u8).cast())?;
        match byte {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(CallbackError {
                kind: CallbackErrorKind::InvalidReturn,
                message: format!("{b} is not a valid `bool`"),
            }),
        }
    }
}

/// Nothing is written; an exception still reaches Rust as an `Err`.
impl sealed::Sealed for () {}
impl CallbackReturn for () {
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError> {
        let mut unused = 0u8;
        call((&mut unused as *mut u8).cast())
    }
}

/// Copied out of the C# `string` through an [`FfiStringSink`] (`ret` points to the sink). A
/// `null` string makes the trampoline throw, so it is an [`Exception`](CallbackErrorKind::Exception).
impl sealed::Sealed for String {}
impl CallbackReturn for String {
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError> {
        let mut value = String::new();
        let mut sink = FfiStringSink::new(&mut value);
        call((&mut sink as *mut FfiStringSink).cast())?;
        Ok(value)
    }
}

/// A .NET delegate that returns a value to Rust: `Func<A, R>` (`Func<A1, A2, R>` for a tuple
/// `A`, `Func<R>` for `A = ()`; `Action<..>` for `R = ()`). Arguments, threads, cloning and
/// release work as for [`Callback`](super::Callback). An exception thrown by the delegate is
/// returned as an `Err` instead of being raised on `RustCallbacks.UnhandledException`.
pub struct Func<A, R> {
    handle: Arc<Handle<FuncCallFn>>,
    // `fn(A) -> R`: the callback never owns an `A` or an `R`, so it is `Send + Sync`.
    _sig: PhantomData<fn(A) -> R>,
}

impl<A, R> Clone for Func<A, R> {
    fn clone(&self) -> Self {
        Self {
            handle: self.handle.clone(),
            _sig: PhantomData,
        }
    }
}

impl<A, R> std::fmt::Debug for Func<A, R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Func")
            .field("state", &self.handle.state)
            .finish()
    }
}

impl<A, R> Func<A, R> {
    /// Takes ownership of a .NET callback (generated shims call this first thing).
    ///
    /// # Safety
    /// `call` must accept `state`, a pointer to an `A::Ffi`, the `ret` pointer that
    /// [`CallbackReturn::receive`] passes for `R`, and a live [`FfiStringSink`], from any
    /// thread, until `release(state)` has been called. When it returns 0 it must have written a
    /// whole value of `R`'s C form through `ret`. `release` must be callable exactly once, from
    /// any thread.
    pub unsafe fn from_raw(state: *mut c_void, call: FuncCallFn, release: ReleaseFn) -> Self {
        Self {
            handle: Arc::new(Handle {
                state,
                call,
                release,
            }),
            _sig: PhantomData,
        }
    }
}

impl<A: CallbackArg, R: CallbackReturn> Func<A, R> {
    /// Calls the delegate synchronously on this thread and returns its result, or an `Err` if
    /// it threw or returned a value Rust cannot represent.
    pub fn call(&self, arg: A) -> Result<R, CallbackError> {
        arg.with_ffi(|ffi| self.call_raw((ffi as *const A::Ffi).cast()))
    }

    /// `args` points to an `A::Ffi` that stays alive for the call.
    fn call_raw(&self, args: *const c_void) -> Result<R, CallbackError> {
        R::receive(|ret| {
            let mut message = String::new();
            let mut error = FfiStringSink::new(&mut message);
            // SAFETY: `from_raw` contract; `args`, `ret` and `error` (which borrows `message`)
            // stay alive on this stack until the trampoline returns.
            let status = unsafe { (self.handle.call)(self.handle.state, args, ret, &mut error) };
            match status {
                0 => Ok(()),
                _ => Err(CallbackError {
                    kind: CallbackErrorKind::Exception,
                    message,
                }),
            }
        })
    }
}

impl<R: CallbackReturn> Func<String, R> {
    /// [`call`](Func::call) without allocating a `String`.
    pub fn call_str(&self, s: &str) -> Result<R, CallbackError> {
        let ffi = FfiReadOnlySlice {
            ptr: s.as_ptr(),
            len: s.len(),
        };
        self.call_raw((&ffi as *const FfiReadOnlySlice<u8>).cast())
    }
}

impl<R: CallbackReturn> Func<(), R> {
    /// Calls an argument-less delegate (`Func<R>`).
    pub fn invoke(&self) -> Result<R, CallbackError> {
        self.call(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static RELEASED: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn release(_: *mut c_void) {
        RELEASED.fetch_add(1, Ordering::SeqCst);
    }

    /// Doubles a `u32`; throws ("System.Exception: odd") for odd input.
    unsafe extern "C" fn double_even(
        _: *mut c_void,
        args: *const c_void,
        ret: *mut c_void,
        error: *mut FfiStringSink,
    ) -> u8 {
        // SAFETY: `Func<u32, u32>`: `args` is a `u32`, `ret` a `u32` slot, `error` a live sink.
        unsafe {
            let v = *args.cast::<u32>();
            if v % 2 == 1 {
                let text: Vec<u16> = "System.Exception: odd".encode_utf16().collect();
                ((*error).write)((*error).target, text.as_ptr(), text.len());
                return 1;
            }
            *ret.cast::<u32>() = v * 2;
            0
        }
    }

    /// Echoes the borrowed UTF-8 argument through the string sink, as UTF-16.
    unsafe extern "C" fn echo(
        _: *mut c_void,
        args: *const c_void,
        ret: *mut c_void,
        _: *mut FfiStringSink,
    ) -> u8 {
        // SAFETY: `Func<String, String>`: `args` is a borrowed UTF-8 slice, `ret` a live sink.
        unsafe {
            let arg = &*args.cast::<FfiReadOnlySlice<u8>>();
            let text = arg.borrow_str(&()).unwrap();
            let utf16: Vec<u16> = text.encode_utf16().collect();
            let sink = &*ret.cast::<FfiStringSink>();
            (sink.write)(sink.target, utf16.as_ptr(), utf16.len());
            0
        }
    }

    /// Writes 7 into a `bool` slot.
    unsafe extern "C" fn bad_bool(
        _: *mut c_void,
        _: *const c_void,
        ret: *mut c_void,
        _: *mut FfiStringSink,
    ) -> u8 {
        // SAFETY: `Func<(), bool>`: `ret` is a `u8` slot.
        unsafe { *ret.cast::<u8>() = 7 };
        0
    }

    #[test]
    fn values_errors_and_strings() {
        let before = RELEASED.load(Ordering::SeqCst);
        // SAFETY: each trampoline follows the protocol for its `Func` type; state is unused.
        let (double, echo, bad) = unsafe {
            (
                Func::<u32, u32>::from_raw(std::ptr::null_mut(), double_even, release),
                Func::<String, String>::from_raw(std::ptr::null_mut(), echo, release),
                Func::<(), bool>::from_raw(std::ptr::null_mut(), bad_bool, release),
            )
        };
        assert_eq!(double.call(21 * 2), Ok(84));
        let err = double.clone().call(3).unwrap_err();
        assert_eq!(err.kind, CallbackErrorKind::Exception);
        assert_eq!(err.message, "System.Exception: odd");
        assert_eq!(
            echo.call_str("héllo \u{1F980}"),
            Ok("héllo \u{1F980}".into())
        );
        assert_eq!(echo.call(String::new()), Ok(String::new()));
        assert_eq!(
            bad.invoke().unwrap_err().kind,
            CallbackErrorKind::InvalidReturn
        );
        drop((double, echo, bad));
        assert_eq!(RELEASED.load(Ordering::SeqCst), before + 3);
    }

    #[test]
    fn lone_surrogates_become_replacement_characters() {
        let mut s = String::from("old");
        let sink = FfiStringSink::new(&mut s);
        let units = [0x61, 0xD800, 0x62];
        // SAFETY: the sink targets the live `s`; `units` holds 3 code units.
        unsafe { (sink.write)(sink.target, units.as_ptr(), units.len()) };
        assert_eq!(s, "a\u{FFFD}b");
    }

    /// Must match `FuncCallbackTests.LayoutParity` in dotnet/Taskferry.Tests.
    #[test]
    fn string_sink_layout() {
        use std::mem::{offset_of, size_of};
        const P: usize = size_of::<usize>();
        assert_eq!(size_of::<FfiStringSink>(), 2 * P);
        assert_eq!(offset_of!(FfiStringSink, write), P);
    }
}
