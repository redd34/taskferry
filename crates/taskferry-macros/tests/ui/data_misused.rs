//! Data structs are copied: they are neither objects nor callback values, and hold neither.

use std::sync::Arc;

use taskferry_core::{AsyncFunc, Callback, Func};
use taskferry_macros::dotnet_export;

#[dotnet_export(data)]
pub struct Batch {
    pub flags: Vec<bool>,
}

#[dotnet_export(mutable)]
pub struct Tally {
    total: u32,
}

#[dotnet_export]
impl Batch {
    pub fn count(&self) -> u32 {
        self.flags.len() as u32
    }

    pub fn clear(&mut self) {
        self.flags.clear();
    }
}

#[dotnet_export]
impl Tally {
    pub fn each(&mut self, done: Callback<Batch>) {
        drop(done);
    }

    pub fn next(&mut self, next: Func<u32, Option<Batch>>) {
        drop(next);
    }

    pub async fn load(&mut self, load: AsyncFunc<u32, Vec<Batch>>) {
        drop(load);
    }

    pub fn add(&mut self, batch: &Batch) {
        self.total += batch.flags.len() as u32;
    }

    pub async fn add_all(&mut self, batches: Vec<Arc<Batch>>) {
        self.total += batches.len() as u32;
    }

    pub fn merge(&mut self, others: &[Arc<Tally>]) {
        self.total += others.len() as u32;
    }
}

#[dotnet_export(data)]
pub struct Report {
    pub tally: Tally,
}

fn main() {}
