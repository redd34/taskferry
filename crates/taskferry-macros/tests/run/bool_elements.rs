//! `&[bool]` / `Vec<bool>` parameters and returns, called the way .NET calls them: bytes other
//! than 0 / 1 are an error, never read as a `bool`.

use std::mem::MaybeUninit;

use taskferry_core::memory::CODE_ERROR;
use taskferry_core::{FfiOption, FfiOutcome, FfiOwnedSlice, FfiReadOnlySlice};
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub fn count_flags(flags: &[bool]) -> u32 {
    flags.iter().filter(|&&f| f).count() as u32
}

#[dotnet_export]
pub fn negate_flags(flags: Vec<bool>) -> Vec<bool> {
    flags.into_iter().map(|f| !f).collect()
}

#[dotnet_export]
pub fn maybe_flags(flags: Option<Vec<bool>>) -> Option<Vec<bool>> {
    flags
}

fn bytes(b: &[u8]) -> FfiReadOnlySlice<bool> {
    FfiReadOnlySlice { ptr: b.as_ptr().cast(), len: b.len() }
}

fn main() {
    // SAFETY: every call follows the shim ABI (slices over live local arrays, out-pointers to
    // local storage); returned slices are read within their length and freed once.
    unsafe {
        let count = |b: &[u8]| {
            let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
            __tfy_fn__count_flags(bytes(b), out.as_mut_ptr());
            let o = out.assume_init();
            match o.is_ok {
                1 => Ok(o.value.assume_init()),
                _ => {
                    // The message is a live UTF-8 buffer owned by the outcome (leaked here).
                    let e = o.error().unwrap();
                    let text = std::slice::from_raw_parts(e.message.ptr, e.message.len);
                    Err((e.code, String::from_utf8_lossy(text).into_owned()))
                }
            }
        };
        assert_eq!(count(&[1, 0, 1]), Ok(2));
        assert_eq!(count(&[]), Ok(0));
        let (code, message) = count(&[1, 2]).unwrap_err();
        assert_eq!(code, CODE_ERROR);
        assert!(message.contains("2 is not a valid `bool`"), "{message}");

        let mut out = MaybeUninit::<FfiOutcome<FfiOwnedSlice<bool>>>::uninit();
        __tfy_fn__negate_flags(bytes(&[1, 0, 0]), out.as_mut_ptr());
        let v = out.assume_init().value.assume_init();
        assert_eq!(std::slice::from_raw_parts(v.ptr, v.len), [false, true, true]);
        (v.drop_fn)(v.ptr, v.len, v.cap);
        let mut out = MaybeUninit::<FfiOutcome<FfiOwnedSlice<bool>>>::uninit();
        __tfy_fn__negate_flags(bytes(&[0xFF]), out.as_mut_ptr());
        assert_eq!(out.assume_init().is_ok, 0);

        let mut out = MaybeUninit::<FfiOutcome<FfiOption<FfiOwnedSlice<bool>>>>::uninit();
        __tfy_fn__maybe_flags(1, bytes(&[0, 1]), out.as_mut_ptr());
        let o = out.assume_init().value.assume_init();
        assert_eq!(o.has_value, 1);
        let v = o.value.assume_init();
        assert_eq!(std::slice::from_raw_parts(v.ptr, v.len), [false, true]);
        (v.drop_fn)(v.ptr, v.len, v.cap);
        let mut out = MaybeUninit::<FfiOutcome<FfiOption<FfiOwnedSlice<bool>>>>::uninit();
        __tfy_fn__maybe_flags(1, bytes(&[3]), out.as_mut_ptr());
        assert_eq!(out.assume_init().is_ok, 0);
        // `has_value == 0`: the (null) slice is never read.
        let mut out = MaybeUninit::<FfiOutcome<FfiOption<FfiOwnedSlice<bool>>>>::uninit();
        __tfy_fn__maybe_flags(0, FfiReadOnlySlice { ptr: std::ptr::null(), len: 4 }, out.as_mut_ptr());
        assert_eq!(out.assume_init().value.assume_init().has_value, 0);
    }
}
