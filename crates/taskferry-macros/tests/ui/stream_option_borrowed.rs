use futures::Stream;
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub fn bytes(data: Option<&[u8]>) -> impl Stream<Item = RustResult<u32>> {
    futures::stream::iter(vec![Ok(data.map_or(0, <[u8]>::len) as u32)])
}

#[dotnet_export]
pub fn chars(text: Option<&str>) -> impl Stream<Item = RustResult<u32>> {
    futures::stream::iter(vec![Ok(text.map_or(0, str::len) as u32)])
}

fn main() {}
