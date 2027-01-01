//! Types that reach the macro wrapped: from a `macro_rules!` `$t:ty` fragment (an invisible
//! group) or in parentheses. `&str`, `&[T]`, `()`, `impl Stream<..>` and objects are
//! recognised through the wrapper.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::mpsc;
use std::sync::Arc;

use futures::Stream;
use taskferry_core::stream_bridge::{taskferry_stream_free, taskferry_stream_next, FfiStreamCursor};
use taskferry_core::{FfiOutcome, FfiReadOnlySlice, RustResult};
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Scale(u32);

macro_rules! export {
    ($name:ident($arg:ident: $t:ty) -> $ret:ty $body:block) => {
        #[dotnet_export]
        pub fn $name($arg: $t) -> $ret $body
    };
}

export!(str_len(s: &str) -> u32 { s.len() as u32 });
export!(sum(xs: &[u8]) -> u32 { xs.iter().map(|&x| u32::from(x)).sum() });
export!(words(xs: &[&str]) -> u32 { xs.len() as u32 });
export!(nothing(_n: u32) -> () {});
export!(scaled(by: &Scale) -> u32 { by.0 * 2 });
export!(shared(by: Arc<Scale>) -> u32 { by.0 * 3 });
export!(total(all: Vec<Arc<Scale>>) -> u32 { all.iter().map(|s| s.0).sum() });
export!(numbers(n: u32) -> impl Stream<Item = RustResult<u32>> { futures::stream::iter((0..n).map(Ok)) });

macro_rules! export_wrapped {
    ($name:ident($arg:ident: $t:ty) -> $ret:ty $body:block) => {
        #[dotnet_export]
        pub fn $name($arg: Option<$t>) -> RustResult<$ret> $body
    };
}

export_wrapped!(maybe_len(s: &str) -> u32 { Ok(s.map_or(100, |s| s.len() as u32)) });
export_wrapped!(maybe_sum(xs: &[u8]) -> u32 { Ok(xs.map_or(100, |xs| xs.len() as u32)) });
export_wrapped!(maybe_scaled(by: &Scale) -> u32 { Ok(by.map_or(100, |s| s.0)) });
export_wrapped!(maybe_nothing(_n: u32) -> () { Ok(()) });

macro_rules! export_method {
    ($target:ty, $name:ident -> $ret:ty) => {
        #[dotnet_export]
        impl $target {
            pub fn $name(&self) -> $ret {
                self.0
            }
        }
    };
}

export_method!(Scale, value -> u32);

#[dotnet_export]
#[allow(unused_parens)]
pub fn parenthesized(s: (&str), xs: (&[u8])) -> (u32) {
    (s.len() + xs.len()) as u32
}

unsafe extern "C" fn record(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: `state` is a boxed `Sender` this callback owns (it fires once per pull); stream
    // pulls in this file resolve an `FfiOutcome<u32>`.
    let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<Option<u32>>) };
    let o = unsafe { &*(outcome as *const FfiOutcome<u32>) };
    // SAFETY: `value` is initialized when `is_ok == 1`.
    let _ = tx.send((o.is_ok == 1).then(|| unsafe { o.value.assume_init() }));
}

fn main() {
    let call = |f: &dyn Fn(*mut FfiOutcome<u32>)| {
        let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
        f(out.as_mut_ptr());
        // SAFETY: the shim initialized `out`; every call here succeeds.
        unsafe {
            let out = out.assume_init();
            assert_eq!(out.is_ok, 1);
            out.value.assume_init()
        }
    };
    let text = FfiReadOnlySlice { ptr: "abc".as_ptr(), len: 3 };
    let bytes = FfiReadOnlySlice { ptr: [1u8, 2, 3, 4].as_ptr(), len: 4 };
    let strs = [text, text];
    let strs = FfiReadOnlySlice { ptr: strs.as_ptr(), len: 2 };

    // SAFETY: every call below follows the shim ABI: valid slices, live handles, out-pointers
    // to local storage, and a callback whose state outlives it.
    unsafe {
        assert_eq!(call(&|out| __tfy_fn__str_len(text, out)), 3);
        assert_eq!(call(&|out| __tfy_fn__sum(bytes, out)), 10);
        assert_eq!(call(&|out| __tfy_fn__words(strs, out)), 2);
        assert_eq!(call(&|out| __tfy_fn__parenthesized(text, bytes, out)), 7);

        let mut unit = MaybeUninit::<FfiOutcome<u8>>::uninit();
        __tfy_fn__nothing(1, unit.as_mut_ptr());
        assert_eq!(unit.assume_init().is_ok, 1);
        let mut unit = MaybeUninit::<FfiOutcome<u8>>::uninit();
        __tfy_fn__maybe_nothing(0, 0, unit.as_mut_ptr());
        assert_eq!(unit.assume_init().is_ok, 1);

        let scale = Arc::into_raw(Arc::new(Scale(7))) as *const c_void;
        let handles = [scale, scale];
        let handles = FfiReadOnlySlice { ptr: handles.as_ptr(), len: 2 };
        assert_eq!(call(&|out| __tfy_fn__scaled(scale, out)), 14);
        assert_eq!(call(&|out| __tfy_fn__shared(scale, out)), 21);
        assert_eq!(call(&|out| __tfy_fn__total(handles, out)), 14);
        assert_eq!(call(&|out| __tfy_Scale__value(scale, out)), 7);

        assert_eq!(call(&|out| __tfy_fn__maybe_len(1, text, out)), 3);
        assert_eq!(call(&|out| __tfy_fn__maybe_len(0, text, out)), 100);
        assert_eq!(call(&|out| __tfy_fn__maybe_sum(1, bytes, out)), 4);
        assert_eq!(call(&|out| __tfy_fn__maybe_scaled(scale, out)), 7);
        assert_eq!(call(&|out| __tfy_fn__maybe_scaled(std::ptr::null(), out)), 100);
        __tfy_free__Scale(scale);

        let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
        __tfy_fn__numbers(2, out.as_mut_ptr());
        let cursor = out.assume_init().value.assume_init() as *const FfiStreamCursor;
        let (tx, rx) = mpsc::channel::<Option<u32>>();
        for expected in [Some(0), Some(1), None] {
            taskferry_stream_next(cursor, Box::into_raw(Box::new(tx.clone())).cast(), record);
            assert_eq!(rx.recv().unwrap(), expected);
        }
        taskferry_stream_free(cursor);
    }
}
