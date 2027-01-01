//! `#[cfg]` on a whole exported item or impl block, above or below `#[dotnet_export]`:
//! an item that is compiled out has no shim (and is not in the manifest).

use std::mem::MaybeUninit;

use taskferry_core::FfiOutcome;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Gated;

#[cfg(all())]
#[dotnet_export]
impl Gated {
    pub fn one(&self) -> u32 {
        1
    }
}

#[cfg(any())]
#[dotnet_export]
impl Gated {
    pub fn two(&self) -> Missing {
        Missing
    }
}

#[cfg(any())]
#[dotnet_export]
pub fn above(n: Missing) -> u32 {
    n
}

#[dotnet_export]
#[cfg(any())]
pub fn below(n: Missing) -> u32 {
    n
}

#[dotnet_export]
#[cfg(any())]
impl Gated {
    pub fn three(&self) -> Missing {
        Missing
    }
}

#[dotnet_export]
#[cfg(any())]
pub struct GatedStruct(Missing);

#[dotnet_export]
#[cfg(any())]
#[repr(u8)]
pub enum GatedEnum {
    A,
}

#[dotnet_export]
#[cfg(all())]
pub fn kept(n: u32) -> u32 {
    n + 1
}

// The names of the compiled-out exports are free.
#[allow(non_upper_case_globals, dead_code)]
const __tfy_fn__above: () = ();
#[allow(non_upper_case_globals, dead_code)]
const __tfy_fn__below: () = ();
#[allow(non_upper_case_globals, dead_code)]
const __tfy_Gated__three: () = ();
#[allow(non_upper_case_globals, dead_code)]
const __tfy_free__GatedStruct: () = ();

fn main() {
    let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
    // SAFETY: `out` is local storage the shim initializes; the call succeeds.
    let value = unsafe {
        __tfy_fn__kept(1, out.as_mut_ptr());
        out.assume_init().value.assume_init()
    };
    assert_eq!(value, 2);
}
