//! Exported objects returned from and passed to shims, and async constructors, called the
//! way .NET calls them.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use taskferry_core::memory::CODE_ERROR;
use taskferry_core::{FfiOption, FfiOutcome, RustError, RustResult};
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

        __tfy_free__Item(five);
        assert_eq!(LIVE.load(Ordering::SeqCst), 0);
    }
}
