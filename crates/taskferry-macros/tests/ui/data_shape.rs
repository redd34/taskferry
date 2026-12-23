use taskferry_macros::dotnet_export;

#[dotnet_export(data)]
#[repr(C)]
pub struct WithRepr {
    pub id: u32,
}

#[dotnet_export(data)]
pub struct Tuple(u32);

#[dotnet_export(data)]
pub struct Empty {}

#[dotnet_export(data)]
pub struct Generic<T> {
    pub value: T,
}

#[dotnet_export(data)]
#[repr(u8)]
pub enum NotAStruct {
    A = 1,
}

fn main() {}
