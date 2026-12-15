//! B27: user types named `Func` / `Callback` are ordinary records / enums; only
//! `Func<..>` / `Callback<..>` with generic arguments are the callback types.

use std::mem::MaybeUninit;

use taskferry_core::FfiOutcome;
use taskferry_macros::dotnet_export;

#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Func {
    pub x: u32,
}

#[dotnet_export]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Callback {
    One = 1,
    Two = 2,
}

#[dotnet_export]
pub fn combine(f: Func, c: Callback) -> u32 {
    f.x * 10 + c as u32
}

#[dotnet_export]
pub fn twice(v: u32, f: taskferry_core::Func<u32, u32>) -> taskferry_core::RustResult<u32> {
    let once = f.call(v)?;
    Ok(f.call(once)?)
}

fn main() {
    let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
    // SAFETY: the shim writes one outcome into `out`; the enum crosses as its `u8` value.
    let out = unsafe {
        __tfy_fn__combine(MaybeUninit::new(Func { x: 4 }), Callback::Two as u8, out.as_mut_ptr());
        out.assume_init()
    };
    assert_eq!(out.is_ok, 1);
    // SAFETY: `is_ok` is 1, so `value` is initialised.
    assert_eq!(unsafe { out.value.assume_init() }, 42);
}
