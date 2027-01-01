//! How shims reach the state behind the handle of a `#[dotnet_export]` opaque struct.
//!
//! * A plain struct's handle is `Arc::into_raw(Arc<T>)` ([`FfiObject`]): `&self` borrows it
//!   directly, without a lock.
//! * A `#[dotnet_export(mutable)]` struct's handle is `Arc::into_raw(Arc<Mutex<T>>)`
//!   ([`FfiMutable`], a Tokio mutex). Every method call, `&self` or `&mut self`, holds the lock
//!   for its whole duration; an async call holds it across its awaits.
//!
//! [`FfiReceiver`] lets an impl block's `&self` shims work for both kinds without knowing
//! which one the struct is (the struct's and the impl's `#[dotnet_export]` cannot see each
//! other); `&mut self` shims require [`FfiMutable`].
//!
//! A synchronous call waits for the lock by parking its thread (never Tokio's `blocking_lock`,
//! which panics inside the runtime context that .NET threads stay in; a Tokio worker hands its
//! other work over first). A synchronous call that would wait for a lock held by a method running
//! further up its own thread's stack (a callback invoked from a method that calls back into the
//! same object) fails with an error instead of deadlocking. Async calls queue for the lock (fairly, in call order).

use std::cell::RefCell;
use std::ffi::c_void;
use std::future::Future;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::{pin, Pin};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use pin_project_lite::pin_project;
use tokio::sync::{Mutex, MutexGuard, OwnedMutexGuard};

use crate::memory::{FfiObject, RustError, RustResult};

/// `#[dotnet_export(mutable)]` opaque structs: their handles are
/// `Arc::into_raw(Arc<tokio::sync::Mutex<Self>>)`.
///
/// # Safety
/// Only implemented by `#[dotnet_export(mutable)]`, whose generated `free` export releases a
/// handle with `Arc::<Mutex<Self>>::from_raw`.
#[diagnostic::on_unimplemented(
    message = "`&mut self` methods need `#[dotnet_export(mutable)]` on the struct `{Self}`",
    label = "`{Self}` is not a mutable exported struct",
    note = "`#[dotnet_export(mutable)]` keeps the struct behind a lock that every exported method takes; or keep `&self` and use interior mutability"
)]
pub unsafe trait FfiMutable: Send + 'static {}

/// Every `#[dotnet_export]` opaque struct: [`Shared`] for plain ones, [`Locked`] for
/// `mutable` ones.
///
/// # Safety
/// Only implemented by `#[dotnet_export]`: every handle of `Self` is
/// `Arc::into_raw(Arc<<Self::Access as Access<Self>>::Cell>)`.
#[diagnostic::on_unimplemented(
    message = "`#[dotnet_export] impl` needs `{Self}` to be an exported object",
    label = "not a #[dotnet_export] struct (without #[repr(C)] or `data`)",
    note = "records and `data` structs are copied to .NET and cannot have exported methods; use exported free functions that take them"
)]
pub unsafe trait FfiReceiver: Sized + 'static {
    type Access: Access<Self>;
}

/// Plain structs: the handle is the object itself.
pub enum Shared {}

/// `mutable` structs: the handle is a Tokio mutex around the object.
pub enum Locked {}

/// How a receiver kind reaches `&T`. Used through [`FfiReceiver`] by generated shims.
pub trait Access<T> {
    /// What the handle's `Arc` holds.
    type Cell: Send + Sync + 'static;
    /// `&self` of a synchronous call.
    type Ref<'a>: Deref<Target = T>
    where
        T: 'a;
    /// `&self` of an async call, owned by its future.
    type Owned: Deref<Target = T> + Send + 'static;
    /// The method's future while it runs with [`Access::Owned`].
    type Running<F: Future>: Future<Output = F::Output>;

    fn wrap(value: T) -> Self::Cell;

    /// # Safety
    /// `handle` must be a live handle of `T`, kept alive for `'a`.
    unsafe fn borrow<'a>(scope: &'a (), handle: *const c_void) -> RustResult<Self::Ref<'a>>;

    /// A new strong reference to the handle's cell.
    ///
    /// # Safety
    /// `handle` must be a live handle of `T` for the duration of this call.
    unsafe fn clone(handle: *const c_void) -> Arc<Self::Cell>;

    fn lock(cell: Arc<Self::Cell>) -> impl Future<Output = Self::Owned> + Send + 'static;

    fn run<F: Future>(owned: &Self::Owned, fut: F) -> Self::Running<F>;
}

impl<T: FfiObject> Access<T> for Shared {
    type Cell = T;
    type Ref<'a> = &'a T;
    type Owned = Arc<T>;
    type Running<F: Future> = F;

    fn wrap(value: T) -> T {
        value
    }

    #[allow(clippy::needless_lifetimes)] // explicit on purpose: the lifetime is the point
    unsafe fn borrow<'a>(_scope: &'a (), handle: *const c_void) -> RustResult<&'a T> {
        // SAFETY: a handle of a plain object is `Arc::into_raw(Arc<T>)` (`FfiReceiver`
        // contract), alive for `'a` (caller contract).
        Ok(unsafe { &*(handle as *const T) })
    }

    unsafe fn clone(handle: *const c_void) -> Arc<T> {
        // SAFETY: a live `Arc<T>` allocation (contracts above): take one more strong count and
        // adopt it, leaving .NET's own reference untouched.
        unsafe {
            Arc::increment_strong_count(handle as *const T);
            Arc::from_raw(handle as *const T)
        }
    }

    fn lock(cell: Arc<T>) -> impl Future<Output = Arc<T>> + Send + 'static {
        std::future::ready(cell)
    }

    fn run<F: Future>(_owned: &Arc<T>, fut: F) -> F {
        fut
    }
}

impl<T: Send + 'static> Access<T> for Locked {
    type Cell = Mutex<T>;
    type Ref<'a> = Held<MutexGuard<'a, T>>;
    type Owned = OwnedMutexGuard<T>;
    type Running<F: Future> = Running<F>;

    fn wrap(value: T) -> Mutex<T> {
        Mutex::new(value)
    }

    unsafe fn borrow<'a>(
        _scope: &'a (),
        handle: *const c_void,
    ) -> RustResult<Held<MutexGuard<'a, T>>> {
        // SAFETY: a handle of a mutable object is `Arc::into_raw(Arc<Mutex<T>>)`
        // (`FfiReceiver` contract), alive for `'a` (caller contract).
        lock_sync(unsafe { &*(handle as *const Mutex<T>) })
    }

    unsafe fn clone(handle: *const c_void) -> Arc<Mutex<T>> {
        // SAFETY: as for `Shared::clone`, with the handle's actual type.
        unsafe {
            Arc::increment_strong_count(handle as *const Mutex<T>);
            Arc::from_raw(handle as *const Mutex<T>)
        }
    }

    fn lock(cell: Arc<Mutex<T>>) -> impl Future<Output = OwnedMutexGuard<T>> + Send + 'static {
        cell.lock_owned()
    }

    fn run<F: Future>(owned: &OwnedMutexGuard<T>, fut: F) -> Running<F> {
        Running::new(lock_key(owned), fut)
    }
}

type AccessOf<T> = <T as FfiReceiver>::Access;
type CellOf<T> = <AccessOf<T> as Access<T>>::Cell;

/// The handle of a new object (constructors, objects returned by value).
pub fn into_handle<T: FfiReceiver>(value: T) -> *const c_void {
    Arc::into_raw(Arc::new(AccessOf::<T>::wrap(value))) as *const c_void
}

/// Releases a handle (the generated `free` export).
///
/// # Safety
/// `handle` must be a handle of `T`; .NET's reference to it is released.
pub unsafe fn release<T: FfiReceiver>(handle: *const c_void) {
    // SAFETY: `Arc::into_raw(Arc<CellOf<T>>)` (`FfiReceiver` contract) whose reference the
    // caller gives up.
    drop(unsafe { Arc::from_raw(handle as *const CellOf<T>) });
}

/// `&self` of a synchronous call (locks a `mutable` object for the call).
///
/// # Safety
/// `handle` must be a live handle of `T`, kept alive for `'a`.
pub unsafe fn borrow_self<'a, T: FfiReceiver>(
    scope: &'a (),
    handle: *const c_void,
) -> RustResult<<AccessOf<T> as Access<T>>::Ref<'a>> {
    // SAFETY: caller contract.
    unsafe { AccessOf::<T>::borrow(scope, handle) }
}

/// `&self` of an async call: a strong reference taken in the shim, before .NET may dispose.
///
/// # Safety
/// `handle` must be a live handle of `T` for the duration of this call.
pub unsafe fn clone_self<T: FfiReceiver>(handle: *const c_void) -> Arc<CellOf<T>> {
    // SAFETY: caller contract.
    unsafe { AccessOf::<T>::clone(handle) }
}

/// Waits for the object (a `mutable` one's lock) inside an async call.
pub fn lock_self<T: FfiReceiver>(
    cell: Arc<CellOf<T>>,
) -> impl Future<Output = <AccessOf<T> as Access<T>>::Owned> + Send + 'static {
    AccessOf::<T>::lock(cell)
}

/// Runs an async `&self` method's future with the object locked by `owned`.
pub fn run_self<T: FfiReceiver, F: Future>(
    owned: &<AccessOf<T> as Access<T>>::Owned,
    fut: F,
) -> <AccessOf<T> as Access<T>>::Running<F> {
    AccessOf::<T>::run(owned, fut)
}

/// `&mut self` of a synchronous call.
///
/// # Safety
/// `handle` must be a live handle of `T`, kept alive for `'a`.
pub unsafe fn borrow_mut<'a, T: FfiMutable>(
    _scope: &'a (),
    handle: *const c_void,
) -> RustResult<Held<MutexGuard<'a, T>>> {
    // SAFETY: a `FfiMutable` handle is `Arc::into_raw(Arc<Mutex<T>>)`, alive for `'a`
    // (caller contract).
    lock_sync(unsafe { &*(handle as *const Mutex<T>) })
}

/// `&mut self` of an async call: a strong reference taken in the shim.
///
/// # Safety
/// `handle` must be a live handle of `T` for the duration of this call.
pub unsafe fn clone_mut<T: FfiMutable>(handle: *const c_void) -> Arc<Mutex<T>> {
    // SAFETY: caller contract; `Locked::clone` takes the handle as an `Arc<Mutex<T>>`, which a
    // `FfiMutable` handle is.
    unsafe { <Locked as Access<T>>::clone(handle) }
}

/// Identifies a lock in this thread's list of locks held by running methods.
pub fn lock_key<T>(guard: &OwnedMutexGuard<T>) -> usize {
    Arc::as_ptr(OwnedMutexGuard::mutex(guard)).addr()
}

/// A synchronous call's lock guard. While it lives, its thread runs a method of the object.
pub struct Held<G> {
    guard: G,
    _running: Mark,
}

impl<G: Deref> Deref for Held<G> {
    type Target = G::Target;
    fn deref(&self) -> &G::Target {
        &self.guard
    }
}

impl<G: DerefMut> DerefMut for Held<G> {
    fn deref_mut(&mut self) -> &mut G::Target {
        &mut self.guard
    }
}

pin_project! {
    /// An async method's future holding its object's lock: marked as running on the polling
    /// thread for the duration of each poll, and while a cancelled one is dropped (it can only
    /// re-enter the object from there).
    pub struct Running<F> {
        key: usize,
        // `None` only while dropping.
        #[pin]
        fut: Option<F>,
    }

    impl<F> PinnedDrop for Running<F> {
        fn drop(this: Pin<&mut Self>) {
            let mut this = this.project();
            let _running = Mark::enter(*this.key);
            this.fut.set(None);
        }
    }
}

impl<F> Running<F> {
    pub fn new(key: usize, fut: F) -> Self {
        Running {
            key,
            fut: Some(fut),
        }
    }
}

impl<F: Future> Future for Running<F> {
    type Output = F::Output;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let this = self.project();
        let _running = Mark::enter(*this.key);
        let fut = this.fut.as_pin_mut().expect("polled while dropping");
        fut.poll(cx)
    }
}

thread_local! {
    /// Locks whose holder is running on this thread (a method body, or a poll or drop of one).
    static RUNNING: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// One entry in [`RUNNING`], removed on drop (also on unwind). Not `Send`: it belongs to the
/// thread whose list it is in.
struct Mark {
    key: usize,
    _thread: PhantomData<*const ()>,
}

impl Mark {
    fn enter(key: usize) -> Mark {
        RUNNING.with(|r| r.borrow_mut().push(key));
        Mark {
            key,
            _thread: PhantomData,
        }
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        // `try_with`: nothing to remove once the thread's list is gone.
        let _ = RUNNING.try_with(|r| {
            let mut r = r.borrow_mut();
            if let Some(i) = r.iter().rposition(|k| *k == self.key) {
                r.remove(i);
            }
        });
    }
}

fn lock_sync<T>(lock: &Mutex<T>) -> RustResult<Held<MutexGuard<'_, T>>> {
    let key = (lock as *const Mutex<T>).addr();
    if RUNNING.with(|r| r.borrow().contains(&key)) {
        return Err(RustError::new(format!(
            "re-entrant call into a `{}`: a method of this object is running further up this thread's stack (a callback calling back into its own object) and holds its lock",
            std::any::type_name::<T>()
        )));
    }
    let guard = match lock.try_lock() {
        Ok(guard) => guard,
        Err(_) => wait(lock.lock()),
    };
    Ok(Held {
        guard,
        _running: Mark::enter(key),
    })
}

/// Blocks the thread until `fut` is ready. A Tokio worker first hands its queued tasks, and
/// the timers if it drives them, to another thread: the call holding the lock may need them.
fn wait<F: Future>(fut: F) -> F::Output {
    // Unconstrained: on a Tokio worker an exhausted coop budget would keep the acquire
    // pending forever, since the budget only resets when the task yields.
    let mut fut = pin!(tokio::task::unconstrained(fut));
    // `block_in_place` panics, before it runs the closure, in a current-thread runtime or a
    // `LocalSet` of the user's, and Tokio cannot be asked beforehand (a shim runs inside
    // taskferry's own context, whatever is around it). Exported async calls do not run on
    // such a thread, so it can simply block.
    let blocked = catch_unwind(AssertUnwindSafe(|| {
        tokio::task::block_in_place(|| block_on(fut.as_mut()))
    }));
    blocked.unwrap_or_else(|_| block_on(fut))
}

/// Parks the thread until `fut` is ready. Unlike Tokio's `blocking_lock` this works inside a
/// runtime context, and unlike `futures::executor::block_on` inside another executor's
/// `block_on` (a `#[taskferry(blocking)]` body).
fn block_on<F: Future>(fut: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut fut = pin!(fut);
    loop {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::runtime;
    use std::sync::mpsc;
    use std::time::Duration;

    struct Plain(u32);
    // SAFETY: test-only; handles below are `Arc::into_raw(Arc<Plain>)`.
    unsafe impl FfiObject for Plain {}
    // SAFETY: as above.
    unsafe impl FfiReceiver for Plain {
        type Access = Shared;
    }

    struct Counter(Vec<u32>);
    // SAFETY: test-only; handles below are `Arc::into_raw(Arc<Mutex<Counter>>)`.
    unsafe impl FfiMutable for Counter {}
    // SAFETY: as above.
    unsafe impl FfiReceiver for Counter {
        type Access = Locked;
    }

    fn poll_once<F: Future>(fut: Pin<&mut F>) -> Poll<F::Output> {
        fut.poll(&mut Context::from_waker(futures::task::noop_waker_ref()))
    }

    #[test]
    fn plain_handles_borrow_clone_and_release_without_a_lock() {
        let handle = into_handle(Plain(7));
        let scope = ();
        // SAFETY: `handle` is alive until `release` below.
        unsafe {
            assert_eq!(borrow_self::<Plain>(&scope, handle).unwrap().0, 7);
            let cell = clone_self::<Plain>(handle);
            let owned = lock_self::<Plain>(cell);
            let owned = block_on(owned);
            assert_eq!(
                block_on(run_self::<Plain, _>(&owned, async { owned.0 + 1 })),
                8
            );
            release::<Plain>(handle);
            assert_eq!(Arc::strong_count(&owned), 1);
        }
    }

    #[test]
    fn sync_calls_lock_and_mutate() {
        let handle = into_handle(Counter(Vec::new()));
        let scope = ();
        // SAFETY: `handle` is alive until `release` below.
        unsafe {
            borrow_mut::<Counter>(&scope, handle).unwrap().0.push(1);
            borrow_mut::<Counter>(&scope, handle).unwrap().0.push(2);
            assert_eq!(borrow_self::<Counter>(&scope, handle).unwrap().0, [1, 2]);
            release::<Counter>(handle);
        }
    }

    #[test]
    fn a_reentrant_sync_call_fails_instead_of_deadlocking() {
        let handle = into_handle(Counter(Vec::new()));
        let other = into_handle(Counter(Vec::new()));
        let scope = ();
        // SAFETY: both handles are alive until `release` below.
        unsafe {
            let outer = borrow_mut::<Counter>(&scope, handle).unwrap();
            let e = borrow_self::<Counter>(&scope, handle).err().unwrap();
            assert!(e.message.contains("re-entrant"), "{}", e.message);
            assert!(borrow_mut::<Counter>(&scope, handle).is_err());
            // Another object is not re-entrancy.
            borrow_mut::<Counter>(&scope, other).unwrap().0.push(1);
            drop(outer);
            borrow_mut::<Counter>(&scope, handle).unwrap().0.push(2);
            assert_eq!(borrow_self::<Counter>(&scope, handle).unwrap().0, [2]);
            release::<Counter>(handle);
            release::<Counter>(other);
        }
    }

    #[test]
    fn async_holders_are_running_only_while_polled() {
        let handle = into_handle(Counter(Vec::new()));
        let scope = ();
        // SAFETY: `handle` is alive until `release` below; `cell` holds its own reference.
        unsafe {
            let cell = clone_mut::<Counter>(handle);
            let mut guard = block_on(cell.lock_owned());
            let key = lock_key(&guard);
            // While polled, the holder's thread cannot re-enter the object.
            let inner = Running::new(
                key,
                std::future::poll_fn(|_| Poll::Ready(borrow_self::<Counter>(&scope, handle).err())),
            );
            assert!(block_on(inner).is_some());
            // Between polls another thread waits for the lock instead of failing.
            struct SendPtr(*const c_void);
            // SAFETY: test-only; the pointee is a `Mutex`, shared across threads by design.
            unsafe impl Send for SendPtr {}
            let ptr = SendPtr(handle);
            let (tx, rx) = mpsc::channel();
            let waiter = std::thread::spawn(move || {
                let handle = { ptr }.0;
                let scope = ();
                // SAFETY (inside the test's `unsafe` block): the test keeps `handle` alive until
                // this thread is joined.
                let mut c = borrow_mut::<Counter>(&scope, handle).unwrap();
                c.0.push(2);
                tx.send(()).unwrap();
            });
            assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
            guard.0.push(1);
            drop(guard);
            rx.recv().unwrap();
            waiter.join().unwrap();
            assert_eq!(borrow_self::<Counter>(&scope, handle).unwrap().0, [1, 2]);
            release::<Counter>(handle);
        }
    }

    #[test]
    fn async_calls_queue_for_the_lock() {
        let handle = into_handle(Counter(Vec::new()));
        let scope = ();
        // SAFETY: `handle` is alive until `release` below.
        unsafe {
            let held = borrow_mut::<Counter>(&scope, handle).unwrap();
            let mut waiting = pin!(lock_self::<Counter>(clone_self::<Counter>(handle)));
            assert!(poll_once(waiting.as_mut()).is_pending());
            drop(held);
            let Poll::Ready(mut owned) = poll_once(waiting.as_mut()) else {
                panic!("lock not granted after release")
            };
            owned.0.push(3);
            drop(owned);
            assert_eq!(borrow_self::<Counter>(&scope, handle).unwrap().0, [3]);
            release::<Counter>(handle);
        }
    }

    /// A handle that test tasks on other threads use.
    #[derive(Clone, Copy)]
    struct Shareable(*const c_void);
    // SAFETY: test-only; the pointee is a `Mutex<Counter>`, shared across threads by design.
    unsafe impl Send for Shareable {}
    unsafe impl Sync for Shareable {}

    impl Shareable {
        fn new() -> Self {
            // Never released: a failing test may leave a thread that still uses it.
            Shareable(into_handle(Counter(Vec::new())))
        }

        /// A sync call, as a .NET callback makes it.
        fn push(self, value: u32) -> RustResult<()> {
            let _context = crate::runtime::enter();
            crate::panic::catch(|| {
                let scope = ();
                // SAFETY: the handle is never released.
                unsafe { borrow_mut::<Counter>(&scope, self.0) }.map(|mut c| c.0.push(value))
            })?
        }

        fn lock(self) -> impl Future<Output = OwnedMutexGuard<Counter>> + Send + 'static {
            // SAFETY: the handle is never released.
            unsafe { clone_mut::<Counter>(self.0) }.lock_owned()
        }
    }

    const TIMEOUT: Duration = Duration::from_secs(10);

    /// No other worker can step in for the one that waits. Leaked: dropping it would wait for a
    /// worker that a failing test leaves blocked.
    fn one_worker() -> &'static tokio::runtime::Runtime {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        Box::leak(Box::new(
            builder.worker_threads(1).enable_time().build().unwrap(),
        ))
    }

    #[test]
    fn a_sync_call_waiting_on_a_worker_hands_over_its_queued_tasks() {
        let (object, runtime) = (Shareable::new(), one_worker());
        let held = block_on(object.lock());
        let (queued_tx, queued) = mpsc::channel();
        runtime.spawn(async move {
            let mut lock = pin!(object.lock());
            let mut counter = std::future::poll_fn(|cx| {
                let poll = lock.as_mut().poll(cx);
                let _ = queued_tx.send(());
                poll
            })
            .await;
            counter.0.push(1);
        });
        queued.recv().unwrap();
        // Let that poll return, so that the task is idle when it is woken.
        std::thread::sleep(Duration::from_millis(50));
        let (tx, rx) = mpsc::channel();
        runtime.spawn(async move {
            // Grants the lock to the async call, whose task is queued on this worker.
            drop(held);
            tx.send(object.push(2).is_ok()).unwrap();
        });
        assert_eq!(rx.recv_timeout(TIMEOUT), Ok(true));
        assert_eq!(block_on(object.lock()).0, [1, 2]);
    }

    #[test]
    fn a_sync_call_waiting_on_a_worker_hands_over_the_timers() {
        let (object, runtime) = (Shareable::new(), one_worker());
        let (tx, rx) = mpsc::channel();
        runtime.spawn(async move {
            let _counter = object.lock().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        });
        runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            tx.send(object.push(1).is_ok()).unwrap();
        });
        assert_eq!(rx.recv_timeout(TIMEOUT), Ok(true));
    }

    #[test]
    fn a_sync_call_waits_where_tokio_forbids_blocking() {
        let current_thread = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let object = Shareable::new();
        for in_local_set in [false, true] {
            let (held_tx, held) = mpsc::channel();
            std::thread::spawn(move || {
                let counter = block_on(object.lock());
                held_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(50));
                drop(counter);
            });
            held.recv().unwrap();
            let call = async move { object.push(1) };
            let result = if in_local_set {
                runtime().block_on(tokio::task::LocalSet::new().run_until(call))
            } else {
                current_thread.block_on(call)
            };
            assert_eq!(result.map_err(|e| e.message), Ok(()));
        }
    }

    #[test]
    fn dropping_an_async_holder_counts_as_running_it() {
        struct OnDrop(Shareable, mpsc::Sender<bool>);
        impl Drop for OnDrop {
            fn drop(&mut self) {
                let _ = self.1.send(self.0.push(1).is_err());
            }
        }
        let object = Shareable::new();
        let (tx, rx) = mpsc::channel();
        // On its own thread: without the mark the sync call would wait for itself forever.
        std::thread::spawn(move || {
            let guard = block_on(object.lock());
            let on_drop = OnDrop(object, tx);
            let mut method = Box::pin(Running::new(lock_key(&guard), async move {
                let _on_drop = on_drop;
                std::future::pending::<()>().await
            }));
            assert!(poll_once(method.as_mut()).is_pending());
            drop(method);
            drop(guard);
        });
        assert_eq!(rx.recv_timeout(TIMEOUT), Ok(true));
    }
}
