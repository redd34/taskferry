//! Exports for `OptionBorrowedTests`: `Option<&str>` / `Option<&[T]>` parameters.

use taskferry_macros::dotnet_export;

use crate::types_ops::{Point, Shape};

/// `Option<&str>` / `Option<&[T]>` operations used by `OptionBorrowedTests` (async ones held in
/// flight: `Gate::describe_when_open`). Results are `Debug` text, which tells `None` from `Some([])`.
#[dotnet_export]
#[derive(Default)]
pub struct OptionBorrowedOps;

#[dotnet_export]
impl OptionBorrowedOps {
    pub fn new() -> Self {
        Self
    }

    pub fn describe(&self, text: Option<&str>, data: Option<&[u8]>) -> String {
        format!("{text:?} {data:?}")
    }

    /// Runs on the blocking pool: the input is copied before the call returns.
    #[taskferry(blocking)]
    pub async fn describe_blocking(&self, text: Option<&str>, data: Option<&[u8]>) -> String {
        self.describe(text, data)
    }

    pub fn describe_elements(
        &self,
        points: Option<&[Point]>,
        shapes: Option<&[Shape]>,
        flags: Option<&[bool]>,
    ) -> String {
        format!("{points:?} {shapes:?} {flags:?}")
    }

    /// Borrows the pinned .NET memory across an await.
    pub async fn describe_elements_async(
        &self,
        points: Option<&[Point]>,
        shapes: Option<&[Shape]>,
        flags: Option<&[bool]>,
    ) -> String {
        tokio::task::yield_now().await;
        self.describe_elements(points, shapes, flags)
    }

    /// Address Rust reads `data` at.
    pub fn addr(&self, data: Option<&[u8]>) -> Option<usize> {
        data.map(|d| d.as_ptr() as usize)
    }
}
