//! A `#[deprecated]` export stays exported: the generated shim calls it without a
//! `deprecated` warning, which `deny(warnings)` would turn into an error.
#![deny(warnings)]

use std::mem::MaybeUninit;

use taskferry_core::FfiOutcome;
use taskferry_macros::dotnet_export;

#[dotnet_export]
#[deprecated(note = "use `triple`")]
pub fn double(n: u32) -> u32 {
    n * 2
}

#[deprecated]
#[dotnet_export]
pub async fn double_later(n: u32) -> u32 {
    n * 2
}

#[dotnet_export]
pub struct Old;

#[dotnet_export]
impl Old {
    #[deprecated]
    pub fn new() -> Self {
        Old
    }

    #[deprecated]
    pub fn get(&self) -> u32 {
        1
    }

    #[deprecated]
    pub async fn get_later(&self) -> u32 {
        1
    }
}

fn main() {
    let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
    // SAFETY: `out` is local storage the shim initializes; the call succeeds.
    let value = unsafe {
        __tfy_fn__double(21, out.as_mut_ptr());
        out.assume_init().value.assume_init()
    };
    assert_eq!(value, 42);
}
