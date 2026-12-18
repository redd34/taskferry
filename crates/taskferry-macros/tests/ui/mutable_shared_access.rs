use std::sync::Arc;

use taskferry_macros::dotnet_export;

/// A mutable object is only reached through its own methods (and returned by value): a
/// shared `&T` / `Arc<T>` could alias the `&mut T` of a running `&mut self` method.
#[dotnet_export(mutable)]
pub struct Tally {
    total: i64,
}

#[dotnet_export]
impl Tally {
    pub fn add(&mut self, other: &Tally) {
        self.total += other.total;
    }

    pub fn keep(&self, other: Arc<Tally>) -> i64 {
        other.total
    }

    pub fn shared(self: Arc<Self>) -> i64 {
        self.total
    }

    pub fn handle(&self) -> Arc<Tally> {
        Arc::new(Tally { total: self.total })
    }
}

fn main() {}
