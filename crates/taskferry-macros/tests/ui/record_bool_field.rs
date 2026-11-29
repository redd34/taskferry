use taskferry_macros::dotnet_export;

#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Flags {
    pub on: bool,
}

fn main() {}
