//! A configuration that panics falls back to the default runtime instead of failing every call.
//! Own process (integration test), single test.

use taskferry_core::runtime::{configure, runtime};

#[test]
fn panicking_configuration_falls_back_to_defaults() {
    configure(|b| {
        b.worker_threads(1);
        panic!("bad configuration");
    })
    .unwrap();
    let rt = runtime();
    let expected = std::thread::available_parallelism().map_or(1, |n| n.get());
    assert_eq!(rt.metrics().num_workers(), expected);
    assert_eq!(rt.block_on(rt.spawn(async { 7 })).unwrap(), 7);
}
