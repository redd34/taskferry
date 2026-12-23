use std::time::Duration;

use futures::{Stream, StreamExt, stream};
use taskferry::{RustError, RustResult, dotnet_export};

/// Becomes a disposable C# class. Doc comments become XML documentation.
#[dotnet_export]
pub struct Greeter {
    name: String,
}

#[dotnet_export]
impl Greeter {
    /// `Greeter.Create(string name)`. An `Err` is thrown as a `RustFfiException`.
    pub fn new(name: &str) -> RustResult<Self> {
        if name.is_empty() {
            return Err(RustError::with_code(1, "the name is empty"));
        }
        Ok(Greeter { name: name.to_owned() })
    }

    /// `ValueTask<string> GreetAsync(CancellationToken)`. Runs on Tokio; cancelling the token drops the future.
    pub async fn greet_async(&self) -> RustResult<String> {
        tokio::time::sleep(Duration::from_millis(100)).await;
        Ok(format!("Hello from Rust, {}!", self.name))
    }

    /// `IAsyncEnumerable<uint> Countdown(uint from, CancellationToken)`. .NET pulls the items; `break` drops the stream.
    pub fn countdown(&self, from: u32) -> impl Stream<Item = RustResult<u32>> {
        stream::iter((1..=from).rev()).then(|n| async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok(n)
        })
    }
}
