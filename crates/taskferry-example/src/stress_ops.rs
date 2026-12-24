//! Deliberate panics, delays, large buffers and cancellations for the .NET torture tests.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures::{stream, Stream, StreamExt};
use taskferry_core::{RustError, RustResult};
use taskferry_macros::dotnet_export;
use tokio::sync::watch;

/// Increments `counter` when dropped while still armed.
struct DropCounter {
    counter: Arc<AtomicU64>,
    armed: bool,
}

impl Drop for DropCounter {
    fn drop(&mut self) {
        if self.armed {
            self.counter.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Increments a counter on creation and decrements it on drop (completed or aborted).
struct InFlight(Arc<AtomicU64>);

impl InFlight {
    fn enter(counter: &Arc<AtomicU64>) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Stress and diagnostics operations used by the verification suite.
#[dotnet_export]
#[derive(Default)]
pub struct StressOps {
    stream_drops: Arc<AtomicU64>,
    aborted: Arc<AtomicU64>,
    started: Arc<AtomicU64>,
    stream_waiting: Arc<AtomicU64>,
    last_buffer: AtomicUsize,
}

impl StressOps {
    fn xor(&self, data: &[u8]) -> Vec<u8> {
        let out: Vec<u8> = data.iter().map(|b| b ^ 0xFF).collect();
        self.last_buffer
            .store(out.as_ptr() as usize, Ordering::SeqCst);
        out
    }

    fn drop_counter(&self) -> DropCounter {
        DropCounter {
            counter: self.stream_drops.clone(),
            armed: true,
        }
    }
}

#[dotnet_export]
impl StressOps {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&self, a: i32, b: i32) -> i32 {
        a.wrapping_add(b)
    }

    /// Regression: a parameter named like `SafeHandle.handle` must not shadow the object pointer.
    pub fn echo(&self, handle: i32) -> i32 {
        handle
    }

    /// Regression: a parameter named like the generated `cancellationToken` must not clash.
    pub async fn echo_async(&self, cancellation_token: u32) -> u32 {
        cancellation_token
    }

    pub fn negate(&self, value: bool) -> bool {
        !value
    }

    pub fn greet(&self, name: &str) -> String {
        format!("Hello, {name}!")
    }

    /// Always panics synchronously.
    pub fn panic_sync(&self) -> u32 {
        panic!("sync boom")
    }

    /// Panics mid-await on a Tokio worker.
    pub async fn panic_async(&self) -> RustResult<u32> {
        tokio::time::sleep(Duration::from_millis(5)).await;
        panic!("boom")
    }

    /// Fails with the given message.
    pub async fn fail_async(&self, message: String) -> RustResult<u32> {
        Err(RustError::new(message))
    }

    /// Sleeps for `millis`, then returns it. Cancellation is counted by `aborted_count`.
    pub async fn delay_async(&self, millis: u64) -> u64 {
        self.started.fetch_add(1, Ordering::SeqCst);
        let mut aborted = DropCounter {
            counter: self.aborted.clone(),
            armed: true,
        };
        tokio::time::sleep(Duration::from_millis(millis)).await;
        aborted.armed = false;
        millis
    }

    /// Number of `delay_async` futures dropped before completing.
    pub fn aborted_count(&self) -> u64 {
        self.aborted.load(Ordering::SeqCst)
    }

    /// Number of `delay_async` bodies that started running.
    pub fn started_count(&self) -> u64 {
        self.started.load(Ordering::SeqCst)
    }

    /// Does nothing (per-call overhead benchmark).
    pub fn noop(&self) {}

    /// Does nothing on Tokio (per-call async overhead benchmark).
    pub async fn noop_async(&self) {}

    /// Address Rust sees for `data` (zero-copy input verification).
    pub fn slice_addr(&self, data: &[u8]) -> usize {
        data.as_ptr() as usize
    }

    /// Returns `data` with every byte XOR 0xFF.
    pub fn transform(&self, data: &[u8]) -> Vec<u8> {
        self.xor(data)
    }

    /// Async variant of `transform`, executed on Tokio.
    pub async fn transform_async(&self, data: &[u8]) -> Vec<u8> {
        tokio::task::yield_now().await;
        self.xor(data)
    }

    /// Address of the buffer most recently returned by `transform*` (zero-copy output verification).
    pub fn last_buffer_addr(&self) -> usize {
        self.last_buffer.load(Ordering::SeqCst)
    }

    /// Yields `0..count`.
    pub fn count_stream(&self, count: u32) -> impl Stream<Item = RustResult<u32>> {
        let guard = self.drop_counter();
        stream::iter(0..count).map(move |i| {
            let _ = &guard;
            Ok(i)
        })
    }

    /// Infinite stream yielding one counter value every `interval_ms`.
    pub fn tick_stream(&self, interval_ms: u64) -> impl Stream<Item = RustResult<u64>> {
        let guard = self.drop_counter();
        stream::unfold(0u64, move |i| async move {
            tokio::time::sleep(Duration::from_millis(interval_ms)).await;
            Some((Ok(i), i + 1))
        })
        .map(move |item| {
            let _ = &guard;
            item
        })
    }

    /// Yields `0..fast` immediately, then one item per `slow_ms`. While it sleeps for an item,
    /// `stream_waiting` is 1, so a test can tell that a pull is pending inside Rust.
    pub fn slow_stream(&self, fast: u32, slow_ms: u64) -> impl Stream<Item = RustResult<u32>> {
        let guard = self.drop_counter();
        let waiting = self.stream_waiting.clone();
        stream::unfold(0u32, move |i| {
            let waiting = waiting.clone();
            async move {
                if i >= fast {
                    let _pending = InFlight::enter(&waiting);
                    tokio::time::sleep(Duration::from_millis(slow_ms)).await;
                }
                Some((Ok(i), i + 1))
            }
        })
        .map(move |item| {
            let _ = &guard;
            item
        })
    }

    /// Number of `slow_stream` pulls currently sleeping inside Rust.
    pub fn stream_waiting(&self) -> u64 {
        self.stream_waiting.load(Ordering::SeqCst)
    }

    /// Yields 0, 1 and then an error.
    pub fn failing_stream(&self) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(vec![Ok(0), Ok(1), Err(RustError::new("stream failed"))])
    }

    /// Number of `count_stream` / `tick_stream` / `slow_stream` streams dropped so far.
    pub fn stream_drops(&self) -> u64 {
        self.stream_drops.load(Ordering::SeqCst)
    }
}

/// Panics when dropped: disposing it, and freeing or cancelling its streams, must not abort
/// the process (teardown runs under `guarded_drop`).
#[dotnet_export]
pub struct DropBomb;

impl Drop for DropBomb {
    fn drop(&mut self) {
        panic!("drop boom");
    }
}

#[dotnet_export]
impl DropBomb {
    pub fn new() -> Self {
        DropBomb
    }

    pub fn ping(&self) -> u32 {
        7
    }

    /// Yields 0, then waits forever; dropping the stream panics.
    pub fn pending_stream(&self) -> impl Stream<Item = RustResult<u32>> {
        let bomb = DropBomb;
        stream::iter([Ok(0)])
            .chain(stream::pending())
            .map(move |item| {
                let _ = &bomb;
                item
            })
    }
}

static GATE_DROPS: AtomicU64 = AtomicU64::new(0);

/// Bumped by [`Gate::open_all`]; opens every gate created before the bump.
fn open_all_epoch() -> &'static watch::Sender<u64> {
    static EPOCH: OnceLock<watch::Sender<u64>> = OnceLock::new();
    EPOCH.get_or_init(|| watch::channel(0).0)
}

/// A Rust-side barrier: async calls park on it until [`Gate::open`], so a test can hold
/// thousands of calls (and their pinned inputs) in flight at the same time.
#[dotnet_export]
pub struct Gate {
    open: watch::Sender<bool>,
    epoch: u64,
    in_flight: Arc<AtomicU64>,
}

impl Drop for Gate {
    fn drop(&mut self) {
        GATE_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

impl Gate {
    async fn wait_open(&self) {
        let mut own = self.open.subscribe();
        let mut all = open_all_epoch().subscribe();
        // Both senders outlive this future (one in `self`, one static), so neither wait can fail.
        tokio::select! {
            _ = own.wait_for(|open| *open) => {}
            _ = all.wait_for(|epoch| *epoch > self.epoch) => {}
        }
    }
}

#[dotnet_export]
impl Gate {
    pub fn new() -> Self {
        Self {
            open: watch::channel(false).0,
            epoch: *open_all_epoch().borrow(),
            in_flight: Arc::default(),
        }
    }

    /// Releases every parked call (and all later ones).
    pub fn open(&self) {
        self.open.send_replace(true);
    }

    /// Opens every gate that exists now, including ones whose .NET handle is already disposed.
    pub fn open_all() {
        open_all_epoch().send_modify(|epoch| *epoch += 1);
    }

    /// Calls currently running on Tokio (parked or computing).
    pub fn in_flight(&self) -> u64 {
        self.in_flight.load(Ordering::SeqCst)
    }

    /// Number of `Gate` values dropped in this process.
    pub fn drops() -> u64 {
        GATE_DROPS.load(Ordering::SeqCst)
    }

    /// FNV-1a 64 of `len || data`, read from the pinned input only after the gate opens.
    pub async fn checksum_when_open(&self, data: &[u8]) -> u64 {
        let _in_flight = InFlight::enter(&self.in_flight);
        self.wait_open().await;
        fnv1a(data)
    }

    /// Address Rust reads `data` at, observed after the gate opens.
    pub async fn addr_when_open(&self, data: &[u8]) -> u64 {
        let _in_flight = InFlight::enter(&self.in_flight);
        self.wait_open().await;
        data.as_ptr() as u64
    }

    /// `text`, `data` and the address Rust reads `data` at, observed after the gate opens.
    pub async fn describe_when_open(&self, text: Option<&str>, data: Option<&[u8]>) -> String {
        let _in_flight = InFlight::enter(&self.in_flight);
        self.wait_open().await;
        let addr = data.map(|d| d.as_ptr() as usize);
        format!("{text:?} {data:?} {addr:?}")
    }
}

fn fnv1a(data: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in (data.len() as u64).to_le_bytes().iter().chain(data) {
        hash = (hash ^ b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

// --- Hand-written exports: the baselines for `FfiBenchmarks` -------------------------------

/// Counts every byte the cdylib allocates, so benchmarks can report native allocations.
struct CountingAlloc;

/// One counter per cache line, each thread adding to its own stripe: a single shared counter
/// is a contended cache line that serialises every allocation across threads (it made the
/// rayon-parallel `encode_batch` slower than a sequential loop).
#[repr(align(128))]
struct Stripe(AtomicU64);

const STRIPES: usize = 64;
static ALLOCATED_BYTES: [Stripe; STRIPES] = [const { Stripe(AtomicU64::new(0)) }; STRIPES];
static NEXT_STRIPE: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    // Const-initialised `Cell` without a destructor: no allocation and usable during teardown.
    static STRIPE: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

fn count_allocated(bytes: usize) {
    let stripe = STRIPE
        .try_with(|s| {
            if s.get() == usize::MAX {
                s.set(NEXT_STRIPE.fetch_add(1, Ordering::Relaxed) % STRIPES);
            }
            s.get()
        })
        .unwrap_or(0);
    ALLOCATED_BYTES[stripe]
        .0
        .fetch_add(bytes as u64, Ordering::Relaxed);
}

// SAFETY: forwards every call to `System` unchanged; only adds a relaxed counter update.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_allocated(layout.size());
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` was allocated by `System` (via this allocator) with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count_allocated(new_size);
        // SAFETY: the caller upholds `GlobalAlloc::realloc`'s contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// Total bytes ever allocated by this library.
#[no_mangle]
pub extern "C" fn taskferry_bench_allocated_bytes() -> u64 {
    ALLOCATED_BYTES
        .iter()
        .map(|s| s.0.load(Ordering::Relaxed))
        .sum()
}

/// Does nothing: raw P/Invoke overhead.
#[no_mangle]
pub extern "C" fn taskferry_bench_noop() {}

/// Writes `input[i] ^ 0xFF` into the caller's `output` (pinned span in, caller-provided span out).
///
/// # Safety
/// `input` and `output` are valid for `len` bytes (or `len == 0`) and do not overlap.
#[no_mangle]
pub unsafe extern "C" fn taskferry_bench_xor_into(input: *const u8, output: *mut u8, len: usize) {
    if len == 0 {
        return;
    }
    // SAFETY: caller contract: both pointers are valid for `len` bytes and disjoint.
    let (input, output) = unsafe {
        (
            std::slice::from_raw_parts(input, len),
            std::slice::from_raw_parts_mut(output, len),
        )
    };
    for (o, i) in output.iter_mut().zip(input) {
        *o = i ^ 0xFF;
    }
}

/// Returns a new Rust buffer of `len` bytes holding `input[i] ^ 0xFF`; free it with
/// `taskferry_bench_free`. The classic "native returns a buffer, caller copies it" shape.
///
/// # Safety
/// `input` is valid for `len` bytes (or `len == 0`).
#[no_mangle]
pub unsafe extern "C" fn taskferry_bench_xor_alloc(input: *const u8, len: usize) -> *mut u8 {
    let input = if len == 0 {
        &[][..]
    } else {
        // SAFETY: caller contract.
        unsafe { std::slice::from_raw_parts(input, len) }
    };
    let out: Box<[u8]> = input.iter().map(|b| b ^ 0xFF).collect();
    Box::into_raw(out) as *mut u8
}

/// Frees a buffer returned by `taskferry_bench_xor_alloc`.
///
/// # Safety
/// `ptr`/`len` come from one `taskferry_bench_xor_alloc` call and are freed exactly once.
#[no_mangle]
pub unsafe extern "C" fn taskferry_bench_free(ptr: *mut u8, len: usize) {
    // SAFETY: caller contract: reconstructs the exact `Box<[u8]>` leaked above.
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
}
