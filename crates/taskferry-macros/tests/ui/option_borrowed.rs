use std::sync::Arc;

use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Session;

/// `Option` borrows only `&str`, `&[T]` (read in place) and exported objects.
#[dotnet_export]
pub fn words(words: Option<&[&str]>) -> bool {
    words.is_some()
}

#[dotnet_export]
pub fn sessions(all: Option<&[Arc<Session>]>) -> bool {
    all.is_some()
}

#[dotnet_export]
pub fn number(n: Option<&u32>) -> bool {
    n.is_some()
}

#[dotnet_export]
pub fn fill(data: Option<&mut [u8]>) -> bool {
    data.is_some()
}

#[dotnet_export]
pub fn keep_text(text: Option<&'static str>) -> bool {
    text.is_some()
}

#[dotnet_export]
pub fn keep_data(data: Option<&'static [u8]>) -> bool {
    data.is_some()
}

#[dotnet_export]
pub fn name() -> Option<&'static str> {
    None
}

fn main() {}
