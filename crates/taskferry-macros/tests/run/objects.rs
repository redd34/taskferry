//! Exported objects returned from and passed to shims (also optional, in vectors and as
//! stream items, and object arrays as parameters), and async constructors, called the way .NET calls them.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use futures::{Stream, StreamExt};
use taskferry_core::memory::{CODE_END_OF_STREAM, CODE_ERROR};
use taskferry_core::stream_bridge::{taskferry_stream_free, taskferry_stream_next, FfiStreamCursor};
use taskferry_core::{
    FfiOption, FfiOutcome, FfiOwnedSlice, FfiReadOnlySlice, RustError, RustResult,
};
use taskferry_macros::dotnet_export;

static LIVE: AtomicI64 = AtomicI64::new(0);

#[dotnet_export]
pub struct Item {
    value: i64,
}

impl Drop for Item {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

fn item(value: i64) -> Item {
    LIVE.fetch_add(1, Ordering::SeqCst);
    Item { value }
}

#[dotnet_export]
impl Item {
    pub async fn open(value: i64) -> RustResult<Self> {
        tokio::task::yield_now().await;
        if value < 0 {
            return Err(RustError::new("negative"));
        }
        Ok(item(value))
    }

    pub fn twice(&self) -> Self {
        item(self.value * 2)
    }

    pub fn shared(self: Arc<Self>) -> Option<Arc<Self>> {
        Some(self)
    }

    pub fn add(&self, other: &Self) -> i64 {
        self.value + other.value
    }

    pub async fn add_later(&self, other: &Item, millis: u64) -> i64 {
        tokio::time::sleep(Duration::from_millis(millis)).await;
        self.value + other.value
    }

    pub fn keep(&self, other: Arc<Item>) -> i64 {
        Arc::strong_count(&other) as i64
    }

    pub fn add_maybe(&self, other: Option<&Self>) -> i64 {
        self.value + other.map_or(0, |o| o.value)
    }

    pub fn count_maybe(&self, other: Option<Arc<Item>>) -> i64 {
        other.map_or(0, |o| Arc::strong_count(&o) as i64)
    }

    pub async fn add_maybe_later(&self, other: Option<&Item>, millis: u64) -> i64 {
        tokio::time::sleep(Duration::from_millis(millis)).await;
        self.value + other.map_or(0, |o| o.value)
    }

    pub fn copies(self: Arc<Self>, n: usize) -> Vec<Arc<Self>> {
        vec![self; n]
    }

    pub fn sum_all(&self, others: &[Arc<Self>]) -> i64 {
        others.iter().map(|o| o.value).sum()
    }

    pub async fn sum_later(&self, others: Vec<Arc<Item>>, millis: u64) -> i64 {
        tokio::time::sleep(Duration::from_millis(millis)).await;
        self.sum_all(&others)
    }

    pub fn count_all(&self, others: Option<Vec<Arc<Item>>>) -> i64 {
        others.map_or(-1, |o| o.len() as i64)
    }

    pub fn maybe_copies(self: Arc<Self>, n: i64) -> Option<Vec<Arc<Self>>> {
        usize::try_from(n).ok().map(|n| vec![self; n])
    }

    pub fn children(&self, n: i64) -> impl Stream<Item = RustResult<Item>> {
        futures::stream::iter(0..n).map(|i| Ok(item(i)))
    }
}

#[dotnet_export]
pub fn make(value: i64) -> Item {
    item(value)
}

type Tx<T> = mpsc::Sender<(u8, i32, T)>;

/// Records an `FfiOutcome<T>` (`T`: the C form of the call's return type).
unsafe extern "C" fn record<T: Copy + Default + 'static>(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: `state()` boxes one `Sender` per call and the callback fires once, so it owns
    // the box; each call site passes the instantiation matching the shim's outcome type.
    let tx = unsafe { Box::from_raw(state as *mut Tx<T>) };
    let o = unsafe { &*(outcome as *const FfiOutcome<T>) };
    // SAFETY: `value` is initialized when `is_ok == 1`.
    let value = if o.is_ok == 1 { unsafe { o.value.assume_init() } } else { T::default() };
    tx.send((o.is_ok, o.error().map_or(0, |e| e.code), value)).unwrap();
}

fn state<T>(tx: &Tx<T>) -> *mut c_void {
    Box::into_raw(Box::new(tx.clone())) as *mut c_void
}

fn main() {
    // SAFETY: every call below follows the shim ABI: live handles (released once through
    // the free export), out-pointers to local storage, callbacks whose state outlives them.
    unsafe {
        let (tx, rx) = mpsc::channel::<(u8, i32, usize)>();
        let wait = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (tx_i64, rx_i64) = mpsc::channel::<(u8, i32, i64)>();

        // Async constructor: success and error.
        __tfy_Item__open(5, std::ptr::null_mut(), state(&tx), record::<usize>);
        let (ok, _, five) = wait();
        assert_eq!(ok, 1);
        let five = five as *const c_void;
        __tfy_Item__open(-1, std::ptr::null_mut(), state(&tx), record::<usize>);
        let (ok, code, _) = wait();
        assert_eq!((ok, code), (0, CODE_ERROR));
        assert_eq!(LIVE.load(Ordering::SeqCst), 1);

        // Sync returns: `Self` from a method, an object from a free function.
        let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
        __tfy_Item__twice(five, out.as_mut_ptr());
        let ten = out.assume_init_read().value.assume_init();
        __tfy_fn__make(7, out.as_mut_ptr());
        let seven = out.assume_init_read().value.assume_init();
        assert_eq!(LIVE.load(Ordering::SeqCst), 3);

        // `Option<Arc<Self>>`: the same object, one more strong reference.
        let mut opt = MaybeUninit::<FfiOutcome<FfiOption<*const c_void>>>::uninit();
        __tfy_Item__shared(five, opt.as_mut_ptr());
        let opt = opt.assume_init().value.assume_init();
        assert_eq!(opt.has_value, 1);
        assert_eq!(opt.value.assume_init(), five);
        __tfy_free__Item(opt.value.assume_init());

        // `&T` / `Arc<T>` parameters.
        let mut sum = MaybeUninit::<FfiOutcome<i64>>::uninit();
        __tfy_Item__add(five, ten, sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 15);
        __tfy_Item__keep(five, seven, sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 2);
        __tfy_Item__add(five, std::ptr::null(), sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().is_ok, 0);

        // Async `&T`: the argument (and `self`) may be released right after the call starts.
        __tfy_Item__add_later(ten, seven, 20, std::ptr::null_mut(), state(&tx_i64), record::<i64>);
        __tfy_free__Item(seven);
        __tfy_free__Item(ten);
        assert_eq!(LIVE.load(Ordering::SeqCst), 3);
        let (ok, _, total) = rx_i64.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((ok, total), (1, 17));
        // The future dropped its clones before completing.
        assert_eq!(LIVE.load(Ordering::SeqCst), 1);

        // `Option<&Self>` / `Option<Arc<T>>`: null is `None`.
        __tfy_Item__add_maybe(five, five, sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 10);
        __tfy_Item__add_maybe(five, std::ptr::null(), sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 5);
        __tfy_Item__count_maybe(five, five, sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 2);
        __tfy_Item__count_maybe(five, std::ptr::null(), sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 0);

        // Async `Option<&T>`: cloned before the shim returns.
        let six = item(6);
        let six = Arc::into_raw(Arc::new(six)) as *const c_void;
        __tfy_Item__add_maybe_later(five, six, 20, std::ptr::null_mut(), state(&tx_i64), record::<i64>);
        __tfy_free__Item(six);
        assert_eq!(LIVE.load(Ordering::SeqCst), 2);
        let (ok, _, total) = rx_i64.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((ok, total), (1, 11));
        assert_eq!(LIVE.load(Ordering::SeqCst), 1);
        __tfy_Item__add_maybe_later(five, std::ptr::null(), 0, std::ptr::null_mut(), state(&tx_i64), record::<i64>);
        assert_eq!(rx_i64.recv_timeout(Duration::from_secs(5)).unwrap(), (1, 0, 5));

        // `Vec<Arc<Self>>`: one strong reference per slot; freeing the slice releases the slots
        // .NET did not take over (here: all but the zeroed first one).
        let mut copies = MaybeUninit::<FfiOutcome<FfiOwnedSlice<*const c_void>>>::uninit();
        __tfy_Item__copies(five, 3, copies.as_mut_ptr());
        let copies = copies.assume_init().value.assume_init();
        assert_eq!(copies.len, 3);
        let taken = copies.ptr.read();
        assert_eq!(taken, five);
        copies.ptr.write(std::ptr::null());
        (copies.drop_fn)(copies.ptr, copies.len, copies.cap);
        __tfy_Item__count_maybe(five, five, sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 3);
        __tfy_free__Item(taken);

        // Object arrays: each handle is borrowed for a sync call; a null one is an error.
        let handles = [five, five];
        let slice = |h: &[*const c_void]| FfiReadOnlySlice { ptr: h.as_ptr(), len: h.len() };
        __tfy_Item__sum_all(five, slice(&handles), sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 10);
        __tfy_Item__sum_all(five, slice(&[]), sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 0);
        let with_null = [five, std::ptr::null()];
        __tfy_Item__sum_all(five, slice(&with_null), sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().is_ok, 0);
        __tfy_Item__count_all(five, 1, slice(&handles), sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 2);
        __tfy_Item__count_all(five, 1, slice(&[]), sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 0);
        __tfy_Item__count_all(five, 0, slice(&[]), sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), -1);

        // Async `Vec<Arc<T>>`: cloned before the shim returns, so .NET may release them.
        let nine = Arc::into_raw(Arc::new(item(9))) as *const c_void;
        __tfy_Item__sum_later(five, slice(&[nine, nine]), 20, std::ptr::null_mut(), state(&tx_i64), record::<i64>);
        __tfy_free__Item(nine);
        assert_eq!(LIVE.load(Ordering::SeqCst), 2);
        assert_eq!(rx_i64.recv_timeout(Duration::from_secs(5)).unwrap(), (1, 0, 18));
        assert_eq!(LIVE.load(Ordering::SeqCst), 1);

        // `Option<Vec<Arc<Self>>>`: `None`, `Some` of none, and `Some` of handles (released with
        // the slice, as .NET takes none of them over here).
        let mut maybe = MaybeUninit::<FfiOutcome<FfiOption<FfiOwnedSlice<*const c_void>>>>::uninit();
        __tfy_Item__maybe_copies(five, -1, maybe.as_mut_ptr());
        assert_eq!(maybe.assume_init_read().value.assume_init().has_value, 0);
        for n in [0, 2] {
            __tfy_Item__maybe_copies(five, n, maybe.as_mut_ptr());
            let some = maybe.assume_init_read().value.assume_init();
            assert_eq!(some.has_value, 1);
            let copies = some.value.assume_init();
            assert_eq!(copies.len, n as usize);
            (copies.drop_fn)(copies.ptr, copies.len, copies.cap);
        }
        __tfy_Item__count_maybe(five, five, sum.as_mut_ptr());
        assert_eq!(sum.assume_init_read().value.assume_init(), 2);

        // A stream of new objects: each pull hands over one strong reference.
        let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
        __tfy_Item__children(five, 2, out.as_mut_ptr());
        let cursor = out.assume_init().value.assume_init() as *const FfiStreamCursor;
        for expected in 0..2 {
            taskferry_stream_next(cursor, state(&tx), record::<usize>);
            let (ok, _, child) = wait();
            assert_eq!(ok, 1);
            __tfy_Item__add(five, child as *const c_void, sum.as_mut_ptr());
            assert_eq!(sum.assume_init_read().value.assume_init(), 5 + expected);
            __tfy_free__Item(child as *const c_void);
        }
        taskferry_stream_next(cursor, state(&tx), record::<usize>);
        assert_eq!(wait().1, CODE_END_OF_STREAM);
        taskferry_stream_free(cursor);

        __tfy_free__Item(five);
        assert_eq!(LIVE.load(Ordering::SeqCst), 0);
    }
}
