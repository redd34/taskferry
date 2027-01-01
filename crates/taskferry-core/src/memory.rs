//! `#[repr(C)]` types that cross the FFI boundary, and the Rust -> FFI conversions.

use std::ffi::c_void;
use std::mem::{ManuallyDrop, MaybeUninit};
use std::sync::atomic::{AtomicI64, Ordering};

/// Type-erased destructor carried by every [`FfiOwnedSlice`].
pub type DropCallback<T> = unsafe extern "C" fn(*mut T, usize, usize);

/// Number of Rust-owned buffers currently held by .NET (leak diagnostics).
/// `Relaxed`: a statistic, not a synchronization point.
static LIVE_BUFFERS: AtomicI64 = AtomicI64::new(0);

#[no_mangle]
pub extern "C" fn taskferry_live_buffers() -> i64 {
    LIVE_BUFFERS.load(Ordering::Relaxed)
}

/// Borrows the object behind an exported handle for no longer than `_scope`.
/// The explicit lifetime stops a shim from inferring `&'static T`, which would
/// let e.g. a returned stream keep borrowing the object after .NET frees it.
///
/// # Safety
/// `handle` must be `Arc::into_raw(Arc<T>)` and stay alive for `'a`.
#[allow(clippy::needless_lifetimes)] // explicit on purpose: the lifetime is the point
pub unsafe fn borrow_handle<'a, T>(_scope: &'a (), handle: *const c_void) -> &'a T {
    // SAFETY: caller contract.
    unsafe { &*(handle as *const T) }
}

/// `#[dotnet_export]` opaque structs (C# `SafeHandle` classes) other than `mutable` ones
/// (`crate::object::FfiMutable`). Their handles are
/// `Arc::into_raw(Arc<Self>)`: returning one (`T`, `Arc<T>`) hands .NET a new strong
/// reference, and `&T` / `Arc<T>` parameters borrow or clone the one .NET holds.
///
/// # Safety
/// Only implemented by `#[dotnet_export]` for opaque structs, whose generated `free` export
/// releases a handle with `Arc::<Self>::from_raw`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an exported object",
    label = "not a #[dotnet_export] struct (without #[repr(C)] or `mutable`)",
    note = "`&T` / `Arc<T>` parameters, `self: Arc<Self>` and `Arc<T>` returns need a #[dotnet_export] opaque struct; records, enums and data structs are passed by value; a `mutable` struct's object is only reached through its own methods and returned by value (`T`)"
)]
pub unsafe trait FfiObject: Send + Sync + 'static {}

/// Returning `Arc<T>` shares the object with .NET (one new strong reference, released by
/// the C# wrapper's `Dispose`).
impl<T: FfiObject> IntoFfi for std::sync::Arc<T> {
    type Ffi = *const c_void;
    fn into_ffi(self) -> *const c_void {
        std::sync::Arc::into_raw(self) as *const c_void
    }
}

/// Borrows an object argument for no longer than `_scope` (synchronous calls).
///
/// # Safety
/// `handle` must be null or `Arc::into_raw(Arc<T>)`, kept alive for `'a` (.NET holds a
/// `DangerousAddRef` on the argument's SafeHandle for the whole synchronous call).
#[allow(clippy::needless_lifetimes)] // explicit on purpose: the lifetime is the point
pub unsafe fn borrow_object<'a, T: FfiObject>(
    _scope: &'a (),
    handle: *const c_void,
) -> RustResult<&'a T> {
    if handle.is_null() {
        return Err(RustError::new(format!(
            "null `{}` handle",
            std::any::type_name::<T>()
        )));
    }
    // SAFETY: non-null, so `Arc::into_raw(Arc<T>)` alive for `'a` (caller contract).
    Ok(unsafe { &*(handle as *const T) })
}

/// Takes a new strong reference to an object argument, so it outlives the call (async
/// calls clone it synchronously in the shim: .NET may dispose the argument right after).
///
/// # Safety
/// `handle` must be null or `Arc::into_raw(Arc<T>)`, alive for the duration of this call.
pub unsafe fn clone_object<T: FfiObject>(handle: *const c_void) -> RustResult<std::sync::Arc<T>> {
    if handle.is_null() {
        return Err(RustError::new(format!(
            "null `{}` handle",
            std::any::type_name::<T>()
        )));
    }
    // SAFETY: a live `Arc<T>` allocation (caller contract): take one more strong count and
    // adopt it, leaving .NET's own reference untouched.
    unsafe {
        std::sync::Arc::increment_strong_count(handle as *const T);
        Ok(std::sync::Arc::from_raw(handle as *const T))
    }
}

/// Takes a new strong reference to every object of a `Vec<Arc<T>>` / `&[Arc<T>]` argument
/// (.NET passes an array of handles), so they outlive the call like [`clone_object`].
///
/// # Safety
/// If `handles.len > 0`, `handles.ptr` must point to `len` readable handles, each null or
/// `Arc::into_raw(Arc<T>)`, all alive for the duration of this call.
pub unsafe fn clone_objects<T: FfiObject>(
    handles: FfiReadOnlySlice<*const c_void>,
) -> RustResult<Vec<std::sync::Arc<T>>> {
    if handles.len == 0 {
        return Ok(Vec::new());
    }
    crate::elements::check_pointer(handles.ptr, handles.len)?;
    // SAFETY: checked non-null and aligned; `len` readable handles (caller contract). Any bit
    // pattern is a valid raw pointer: each handle is checked by `clone_object`.
    let handles = unsafe { std::slice::from_raw_parts(handles.ptr, handles.len) };
    handles
        .iter()
        // SAFETY: each handle is null (rejected) or a live `Arc<T>` (caller contract).
        .map(|&h| unsafe { clone_object::<T>(h) })
        .collect()
}

// ---------------------------------------------------------------- errors

pub const CODE_ERROR: i32 = 1;
pub const CODE_PANIC: i32 = 2;
pub const CODE_CANCELLED: i32 = 3;
pub const CODE_END_OF_STREAM: i32 = 4;
/// The call was dropped before it completed (task abort, runtime shutdown) without being
/// cancelled. .NET maps it to `RustFfiException` with `Code == Aborted`, not to a cancellation.
pub const CODE_ABORTED: i32 = 5;

/// Error type for exported functions. Deliberately does not implement
/// `Display`/`Error`, so the blanket `From<E: Display>` below lets `?` convert
/// any error (or `&str`/`String`) into it.
///
/// `code` is the category (`CODE_*`, .NET `RustFfiException.Code`); `error_code` is an
/// application-defined code (.NET `RustFfiException.ErrorCode`, 0 when not set): see
/// [`RustError::with_code`] and [`ErrorCode`].
#[derive(Debug)]
pub struct RustError {
    pub code: i32,
    pub error_code: i32,
    pub message: String,
    /// `file:line:col` of a caught panic.
    pub location: Option<String>,
    /// Backtrace of a caught panic, when capture is enabled (see [`crate::panic`]).
    pub backtrace: Option<String>,
}

/// A stable numeric code for an application error type, surfaced in .NET as
/// `RustFfiException.ErrorCode`. Convert with [`RustError::from_coded`]
/// (`.map_err(RustError::from_coded)?`): a plain `?` uses the `Display` conversion, code 0.
pub trait ErrorCode: std::fmt::Display {
    fn error_code(&self) -> i32;
}

impl RustError {
    fn with(code: i32, message: String) -> Self {
        Self {
            code,
            error_code: 0,
            message,
            location: None,
            backtrace: None,
        }
    }
    pub fn new(message: impl Into<String>) -> Self {
        Self::with(CODE_ERROR, message.into())
    }
    /// An error carrying the application-defined `error_code`.
    pub fn with_code(error_code: i32, message: impl Into<String>) -> Self {
        Self {
            error_code,
            ..Self::new(message)
        }
    }
    /// An error carrying `e`'s message and [`ErrorCode::error_code`].
    pub fn from_coded<E: ErrorCode>(e: E) -> Self {
        Self::with_code(e.error_code(), e.to_string())
    }
    pub fn panic(message: impl Into<String>) -> Self {
        Self::with(CODE_PANIC, message.into())
    }
    pub fn cancelled() -> Self {
        Self::with(CODE_CANCELLED, String::new())
    }
    pub fn end_of_stream() -> Self {
        Self::with(CODE_END_OF_STREAM, String::new())
    }
    pub fn aborted() -> Self {
        Self::with(CODE_ABORTED, String::new())
    }
}

impl<E: std::fmt::Display> From<E> for RustError {
    fn from(e: E) -> Self {
        Self::new(e.to_string())
    }
}

pub type RustResult<T> = Result<T, RustError>;

// ---------------------------------------------------------------- slices

/// Borrowed view of .NET-pinned memory (C# -> Rust).
#[repr(C)]
pub struct FfiReadOnlySlice<T> {
    pub ptr: *const T,
    pub len: usize,
}

impl<T> Clone for FfiReadOnlySlice<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for FfiReadOnlySlice<T> {}

// SAFETY: the slice is a read-only view (like `&[T]`), so sharing or sending it
// is sound exactly when `&[T]` is, i.e. when `T: Sync`. Validity of the memory
// itself is the contract of `borrow` / `as_slice`, not of these impls.
unsafe impl<T: Sync> Send for FfiReadOnlySlice<T> {}
// SAFETY: as above.
unsafe impl<T: Sync> Sync for FfiReadOnlySlice<T> {}

impl<T: FfiPrimitive> FfiReadOnlySlice<T> {
    /// Borrows the memory for no longer than `_scope`, checking the pointer first.
    /// `null` with `len == 0` is the empty slice (.NET's empty spans). A null or
    /// misaligned pointer with `len > 0` (e.g. `MemoryMarshal.Cast<byte, uint>` of
    /// an odd offset) is an error rather than UB. Like `borrow_handle`, the explicit
    /// scope stops a generated shim from ever inferring `&'static [T]`.
    ///
    /// # Safety
    /// If `ptr` is non-null and aligned it must point to `len` initialized `T`s
    /// that stay valid and unmodified for `'a` (the .NET side keeps the memory
    /// pinned until the call or its completion callback finishes).
    #[allow(clippy::needless_lifetimes)] // explicit on purpose: the lifetime is the point
    pub unsafe fn borrow<'a>(self, _scope: &'a ()) -> RustResult<&'a [T]> {
        if self.len == 0 {
            return Ok(&[]);
        }
        if self.ptr.is_null() {
            return Err(RustError::new(format!(
                "null slice pointer with length {}",
                self.len
            )));
        }
        if !self.ptr.is_aligned() {
            return Err(RustError::new(format!(
                "misaligned slice pointer {:p}: `{}` requires {}-byte alignment",
                self.ptr,
                std::any::type_name::<T>(),
                std::mem::align_of::<T>()
            )));
        }
        // SAFETY: non-null and aligned (checked above); validity for `'a` is the
        // caller contract.
        Ok(unsafe { std::slice::from_raw_parts(self.ptr, self.len) })
    }

    /// Unscoped [`borrow`](Self::borrow) for hand-written shims.
    ///
    /// # Panics
    /// On a null or misaligned pointer with `len > 0` (never for `u8` from .NET).
    ///
    /// # Safety
    /// Same contract as [`borrow`](Self::borrow), for the caller-chosen `'a`.
    pub unsafe fn as_slice<'a>(self) -> &'a [T] {
        // SAFETY: forwarded caller contract; `'static` scope stands in for `'a`.
        match unsafe { self.borrow(&()) } {
            Ok(s) => s,
            Err(e) => panic!("{}", e.message),
        }
    }
}

impl FfiReadOnlySlice<u8> {
    /// [`borrow`](Self::borrow), then UTF-8 validation.
    ///
    /// # Safety
    /// Same contract as [`FfiReadOnlySlice::borrow`].
    #[allow(clippy::needless_lifetimes)] // explicit on purpose: the lifetime is the point
    pub unsafe fn borrow_str<'a>(self, scope: &'a ()) -> RustResult<&'a str> {
        // SAFETY: forwarded caller contract.
        Ok(std::str::from_utf8(unsafe { self.borrow(scope) }?)?)
    }
}

/// Name used by the public API docs for a borrowed input slice.
pub type FfiSlice<T> = FfiReadOnlySlice<T>;

/// A `Vec<T>` whose ownership moved to .NET (Rust -> C#). .NET must call
/// `drop_fn(ptr, len, cap)` exactly once.
#[repr(C)]
pub struct FfiOwnedSlice<T> {
    pub ptr: *mut T,
    pub len: usize,
    pub cap: usize,
    pub drop_fn: DropCallback<T>,
}

pub type FfiBytes = FfiOwnedSlice<u8>;
pub type FfiString = FfiOwnedSlice<u8>;

impl<T> FfiOwnedSlice<T> {
    /// Null slice that owns nothing; `drop_fn` is a no-op for it.
    pub fn empty() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
            drop_fn: drop_vec::<T>,
        }
    }
}

impl<T> From<Vec<T>> for FfiOwnedSlice<T> {
    fn from(v: Vec<T>) -> Self {
        let mut v = ManuallyDrop::new(v);
        LIVE_BUFFERS.fetch_add(1, Ordering::Relaxed);
        Self {
            ptr: v.as_mut_ptr(),
            len: v.len(),
            cap: v.capacity(),
            drop_fn: drop_vec::<T>,
        }
    }
}

unsafe extern "C" fn drop_vec<T>(ptr: *mut T, len: usize, cap: usize) {
    if ptr.is_null() {
        return;
    }
    LIVE_BUFFERS.fetch_sub(1, Ordering::Relaxed);
    // SAFETY: (ptr, len, cap) came from `Vec::<T>` in `From<Vec<T>>` above and
    // the .NET side calls this exactly once (guarded by Interlocked.Exchange).
    drop(unsafe { Vec::from_raw_parts(ptr, len, cap) });
}

// ---------------------------------------------------------------- outcome

#[repr(C)]
pub struct FfiError {
    /// 0 = none, otherwise one of the `CODE_*` constants.
    pub code: i32,
    /// Application-defined code ([`RustError::error_code`]).
    pub error_code: i32,
    /// UTF-8 message, owned by the receiver (like the two strings below).
    pub message: FfiString,
    /// `file:line:col` of a caught panic; empty otherwise.
    pub location: FfiString,
    /// Captured backtrace of a caught panic; empty otherwise.
    pub backtrace: FfiString,
}

/// Empty strings are sent as the null slice (no allocation for .NET to free).
fn owned_string(s: String) -> FfiString {
    if s.is_empty() {
        FfiOwnedSlice::empty()
    } else {
        s.into_bytes().into()
    }
}

impl From<RustError> for FfiError {
    fn from(e: RustError) -> Self {
        Self {
            code: e.code,
            error_code: e.error_code,
            message: owned_string(e.message),
            location: owned_string(e.location.unwrap_or_default()),
            backtrace: owned_string(e.backtrace.unwrap_or_default()),
        }
    }
}

/// Tagged union for `Result<T, E>`. `value` is only initialized when `is_ok == 1`
/// (zeroed otherwise); `err` is only initialized when `is_ok == 0` (left uninitialised on
/// success, which saves writing an empty 104-byte error per call: .NET reads it only on failure).
#[repr(C)]
pub struct FfiOutcome<T> {
    pub is_ok: u8,
    pub value: MaybeUninit<T>,
    pub err: MaybeUninit<FfiError>,
}

impl<T> FfiOutcome<T> {
    pub fn ok(value: T) -> Self {
        Self {
            is_ok: 1,
            value: MaybeUninit::new(value),
            err: MaybeUninit::uninit(),
        }
    }
    pub fn err(e: RustError) -> Self {
        Self {
            is_ok: 0,
            value: MaybeUninit::zeroed(),
            err: MaybeUninit::new(e.into()),
        }
    }
    /// The error of a failed outcome; `None` on success.
    pub fn error(&self) -> Option<&FfiError> {
        // SAFETY: `err` is initialised exactly when `is_ok == 0` (see the constructors).
        (self.is_ok == 0).then(|| unsafe { self.err.assume_init_ref() })
    }
    pub fn cancelled() -> Self {
        Self::err(RustError::cancelled())
    }
    pub fn aborted() -> Self {
        Self::err(RustError::aborted())
    }
    pub fn from_result<R: IntoFfi<Ffi = T>>(r: RustResult<R>) -> Self {
        match r {
            Ok(v) => Self::ok(v.into_ffi()),
            Err(e) => Self::err(e),
        }
    }
}

// ---------------------------------------------------------------- conversions

/// Rust return type -> its C-ABI representation.
pub trait IntoFfi {
    type Ffi;
    fn into_ffi(self) -> Self::Ffi;
}

/// Plain-data types: primitives and `#[dotnet_export]` `#[repr(C)]` records. They may be
/// slice / `Vec` elements and record fields, and are read directly out of .NET memory.
///
/// # Safety
/// The type must have a C-compatible layout (`#[repr(C)]` or a primitive) and every bit
/// pattern of its non-padding bytes must be a valid value (no `bool`, `char`, enums,
/// references or pointers). `#[dotnet_export]` implements it for records after checking
/// that every field is itself `FfiPrimitive`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a plain-data FFI type",
    label = "not a primitive or a #[dotnet_export] #[repr(C)] record",
    note = "record fields and slice / Vec elements must be integer or float primitives or #[dotnet_export] #[repr(C)] #[derive(Clone, Copy)] structs (use `u8` instead of `bool`)"
)]
pub unsafe trait FfiPrimitive: Copy + Send + Sync + 'static {}

/// Types passed *by value* from .NET: primitives, `bool`, records, enums and data structs.
/// `from_ffi` validates what .NET sent (e.g. an enum discriminant), so an
/// out-of-range value becomes an error instead of undefined behaviour.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be passed by value across the .NET boundary",
    label = "not a primitive, bool, or #[dotnet_export] record / enum / data struct",
    note = "add #[dotnet_export(data)] to a struct of plain data, or #[dotnet_export] to a #[repr(C)] #[derive(Clone, Copy)] struct or a fieldless enum with an explicit integer #[repr]; take exported objects as `&T` or `Arc<T>`"
)]
pub trait FfiValue: Sized {
    /// The C-ABI representation .NET passes.
    type Ffi: Copy;

    /// # Safety
    /// `value` must be what the generated C# passed for this type. A data struct's buffer must be
    /// readable for the duration of this call.
    unsafe fn from_ffi(value: Self::Ffi) -> RustResult<Self>;
}

macro_rules! primitives {
    ($($t:ty),*) => {$(
        // SAFETY: integers and floats are valid for every bit pattern.
        unsafe impl FfiPrimitive for $t {}
        impl IntoFfi for $t {
            type Ffi = $t;
            fn into_ffi(self) -> $t { self }
        }
        impl IntoFfiVec for $t {
            type Ffi = FfiOwnedSlice<$t>;
            fn vec_into_ffi(items: Vec<$t>) -> FfiOwnedSlice<$t> { items.into() }
        }
        impl FfiValue for $t {
            type Ffi = $t;
            unsafe fn from_ffi(value: $t) -> RustResult<$t> { Ok(value) }
        }
    )*};
}
primitives!(u8, i8, u16, i16, u32, i32, u64, i64, usize, isize, f32, f64);

impl IntoFfi for bool {
    type Ffi = u8;
    fn into_ffi(self) -> u8 {
        self as u8
    }
}

/// Any non-zero byte is `true` (a C# `bool` may hold other values than 0 / 1).
impl FfiValue for bool {
    type Ffi = u8;
    unsafe fn from_ffi(value: u8) -> RustResult<bool> {
        Ok(value != 0)
    }
}

impl IntoFfi for () {
    type Ffi = u8;
    fn into_ffi(self) -> u8 {
        0
    }
}

impl IntoFfi for String {
    type Ffi = FfiString;
    fn into_ffi(self) -> FfiString {
        self.into_bytes().into()
    }
}

/// Elements of a returned `Vec<T>`. Primitives, records and enums hand over the `Vec`'s own
/// buffer; the others describe how they cross. Implemented by `#[dotnet_export]`.
#[diagnostic::on_unimplemented(
    message = "`Vec<{Self}>` cannot be returned across the .NET boundary",
    label = "not a primitive, String, or #[dotnet_export] type",
    note = "return a `Vec` of primitives, bool, String, #[dotnet_export] records, enums or #[dotnet_export(data)] structs, or `Vec<Arc<T>>` of exported objects"
)]
pub trait IntoFfiVec: Sized {
    type Ffi;
    fn vec_into_ffi(items: Vec<Self>) -> Self::Ffi;
}

impl<T: IntoFfiVec> IntoFfi for Vec<T> {
    type Ffi = T::Ffi;
    fn into_ffi(self) -> T::Ffi {
        T::vec_into_ffi(self)
    }
}

impl IntoFfiVec for bool {
    type Ffi = FfiOwnedSlice<bool>;
    fn vec_into_ffi(items: Vec<bool>) -> FfiOwnedSlice<bool> {
        items.into()
    }
}

/// `Vec<String>` -> one owned slice of UTF-8 slices. .NET decodes every string and
/// then calls the outer `drop_fn` once, which frees the strings and the array; the
/// inner `drop_fn`s are no-ops, so freeing an element on its own cannot double free.
impl IntoFfiVec for String {
    type Ffi = FfiOwnedSlice<FfiString>;
    fn vec_into_ffi(items: Vec<String>) -> FfiOwnedSlice<FfiString> {
        let items: Vec<FfiString> = items
            .into_iter()
            .map(|s| {
                let mut bytes = ManuallyDrop::new(s.into_bytes());
                FfiOwnedSlice {
                    ptr: bytes.as_mut_ptr(),
                    len: bytes.len(),
                    cap: bytes.capacity(),
                    drop_fn: drop_nothing,
                }
            })
            .collect();
        let mut items = ManuallyDrop::new(items);
        LIVE_BUFFERS.fetch_add(1, Ordering::Relaxed);
        FfiOwnedSlice {
            ptr: items.as_mut_ptr(),
            len: items.len(),
            cap: items.capacity(),
            drop_fn: drop_string_vec,
        }
    }
}

/// `Vec<Arc<T>>` of exported objects -> one owned slice of handles, each a new strong
/// reference. .NET wraps every handle and zeroes its slot, then frees the slice once; the
/// drop function releases the handles still in it (all of them when .NET discards it).
impl<T: FfiObject> IntoFfiVec for std::sync::Arc<T> {
    type Ffi = FfiOwnedSlice<*const c_void>;
    fn vec_into_ffi(items: Vec<Self>) -> FfiOwnedSlice<*const c_void> {
        let handles: Vec<*const c_void> = items.into_iter().map(IntoFfi::into_ffi).collect();
        let mut handles = ManuallyDrop::new(handles);
        LIVE_BUFFERS.fetch_add(1, Ordering::Relaxed);
        FfiOwnedSlice {
            ptr: handles.as_mut_ptr(),
            len: handles.len(),
            cap: handles.capacity(),
            drop_fn: drop_object_vec::<T>,
        }
    }
}

unsafe extern "C" fn drop_object_vec<T: FfiObject>(
    ptr: *mut *const c_void,
    len: usize,
    cap: usize,
) {
    if ptr.is_null() {
        return;
    }
    LIVE_BUFFERS.fetch_sub(1, Ordering::Relaxed);
    // SAFETY: (ptr, len, cap) came from the `Vec` in `IntoFfiVec for Arc<T>` above and .NET
    // calls this exactly once; every non-null slot still holds the strong reference
    // `Arc::into_raw` made (.NET zeroes the slots whose reference it took over).
    let handles = unsafe { Vec::from_raw_parts(ptr, len, cap) };
    let objects: Vec<std::sync::Arc<T>> = handles
        .into_iter()
        .filter(|h| !h.is_null())
        .map(|h| {
            // SAFETY: a non-null slot is one `Arc::<T>::into_raw` strong reference (above).
            unsafe { std::sync::Arc::from_raw(h as *const T) }
        })
        .collect();
    // User `Drop` impls run here, on a .NET thread.
    crate::panic::guarded_drop(move || drop(objects));
}

unsafe extern "C" fn drop_nothing(_: *mut u8, _: usize, _: usize) {}

unsafe extern "C" fn drop_string_vec(ptr: *mut FfiString, len: usize, cap: usize) {
    if ptr.is_null() {
        return;
    }
    LIVE_BUFFERS.fetch_sub(1, Ordering::Relaxed);
    // SAFETY: (ptr, len, cap) came from the `Vec` in `IntoFfiVec for String` above
    // and .NET calls this exactly once (guarded by its converter's try/finally).
    let items = unsafe { Vec::from_raw_parts(ptr, len, cap) };
    for s in items {
        // SAFETY: each element holds the raw parts of one `String`'s bytes, freed only here.
        drop(unsafe { Vec::from_raw_parts(s.ptr, s.len, s.cap) });
    }
}

/// C-ABI `Option<T>` (Rust -> C#): `value` is initialized when `has_value == 1` and
/// zeroed otherwise. (`Option` parameters are passed as two arguments instead:
/// a `u8` flag followed by the value.)
#[repr(C)]
pub struct FfiOption<T> {
    pub has_value: u8,
    pub value: MaybeUninit<T>,
}

impl<T: IntoFfi> IntoFfi for Option<T> {
    type Ffi = FfiOption<T::Ffi>;
    fn into_ffi(self) -> FfiOption<T::Ffi> {
        match self {
            Some(v) => FfiOption {
                has_value: 1,
                value: MaybeUninit::new(v.into_ffi()),
            },
            None => FfiOption {
                has_value: 0,
                value: MaybeUninit::zeroed(),
            },
        }
    }
}

/// Opaque handles (`Arc<T>` raw pointers, stream cursors).
impl IntoFfi for *const c_void {
    type Ffi = *const c_void;
    fn into_ffi(self) -> *const c_void {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// Must match `LayoutParity` in dotnet/Taskferry.Tests/ZeroCopyMemoryTests.cs. Every
    /// expectation is written in terms of the pointer size `P` (8 on 64-bit, 4 on 32-bit
    /// targets) and the `f64` alignment, so the test is meaningful on both (BUGS B6).
    #[test]
    fn layout_matches_csharp() {
        const P: usize = if cfg!(target_pointer_width = "64") {
            8
        } else {
            4
        };
        assert_eq!(size_of::<usize>(), P);
        // `f64` is 8-byte aligned except on 32-bit x86 outside Windows (i386 SysV ABI: 4).
        // Must match `Abi.DoubleAlign` in dotnet/Taskferry.Tests/Abi.cs.
        const F64_ALIGN: usize = if cfg!(all(target_arch = "x86", not(windows))) {
            4
        } else {
            8
        };
        assert_eq!(std::mem::align_of::<f64>(), F64_ALIGN);

        assert_eq!(size_of::<FfiReadOnlySlice<u8>>(), 2 * P);
        assert_eq!(size_of::<FfiOwnedSlice<u32>>(), 4 * P);
        // FfiError: two i32 (8 bytes on every target), then three FfiString (4 * P each).
        assert_eq!(size_of::<FfiError>(), 8 + 12 * P);
        assert_eq!(offset_of!(FfiError, error_code), 4);
        assert_eq!(offset_of!(FfiError, message), 8);
        assert_eq!(offset_of!(FfiError, location), 8 + 4 * P);
        assert_eq!(offset_of!(FfiError, backtrace), 8 + 8 * P);
        assert_eq!(size_of::<FfiOutcome<u8>>(), P + 8 + 12 * P);
        assert_eq!(offset_of!(FfiOutcome<u8>, value), 1);
        assert_eq!(offset_of!(FfiOutcome<u8>, err), P);
        assert_eq!(
            size_of::<FfiOutcome<FfiOwnedSlice<u8>>>(),
            5 * P + 8 + 12 * P
        );
        assert_eq!(offset_of!(FfiOutcome<FfiOwnedSlice<u8>>, value), P);
        assert_eq!(offset_of!(FfiOutcome<FfiOwnedSlice<u8>>, err), 5 * P);
        // Must match `TypeSurfaceTests.OptionLayoutParity` in dotnet/Taskferry.Tests.
        assert_eq!(size_of::<FfiOption<u8>>(), 2);
        assert_eq!(offset_of!(FfiOption<u8>, value), 1);
        assert_eq!(size_of::<FfiOption<i32>>(), 8);
        assert_eq!(offset_of!(FfiOption<i32>, value), 4);
        assert_eq!(size_of::<FfiOption<f64>>(), F64_ALIGN + 8);
        assert_eq!(offset_of!(FfiOption<f64>, value), F64_ALIGN);
        assert_eq!(size_of::<FfiOption<FfiOwnedSlice<u8>>>(), 5 * P);
        assert_eq!(offset_of!(FfiOption<FfiOwnedSlice<u8>>, value), P);
        assert_eq!(
            size_of::<FfiOutcome<FfiOption<FfiOwnedSlice<u8>>>>(),
            6 * P + 8 + 12 * P
        );
        assert_eq!(
            offset_of!(FfiOutcome<FfiOption<FfiOwnedSlice<u8>>>, err),
            6 * P
        );
    }

    #[test]
    fn error_codes_and_details_reach_the_ffi_error() {
        struct Coded;
        impl std::fmt::Display for Coded {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("coded")
            }
        }
        impl ErrorCode for Coded {
            fn error_code(&self) -> i32 {
                -7
            }
        }
        let read = |s: &FfiString| -> String {
            if s.ptr.is_null() {
                return String::new();
            }
            // SAFETY: a live UTF-8 buffer owned by the `FfiError` under test.
            let bytes = unsafe { std::slice::from_raw_parts(s.ptr, s.len) };
            std::str::from_utf8(bytes).unwrap().to_owned()
        };

        let e: FfiError = RustError::from_coded(Coded).into();
        assert_eq!((e.code, e.error_code), (CODE_ERROR, -7));
        assert_eq!(read(&e.message), "coded");
        assert!(e.location.ptr.is_null() && e.backtrace.ptr.is_null());
        // SAFETY: the message came from `into` above and is freed once.
        unsafe { (e.message.drop_fn)(e.message.ptr, e.message.len, e.message.cap) };

        let plain: RustError = std::fmt::Error.into();
        assert_eq!((plain.code, plain.error_code), (CODE_ERROR, 0));

        let mut panic = RustError::panic("p");
        panic.location = Some("a.rs:1:2".into());
        panic.backtrace = Some("bt".into());
        let e: FfiError = panic.into();
        assert_eq!(
            (read(&e.location), read(&e.backtrace)),
            ("a.rs:1:2".into(), "bt".into())
        );
        for s in [e.message, e.location, e.backtrace] {
            // SAFETY: each string came from `into` above and is freed once.
            unsafe { (s.drop_fn)(s.ptr, s.len, s.cap) };
        }
    }

    #[test]
    fn string_vec_round_trips() {
        let owned = vec!["a".to_string(), String::new(), "héllo".to_string()].into_ffi();
        assert_eq!(owned.len, 3);
        // SAFETY: `owned` is a live array of 3 UTF-8 slices until `drop_fn` below.
        let items = unsafe { std::slice::from_raw_parts(owned.ptr, owned.len) };
        let decoded: Vec<&str> = items
            // SAFETY: each element is a live UTF-8 buffer owned by `owned`.
            .iter()
            .map(|s| {
                std::str::from_utf8(unsafe { std::slice::from_raw_parts(s.ptr, s.len) }).unwrap()
            })
            .collect();
        assert_eq!(decoded, ["a", "", "héllo"]);
        // SAFETY: (ptr, len, cap) came from `into_ffi` and is freed exactly once.
        unsafe { (owned.drop_fn)(owned.ptr, owned.len, owned.cap) };
    }

    #[test]
    fn option_values_and_bool_validation() {
        let some = Some(7u32).into_ffi();
        assert_eq!(some.has_value, 1);
        // SAFETY: `has_value == 1`.
        assert_eq!(unsafe { some.value.assume_init() }, 7);
        assert_eq!(None::<u32>.into_ffi().has_value, 0);
        // SAFETY: plain bytes.
        assert!(unsafe { bool::from_ffi(2) }.unwrap());
        // SAFETY: as above.
        assert!(!unsafe { bool::from_ffi(0) }.unwrap());
    }
}

#[cfg(test)]
mod slice_tests {
    use super::*;

    #[test]
    fn borrow_accepts_empty_and_aligned_and_rejects_misaligned_or_null() {
        let scope = ();
        let empty = FfiReadOnlySlice::<u32> {
            ptr: std::ptr::null(),
            len: 0,
        };
        assert!(unsafe { empty.borrow(&scope) }.unwrap().is_empty());

        let words = [1u32, 2, 3];
        let ok = FfiReadOnlySlice {
            ptr: words.as_ptr(),
            len: 3,
        };
        assert_eq!(unsafe { ok.borrow(&scope) }.unwrap(), &words);

        let bytes = [0u8; 16];
        let base = bytes.as_ptr().wrapping_add(bytes.as_ptr().align_offset(4));
        let odd = FfiReadOnlySlice {
            ptr: base.wrapping_add(1) as *const u32,
            len: 2,
        };
        let err = unsafe { odd.borrow(&scope) }.unwrap_err();
        assert_eq!(err.code, CODE_ERROR);
        assert!(err.message.contains("misaligned"), "{}", err.message);

        let null = FfiReadOnlySlice::<u32> {
            ptr: std::ptr::null(),
            len: 1,
        };
        assert!(unsafe { null.borrow(&scope) }
            .unwrap_err()
            .message
            .contains("null"));
    }

    #[test]
    fn object_handles_borrow_clone_and_return() {
        use std::sync::Arc;
        struct Obj(u32);
        // SAFETY: test-only; every handle below is `Arc::into_raw(Arc<Obj>)`.
        unsafe impl FfiObject for Obj {}

        let handle = Arc::new(Obj(7)).into_ffi();
        let scope = ();
        // SAFETY: `handle` is a live `Arc<Obj>` until the `from_raw` below; null is rejected.
        unsafe {
            assert_eq!(borrow_object::<Obj>(&scope, handle).unwrap().0, 7);
            assert!(borrow_object::<Obj>(&scope, std::ptr::null()).is_err());
            assert!(clone_object::<Obj>(std::ptr::null()).is_err());
            let clone = clone_object::<Obj>(handle).unwrap();
            assert_eq!(Arc::strong_count(&clone), 2);
            let owned = Arc::from_raw(handle as *const Obj);
            drop(clone);
            assert_eq!(Arc::strong_count(&owned), 1);
        }
    }

    #[test]
    fn clone_objects_takes_a_reference_to_each_and_rejects_null() {
        use std::sync::Arc;
        #[derive(Debug)]
        struct Obj(u32);
        // SAFETY: test-only; every handle below is `Arc::into_raw(Arc<Obj>)`.
        unsafe impl FfiObject for Obj {}

        let (a, b) = (Arc::new(Obj(1)), Arc::new(Obj(2)));
        let handles = [
            Arc::as_ptr(&a) as *const c_void,
            Arc::as_ptr(&b) as *const c_void,
            Arc::as_ptr(&a) as *const c_void,
        ];
        let slice = |len| FfiReadOnlySlice {
            ptr: handles.as_ptr(),
            len,
        };
        // SAFETY: `handles` holds live `Arc<Obj>` pointers (`a` and `b` outlive every call).
        unsafe {
            let all = clone_objects::<Obj>(slice(3)).unwrap();
            assert_eq!(all.iter().map(|o| o.0).collect::<Vec<_>>(), [1, 2, 1]);
            assert_eq!((Arc::strong_count(&a), Arc::strong_count(&b)), (3, 2));
            drop(all);
            assert!(clone_objects::<Obj>(FfiReadOnlySlice {
                ptr: std::ptr::null(),
                len: 0
            })
            .unwrap()
            .is_empty());
            let with_null = [handles[0], std::ptr::null()];
            let err = clone_objects::<Obj>(FfiReadOnlySlice {
                ptr: with_null.as_ptr(),
                len: 2,
            })
            .unwrap_err();
            assert!(err.message.contains("null"), "{}", err.message);
            assert!(clone_objects::<Obj>(FfiReadOnlySlice {
                ptr: std::ptr::null(),
                len: 1
            })
            .is_err());
        }
        // The references taken before the null one were released again.
        assert_eq!((Arc::strong_count(&a), Arc::strong_count(&b)), (1, 1));
    }

    #[test]
    fn object_vec_releases_the_handles_left_in_it() {
        use std::sync::Arc;
        struct Obj;
        // SAFETY: test-only; handles are `Arc::into_raw(Arc<Obj>)`.
        unsafe impl FfiObject for Obj {}

        let (a, b) = (Arc::new(Obj), Arc::new(Obj));
        let slice = vec![a.clone(), b.clone()].into_ffi();
        assert_eq!((Arc::strong_count(&a), Arc::strong_count(&b)), (2, 2));
        // SAFETY: the slice holds 2 handles; .NET takes over slot 0 (zeroes it), then frees
        // the slice once, which releases slot 1.
        unsafe {
            let taken = slice.ptr.read();
            slice.ptr.write(std::ptr::null());
            (slice.drop_fn)(slice.ptr, slice.len, slice.cap);
            assert_eq!((Arc::strong_count(&a), Arc::strong_count(&b)), (2, 1));
            drop(Arc::from_raw(taken as *const Obj));
        }
        assert_eq!(Arc::strong_count(&a), 1);
    }

    #[test]
    fn borrow_str_validates_utf8() {
        let scope = ();
        let bad = [0xFFu8];
        let s = FfiReadOnlySlice {
            ptr: bad.as_ptr(),
            len: 1,
        };
        assert_eq!(
            unsafe { s.borrow_str(&scope) }.unwrap_err().code,
            CODE_ERROR
        );
    }
}
