//! Runtime configuration before the start. Integration tests run in their own process, so this
//! file sees a runtime nobody has started yet; it holds a single test to keep the order fixed.

use taskferry_core::runtime::{
    configure, runtime, taskferry_runtime_configure, RuntimeAlreadyStarted,
    CONFIGURE_ALREADY_STARTED, CONFIGURE_INVALID, CONFIGURE_OK,
};

fn configure_ffi(workers: usize, name: &[u8]) -> i32 {
    // SAFETY: `name` is readable for `name.len()` bytes during the call.
    unsafe { taskferry_runtime_configure(workers, 0, 0, name.as_ptr(), name.len()) }
}

#[test]
fn configure_applies_before_start_and_fails_after() {
    // Rejected input changes nothing.
    assert_eq!(configure_ffi(7, &[0xFF]), CONFIGURE_INVALID);
    // SAFETY: a null name with a length is rejected before it is read.
    assert_eq!(
        unsafe { taskferry_runtime_configure(7, 0, 0, std::ptr::null(), 3) },
        CONFIGURE_INVALID
    );

    // Both apply, in order: the later thread name wins, the worker count stays.
    assert_eq!(configure_ffi(2, b"ffi-name"), CONFIGURE_OK);
    configure(|b| {
        b.thread_name("tfy-configured");
    })
    .unwrap();

    let rt = runtime();
    assert_eq!(rt.metrics().num_workers(), 2);
    let name = rt
        .block_on(rt.spawn(async { std::thread::current().name().map(str::to_owned) }))
        .unwrap();
    assert_eq!(name.as_deref(), Some("tfy-configured"));

    assert_eq!(configure(|_| {}), Err(RuntimeAlreadyStarted));
    assert!(RuntimeAlreadyStarted
        .to_string()
        .contains("already started"));
    assert_eq!(configure_ffi(4, b""), CONFIGURE_ALREADY_STARTED);
    assert_eq!(runtime().metrics().num_workers(), 2);
}
