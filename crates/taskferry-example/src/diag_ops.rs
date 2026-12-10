//! Probes for `RuntimeConfigTests`: the shape of the running Tokio runtime, and Rust-owned
//! buffers for the leak diagnostics.

use taskferry_macros::dotnet_export;

/// Worker threads of the taskferry runtime.
#[dotnet_export(class = "RuntimeDiag")]
pub fn worker_threads() -> u32 {
    tokio::runtime::Handle::current().metrics().num_workers() as u32
}

/// Name of the Tokio worker thread that resumes this call.
#[dotnet_export(class = "RuntimeDiag")]
pub async fn worker_thread_name() -> String {
    // The first poll runs inline on the .NET caller's thread; resume on a worker.
    tokio::task::yield_now().await;
    std::thread::current().name().unwrap_or_default().to_owned()
}

/// A Rust-owned buffer of `len` bytes, each `0xAB`.
#[dotnet_export(class = "RuntimeDiag")]
pub fn buffer(len: u32) -> Vec<u8> {
    vec![0xAB; len as usize]
}
