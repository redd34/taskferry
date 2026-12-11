//! Records, enums, `Option`, `Vec<String>`, free functions, `#[taskferry(skip)]` and
//! `self: Arc<Self>` streams, called the way .NET calls them.

use std::ffi::c_void;
use std::mem::{offset_of, size_of, MaybeUninit};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc};

use futures::Stream;
use taskferry_core::memory::{CODE_END_OF_STREAM, CODE_ERROR};
use taskferry_core::stream_bridge::{taskferry_stream_free, taskferry_stream_next, FfiStreamCursor};
use taskferry_core::{FfiOption, FfiOutcome, FfiOwnedSlice, FfiReadOnlySlice, FfiString, RustResult};
use taskferry_macros::dotnet_export;

#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Tagged {
    pub tag: u8,
    pub at: Point,
}

#[dotnet_export]
#[repr(i16)]
#[derive(Debug, PartialEq)]
pub enum Level {
    Low = -2,
    Mid,
    High = 10,
}

#[dotnet_export]
pub struct Probe {
    pulls: AtomicU32,
}

#[dotnet_export]
impl Probe {
    pub fn new() -> Self {
        Probe { pulls: AtomicU32::new(0) }
    }

    pub fn shift(&self, p: Point, by: f64) -> Point {
        Point { x: p.x + by, y: p.y + by }
    }

    pub fn tag_x(&self, t: Tagged) -> f64 {
        t.at.x + f64::from(t.tag)
    }

    pub fn sum_x(&self, ps: &[Point]) -> f64 {
        ps.iter().map(|p| p.x).sum()
    }

    pub fn line(&self, n: u32) -> Vec<Point> {
        (0..n).map(|i| Point { x: f64::from(i), y: 0.0 }).collect()
    }

    pub fn raise(&self, l: Level) -> Level {
        match l {
            Level::Low => Level::Mid,
            _ => Level::High,
        }
    }

    pub fn half(&self, x: Option<i32>) -> Option<i32> {
        x.map(|v| v / 2)
    }

    pub fn name(&self, n: Option<String>) -> Option<String> {
        n.map(|n| format!("<{n}>"))
    }

    pub async fn level_async(&self, l: Option<Level>) -> Option<Level> {
        l
    }

    pub fn words(&self, s: &str) -> Vec<String> {
        s.split(' ').map(str::to_owned).collect()
    }

    /// Not exported: `&mut` parameters are unsupported, but skipped methods are left alone.
    #[taskferry(skip)]
    pub fn internal(&self, out: &mut Vec<u8>) {
        out.push(1);
    }

    /// The stream owns the object.
    pub fn counted(self: Arc<Self>, n: u32) -> impl Stream<Item = RustResult<u32>> {
        futures::stream::iter(0..n).map(move |i| {
            self.pulls.fetch_add(1, Ordering::SeqCst);
            Ok(i)
        })
    }
}

use futures::StreamExt;

#[dotnet_export]
pub fn answer() -> u32 {
    42
}

#[dotnet_export]
pub async fn add_async(a: i32, b: i32) -> i32 {
    a + b
}

type Seen<T> = (u8, i32, T);

unsafe extern "C" fn record_u32(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: `state()` boxes one Sender per call; outcomes here are FfiOutcome<u32>-shaped.
    let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<Seen<u32>>) };
    let o = unsafe { &*(outcome as *const FfiOutcome<u32>) };
    let v = if o.is_ok == 1 { unsafe { o.value.assume_init() } } else { 0 };
    let _ = tx.send((o.is_ok, o.error().map_or(0, |e| e.code), v));
}

unsafe extern "C" fn record_level(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: as above, for FfiOutcome<FfiOption<i16>>.
    let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<Seen<Option<i16>>>) };
    let o = unsafe { &*(outcome as *const FfiOutcome<FfiOption<i16>>) };
    let v = (o.is_ok == 1).then(|| unsafe { o.value.assume_init_ref() }).and_then(|opt| {
        (opt.has_value == 1).then(|| unsafe { opt.value.assume_init() })
    });
    let _ = tx.send((o.is_ok, o.error().map_or(0, |e| e.code), v));
}

fn state<T>(tx: &mpsc::Sender<T>) -> *mut c_void {
    Box::into_raw(Box::new(tx.clone())) as *mut c_void
}

fn bytes(s: &str) -> FfiReadOnlySlice<u8> {
    FfiReadOnlySlice { ptr: s.as_ptr(), len: s.len() }
}

unsafe fn text(s: &FfiString) -> String {
    // SAFETY: caller passes a live UTF-8 buffer.
    String::from_utf8(unsafe { std::slice::from_raw_parts(s.ptr, s.len) }.to_vec()).unwrap()
}

fn main() {
    // SAFETY: every call follows the shim ABI (live handle, valid slices, out-pointers
    // to local storage, callbacks whose state outlives them).
    unsafe {
        let layout = std::slice::from_raw_parts(__tfy_layout__Tagged(), 3);
        assert_eq!(layout, [size_of::<Tagged>(), offset_of!(Tagged, tag), offset_of!(Tagged, at)]);
        assert_eq!(layout, [24, 0, 8]);

        let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
        __tfy_Probe__new(out.as_mut_ptr());
        let this = out.assume_init().value.assume_init();

        let mut out = MaybeUninit::<FfiOutcome<Point>>::uninit();
        __tfy_Probe__shift(this, MaybeUninit::new(Point { x: 1.0, y: 2.0 }), 0.5, out.as_mut_ptr());
        assert_eq!(out.assume_init().value.assume_init(), Point { x: 1.5, y: 2.5 });

        let mut out = MaybeUninit::<FfiOutcome<f64>>::uninit();
        __tfy_Probe__tag_x(this, MaybeUninit::new(Tagged { tag: 3, at: Point { x: 1.0, y: 0.0 } }), out.as_mut_ptr());
        assert_eq!(out.assume_init().value.assume_init(), 4.0);

        let pts = [Point { x: 1.0, y: 0.0 }, Point { x: 2.0, y: 0.0 }];
        let mut out = MaybeUninit::<FfiOutcome<f64>>::uninit();
        __tfy_Probe__sum_x(this, FfiReadOnlySlice { ptr: pts.as_ptr(), len: 2 }, out.as_mut_ptr());
        assert_eq!(out.assume_init().value.assume_init(), 3.0);

        let mut out = MaybeUninit::<FfiOutcome<FfiOwnedSlice<Point>>>::uninit();
        __tfy_Probe__line(this, 3, out.as_mut_ptr());
        let line = out.assume_init().value.assume_init();
        assert_eq!(std::slice::from_raw_parts(line.ptr, line.len)[2], Point { x: 2.0, y: 0.0 });
        (line.drop_fn)(line.ptr, line.len, line.cap);

        // Enums: valid values convert, out-of-range ones are an error (not UB).
        let raise = |v: i16| {
            let mut out = MaybeUninit::<FfiOutcome<i16>>::uninit();
            __tfy_Probe__raise(this, v, out.as_mut_ptr());
            let o = out.assume_init();
            (o.is_ok, o.error().map_or(0, |e| e.code), if o.is_ok == 1 { o.value.assume_init() } else { 0 })
        };
        assert_eq!(raise(-2), (1, 0, -1));
        assert_eq!(raise(-1), (1, 0, 10));
        assert_eq!(raise(3), (0, CODE_ERROR, 0));

        let half = |some: u8, v: i32| {
            let mut out = MaybeUninit::<FfiOutcome<FfiOption<i32>>>::uninit();
            __tfy_Probe__half(this, some, v, out.as_mut_ptr());
            let o = out.assume_init().value.assume_init();
            (o.has_value == 1).then(|| o.value.assume_init())
        };
        assert_eq!(half(1, 9), Some(4));
        assert_eq!(half(0, 9), None);

        let mut out = MaybeUninit::<FfiOutcome<FfiOption<FfiString>>>::uninit();
        __tfy_Probe__name(this, 1, bytes("ab"), out.as_mut_ptr());
        let name = out.assume_init().value.assume_init();
        assert_eq!(name.has_value, 1);
        assert_eq!(text(name.value.assume_init_ref()), "<ab>");
        let mut out = MaybeUninit::<FfiOutcome<FfiOption<FfiString>>>::uninit();
        // A null slice with `has_value == 0` is never read.
        __tfy_Probe__name(this, 0, FfiReadOnlySlice { ptr: std::ptr::null(), len: 7 }, out.as_mut_ptr());
        let o = out.assume_init();
        assert_eq!((o.is_ok, o.value.assume_init().has_value), (1, 0));

        let (tx, rx) = mpsc::channel::<Seen<Option<i16>>>();
        __tfy_Probe__level_async(this, 1, 10, std::ptr::null_mut(), state(&tx), record_level);
        assert_eq!(rx.recv().unwrap(), (1, 0, Some(10)));
        __tfy_Probe__level_async(this, 0, 99, std::ptr::null_mut(), state(&tx), record_level);
        assert_eq!(rx.recv().unwrap(), (1, 0, None));
        __tfy_Probe__level_async(this, 1, 99, std::ptr::null_mut(), state(&tx), record_level);
        assert_eq!(rx.recv().unwrap().1, CODE_ERROR);

        let mut out = MaybeUninit::<FfiOutcome<FfiOwnedSlice<FfiString>>>::uninit();
        __tfy_Probe__words(this, bytes("a bc"), out.as_mut_ptr());
        let words = out.assume_init().value.assume_init();
        let items = std::slice::from_raw_parts(words.ptr, words.len);
        assert_eq!(items.iter().map(|s| text(s)).collect::<Vec<_>>(), ["a", "bc"]);
        (words.drop_fn)(words.ptr, words.len, words.cap);

        // `self: Arc<Self>` stream: keeps working after .NET released its handle.
        let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
        __tfy_Probe__counted(this, 3, out.as_mut_ptr());
        let cursor = out.assume_init().value.assume_init() as *const FfiStreamCursor;
        __tfy_free__Probe(this);
        let (tx, rx) = mpsc::channel::<Seen<u32>>();
        for expected in 0..3 {
            taskferry_stream_next(cursor, state(&tx), record_u32);
            assert_eq!(rx.recv().unwrap().2, expected);
        }
        taskferry_stream_next(cursor, state(&tx), record_u32);
        assert_eq!(rx.recv().unwrap().1, CODE_END_OF_STREAM);
        taskferry_stream_free(cursor);

        let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
        __tfy_fn__answer(out.as_mut_ptr());
        assert_eq!(out.assume_init().value.assume_init(), 42);
        __tfy_fn__add_async(2, 3, std::ptr::null_mut(), state(&tx), record_u32);
        assert_eq!(rx.recv().unwrap(), (1, 0, 5));
    }
}
