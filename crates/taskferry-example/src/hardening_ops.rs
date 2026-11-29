//! Helpers for `RuntimeHardeningTests` (.NET runtime robustness regressions).

use std::time::Duration;

use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

/// Operations used by the runtime hardening tests.
#[dotnet_export]
#[derive(Default)]
pub struct HardeningOps {}

#[dotnet_export]
impl HardeningOps {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sleeps for `ms`, then sums `data`: reads the borrowed input only after the delay.
    pub async fn sum_after_delay(&self, data: &[u8], ms: u64) -> RustResult<u64> {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        Ok(data.iter().map(|&b| u64::from(b)).sum())
    }
}
