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
//!   `Option<R>` of a primitive, `bool`, record or enum is an [`FfiOption`] (tag 0 / 1, then
//!   the value). `Option<String>` is a string sink that .NET writes only for a non-null string.
//!   `Vec<T>` (T a primitive, record or enum) and `Option<Vec<T>>` are an [`FfiSliceSink`],
//!   written only for a non-null memory in the `Option` case. `Vec<String>` is a string sink
//!   whose `write` appends: .NET calls it once per element, in order.
//! * Status 0 is success. Any other status means the delegate threw: the trampoline has written
//!   `"<exception type>: <message>"` into `error` and nothing through `ret`. Rust returns that as
//!   a [`CallbackError`]; the exception is *not* raised on `RustCallbacks.UnhandledException`
//!   (it is handled: Rust sees it). If bit 0 of `error.target` is set (backtrace capture is on, see
//!   [`panic`](mod@crate::panic)), the trampoline then writes the exception's stack trace, if it has
//!   one, with a second call of `error.write`.
//!
//! # Strings and vectors
//!
//! Strings returned from .NET (and exception texts) go through an [`FfiStringSink`]: .NET
//! calls Rust's `write` with the C# string's UTF-16 characters while they are pinned, and Rust
//! copies them into a `String` it owns. Vectors go through an [`FfiSliceSink`] the same way:
//! .NET lends its memory for the `write` call only, and Rust copies (and validates) the elements
//! into a `Vec` it owns. No buffer is allocated by one side and freed by the other, and no .NET
//! memory outlives the call.

use std::ffi::c_void;
use std::marker::PhantomData;
use std::sync::Arc;

use super::{CallbackArg, Handle, ReleaseFn};
use crate::elements::FfiField;
use crate::memory::{FfiOption, FfiReadOnlySlice, RustError, RustResult};

/// `call(state, args, ret, error) -> status`: invokes the `Func` delegate behind `state`
/// (protocol: the comment at the top of `callback/func.rs`).
pub type FuncCallFn = unsafe extern "C" fn(
    state: *mut c_void,
    args: *const c_void,
    ret: *mut c_void,
    error: *mut FfiStringSink,
) -> u8;

/// A Rust `String` that .NET fills from a C# `string`: the value of a `Func<.., String>` and
/// the exception text of a failed [`Func`] call. During the call .NET invokes
/// `write(target, chars, len)` with UTF-16 characters (the last write wins, except for exceptions:
/// the text, then the stack trace); Rust owns the `String`. Layout: two pointers.
#[repr(C)]
pub struct FfiStringSink {
    pub(super) target: *mut c_void,
    pub(super) write: unsafe extern "C" fn(target: *mut c_void, chars: *const u16, len: usize),
}

impl FfiStringSink {
    /// A sink writing into `target`, which must outlive every use of the sink.
    fn new(target: &mut String) -> Self {
        Self {
            target: (target as *mut String).cast(),
            write: write_utf16,
        }
    }

    /// The `error` sink of a call, writing into `target` (as for [`new`](Self::new)).
    fn for_error(target: &mut ErrorText, stack_trace: bool) -> Self {
        let flag = if stack_trace { WANTS_STACK_TRACE } else { 0 };
        Self {
            target: (target as *mut ErrorText).map_addr(|a| a | flag).cast(),
            write: write_error,
        }
    }
}

/// What .NET writes into an `error` sink: the exception's text, then its stack trace if asked to.
#[derive(Default)]
struct ErrorText {
    message: Option<String>,
    stack_trace: Option<String>,
}

/// Bit of an `error` sink's `target` that asks .NET for the stack trace too. Alignment leaves it
/// free, and either side may predate it: .NET then writes only the text.
const WANTS_STACK_TRACE: usize = 1;
const _: () = assert!(std::mem::align_of::<ErrorText>() > WANTS_STACK_TRACE);

/// Copies `len` UTF-16 code units into a `String` (lone surrogates become U+FFFD).
///
/// # Safety
/// `chars` points to `len` readable UTF-16 code units (or `len` is 0).
unsafe fn utf16(chars: *const u16, len: usize) -> String {
    if len == 0 {
        return String::new();
    }
    // SAFETY: .NET passes a pinned `string`'s characters, `len` of them, alive for this call
    // (`char` is 2-byte aligned).
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(chars, len) })
}

/// Replaces the `String` behind `target` with `chars`.
///
/// # Safety
/// `target` comes from [`FfiStringSink::new`] and is still alive and not otherwise borrowed;
/// `chars` points to `len` readable UTF-16 code units (or `len` is 0).
unsafe extern "C" fn write_utf16(target: *mut c_void, chars: *const u16, len: usize) {
    // SAFETY: `target` is the `&mut String` the sink was made from; its Rust owner does not
    // touch it until the trampoline (the only caller of `write`) has returned. `chars`: caller.
    unsafe { *target.cast::<String>() = utf16(chars, len) };
}

/// `write` of an `error` sink: the first call sets the message, the second the stack trace.
///
/// # Safety
/// `target` comes from [`FfiStringSink::for_error`] and is still alive and not otherwise borrowed;
/// `chars` as for [`write_utf16`].
unsafe extern "C" fn write_error(target: *mut c_void, chars: *const u16, len: usize) {
    let target = target
        .cast::<ErrorText>()
        .map_addr(|a| a & !WANTS_STACK_TRACE);
    // SAFETY: as in `write_utf16`, for the `ErrorText` the sink was made from (without the flag).
    let (error, text) = unsafe { (&mut *target, utf16(chars, len)) };
    match error.message {
        None => error.message = Some(text),
        Some(_) => error.stack_trace = Some(text),
    }
}

/// `write` of an `Option<String>` sink: sets `Some(chars)`.
///
/// # Safety
/// `target` points to a live `Option<String>` not otherwise borrowed; `chars` as for
/// [`write_utf16`].
unsafe extern "C" fn write_utf16_some(target: *mut c_void, chars: *const u16, len: usize) {
    // SAFETY: as in `write_utf16`, for the `Option<String>` the sink was made from.
    unsafe { *target.cast::<Option<String>>() = Some(utf16(chars, len)) };
}

/// `write` of a `Vec<String>` sink: appends `chars`.
///
/// # Safety
/// `target` points to a live `Vec<String>` not otherwise borrowed; `chars` as for
/// [`write_utf16`].
unsafe extern "C" fn push_utf16(target: *mut c_void, chars: *const u16, len: usize) {
    // SAFETY: as in `write_utf16`, for the `Vec<String>` the sink was made from.
    unsafe { (*target.cast::<Vec<String>>()).push(utf16(chars, len)) };
}

/// A Rust `Vec<T>` that .NET fills from C# memory: the value of a `Func<.., Vec<T>>` /
/// `Func<.., Option<Vec<T>>>` (C# `ReadOnlyMemory<T>` / `ReadOnlyMemory<T>?`). During the call
/// .NET invokes `write(target, items, len)` with `len` elements in `T`'s C layout, pinned for
/// that call only (the last write wins); Rust validates them and copies them into a `Vec` it
/// owns. Layout: two pointers.
#[repr(C)]
pub struct FfiSliceSink {
    pub(super) target: *mut c_void,
    pub(super) write: unsafe extern "C" fn(target: *mut c_void, items: *const c_void, len: usize),
}

/// What an [`FfiSliceSink`] for `T` holds: `None` until .NET writes, then the copied elements
/// or why they were rejected.
type SliceTarget<T> = Option<RustResult<Vec<T>>>;

/// `write` of an [`FfiSliceSink`]: stores a validated copy of the elements.
///
/// # Safety
/// `target` points to a live [`SliceTarget<T>`] not otherwise borrowed; `items` points to `len`
/// readable elements whose non-padding bytes are initialized (or `len` is 0).
unsafe extern "C" fn write_slice<T: FfiField + Copy>(
    target: *mut c_void,
    items: *const c_void,
    len: usize,
) {
    let slice = FfiReadOnlySlice {
        ptr: items.cast::<T>(),
        len,
    };
    // SAFETY: .NET passes pinned memory of `len` elements, unmodified until this call returns.
    // `copy_valid` checks for null, accepts misaligned memory and validates the elements.
    let value = unsafe { slice.copy_valid() };
    // SAFETY: `target` is the `SliceTarget<T>` the sink was made from; its Rust owner does not
    // touch it until the trampoline (the only caller of `write`) has returned.
    unsafe { *target.cast::<SliceTarget<T>>() = Some(value) };
}

/// Why a [`Func`] call produced no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CallbackErrorKind {
    /// The delegate threw.
    Exception,
    /// The delegate returned a value Rust cannot accept (an enum value without a Rust variant).
    InvalidReturn,
    /// The task an [`AsyncFunc`](super::AsyncFunc) delegate returned was cancelled (it threw
    /// an `OperationCanceledException`, usually after Rust dropped the call and cancelled its
    /// token).
    Cancelled,
}

/// A failed [`Func`] call. Converts into a [`RustError`](crate::RustError) with `?`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CallbackError {
    pub kind: CallbackErrorKind,
    /// For [`Exception`](CallbackErrorKind::Exception): `"<exception type>: <message>"`.
    pub message: String,
    pub(super) stack_trace: Option<String>,
}

impl CallbackError {
    /// The .NET stack trace (`Exception.StackTrace`) of the exception the delegate failed with. Only
    /// captured while backtrace capture is on (off by default, see [`panic`](mod@crate::panic)), and
    /// not part of the `Display` text, so `?` does not pass it on.
    pub fn stack_trace(&self) -> Option<&str> {
        self.stack_trace.as_deref()
    }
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
            CallbackErrorKind::Cancelled => {
                write!(f, ".NET callback was cancelled: {}", self.message)
            }
        }
    }
}

impl std::error::Error for CallbackError {}

/// A value .NET returned that Rust rejects.
fn invalid(e: RustError) -> CallbackError {
    CallbackError {
        kind: CallbackErrorKind::InvalidReturn,
        message: e.message,
        stack_trace: None,
    }
}

/// Status a trampoline returns when the call was cancelled (an `OperationCanceledException`;
/// only [`AsyncFunc`](super::AsyncFunc) writers return it).
pub(super) const STATUS_CANCELLED: u8 = 2;

/// Runs `call(ret, error)`, which writes `R` through `ret` and returns 0, or writes the
/// exception's text into `error` and returns another status; then reads (and validates) the
/// value. Shared by [`Func`] and [`AsyncFunc`](super::AsyncFunc).
pub(super) fn receive_status<R: CallbackReturn>(
    call: impl FnOnce(*mut c_void, *mut FfiStringSink) -> u8,
) -> Result<R, CallbackError> {
    R::receive(|ret| {
        let mut text = ErrorText::default();
        let mut error = FfiStringSink::for_error(&mut text, crate::panic::backtrace_wanted());
        let kind = match call(ret, &mut error) {
            0 => return Ok(()),
            STATUS_CANCELLED => CallbackErrorKind::Cancelled,
            _ => CallbackErrorKind::Exception,
        };
        Err(CallbackError {
            kind,
            message: text.message.unwrap_or_default(),
            stack_trace: text.stack_trace,
        })
    })
}

mod sealed {
    pub trait Sealed {}
}

/// Values a [`Func`] can return from .NET (`R` in `Func<A, R>`): `()`, a primitive, `bool`,
/// `String`, a `#[dotnet_export]` record / Copy enum, an `Option` of one of those (not `()`),
/// `Vec<T>` / `Option<Vec<T>>` of a primitive, record or enum, or `Vec<String>`. Sealed: the
/// generated C# trampoline must write exactly what [`receive`](Self::receive) expects.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be returned by a .NET callback",
    label = "not (), a primitive, bool, String, a #[dotnet_export] record / Copy enum, or an Option / Vec of those",
    note = "`Func<A, R>` and `AsyncFunc<A, R>` take R = (), a primitive, bool, String, a #[dotnet_export] record or Copy enum, `Option` of one of those, `Vec<T>` / `Option<Vec<T>>` of a primitive, record or enum, or `Vec<String>`"
)]
pub trait CallbackReturn: sealed::Sealed + Sized {
    /// Runs `call` with the `ret` pointer for the trampoline, then reads (and validates) the
    /// value if `call` succeeded.
    #[doc(hidden)]
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError>;
}

/// Primitives, `bool` (a byte, 0 or 1), records and enums: written in place, then validated ([`FfiField::validate`]).
impl<T: FfiField + Copy> sealed::Sealed for T {}
impl<T: FfiField + Copy> CallbackReturn for T {
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError> {
        let mut slot = std::mem::MaybeUninit::<T>::uninit();
        call(slot.as_mut_ptr().cast())?;
        // SAFETY: on success the trampoline has written a whole value through `ret` with the
        // C# mirror's layout (`Func::from_raw` contract): the non-padding bytes are initialized.
        unsafe { T::validate(slot.as_ptr()) }.map_err(invalid)?;
        // SAFETY: initialized and validated above.
        Ok(unsafe { slot.assume_init() })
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

/// An [`FfiOption`]: tag 0 (None) or 1 (Some, then the value, validated like `T`). The C#
/// trampoline writes the whole struct, value zeroed for None.
impl<T: FfiField + Copy> sealed::Sealed for Option<T> {}
impl<T: FfiField + Copy> CallbackReturn for Option<T> {
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError> {
        let mut slot = std::mem::MaybeUninit::<FfiOption<T>>::uninit();
        call(slot.as_mut_ptr().cast())?;
        let p = slot.as_ptr();
        // SAFETY: on success the trampoline has written a whole `FfiOption<T>` (C# mirror
        // `FfiOption<T>`): the tag byte is initialized.
        match unsafe { (&raw const (*p).has_value).read() } {
            0 => Ok(None),
            1 => {
                // SAFETY: tag 1: the value's non-padding bytes are initialized; the field is
                // aligned for `T` (`repr(C)`).
                unsafe { T::validate((&raw const (*p).value).cast::<T>()) }.map_err(invalid)?;
                // SAFETY: tag and value initialized (the value validated above).
                Ok(Some(unsafe { slot.assume_init().value.assume_init() }))
            }
            tag => Err(invalid(RustError::new(format!(
                "{tag} is not a valid `Option` tag (expected 0 or 1)"
            )))),
        }
    }
}

/// A string sink that .NET writes only for a non-null `string`.
impl sealed::Sealed for Option<String> {}
impl CallbackReturn for Option<String> {
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError> {
        let mut value = None;
        let mut sink = FfiStringSink {
            target: (&mut value as *mut Option<String>).cast(),
            write: write_utf16_some,
        };
        call((&mut sink as *mut FfiStringSink).cast())?;
        Ok(value)
    }
}

/// A string sink whose `write` appends: .NET writes every element of its `string[]` in order
/// (a `null` array or element makes the trampoline throw).
impl sealed::Sealed for Vec<String> {}
impl CallbackReturn for Vec<String> {
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError> {
        let mut items = Vec::new();
        let mut sink = FfiStringSink {
            target: (&mut items as *mut Vec<String>).cast(),
            write: push_utf16,
        };
        call((&mut sink as *mut FfiStringSink).cast())?;
        Ok(items)
    }
}

/// An [`FfiSliceSink`] that .NET writes only for a non-null `ReadOnlyMemory<T>?`. Elements are
/// validated like slice parameters; an invalid one makes the whole call an
/// [`InvalidReturn`](CallbackErrorKind::InvalidReturn).
impl<T: FfiField + Copy> sealed::Sealed for Option<Vec<T>> {}
impl<T: FfiField + Copy> CallbackReturn for Option<Vec<T>> {
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError> {
        let mut value: SliceTarget<T> = None;
        let mut sink = FfiSliceSink {
            target: (&mut value as *mut SliceTarget<T>).cast(),
            write: write_slice::<T>,
        };
        call((&mut sink as *mut FfiSliceSink).cast())?;
        value.transpose().map_err(invalid)
    }
}

/// As `Option<Vec<T>>`; .NET always writes (nothing written reads as empty).
impl<T: FfiField + Copy> sealed::Sealed for Vec<T> {}
impl<T: FfiField + Copy> CallbackReturn for Vec<T> {
    fn receive(
        call: impl FnOnce(*mut c_void) -> Result<(), CallbackError>,
    ) -> Result<Self, CallbackError> {
        Option::<Vec<T>>::receive(call).map(Option::unwrap_or_default)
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
        // SAFETY: `from_raw` contract; `args` stays alive for the call, `ret` and `error` are
        // the live pointers `receive_status` passes.
        receive_status(|ret, error| unsafe {
            (self.handle.call)(self.handle.state, args, ret, error)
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
    use std::cell::Cell;

    thread_local! {
        /// Delegates released on this thread. Not a global: the tests run at the same time.
        static RELEASED: Cell<usize> = const { Cell::new(0) };
    }

    unsafe extern "C" fn release(_: *mut c_void) {
        RELEASED.set(RELEASED.get() + 1);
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
        let before = RELEASED.get();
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
        assert_eq!(err.stack_trace(), None);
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
        assert_eq!(RELEASED.get(), before + 3);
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

    #[test]
    fn error_sinks_ask_for_and_keep_the_stack_trace() {
        for wanted in [false, true] {
            let mut text = ErrorText::default();
            let sink = FfiStringSink::for_error(&mut text, wanted);
            assert_eq!(sink.target.addr() & WANTS_STACK_TRACE != 0, wanted);
            // An empty message is still the message.
            for s in ["", "   at Demo.Run()"] {
                let units: Vec<u16> = s.encode_utf16().collect();
                // SAFETY: the sink targets the live `text`; `units` lives until `write` returns.
                unsafe { (sink.write)(sink.target, units.as_ptr(), units.len()) };
            }
            assert_eq!(text.message.as_deref(), Some(""));
            assert_eq!(text.stack_trace.as_deref(), Some("   at Demo.Run()"));
        }
    }

    /// Must match `FuncCallbackTests.LayoutParity` in dotnet/Taskferry.Tests.
    #[test]
    fn string_sink_layout() {
        use std::mem::{offset_of, size_of};
        const P: usize = size_of::<usize>();
        assert_eq!(size_of::<FfiStringSink>(), 2 * P);
        assert_eq!(offset_of!(FfiStringSink, write), P);
        assert_eq!(size_of::<FfiSliceSink>(), 2 * P);
        assert_eq!(offset_of!(FfiSliceSink, write), P);
    }

    // The trampolines below stand in for generated C# ones. `args` is a `u32` mode: 0 = no value
    // (null / None), 1 = a value, 2 = an invalid value, 3 = a value, then "throw".

    unsafe fn mode(args: *const c_void) -> u32 {
        // SAFETY: every `Func` below takes a `u32` argument.
        unsafe { *args.cast::<u32>() }
    }

    unsafe fn throw(error: *mut FfiStringSink) -> u8 {
        let text: Vec<u16> = "System.Exception: late".encode_utf16().collect();
        // SAFETY: `error` is the live sink Rust passed.
        unsafe { ((*error).write)((*error).target, text.as_ptr(), text.len()) };
        1
    }

    /// `Func<u32, Option<bool>>`: writes an `FfiOption<bool>` as bytes, like .NET's
    /// `FfiOption<byte>`; mode 3 writes tag 5.
    unsafe extern "C" fn option_bool(
        _: *mut c_void,
        args: *const c_void,
        ret: *mut c_void,
        _: *mut FfiStringSink,
    ) -> u8 {
        // SAFETY: `ret` is an `FfiOption<bool>` slot (two bytes).
        unsafe {
            let (tag, value) = match mode(args) {
                0 => (0u8, 0u8),
                1 => (1, 1),
                2 => (1, 9),
                _ => (5, 1),
            };
            *ret.cast::<u8>() = tag;
            *ret.cast::<u8>().add(1) = value;
        }
        0
    }

    /// `Func<u32, Option<String>>` / `Func<u32, Vec<String>>`: writes "a", then "b🦀" (an
    /// `Option` sink keeps the last) unless mode 0.
    unsafe extern "C" fn strings(
        _: *mut c_void,
        args: *const c_void,
        ret: *mut c_void,
        error: *mut FfiStringSink,
    ) -> u8 {
        // SAFETY: `ret` is a live string sink; `units` lives until `write` returns.
        unsafe {
            let sink = &*ret.cast::<FfiStringSink>();
            let m = mode(args);
            if m != 0 {
                for text in ["a", "b🦀"] {
                    let units: Vec<u16> = text.encode_utf16().collect();
                    (sink.write)(sink.target, units.as_ptr(), units.len());
                }
            }
            if m == 3 {
                return throw(error);
            }
        }
        0
    }

    /// `Func<u32, Vec<bool>>` / `Func<u32, Option<Vec<bool>>>`: writes `[true, false, true]`
    /// (mode 2: a 7 in the middle), nothing for mode 0; mode 4 writes an empty slice (null).
    unsafe extern "C" fn bools(
        _: *mut c_void,
        args: *const c_void,
        ret: *mut c_void,
        error: *mut FfiStringSink,
    ) -> u8 {
        // SAFETY: `ret` is a live slice sink; the arrays live until `write` returns.
        unsafe {
            let sink = &*ret.cast::<FfiSliceSink>();
            match mode(args) {
                0 => {}
                2 => (sink.write)(sink.target, [1u8, 7, 1].as_ptr().cast(), 3),
                4 => (sink.write)(sink.target, std::ptr::null(), 0),
                m => {
                    (sink.write)(sink.target, [1u8, 0, 1].as_ptr().cast(), 3);
                    if m == 3 {
                        return throw(error);
                    }
                }
            }
        }
        0
    }

    #[test]
    fn options_vectors_and_string_lists() {
        let before = RELEASED.get();
        let null = std::ptr::null_mut();
        // SAFETY: each trampoline follows the protocol for its `Func` type; state is unused.
        let (ob, os, vs, vb, ovb) = unsafe {
            (
                Func::<u32, Option<bool>>::from_raw(null, option_bool, release),
                Func::<u32, Option<String>>::from_raw(null, strings, release),
                Func::<u32, Vec<String>>::from_raw(null, strings, release),
                Func::<u32, Vec<bool>>::from_raw(null, bools, release),
                Func::<u32, Option<Vec<bool>>>::from_raw(null, bools, release),
            )
        };
        let kind = |e: CallbackError| e.kind;
        assert_eq!(ob.call(0), Ok(None));
        assert_eq!(ob.call(1), Ok(Some(true)));
        assert_eq!(
            ob.call(2).map_err(kind),
            Err(CallbackErrorKind::InvalidReturn)
        );
        let err = ob.call(3).unwrap_err();
        assert!(
            err.message.contains("5 is not a valid `Option` tag"),
            "{}",
            err.message
        );

        assert_eq!(os.call(0), Ok(None));
        assert_eq!(os.call(1), Ok(Some("b🦀".into())));
        assert_eq!(vs.call(0), Ok(vec![]));
        assert_eq!(vs.call(1), Ok(vec!["a".into(), "b🦀".into()]));
        assert_eq!(vs.call(3).map_err(kind), Err(CallbackErrorKind::Exception));

        assert_eq!(vb.call(1), Ok(vec![true, false, true]));
        assert_eq!(vb.call(0), Ok(vec![]));
        assert_eq!(vb.call(4), Ok(vec![]));
        let err = vb.call(2).unwrap_err();
        assert_eq!(err.kind, CallbackErrorKind::InvalidReturn);
        assert!(
            err.message.contains("7 is not a valid `bool`"),
            "{}",
            err.message
        );
        let err = vb.call(3).unwrap_err();
        assert_eq!(err.kind, CallbackErrorKind::Exception);
        assert_eq!(err.message, "System.Exception: late");

        assert_eq!(ovb.call(0), Ok(None));
        assert_eq!(ovb.call(4), Ok(Some(vec![])));
        assert_eq!(ovb.call(1), Ok(Some(vec![true, false, true])));
        assert_eq!(
            ovb.call(2).map_err(kind),
            Err(CallbackErrorKind::InvalidReturn)
        );
        drop((ob, os, vs, vb, ovb));
        assert_eq!(RELEASED.get(), before + 5);
    }

    /// 32-bit .NET may hand over 8-byte elements at a 4-byte-aligned address: they are copied
    /// into an aligned `Vec` (see `elements::copy_elements`).
    #[test]
    fn misaligned_vectors_are_copied() {
        let values = [1u64, u64::MAX];
        let mut storage = [0u64; 3];
        let base = storage.as_mut_ptr().cast::<u8>();
        for (i, v) in values.iter().enumerate() {
            // SAFETY: bytes 4 + 8i .. 12 + 8i lie inside `storage` (24 bytes); unaligned write.
            unsafe { base.add(4 + i * 8).cast::<u64>().write_unaligned(*v) };
        }
        let mut target: SliceTarget<u64> = None;
        let target_ptr = (&mut target as *mut SliceTarget<u64>).cast();
        // SAFETY: `target` is a live `SliceTarget<u64>`; bytes 4..20 lie inside `storage`.
        unsafe { write_slice::<u64>(target_ptr, base.add(4).cast_const().cast(), 2) };
        assert_eq!(target.unwrap().unwrap(), values);
    }
}
