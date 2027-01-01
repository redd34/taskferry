//! `#[dotnet_export] impl` blocks that name their struct by a path (`impl shapes::Far`,
//! `impl crate::shapes::Far`, `impl super::Near`, `impl self::Near`). Symbols and aliases use
//! the last segment, exactly as for `impl Far`.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::mpsc;
use std::sync::Arc;

use futures::Stream;
use taskferry_core::{FfiOutcome, RustResult};
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Near(u32);

#[dotnet_export(mutable)]
pub struct Tally(u32);

mod shapes {
    use taskferry_macros::dotnet_export;

    #[dotnet_export]
    pub struct Far(pub u32);

    #[dotnet_export]
    impl super::Near {
        pub fn create(n: u32) -> Self {
            super::Near(n)
        }

        pub fn get(&self) -> u32 {
            self.0
        }
    }
}

#[dotnet_export]
impl shapes::Far {
    pub fn new(n: u32) -> Self {
        shapes::Far(n)
    }

    pub fn get(&self) -> u32 {
        self.0
    }

    pub fn plus(&self, other: &Self) -> Self {
        shapes::Far(self.0 + other.0)
    }

    pub fn shared(self: Arc<Self>) -> u32 {
        self.0 + 1
    }

    pub async fn create_async(n: u32) -> Self {
        shapes::Far(n)
    }
}

#[dotnet_export]
impl crate::shapes::Far {
    pub async fn get_async(&self) -> RustResult<u32> {
        tokio::task::yield_now().await;
        Ok(self.0)
    }

    pub async fn shared_async(self: Arc<Self>) -> u32 {
        self.0 + 2
    }

    pub fn count(&self) -> impl Stream<Item = RustResult<u32>> {
        futures::stream::iter((0..self.0).map(Ok))
    }
}

#[dotnet_export]
impl self::Tally {
    pub fn new() -> Self {
        Tally(0)
    }

    pub fn bump(&mut self) -> u32 {
        self.0 += 1;
        self.0
    }

    pub async fn bump_async(&mut self) -> u32 {
        self.0 += 1;
        self.0
    }

    pub async fn get_async(&self) -> u32 {
        self.0
    }
}

unsafe extern "C" fn record<T: Copy + Send + 'static>(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: `state` is a boxed `Sender` this callback owns (it fires once per call), and the
    // call resolves an `FfiOutcome<T>` whose value is initialized (`is_ok == 1`).
    let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<T>) };
    let o = unsafe { &*(outcome as *const FfiOutcome<T>) };
    assert_eq!(o.is_ok, 1);
    let _ = tx.send(unsafe { o.value.assume_init() });
}

fn main() {
    fn sync<T>(f: &dyn Fn(*mut FfiOutcome<T>)) -> T {
        let mut out = MaybeUninit::<FfiOutcome<T>>::uninit();
        f(out.as_mut_ptr());
        // SAFETY: the shim initialized `out`; every call here succeeds.
        unsafe {
            let out = out.assume_init();
            assert_eq!(out.is_ok, 1);
            out.value.assume_init()
        }
    }
    fn awaited<T: Copy + Send + 'static>(
        f: &dyn Fn(*mut c_void, unsafe extern "C" fn(*mut c_void, *const c_void)),
    ) -> T {
        let (tx, rx) = mpsc::channel::<T>();
        f(Box::into_raw(Box::new(tx)).cast(), record::<T>);
        rx.recv().unwrap()
    }
    let none = std::ptr::null_mut();

    // SAFETY: every call below follows the shim ABI: live handles, out-pointers to local
    // storage, no cancel cell, and callbacks whose state outlives them.
    unsafe {
        let near = sync::<*const c_void>(&|out| shapes::__tfy_Near__create(4, out));
        assert_eq!(sync::<u32>(&|out| shapes::__tfy_Near__get(near, out)), 4);
        __tfy_free__Near(near);

        let far = sync::<*const c_void>(&|out| __tfy_Far__new(5, out));
        assert_eq!(sync::<u32>(&|out| __tfy_Far__get(far, out)), 5);
        let sum = sync::<*const c_void>(&|out| __tfy_Far__plus(far, far, out));
        assert_eq!(sync::<u32>(&|out| __tfy_Far__get(sum, out)), 10);
        assert_eq!(sync::<u32>(&|out| __tfy_Far__shared(sum, out)), 11);
        shapes::__tfy_free__Far(sum);
        assert_eq!(awaited::<u32>(&|state, cb| __tfy_Far__get_async(far, none, state, cb)), 5);
        assert_eq!(awaited::<u32>(&|state, cb| __tfy_Far__shared_async(far, none, state, cb)), 7);
        let cursor = sync::<*const c_void>(&|out| __tfy_Far__count(far, out));
        taskferry_core::stream_bridge::taskferry_stream_free(cursor.cast());
        shapes::__tfy_free__Far(far);
        let made = awaited::<usize>(&|state, cb| __tfy_Far__create_async(6, none, state, cb)) as *const c_void;
        assert_eq!(sync::<u32>(&|out| __tfy_Far__get(made, out)), 6);
        shapes::__tfy_free__Far(made);

        let tally = sync::<*const c_void>(&|out| __tfy_Tally__new(out));
        assert_eq!(sync::<u32>(&|out| __tfy_Tally__bump(tally, out)), 1);
        assert_eq!(awaited::<u32>(&|state, cb| __tfy_Tally__bump_async(tally, none, state, cb)), 2);
        assert_eq!(awaited::<u32>(&|state, cb| __tfy_Tally__get_async(tally, none, state, cb)), 2);
        __tfy_free__Tally(tally);
    }
}
