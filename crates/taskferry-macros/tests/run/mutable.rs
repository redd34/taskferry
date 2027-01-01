//! `#[dotnet_export(mutable)]`: `&mut self` methods behind the object's lock, called the way
//! .NET calls them.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use futures::Stream;
use taskferry_core::stream_bridge::{taskferry_stream_free, taskferry_stream_next, FfiStreamCursor};
use taskferry_core::{FfiOutcome, RustResult};
use taskferry_macros::dotnet_export;

static LIVE: AtomicI64 = AtomicI64::new(0);

/// Plain fields, and one that is `Send` but not `Sync`: the lock gives one call at a time.
#[dotnet_export(mutable)]
pub struct Counter {
    values: Vec<i64>,
    name: String,
    calls: Cell<u32>,
}

impl Drop for Counter {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

fn counter(values: Vec<i64>) -> Counter {
    LIVE.fetch_add(1, Ordering::SeqCst);
    Counter {
        values,
        name: "counter".into(),
        calls: Cell::new(0),
    }
}

#[dotnet_export]
impl Counter {
    pub fn new() -> Self {
        counter(Vec::new())
    }

    pub fn push(&mut self, value: i64) -> u32 {
        self.values.push(value);
        self.values.len() as u32
    }

    pub fn sum(&self) -> i64 {
        self.calls.set(self.calls.get() + 1);
        self.values.iter().sum()
    }

    /// Holds the lock across an await.
    pub async fn push_later(&mut self, value: i64, millis: u64) -> u32 {
        tokio::time::sleep(Duration::from_millis(millis)).await;
        self.push(value)
    }

    /// The error borrows from the locked object.
    pub async fn check(&mut self) -> Result<u32, &str> {
        Err(&self.name)
    }

    #[taskferry(blocking)]
    pub async fn check_blocking(&mut self) -> Result<u32, &str> {
        Err(&self.name)
    }

    #[taskferry(blocking)]
    pub async fn double_all(&mut self) -> i64 {
        self.values.iter_mut().for_each(|v| *v *= 2);
        self.values.iter().sum()
    }

    pub fn drain(&mut self) -> impl Stream<Item = RustResult<i64>> + Send + 'static {
        futures::stream::iter(std::mem::take(&mut self.values).into_iter().map(Ok))
    }

    pub fn copy(&self) -> Self {
        counter(self.values.clone())
    }
}

type Tx = mpsc::Sender<(u8, i64)>;

unsafe extern "C" fn record_u32(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: `state()` boxes one `Sender` per call and the callback fires once.
    let tx = unsafe { Box::from_raw(state as *mut Tx) };
    // SAFETY: the shims below all resolve an `FfiOutcome<u32>`.
    let o = unsafe { &*(outcome as *const FfiOutcome<u32>) };
    let value = if o.is_ok == 1 { i64::from(unsafe { o.value.assume_init() }) } else { 0 };
    tx.send((o.is_ok, value)).unwrap();
}

unsafe extern "C" fn record_i64(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: as above, for an `FfiOutcome<i64>`.
    let tx = unsafe { Box::from_raw(state as *mut Tx) };
    let o = unsafe { &*(outcome as *const FfiOutcome<i64>) };
    let value = if o.is_ok == 1 { unsafe { o.value.assume_init() } } else { 0 };
    tx.send((o.is_ok, value)).unwrap();
}

fn state(tx: &Tx) -> *mut c_void {
    Box::into_raw(Box::new(tx.clone())) as *mut c_void
}

fn main() {
    // SAFETY: every call below follows the shim ABI: live handles (released once through
    // the free export), out-pointers to local storage, callbacks whose state outlives them.
    unsafe {
        let (tx, rx) = mpsc::channel();
        let wait = || rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
        __tfy_Counter__new(out.as_mut_ptr());
        let c = out.assume_init_read().value.assume_init();

        // Sync `&mut self` / `&self`.
        let mut len = MaybeUninit::<FfiOutcome<u32>>::uninit();
        __tfy_Counter__push(c, 1, len.as_mut_ptr());
        __tfy_Counter__push(c, 2, len.as_mut_ptr());
        assert_eq!(len.assume_init_read().value.assume_init(), 2);
        let mut sum = MaybeUninit::<FfiOutcome<i64>>::uninit();
        __tfy_Counter__sum(c, sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 3);

        // An async call holds the lock across its await; a sync call made meanwhile waits for
        // it, and .NET may release the handle while the call is in flight.
        __tfy_Counter__push_later(c, 4, 50, std::ptr::null_mut(), state(&tx), record_u32);
        __tfy_Counter__push(c, 8, len.as_mut_ptr());
        assert_eq!(wait(), (1, 3));
        assert_eq!(len.assume_init_read().value.assume_init(), 4);

        // Blocking `&mut self`: locked in call order, before moving to the blocking pool.
        __tfy_Counter__double_all(c, std::ptr::null_mut(), state(&tx), record_i64);
        __tfy_Counter__sum(c, sum.as_mut_ptr());
        assert_eq!(wait(), (1, 30));
        assert_eq!(sum.assume_init_read().value.assume_init(), 30);

        __tfy_Counter__check(c, std::ptr::null_mut(), state(&tx), record_u32);
        assert_eq!(wait(), (0, 0));
        __tfy_Counter__check_blocking(c, std::ptr::null_mut(), state(&tx), record_u32);
        assert_eq!(wait(), (0, 0));

        // A mutable object returned by value is a new, independent object.
        __tfy_Counter__copy(c, out.as_mut_ptr());
        let copy = out.assume_init_read().value.assume_init();
        assert_eq!(LIVE.load(Ordering::SeqCst), 2);

        // `&mut self` stream method: the lock is held while the stream is created.
        __tfy_Counter__drain(c, out.as_mut_ptr());
        let cursor = out.assume_init_read().value.assume_init() as *const FfiStreamCursor;
        let mut drained = 0;
        loop {
            taskferry_stream_next(cursor, state(&tx), record_i64);
            match wait() {
                (1, v) => drained += v,
                _ => break,
            }
        }
        taskferry_stream_free(cursor);
        assert_eq!(drained, 30);
        __tfy_Counter__sum(c, sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 0);
        __tfy_Counter__sum(copy, sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 30);

        // Released mid-flight: the pending call keeps the object alive.
        __tfy_Counter__push_later(c, 1, 20, std::ptr::null_mut(), state(&tx), record_u32);
        __tfy_free__Counter(c);
        __tfy_free__Counter(copy);
        assert_eq!(LIVE.load(Ordering::SeqCst), 1);
        assert_eq!(wait(), (1, 1));
        for _ in 0..100 {
            if LIVE.load(Ordering::SeqCst) == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(LIVE.load(Ordering::SeqCst), 0);
    }
}
