//! Regressions: async methods named like methods `Arc<Self>` has (`clone`, `to_owned`,
//! `as_ref`, `to_string`) call the user's method, not `Arc`'s; and freeing an object whose
//! `Drop` panics does not abort the process. Free functions may have a parameter with their own name.

use std::ffi::c_void;
use std::fmt;
use std::mem::MaybeUninit;
use std::sync::mpsc;

use taskferry_core::{FfiOutcome, FfiString};
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub fn scale(scale: u32) -> u32 {
    scale * 2
}

#[dotnet_export]
pub async fn r#type(r#type: String) -> String {
    r#type
}

#[dotnet_export]
#[derive(Clone)]
pub struct Shadowed {
    bomb: bool,
}

impl fmt::Display for Shadowed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Display")
    }
}

impl Drop for Shadowed {
    fn drop(&mut self) {
        if self.bomb {
            panic!("drop boom");
        }
    }
}

#[dotnet_export]
impl Shadowed {
    pub fn new(bomb: bool) -> Self {
        Shadowed { bomb }
    }

    pub async fn clone(&self) -> u32 {
        1
    }

    pub async fn to_owned(&self) -> u32 {
        2
    }

    pub async fn as_ref(&self) -> u32 {
        3
    }

    /// `Arc<Shadowed>: Display`, so `this.to_string()` would compile and return "Display".
    pub async fn to_string(&self) -> String {
        "inherent".into()
    }

    pub fn ping(&self) -> u32 {
        7
    }
}

type Tx = mpsc::Sender<String>;

unsafe extern "C" fn record_u32(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: `state()` boxes one `Sender` per call and the callback fires once, so it owns
    // the box; the calls using this callback resolve an `FfiOutcome<u32>`.
    let tx = unsafe { Box::from_raw(state as *mut Tx) };
    let o = unsafe { &*(outcome as *const FfiOutcome<u32>) };
    assert_eq!(o.is_ok, 1);
    // SAFETY: `value` is initialized when `is_ok == 1`.
    let _ = tx.send(unsafe { o.value.assume_init() }.to_string());
}

unsafe extern "C" fn record_string(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: as in `record_u32`; this call resolves an `FfiOutcome<FfiString>` whose value
    // is a live UTF-8 buffer (leaked here).
    let tx = unsafe { Box::from_raw(state as *mut Tx) };
    let o = unsafe { &*(outcome as *const FfiOutcome<FfiString>) };
    assert_eq!(o.is_ok, 1);
    let s: FfiString = unsafe { std::ptr::read(o.value.as_ptr()) };
    let bytes = unsafe { std::slice::from_raw_parts(s.ptr, s.len) };
    let _ = tx.send(String::from_utf8(bytes.to_vec()).unwrap());
}

fn state(tx: &Tx) -> *mut c_void {
    Box::into_raw(Box::new(tx.clone())) as *mut c_void
}

fn new(bomb: bool) -> *const c_void {
    let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
    // SAFETY: `out` is local storage the shim initializes.
    unsafe {
        __tfy_Shadowed__new(u8::from(bomb), out.as_mut_ptr());
        out.assume_init().value.assume_init()
    }
}

fn ping(this: *const c_void) -> u32 {
    let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
    // SAFETY: live handle; `out` is local storage the shim initializes.
    unsafe {
        __tfy_Shadowed__ping(this, out.as_mut_ptr());
        out.assume_init().value.assume_init()
    }
}

fn main() {
    let this = new(false);
    let (tx, rx) = mpsc::channel::<String>();
    let none = std::ptr::null_mut();
    // SAFETY: live handle, no cancel cell, callbacks whose state outlives them.
    unsafe {
        __tfy_Shadowed__clone(this, none, state(&tx), record_u32);
        assert_eq!(rx.recv().unwrap(), "1");
        __tfy_Shadowed__to_owned(this, none, state(&tx), record_u32);
        assert_eq!(rx.recv().unwrap(), "2");
        __tfy_Shadowed__as_ref(this, none, state(&tx), record_u32);
        assert_eq!(rx.recv().unwrap(), "3");
        __tfy_Shadowed__to_string(this, none, state(&tx), record_string);
        assert_eq!(rx.recv().unwrap(), "inherent");
        __tfy_free__Shadowed(this);
    }

    // A panicking `Drop` in `free_*` is contained; later calls work.
    let bomb = new(true);
    assert_eq!(ping(bomb), 7);
    // SAFETY: .NET's single reference, released once.
    unsafe { __tfy_free__Shadowed(bomb) };
    let after = new(false);
    assert_eq!(ping(after), 7);
    // SAFETY: as above.
    unsafe { __tfy_free__Shadowed(after) };
}
