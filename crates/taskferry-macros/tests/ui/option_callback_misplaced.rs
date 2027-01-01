use taskferry_core::{AsyncFunc, Callback, Func};
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Returns;

#[dotnet_export]
impl Returns {
    pub fn make(&self) -> Option<AsyncFunc<u32, u32>> {
        None
    }
}

#[dotnet_export]
pub struct Nested;

#[dotnet_export]
impl Nested {
    pub fn each(&self, f: Option<Option<Func<u32, u32>>>) {
        drop(f);
    }
}

#[dotnet_export]
pub struct Borrows;

#[dotnet_export]
impl Borrows {
    pub fn each(&self, f: Option<&Func<u32, u32>>) {
        drop(f);
    }
}

#[dotnet_export]
pub struct BadArgument;

#[dotnet_export]
impl BadArgument {
    pub fn each(&self, f: Option<Callback<&str>>) {
        drop(f);
    }
}

#[dotnet_export(data)]
pub struct Data {
    pub done: Option<Callback<u32>>,
}

#[dotnet_export]
#[repr(C)]
pub struct Record {
    pub done: Option<Callback<u32>>,
}

fn main() {}
