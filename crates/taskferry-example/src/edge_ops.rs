//! Exports for `EdgeCaseTests`: `bool` record fields.

use taskferry_macros::dotnet_export;

/// A record with `bool` fields around a pointer-sized one (padding on both sides).
#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Switch {
    pub on: bool,
    pub count: usize,
    pub visible: bool,
}

/// Operations on `Switch` records.
#[dotnet_export]
pub struct EdgeOps;

#[dotnet_export]
impl EdgeOps {
    pub fn new() -> Self {
        EdgeOps
    }

    /// Flips `on`, increments `count`, keeps `visible`.
    pub fn flip(&self, s: Switch) -> Switch {
        Switch {
            on: !s.on,
            count: s.count + 1,
            visible: s.visible,
        }
    }

    /// How many switches are on.
    pub fn count_on(&self, switches: &[Switch]) -> u32 {
        switches.iter().filter(|s| s.on).count() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of, MaybeUninit};
    use taskferry_core::FfiValue;

    /// Must match `EdgeCaseTests.BoolRecordLayoutParity`.
    #[test]
    fn switch_layout() {
        let p = size_of::<usize>();
        assert_eq!(size_of::<Switch>(), 3 * p);
        assert_eq!(offset_of!(Switch, count), p);
        assert_eq!(offset_of!(Switch, visible), 2 * p);
    }

    #[test]
    fn bool_fields_other_than_zero_or_one_are_rejected() {
        let mut raw = MaybeUninit::<Switch>::zeroed();
        // SAFETY: `on` is the first byte of the zeroed record; written as a `u8`, as .NET may.
        unsafe { raw.as_mut_ptr().cast::<u8>().write(2) };
        // SAFETY: `Switch` crosses by value: no pointers to keep valid.
        let err = unsafe { Switch::from_ffi(raw) }.unwrap_err();
        assert!(
            err.message.contains("2 is not a valid `bool`"),
            "{}",
            err.message
        );
        // SAFETY: as above.
        unsafe { raw.as_mut_ptr().cast::<u8>().write(1) };
        // SAFETY: as above.
        assert!(unsafe { Switch::from_ffi(raw) }.unwrap().on);
    }
}
