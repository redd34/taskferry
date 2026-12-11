//! Callbacks, string-array parameters and enums in records / slices, called the way .NET
//! calls them (a `Sink` stands in for the delegate's GCHandle).

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex};

use taskferry_core::callback::FfiTuple2;
use taskferry_core::memory::CODE_ERROR;
use taskferry_core::{Callback, FfiOutcome, FfiOwnedSlice, FfiReadOnlySlice, RustResult};
use taskferry_macros::dotnet_export;

#[dotnet_export]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Color {
    Red = 1,
    Green = 2,
}

#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pixel {
    pub x: u32,
    pub color: Color,
}

#[dotnet_export]
pub struct Probe {
    kept: Mutex<Option<Callback<u32>>>,
}

#[dotnet_export]
impl Probe {
    pub fn new() -> Self {
        Probe {
            kept: Mutex::new(None),
        }
    }

    pub fn count(&self, n: u32, cb: Callback<u32>) {
        (0..n).for_each(|i| cb.call(i));
    }

    pub fn keep(&self, cb: Callback<u32>) {
        *self.kept.lock().unwrap() = Some(cb);
    }

    pub fn labelled(&self, cb: Callback<(Color, String)>) {
        cb.call((Color::Green, "go".to_owned()));
    }

    pub fn fails(&self, bad: Color, cb: Callback<u32>) -> RustResult<u32> {
        cb.call(bad as u32);
        Ok(0)
    }

    pub async fn later_async(&self, cb: Callback<u32>) -> u32 {
        tokio::task::yield_now().await;
        cb.call(9);
        9
    }

    pub fn join(&self, parts: &[&str]) -> String {
        parts.join("+")
    }

    pub async fn join_async(&self, parts: &[&str], more: Vec<String>) -> String {
        tokio::task::yield_now().await;
        format!("{}|{}", parts.join("+"), more.join("+"))
    }

    pub fn reds(&self, ps: &[Pixel]) -> u32 {
        ps.iter().filter(|p| p.color == Color::Red).count() as u32
    }

    pub fn colors(&self, cs: Vec<Color>) -> Vec<Color> {
        cs.into_iter().rev().collect()
    }

    pub fn recolor(&self, p: Pixel) -> Pixel {
        Pixel {
            color: Color::Green,
            ..p
        }
    }
}

#[derive(Default)]
struct Sink {
    sum: AtomicU32,
    labels: Mutex<Vec<String>>,
    released: AtomicUsize,
}

unsafe extern "C" fn add(state: *mut c_void, args: *const c_void) {
    // SAFETY: state is a leaked `Sink`, args a `u32` (the `Callback<u32>` shape).
    let (sink, v) = unsafe { (&*(state as *const Sink), *(args as *const u32)) };
    sink.sum.fetch_add(v, Ordering::SeqCst);
}

unsafe extern "C" fn label(state: *mut c_void, args: *const c_void) {
    // SAFETY: state is a leaked `Sink`; args is `(Color, String)`'s FFI form.
    let (sink, t) = unsafe {
        (
            &*(state as *const Sink),
            &*(args as *const FfiTuple2<Color, FfiReadOnlySlice<u8>>),
        )
    };
    // SAFETY: the string is borrowed for the duration of the call.
    let text = unsafe { t.1.borrow_str(&()) }.unwrap();
    sink.labels
        .lock()
        .unwrap()
        .push(format!("{:?}:{text}", t.0));
}

unsafe extern "C" fn release(state: *mut c_void) {
    // SAFETY: state is a leaked `Sink`.
    unsafe { &*(state as *const Sink) }
        .released
        .fetch_add(1, Ordering::SeqCst);
}

unsafe extern "C" fn record_u32(state: *mut c_void, outcome: *const c_void) {
    // SAFETY: `state` is one boxed Sender; the outcome is FfiOutcome<u32>-shaped.
    let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<u32>) };
    let o = unsafe { &*(outcome as *const FfiOutcome<u32>) };
    let _ = tx.send(unsafe { o.value.assume_init() });
}

unsafe extern "C" fn record_string(state: *mut c_void, outcome: *const c_void) {
    // SAFETY (all blocks below): `state` is one boxed Sender; the outcome is a successful
    // FfiOutcome<FfiString>, whose UTF-8 buffer is read once and then freed exactly once.
    let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<String>) };
    let o = unsafe { &*(outcome as *const FfiOutcome<FfiOwnedSlice<u8>>) };
    let s = unsafe { o.value.assume_init_ref() };
    let text = String::from_utf8(unsafe { std::slice::from_raw_parts(s.ptr, s.len) }.to_vec()).unwrap();
    unsafe { (s.drop_fn)(s.ptr, s.len, s.cap) };
    let _ = tx.send(text);
}

fn strs(items: &[&str]) -> Vec<FfiReadOnlySlice<u8>> {
    items
        .iter()
        .map(|s| FfiReadOnlySlice {
            ptr: s.as_ptr(),
            len: s.len(),
        })
        .collect()
}

fn main() {
    let sink: &'static Sink = Box::leak(Box::default());
    let state = sink as *const Sink as *mut c_void;
    let released = || sink.released.load(Ordering::SeqCst);

    // SAFETY: every call follows the shim ABI (live handle, valid slices, out-pointers to local
    // storage, callback state that outlives every call).
    unsafe {
        let mut out = MaybeUninit::<FfiOutcome<*const c_void>>::uninit();
        __tfy_Probe__new(out.as_mut_ptr());
        let this = out.assume_init().value.assume_init();

        // Called inline, released when the call returns.
        let mut out = MaybeUninit::<FfiOutcome<u8>>::uninit();
        __tfy_Probe__count(this, 5, state, add, release, out.as_mut_ptr());
        assert_eq!(sink.sum.load(Ordering::SeqCst), 10);
        assert_eq!(released(), 1);

        // Kept: released only when the object is freed.
        __tfy_Probe__keep(this, state, add, release, out.as_mut_ptr());
        assert_eq!(released(), 1);

        __tfy_Probe__labelled(this, state, label, release, out.as_mut_ptr());
        assert_eq!(*sink.labels.lock().unwrap(), ["Green:go"]);
        assert_eq!(released(), 2);

        // An invalid enum before the callback: the call fails, the callback is still released.
        let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
        __tfy_Probe__fails(this, 7, state, add, release, out.as_mut_ptr());
        assert_eq!(out.assume_init().error().unwrap().code, CODE_ERROR);
        assert_eq!(released(), 3);

        let (tx, rx) = mpsc::channel::<u32>();
        let st = Box::into_raw(Box::new(tx)) as *mut c_void;
        __tfy_Probe__later_async(this, state, add, release, std::ptr::null_mut(), st, record_u32);
        assert_eq!(rx.recv().unwrap(), 9);
        assert_eq!(sink.sum.load(Ordering::SeqCst), 19);
        assert_eq!(released(), 4);

        // String arrays.
        let parts = strs(&["a", "", "ç"]);
        let mut out = MaybeUninit::<FfiOutcome<FfiOwnedSlice<u8>>>::uninit();
        __tfy_Probe__join(this, FfiReadOnlySlice { ptr: parts.as_ptr(), len: 3 }, out.as_mut_ptr());
        let joined = out.assume_init().value.assume_init();
        assert_eq!(std::slice::from_raw_parts(joined.ptr, joined.len), "a++ç".as_bytes());
        (joined.drop_fn)(joined.ptr, joined.len, joined.cap);

        let (tx, rx) = mpsc::channel::<String>();
        let st = Box::into_raw(Box::new(tx)) as *mut c_void;
        let more = strs(&["x", "y"]);
        __tfy_Probe__join_async(
            this,
            FfiReadOnlySlice { ptr: parts.as_ptr(), len: 2 },
            FfiReadOnlySlice { ptr: more.as_ptr(), len: 2 },
            std::ptr::null_mut(),
            st,
            record_string,
        );
        // The shim copied the strings before returning: they may go away now.
        drop((parts, more));
        assert_eq!(rx.recv().unwrap(), "a+|x+y");

        // Enums in records and slices, validated in place.
        let pixels = [Pixel { x: 1, color: Color::Red }, Pixel { x: 2, color: Color::Green }];
        let mut out = MaybeUninit::<FfiOutcome<u32>>::uninit();
        __tfy_Probe__reds(this, FfiReadOnlySlice { ptr: pixels.as_ptr(), len: 2 }, out.as_mut_ptr());
        assert_eq!(out.assume_init().value.assume_init(), 1);

        let raw: [u8; 3] = [1, 2, 9];
        let mut out = MaybeUninit::<FfiOutcome<FfiOwnedSlice<Color>>>::uninit();
        __tfy_Probe__colors(this, FfiReadOnlySlice { ptr: raw.as_ptr().cast::<Color>(), len: 2 }, out.as_mut_ptr());
        let colors = out.assume_init().value.assume_init();
        assert_eq!(std::slice::from_raw_parts(colors.ptr, colors.len), [Color::Green, Color::Red]);
        (colors.drop_fn)(colors.ptr, colors.len, colors.cap);
        let mut out = MaybeUninit::<FfiOutcome<FfiOwnedSlice<Color>>>::uninit();
        __tfy_Probe__colors(this, FfiReadOnlySlice { ptr: raw.as_ptr().cast::<Color>(), len: 3 }, out.as_mut_ptr());
        assert_eq!(out.assume_init().error().unwrap().code, CODE_ERROR);

        // A record by value whose enum field is out of range is an error, not UB.
        let mut bad = MaybeUninit::<Pixel>::zeroed();
        bad.as_mut_ptr().cast::<u32>().write(5);
        let mut out = MaybeUninit::<FfiOutcome<Pixel>>::uninit();
        __tfy_Probe__recolor(this, bad, out.as_mut_ptr());
        assert_eq!(out.assume_init().error().unwrap().code, CODE_ERROR);
        let mut out = MaybeUninit::<FfiOutcome<Pixel>>::uninit();
        __tfy_Probe__recolor(this, MaybeUninit::new(pixels[0]), out.as_mut_ptr());
        assert_eq!(out.assume_init().value.assume_init(), Pixel { x: 1, color: Color::Green });

        __tfy_free__Probe(this);
        assert_eq!(released(), 5);
    }
}
