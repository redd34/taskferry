//! `TASKFERRY_WORKER_THREADS` is read when the runtime starts. Own process (integration test),
//! single test: nothing else sets the environment or starts the runtime first.

use taskferry_core::runtime::{runtime, ENV_MAX_BLOCKING_THREADS, ENV_WORKER_THREADS};

#[test]
fn env_vars_size_the_runtime() {
    std::env::set_var(ENV_WORKER_THREADS, "3");
    std::env::set_var(ENV_MAX_BLOCKING_THREADS, "1");
    let rt = runtime();
    assert_eq!(rt.metrics().num_workers(), 3);
    // One blocking thread: two blocking tasks run one after the other on the same thread.
    let ids = rt.block_on(async {
        let a = tokio::task::spawn_blocking(|| std::thread::current().id());
        let b = tokio::task::spawn_blocking(|| std::thread::current().id());
        (a.await.unwrap(), b.await.unwrap())
    });
    assert_eq!(ids.0, ids.1);
}
