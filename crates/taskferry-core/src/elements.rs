//! Element types of slices, `Vec`s and record fields, validated where .NET could send an
//! invalid value (an enum discriminant Rust has no variant for), and string-array arguments.

use std::mem::align_of;

use crate::memory::{FfiReadOnlySlice, RustError, RustResult};

/// Types that may be slice / `Vec` elements and record fields: integer / float primitives,
/// `#[dotnet_export]` records and enums. They are read in place out of .NET memory after
/// [`validate`](Self::validate) has checked the bytes.
///
/// # Safety
/// Implementors must have a C-compatible layout that matches the C# mirror (`#[repr(C)]`, a
/// primitive or an integer-`#[repr]` enum), and `validate` must return `Ok` only when the
/// bytes at `ptr` are a valid `Self`. `ALWAYS_VALID` may be `true` only when every bit
/// pattern of the non-padding bytes is a valid value. `#[dotnet_export]` implements it for
/// records (field by field) and enums (discriminant check).
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be a slice / Vec element or record field across the .NET boundary",
    label = "not a primitive or a #[dotnet_export] record / enum",
    note = "record fields and slice / Vec elements must be integer or float primitives, #[dotnet_export] #[repr(C)] #[derive(Clone, Copy)] structs or #[dotnet_export] enums (use `u8` instead of `bool`)"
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

impl<T: FfiField> FfiReadOnlySlice<T> {
    /// Borrows the memory for no longer than `_scope` after checking the pointer (as
    /// [`borrow`](FfiReadOnlySlice::borrow)) and every element ([`FfiField::validate`]).
    ///
    /// # Safety
    /// Same contract as [`FfiReadOnlySlice::borrow`].
    #[allow(clippy::needless_lifetimes)] // explicit on purpose: the lifetime is the point
    pub unsafe fn borrow_valid<'a>(self, _scope: &'a ()) -> RustResult<&'a [T]> {
        if self.len == 0 {
            return Ok(&[]);
        }
        check_pointer(self.ptr, self.len)?;
        if !T::ALWAYS_VALID {
            for i in 0..self.len {
                // SAFETY: `i < len`, and the caller guarantees `len` readable, initialized
                // elements behind the (checked) non-null, aligned pointer.
                unsafe { T::validate(self.ptr.add(i)) }?;
            }
        }
        // SAFETY: checked pointer, validated elements; validity for `'a` is the caller contract.
        Ok(unsafe { std::slice::from_raw_parts(self.ptr, self.len) })
    }
}

fn check_pointer<T>(ptr: *const T, len: usize) -> RustResult<()> {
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
            unsafe { slice.borrow_valid(&scope) }.unwrap(),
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
        let null = FfiReadOnlySlice::<u32> {
            ptr: std::ptr::null(),
            len: 1,
        };
        assert!(unsafe { null.borrow_valid(&scope) }.is_err());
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
