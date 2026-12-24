//! Runtime behaviour of generated shims, called the way .NET calls them.
//! (Shims are called through the macro's hash-free `__tfy_<Struct>__<fn>` aliases.)

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures::Stream;
use taskferry_core::memory::{CODE_CANCELLED, CODE_END_OF_STREAM, CODE_ERROR};
use taskferry_core::runtime::{taskferry_cancel_cell_cancel, taskferry_cancel_cell_release};
use taskferry_core::stream_bridge::{taskferry_stream_next, FfiStreamCursor};
use taskferry_core::{FfiOutcome, FfiReadOnlySlice, RustResult};
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Probe {
    name: String,
}

#[dotnet_export]
impl Probe {
    pub fn new() -> Self {
        Probe { name: "probe".into() }
    }

    pub fn sum(&self, xs: &[u32]) -> u32 {
        xs.iter().sum()
    }

    pub async fn sum_async(&self, xs: &[u32]) -> u32 {
        xs.iter().sum()
    }

    /// `None` counts as 1000 (`xs`) or 100 (`s`), so it differs from an empty argument.
    pub fn optional(&self, xs: Option<&[u32]>, s: Option<&str>) -> u32 {
        xs.map_or(1000, |xs| xs.iter().sum()) + s.map_or(100, |s| s.len() as u32)
    }

    pub async fn optional_async(&self, xs: Option<&[u32]>, s: Option<&str>) -> u32 {
        tokio::task::yield_now().await;
        self.optional(xs, s)
    }

    #[taskferry(blocking)]
    pub async fn optional_blocking(&self, xs: Option<&[u32]>, s: Option<&str>) -> u32 {
        self.optional(xs, s)
    }

    /// A sync body may spawn onto Tokio.
    pub fn spawned(&self) -> u32 {
        let (tx, rx) = mpsc::channel();
        tokio::spawn(async move { tx.send(5).unwrap() });
        rx.recv().unwrap()
    }

    /// The mpsc producer pattern: the stream-open method spawns its producer.
    pub fn produce(&self, n: u32) -> impl Stream<Item = RustResult<u32>> {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tokio::spawn(async move {
            for i in 0..n {
                if tx.send(Ok(i)).await.is_err() {
                    break;
                }
            }
        });
        futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) })
    }

    /// The error borrows from the object.
    pub async fn borrowed_error(&self) -> Result<u32, &str> {
        Err(&self.name)
    }

    /// CPU-bound body on the blocking pool.
    #[taskferry(blocking)]
    pub async fn crunch(&self, xs: &[u32], millis: u64) -> RustResult<u32> {
        std::thread::sleep(Duration::from_millis(millis));
        Ok(xs.iter().sum())
    }
}

type Seen = (u8, i32, u32, String);

fn seen(o: &FfiOutcome<u32>) -> Seen {
    let msg = match o.error() {
        // SAFETY: an error message is a live UTF-8 buffer owned by the outcome (leaked here).
        Some(e) if !e.message.ptr.is_null() => String::from_utf8_lossy(unsafe {
            std::slice::from_raw_parts(e.message.ptr, e.message.len)
        })
        .into_owned(),
        _ => String::new(),
    };
    // SAFETY: `value` is initialized when `is_ok == 1`.
    let value = if o.is_ok == 1 { unsafe { o.value.assume_init() } } else { 0 };
    (o.is_ok, o.error().map_or(0, |e| e.code), value, msg)
}

unsafe extern "C" fn record(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: `state()` boxes one `Sender` per call and the callback fires once,
    // so it owns the box (like .NET freeing its GCHandle); every call in this
    // file resolves an `FfiOutcome<u32>`.
    let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<Seen>) };
    let _ = tx.send(seen(unsafe { &*(outcome as *const FfiOutcome<u32>) }));
}

fn state(tx: &mpsc::Sender<Seen>) -> *mut c_void {
    Box::into_raw(Box::new(tx.clone())) as *mut c_void
}

fn main() {
    // SAFETY: every call below follows the shim ABI: live handle, valid slices,
    // out-pointers to local storage, and callbacks whose state outlives them.
    unsafe {
        let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
        __tfy_Probe__new(out.as_mut_ptr());
        let this = out.assume_init().value.assume_init();

        let words = [1u32, 2, 3, 4];
        let aligned = FfiReadOnlySlice { ptr: words.as_ptr(), len: 3 };
        let empty = FfiReadOnlySlice::<u32> { ptr: std::ptr::null(), len: 0 };
        // What C# `MemoryMarshal.Cast<byte, uint>(bytes[1..])` produces.
        let misaligned = FfiReadOnlySlice { ptr: (words.as_ptr() as *const u8).add(1) as *const u32, len: 2 };

        let sync = |s: FfiReadOnlySlice<u32>| {
            let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
            __tfy_Probe__sum(this, s, out.as_mut_ptr());
            seen(&out.assume_init())
        };
        // Misaligned input (32-bit .NET can produce it for 8-byte-aligned elements) is read
        // through an aligned copy: same values as an unaligned read of those bytes.
        let bytes = std::slice::from_raw_parts(words.as_ptr() as *const u8, 16);
        let expected: u32 = (0..2)
            .map(|i| u32::from_ne_bytes(bytes[1 + i * 4..5 + i * 4].try_into().unwrap()))
            .fold(0u32, u32::wrapping_add);
        assert_eq!(sync(aligned).2, 6);
        assert_eq!(sync(empty), (1, 0, 0, String::new()));
        assert_eq!(sync(misaligned), (1, 0, expected, String::new()));

        let (tx, rx) = mpsc::channel::<Seen>();
        __tfy_Probe__sum_async(this, aligned, std::ptr::null_mut(), state(&tx), record);
        assert_eq!(rx.recv().unwrap().2, 6);
        __tfy_Probe__sum_async(this, misaligned, std::ptr::null_mut(), state(&tx), record);
        assert_eq!(rx.recv().unwrap(), (1, 0, expected, String::new()));
        __tfy_Probe__borrowed_error(this, std::ptr::null_mut(), state(&tx), record);
        assert_eq!(rx.recv().unwrap(), (0, CODE_ERROR, 0, "probe".into()));

        // `Option<&[T]>` / `Option<&str>`: only the flag says `None`, whatever the pointer is.
        let text = FfiReadOnlySlice { ptr: "ab".as_ptr(), len: 2 };
        let no_text = FfiReadOnlySlice::<u8> { ptr: std::ptr::null(), len: 0 };
        let garbage = FfiReadOnlySlice::<u32> { ptr: std::ptr::null(), len: 7 };
        let bad_text = FfiReadOnlySlice { ptr: b"\xFF".as_ptr(), len: 1 };
        for (xs, s, expected) in [
            ((1, aligned), (1, text), Ok(8)),
            ((1, empty), (1, no_text), Ok(0)),
            ((0, empty), (0, no_text), Ok(1100)),
            ((0, garbage), (1, text), Ok(1002)),
            ((1, misaligned), (0, bad_text), Ok(expected.wrapping_add(100))),
            ((1, garbage), (0, no_text), Err(CODE_ERROR)),
            ((0, empty), (1, bad_text), Err(CODE_ERROR)),
        ] {
            let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
            __tfy_Probe__optional(this, xs.0, xs.1, s.0, s.1, out.as_mut_ptr());
            let sync = seen(&out.assume_init());
            __tfy_Probe__optional_async(this, xs.0, xs.1, s.0, s.1, std::ptr::null_mut(), state(&tx), record);
            let borrowed = rx.recv().unwrap();
            __tfy_Probe__optional_blocking(this, xs.0, xs.1, s.0, s.1, std::ptr::null_mut(), state(&tx), record);
            let copied = rx.recv().unwrap();
            for (ok, code, value, _) in [sync, borrowed, copied] {
                assert_eq!(if ok == 1 { Ok(value) } else { Err(code) }, expected);
            }
        }

        let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
        __tfy_Probe__spawned(this, out.as_mut_ptr());
        assert_eq!(seen(&out.assume_init()), (1, 0, 5, String::new()));

        let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
        __tfy_Probe__produce(this, 3, out.as_mut_ptr());
        let out = out.assume_init();
        assert_eq!(out.is_ok, 1, "stream open failed");
        let cursor = out.value.assume_init() as *const FfiStreamCursor;
        for expected in 0..3 {
            taskferry_stream_next(cursor, state(&tx), record);
            assert_eq!(rx.recv().unwrap().2, expected);
        }
        taskferry_stream_next(cursor, state(&tx), record);
        assert_eq!(rx.recv().unwrap().1, CODE_END_OF_STREAM);

        __tfy_Probe__crunch(this, aligned, 1, std::ptr::null_mut(), state(&tx), record);
        assert_eq!(rx.recv().unwrap().2, 6);

        // Cancellation resolves promptly although the blocking body keeps running.
        let mut cell = std::ptr::null();
        let start = Instant::now();
        __tfy_Probe__crunch(this, aligned, 3_000, &mut cell, state(&tx), record);
        assert!(!cell.is_null(), "shim did not hand out a cancel cell");
        taskferry_cancel_cell_cancel(cell);
        assert_eq!(rx.recv().unwrap().1, CODE_CANCELLED);
        assert!(start.elapsed() < Duration::from_secs(1));
        taskferry_cancel_cell_release(cell);
    }
}
