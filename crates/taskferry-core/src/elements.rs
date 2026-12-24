//! Element types of slices, `Vec`s and record fields, validated where .NET could send an
//! invalid value (an enum discriminant Rust has no variant for), and string-array arguments.

use std::mem::align_of;

use crate::memory::{FfiReadOnlySlice, RustError, RustResult};

/// Types that may be slice / `Vec` elements and record fields: integer / float primitives,
/// `bool`, `#[dotnet_export]` records and enums. They are read in place out of .NET memory after
/// [`validate`](Self::validate) has checked the bytes.
///
/// # Safety
/// Implementors must have a C-compatible layout that matches the C# mirror (`#[repr(C)]`, a
/// primitive or an integer-`#[repr]` enum), and `validate` must return `Ok` only when the
/// bytes at `ptr` are a valid `Self`. `ALWAYS_VALID` may be `true` only when every bit
/// pattern of the non-padding bytes is a valid value. `#[dotnet_export]` implements it for
/// records (field by field) and enums (discriminant check).
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be a record field or `Option<&[T]>` element across the .NET boundary",
    label = "not a primitive or a #[dotnet_export] record / enum",
    note = "record fields and `Option<&[T]>` elements must be integer or float primitives, `bool`, #[dotnet_export] #[repr(C)] #[derive(Clone, Copy)] structs or #[dotnet_export] enums",
    note = "`Option<Vec<T>>` also takes #[dotnet_export(data)] structs"
)]
pub unsafe trait FfiField: Sized + Send + Sync + 'static {
    /// Whether every bit pattern is valid (no check needed).
    const ALWAYS_VALID: bool;

    /// Checks that the bytes at `ptr` form a valid `Self`, without reading them as `Self`.
    ///
    /// # Safety
    /// `ptr` must be non-null, aligned, and point to `size_of::<Self>()` bytes whose
    /// non-padding bytes are initialized.
    unsafe fn validate(ptr: *const Self) -> RustResult<()>;
}

macro_rules! always_valid {
    ($($t:ty),*) => {$(
        // SAFETY: integers and floats are valid for every bit pattern.
        unsafe impl FfiField for $t {
            const ALWAYS_VALID: bool = true;
            unsafe fn validate(_: *const $t) -> RustResult<()> { Ok(()) }
        }
    )*};
}
always_valid!(u8, i8, u16, i16, u32, i32, u64, i64, usize, isize, f32, f64);

macro_rules! in_place {
    ($($t:ty),*) => {$(
        impl FfiElement for $t {
            type Raw = $t;
            unsafe fn borrow_slice(slice: FfiReadOnlySlice<$t>, scope: &()) -> RustResult<SliceParam<'_, $t>> {
                // SAFETY: forwarded caller contract.
                unsafe { slice.borrow_valid(scope) }
            }
            unsafe fn decode_vec(slice: FfiReadOnlySlice<$t>) -> RustResult<Vec<$t>> {
                // SAFETY: forwarded caller contract.
                unsafe { slice.copy_valid() }
            }
        }
    )*};
}
in_place!(bool, u8, i8, u16, i16, u32, i32, u64, i64, usize, isize, f32, f64);

// SAFETY: `bool` is one byte (C# mirrors it as a `byte` record field, and as a `bool` slice
// element, also one byte); `validate` reads that byte as a `u8` and accepts only 0 and 1, the
// two valid `bool` bit patterns.
unsafe impl FfiField for bool {
    const ALWAYS_VALID: bool = false;
    unsafe fn validate(ptr: *const bool) -> RustResult<()> {
        // SAFETY: caller contract: aligned and readable for one initialized byte.
        match unsafe { ptr.cast::<u8>().read() } {
            0 | 1 => Ok(()),
            v => Err(RustError::new(format!(
                "{v} is not a valid `bool` (expected 0 or 1)"
            ))),
        }
    }
}

/// A slice parameter: borrowed in place, or an aligned copy when the memory .NET passed is
/// not aligned for `T`. 32-bit .NET only guarantees 4-byte alignment for arrays of structs
/// that Rust aligns to 8 (records holding `f64`/`i64`, and `f64`/`i64` themselves), so on
/// win-x86 such slices are copied once per call instead of being rejected.
#[derive(Debug)]
pub enum SliceParam<'a, T> {
    /// Zero-copy view of the pinned .NET memory.
    Borrowed(&'a [T]),
    /// Validated, aligned copy (only for misaligned input).
    Copied(Vec<T>),
}

impl<T> std::ops::Deref for SliceParam<'_, T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        match self {
            SliceParam::Borrowed(s) => s,
            SliceParam::Copied(v) => v,
        }
    }
}

/// What `&[T]` / `Vec<T>` parameters may hold: [`FfiField`] types, read in place, and
/// `#[dotnet_export(data)]` structs, decoded from one buffer. Implemented by `#[dotnet_export]`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be a slice / Vec element across the .NET boundary",
    label = "not a primitive or a #[dotnet_export] record / enum / data struct",
    note = "slice / Vec elements must be integer or float primitives, `bool`, #[dotnet_export] #[repr(C)] #[derive(Clone, Copy)] structs, #[dotnet_export] enums or #[dotnet_export(data)] structs"
)]
pub trait FfiElement: Sized {
    /// What the slice .NET passes points to.
    type Raw;

    /// The elements of a `&[T]` argument, in place where possible, for no longer than `scope`.
    ///
    /// # Safety
    /// As for [`FfiReadOnlySlice::borrow_valid`].
    unsafe fn borrow_slice(
        slice: FfiReadOnlySlice<Self::Raw>,
        scope: &(),
    ) -> RustResult<SliceParam<'_, Self>>;

    /// The elements of a `Vec<T>` argument. Copies them, so nothing refers to .NET memory afterwards.
    ///
    /// # Safety
    /// As for [`FfiReadOnlySlice::borrow_valid`], for the duration of this call.
    unsafe fn decode_vec(slice: FfiReadOnlySlice<Self::Raw>) -> RustResult<Vec<Self>>;
}

impl<T: Clone> SliceParam<'_, T> {
    /// The elements as an owned `Vec`; copies only when borrowed.
    pub fn into_vec(self) -> Vec<T> {
        match self {
            SliceParam::Borrowed(s) => s.to_vec(),
            SliceParam::Copied(v) => v,
        }
    }
}

impl<T: FfiField> FfiReadOnlySlice<T> {
    /// Borrows the memory for no longer than `_scope` after checking the pointer and every
    /// element ([`FfiField::validate`]). Misaligned memory is copied into an aligned buffer
    /// (validated there) instead of being read in place.
    ///
    /// # Safety
    /// If `ptr` is non-null it must point to `len * size_of::<T>()` readable bytes whose
    /// non-padding bytes are initialized, valid and unmodified for `'a` (the .NET side keeps
    /// the memory pinned until the call or its completion callback finishes).
    #[allow(clippy::needless_lifetimes)] // explicit on purpose: the lifetime is the point
    pub unsafe fn borrow_valid<'a>(self, _scope: &'a ()) -> RustResult<SliceParam<'a, T>> {
        if self.len == 0 {
            return Ok(SliceParam::Borrowed(&[]));
        }
        check_null(self.ptr, self.len)?;
        if !self.ptr.is_aligned() {
            // SAFETY: forwarded caller contract (readable bytes); no alignment needed to copy.
            return unsafe { copy_elements(self.ptr, self.len) }.map(SliceParam::Copied);
        }
        if !T::ALWAYS_VALID {
            for i in 0..self.len {
                // SAFETY: `i < len`, and the caller guarantees `len` readable, initialized
                // elements behind the (checked) non-null, aligned pointer.
                unsafe { T::validate(self.ptr.add(i)) }?;
            }
        }
        // SAFETY: non-null, aligned, validated elements; validity for `'a` is the caller contract.
        Ok(SliceParam::Borrowed(unsafe {
            std::slice::from_raw_parts(self.ptr, self.len)
        }))
    }

    /// As [`borrow_valid`](Self::borrow_valid), copied into a `Vec`. The bytes in .NET memory are
    /// not a Rust value that owns anything, so `T` need not be `Clone`.
    ///
    /// # Safety
    /// As for [`borrow_valid`](Self::borrow_valid), for the duration of this call.
    pub unsafe fn copy_valid(self) -> RustResult<Vec<T>> {
        if self.len == 0 {
            return Ok(Vec::new());
        }
        check_null(self.ptr, self.len)?;
        // SAFETY: non-null; the rest is the caller contract.
        unsafe { copy_elements(self.ptr, self.len) }
    }
}

/// Copies `len` elements from `src`, which may be misaligned, into an aligned `Vec`, validating
/// each one in the aligned buffer before it is treated as a `T`.
///
/// # Safety
/// `src` must be non-null and point to `len * size_of::<T>()` readable bytes whose
/// non-padding bytes are initialized.
unsafe fn copy_elements<T: FfiField>(src: *const T, len: usize) -> RustResult<Vec<T>> {
    let mut buf: Vec<std::mem::MaybeUninit<T>> = Vec::with_capacity(len);
    // SAFETY: `buf` has capacity for `len` elements and cannot overlap .NET memory; a byte
    // copy has no alignment requirement and `src` is readable for these bytes (caller).
    // `MaybeUninit<T>` accepts any bytes, padding included.
    unsafe {
        std::ptr::copy_nonoverlapping(
            src.cast::<u8>(),
            buf.as_mut_ptr().cast::<u8>(),
            len * std::mem::size_of::<T>(),
        );
        buf.set_len(len);
    }
    if !T::ALWAYS_VALID {
        for item in &buf {
            // SAFETY: `item` is aligned and its non-padding bytes are initialized (copied above).
            unsafe { T::validate(item.as_ptr()) }?;
        }
    }
    let mut buf = std::mem::ManuallyDrop::new(buf);
    // SAFETY: every element is a valid `T` (validated, or `ALWAYS_VALID`), `MaybeUninit<T>`
    // has `T`'s layout, and the allocation is handed over exactly once (`ManuallyDrop`).
    Ok(unsafe { Vec::from_raw_parts(buf.as_mut_ptr().cast::<T>(), len, buf.capacity()) })
}

fn check_null<T>(ptr: *const T, len: usize) -> RustResult<()> {
    if ptr.is_null() {
        return Err(RustError::new(format!(
            "null slice pointer with length {len}"
        )));
    }
    Ok(())
}

pub(crate) fn check_pointer<T>(ptr: *const T, len: usize) -> RustResult<()> {
    if ptr.is_null() {
        return Err(RustError::new(format!(
            "null slice pointer with length {len}"
        )));
    }
    if !ptr.is_aligned() {
        return Err(RustError::new(format!(
            "misaligned slice pointer {ptr:p}: `{}` requires {}-byte alignment",
            std::any::type_name::<T>(),
            align_of::<T>()
        )));
    }
    Ok(())
}

/// Borrows a `&[&str]` / `Vec<String>` argument: .NET passes an array of UTF-8 slices.
/// Every pointer is checked and every string validated as UTF-8.
///
/// # Safety
/// `strings` must point to `len` `FfiReadOnlySlice<u8>`s, each pointing to readable bytes,
/// all valid and unmodified for `'a`.
#[allow(clippy::needless_lifetimes)] // explicit on purpose: the lifetime is the point
pub unsafe fn borrow_strs<'a>(
    strings: FfiReadOnlySlice<FfiReadOnlySlice<u8>>,
    scope: &'a (),
) -> RustResult<Vec<&'a str>> {
    if strings.len == 0 {
        return Ok(Vec::new());
    }
    check_pointer(strings.ptr, strings.len)?;
    // SAFETY: checked pointer; validity for `'a` is the caller contract. Any bit pattern
    // is a valid `FfiReadOnlySlice` value: the pointers inside are checked by `borrow_str`.
    let items = unsafe { std::slice::from_raw_parts(strings.ptr, strings.len) };
    items
        .iter()
        // SAFETY: forwarded caller contract for each element.
        .map(|s| unsafe { s.borrow_str(scope) })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(u8)]
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Flag {
        Off = 0,
        On = 1,
    }

    // SAFETY: `repr(u8)`; `validate` accepts exactly the two discriminants.
    unsafe impl FfiField for Flag {
        const ALWAYS_VALID: bool = false;
        unsafe fn validate(ptr: *const Flag) -> RustResult<()> {
            // SAFETY: caller contract: aligned and readable for one initialized byte.
            match unsafe { ptr.cast::<u8>().read() } {
                0 | 1 => Ok(()),
                v => Err(RustError::new(format!("{v} is not a Flag"))),
            }
        }
    }

    // SAFETY (every `unsafe` block in these tests): each slice points into a live local array
    // of the stated length (or is null, which is checked and rejected before any read).

    #[test]
    fn borrow_valid_checks_every_element() {
        let scope = ();
        let ok = [0u8, 1, 1];
        let slice = FfiReadOnlySlice {
            ptr: ok.as_ptr().cast::<Flag>(),
            len: 3,
        };
        assert_eq!(
            *unsafe { slice.borrow_valid(&scope) }.unwrap(),
            [Flag::Off, Flag::On, Flag::On]
        );
        let bad = [0u8, 7];
        let slice = FfiReadOnlySlice {
            ptr: bad.as_ptr().cast::<Flag>(),
            len: 2,
        };
        assert!(unsafe { slice.borrow_valid(&scope) }
            .unwrap_err()
            .message
            .contains("7 is not a Flag"));
        assert!(unsafe { slice.copy_valid() }.is_err());
        let null = FfiReadOnlySlice::<u32> {
            ptr: std::ptr::null(),
            len: 1,
        };
        assert!(unsafe { null.borrow_valid(&scope) }.is_err());
        assert!(unsafe { null.copy_valid() }.is_err());
    }

    #[test]
    fn misaligned_slices_are_copied_aligned_and_still_validated() {
        let scope = ();
        // u64s at an odd byte offset, as 32-bit .NET can hand over 8-byte-aligned structs. The
        // backing store is `u64`, so its base is 8-aligned and `base + 1` is never aligned
        // (a byte buffer only guarantees 1-byte alignment, and Miri randomizes addresses).
        let values = [1u64, u64::MAX, 42];
        let mut storage = [0u64; 4];
        let base = storage.as_mut_ptr().cast::<u8>();
        for (i, v) in values.iter().enumerate() {
            // SAFETY: bytes 1 + 8i .. 9 + 8i lie inside `storage` (32 bytes); unaligned write.
            unsafe { base.add(1 + i * 8).cast::<u64>().write_unaligned(*v) };
        }
        let slice = FfiReadOnlySlice {
            // SAFETY: offset 1 is inside `storage`.
            ptr: unsafe { base.add(1) }.cast::<u64>().cast_const(),
            len: 3,
        };
        assert!(!slice.ptr.is_aligned());
        let param = unsafe { slice.borrow_valid(&scope) }.unwrap();
        assert!(matches!(param, SliceParam::Copied(_)));
        assert_eq!(*param, values);
        assert_eq!(param.into_vec(), values);
        assert_eq!(unsafe { slice.copy_valid() }.unwrap(), values);

        // Aligned input stays zero-copy.
        let aligned = FfiReadOnlySlice {
            ptr: values.as_ptr(),
            len: 3,
        };
        let param = unsafe { aligned.borrow_valid(&scope) }.unwrap();
        assert!(matches!(&param, SliceParam::Borrowed(s) if s.as_ptr() == values.as_ptr()));

        // An invalid element in misaligned memory is rejected from the aligned copy, before
        // the bytes are ever read as the enum.
        #[repr(u32)]
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Wide {
            A = 1,
            B = 2,
        }
        // SAFETY: `repr(u32)`; `validate` accepts exactly the two discriminants.
        unsafe impl FfiField for Wide {
            const ALWAYS_VALID: bool = false;
            unsafe fn validate(ptr: *const Wide) -> RustResult<()> {
                // SAFETY: caller contract: aligned and readable for one initialized u32.
                match unsafe { ptr.cast::<u32>().read() } {
                    1 | 2 => Ok(()),
                    v => Err(RustError::new(format!("{v} is not a Wide"))),
                }
            }
        }
        let mut words = [0u32; 3]; // 4-aligned base, so `base + 1` is misaligned for `Wide`
        let base = words.as_mut_ptr().cast::<u8>();
        // SAFETY (writes and pointer below): bytes 1..9 lie inside `words` (12 bytes).
        unsafe {
            base.add(1).cast::<u32>().write_unaligned(2);
            base.add(5).cast::<u32>().write_unaligned(1);
        }
        let slice = FfiReadOnlySlice {
            ptr: unsafe { base.add(1) }.cast::<Wide>().cast_const(),
            len: 2,
        };
        assert!(!slice.ptr.is_aligned());
        assert_eq!(
            *unsafe { slice.borrow_valid(&scope) }.unwrap(),
            [Wide::B, Wide::A]
        );
        // SAFETY: as above.
        unsafe { base.add(5).cast::<u32>().write_unaligned(9) };
        assert!(unsafe { slice.borrow_valid(&scope) }
            .unwrap_err()
            .message
            .contains("9 is not a Wide"));
    }

    #[test]
    fn bool_accepts_only_zero_and_one() {
        for (byte, ok) in [(0u8, true), (1, true), (2, false), (0xFF, false)] {
            // SAFETY: `byte` is a live, aligned, initialized local.
            let result = unsafe { bool::validate((&raw const byte).cast::<bool>()) };
            assert_eq!(result.is_ok(), ok, "byte {byte}");
        }
    }

    #[test]
    fn borrow_strs_validates_pointers_and_utf8() {
        let scope = ();
        let (a, b) = ("héllo", "");
        let items = [
            FfiReadOnlySlice {
                ptr: a.as_ptr(),
                len: a.len(),
            },
            FfiReadOnlySlice {
                ptr: std::ptr::null(),
                len: b.len(),
            },
        ];
        let strs = FfiReadOnlySlice {
            ptr: items.as_ptr(),
            len: 2,
        };
        assert_eq!(unsafe { borrow_strs(strs, &scope) }.unwrap(), ["héllo", ""]);

        let invalid = [0xFFu8];
        let items = [FfiReadOnlySlice {
            ptr: invalid.as_ptr(),
            len: 1,
        }];
        let strs = FfiReadOnlySlice {
            ptr: items.as_ptr(),
            len: 1,
        };
        assert!(unsafe { borrow_strs(strs, &scope) }.is_err());
        let empty = FfiReadOnlySlice::<FfiReadOnlySlice<u8>> {
            ptr: std::ptr::null(),
            len: 0,
        };
        assert!(unsafe { borrow_strs(empty, &scope) }.unwrap().is_empty());
    }
}
