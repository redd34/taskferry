//! Panic containment: no unwind ever crosses `extern "C"`.
//!
//! Panics inside exported bodies are caught and reported to .NET as `RustFfiException`, with
//! the panic location and (on request) a backtrace. A panic hook, installed on the first
//! exported call (or by [`install_panic_hook`]), records both while a taskferry shim is
//! running on the panicking thread, and keeps the default `thread '..' panicked at ..` line
//! off stderr for those panics (set `TASKFERRY_PANIC_STDERR=1` to keep printing it). Panics
//! outside shims go to the hook that was installed before, unchanged.
//!
//! Backtraces are captured when [`set_backtrace_capture`] says so (until
//! [`reset_backtrace_capture`]); otherwise when
//! `TASKFERRY_BACKTRACE` is set (`0` disables); otherwise as `std::backtrace::Backtrace::capture`
//! decides (`RUST_LIB_BACKTRACE` / `RUST_BACKTRACE`). The same setting decides whether a failed .NET
//! callback brings its stack trace ([`CallbackError::stack_trace`](crate::CallbackError::stack_trace)).

use std::any::Any;
use std::backtrace::{Backtrace, BacktraceStatus};
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Once, OnceLock};
use std::task::Poll;

use crate::memory::{FfiOutcome, IntoFfi, RustError, RustResult};

pub fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

// ---------------------------------------------------------------- hook

/// What the hook recorded for the last panic inside a shim on this thread.
struct Captured {
    location: Option<String>,
    backtrace: Option<String>,
}

thread_local! {
    /// Number of `catch` frames on this thread (> 0: a taskferry shim is running).
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    static CAPTURED: RefCell<Option<Captured>> = const { RefCell::new(None) };
}

const UNSET: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;
static BACKTRACE: AtomicU8 = AtomicU8::new(UNSET);

/// `Some(true)` when the variable is set to anything but empty or `0`.
fn env_flag(name: &str) -> Option<bool> {
    std::env::var_os(name).map(|v| !v.is_empty() && v != "0")
}

/// Overrides the environment: `true` captures a backtrace for every caught panic (and the .NET stack
/// trace of every failed callback), `false` never.
pub fn set_backtrace_capture(enabled: bool) {
    BACKTRACE.store(if enabled { ON } else { OFF }, Ordering::Relaxed);
}

/// [`set_backtrace_capture`] for .NET (`RustLibrary.SetBacktraceCapture`).
#[no_mangle]
pub extern "C" fn taskferry_set_backtrace_capture(enabled: u8) {
    set_backtrace_capture(enabled != 0);
}

/// Undoes [`set_backtrace_capture`]: capture follows the environment again
/// (`TASKFERRY_BACKTRACE`, then `RUST_LIB_BACKTRACE` / `RUST_BACKTRACE`).
pub fn reset_backtrace_capture() {
    BACKTRACE.store(UNSET, Ordering::Relaxed);
}

/// [`reset_backtrace_capture`] for .NET (`RustLibrary.ResetBacktraceCapture`).
#[no_mangle]
pub extern "C" fn taskferry_reset_backtrace_capture() {
    reset_backtrace_capture();
}

/// Whether backtraces are captured now (see the module docs). Cheap: the environment is read once.
pub(crate) fn backtrace_wanted() -> bool {
    static ENV: OnceLock<bool> = OnceLock::new();
    match BACKTRACE.load(Ordering::Relaxed) {
        ON => true,
        OFF => false,
        _ => *ENV.get_or_init(|| {
            env_flag("TASKFERRY_BACKTRACE")
                .unwrap_or_else(|| Backtrace::capture().status() != BacktraceStatus::Disabled)
        }),
    }
}

fn capture_backtrace() -> Option<String> {
    if !backtrace_wanted() {
        return None;
    }
    let backtrace = Backtrace::force_capture();
    (backtrace.status() == BacktraceStatus::Captured).then(|| backtrace.to_string())
}

fn print_to_stderr() -> bool {
    static PRINT: OnceLock<bool> = OnceLock::new();
    *PRINT.get_or_init(|| env_flag("TASKFERRY_PANIC_STDERR") == Some(true))
}

fn in_shim() -> bool {
    DEPTH.try_with(|d| d.get() > 0).unwrap_or(false)
}

/// Installs the taskferry panic hook once per process, chained to the hook installed before
/// it. Every exported call runs this before its own body. A hook installed afterwards replaces
/// taskferry's, and calling this again does not bring it back: such a hook must call the one that
/// `std::panic::take_hook()` returned.
pub fn install_panic_hook() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if in_shim() {
                let captured = Captured {
                    location: info.location().map(|l| l.to_string()),
                    backtrace: capture_backtrace(),
                };
                let _ = CAPTURED.try_with(|c| {
                    if let Ok(mut c) = c.try_borrow_mut() {
                        *c = Some(captured);
                    }
                });
                if !print_to_stderr() {
                    return;
                }
            }
            previous(info);
        }));
    });
}

// ---------------------------------------------------------------- catching

/// Runs `f` as part of a taskferry shim: a panic becomes `RustError::panic` carrying the
/// location and backtrace the hook recorded.
pub fn catch<T>(f: impl FnOnce() -> T) -> Result<T, RustError> {
    install_panic_hook();
    DEPTH.with(|d| d.set(d.get() + 1));
    let result = catch_unwind(AssertUnwindSafe(f));
    let outermost = DEPTH.with(|d| {
        d.set(d.get() - 1);
        d.get() == 0
    });
    match result {
        Ok(value) => {
            if outermost {
                // Drop what a panic the body caught itself left behind.
                // `try_with`: this runs outside `catch_unwind`, possibly during thread-local
                // teardown, where `with` would panic across `extern "C"`.
                let _ = CAPTURED.try_with(RefCell::take);
            }
            Ok(value)
        }
        Err(payload) => {
            let mut error = RustError::panic(panic_message(payload));
            if let Some(captured) = CAPTURED.try_with(RefCell::take).ok().flatten() {
                error.location = captured.location;
                error.backtrace = captured.backtrace;
            }
            Err(error)
        }
    }
}

/// Awaits `fut`, running every poll under [`catch`].
pub async fn catch_future<F: Future>(fut: F) -> Result<F::Output, RustError> {
    let mut fut = pin!(fut);
    std::future::poll_fn(|cx| match catch(|| fut.as_mut().poll(cx)) {
        Ok(Poll::Pending) => Poll::Pending,
        Ok(Poll::Ready(value)) => Poll::Ready(Ok(value)),
        Err(e) => Poll::Ready(Err(e)),
    })
    .await
}

/// Runs a synchronous exported body, converting panics and errors to an outcome.
/// The body runs inside the Tokio context, so constructors, sync methods and
/// stream-open methods may `tokio::spawn` (e.g. an mpsc producer feeding a stream).
pub fn catch_sync<R: IntoFfi, F: FnOnce() -> RustResult<R>>(f: F) -> FfiOutcome<R::Ffi> {
    let _context = crate::runtime::enter();
    FfiOutcome::from_result(catch(f).and_then(|r| r))
}

/// Runs teardown code that may execute user `Drop` impls on a .NET thread:
/// inside the Tokio context (so drops may spawn) and with panics contained.
pub fn guarded_drop(f: impl FnOnce()) {
    let _context = crate::runtime::enter();
    if let Err(e) = catch(f) {
        let at = e.location.as_deref().unwrap_or("unknown location");
        eprintln!("taskferry: panic during drop at {at}: {}", e.message);
    }
}

/// Awaits `fut`, converting a panic at any poll into `RustError::panic`.
pub async fn catch_async<R>(fut: impl Future<Output = RustResult<R>>) -> RustResult<R> {
    catch_future(fut).await.and_then(|r| r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catch_sync_runs_inside_the_tokio_context() {
        let outcome = catch_sync(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            tokio::spawn(async move { tx.send(7u32).unwrap() });
            Ok(rx.recv().unwrap())
        });
        assert_eq!(
            (outcome.is_ok, unsafe { outcome.value.assume_init() }),
            (1, 7)
        );
    }

    #[test]
    fn catch_sync_converts_panics() {
        let outcome = catch_sync::<u32, _>(|| panic!("boom"));
        assert_eq!(outcome.error().unwrap().code, crate::memory::CODE_PANIC);
    }

    #[test]
    fn backtrace_capture_can_be_reset_to_the_environment_default() {
        set_backtrace_capture(true);
        assert_eq!(BACKTRACE.load(Ordering::Relaxed), ON);
        set_backtrace_capture(false);
        assert_eq!(BACKTRACE.load(Ordering::Relaxed), OFF);
        assert!(capture_backtrace().is_none());
        taskferry_reset_backtrace_capture();
        assert_eq!(BACKTRACE.load(Ordering::Relaxed), UNSET);
    }

    #[test]
    fn caught_panics_carry_their_location() {
        let line = line!() + 1;
        let e = catch(|| panic!("located")).unwrap_err();
        assert_eq!(e.message, "located");
        let location = e.location.expect("hook recorded no location");
        assert!(
            location.starts_with(&format!("{}:{line}:", file!())),
            "{location}"
        );

        let e = futures::executor::block_on(catch_async::<u32>(async {
            tokio::task::yield_now().await;
            panic!("async located")
        }))
        .unwrap_err();
        assert!(e.location.unwrap().starts_with(file!()));
    }

    #[test]
    fn a_panic_the_body_catches_itself_leaves_nothing_behind() {
        let r = catch(|| std::panic::catch_unwind(|| panic!("inner")).is_err());
        assert!(r.unwrap());
        assert!(CAPTURED.with(|c| c.borrow().is_none()));
    }

    /// Runs `child` in a child process (this test binary filtered to one ignored test) and
    /// returns its stderr.
    fn child_stderr(child: &str, env: &[(&str, &str)]) -> String {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            child,
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_remove("TASKFERRY_PANIC_STDERR")
        .env_remove("TASKFERRY_BACKTRACE")
        .env_remove("RUST_BACKTRACE")
        .env_remove("RUST_LIB_BACKTRACE")
        .env("TASKFERRY_HOOK_CHILD", "1");
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "child failed: {stderr}");
        stderr
    }

    /// Child of `hook_*` below: installs an application hook, then panics once inside a shim
    /// and once outside.
    #[test]
    #[ignore = "run as a child process by the hook_* tests"]
    fn hook_child() {
        // Replacing the process-wide hook would break the other tests of an in-process run.
        if std::env::var_os("TASKFERRY_HOOK_CHILD").is_none() {
            return;
        }
        std::panic::set_hook(Box::new(|info| {
            eprintln!(
                "APP HOOK: {}",
                info.payload().downcast_ref::<&str>().unwrap()
            )
        }));
        let e = catch(|| panic!("shim-panic")).unwrap_err();
        assert!(e.location.is_some());
        eprintln!(
            "BACKTRACE: {}",
            if e.backtrace.is_some() { "yes" } else { "no" }
        );
        assert!(std::panic::catch_unwind(|| panic!("app-panic")).is_err());
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "spawns a child process, which Miri's isolation forbids"
    )]
    fn hook_keeps_shim_panics_off_stderr_and_chains_app_panics() {
        let stderr = child_stderr("panic::tests::hook_child", &[]);
        assert!(!stderr.contains("shim-panic"), "{stderr}");
        assert!(stderr.contains("APP HOOK: app-panic"), "{stderr}");
        assert!(stderr.contains("BACKTRACE: no"), "{stderr}");
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "spawns a child process, which Miri's isolation forbids"
    )]
    fn hook_prints_shim_panics_when_asked_and_captures_backtraces() {
        let stderr = child_stderr(
            "panic::tests::hook_child",
            &[
                ("TASKFERRY_PANIC_STDERR", "1"),
                ("TASKFERRY_BACKTRACE", "1"),
            ],
        );
        assert!(stderr.contains("APP HOOK: shim-panic"), "{stderr}");
        assert!(stderr.contains("APP HOOK: app-panic"), "{stderr}");
        assert!(stderr.contains("BACKTRACE: yes"), "{stderr}");

        let stderr = child_stderr("panic::tests::hook_child", &[("RUST_BACKTRACE", "1")]);
        assert!(stderr.contains("BACKTRACE: yes"), "{stderr}");
        let stderr = child_stderr(
            "panic::tests::hook_child",
            &[("RUST_BACKTRACE", "1"), ("TASKFERRY_BACKTRACE", "0")],
        );
        assert!(stderr.contains("BACKTRACE: no"), "{stderr}");
    }
}
