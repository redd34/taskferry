use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Engine;

#[dotnet_export]
impl Engine {
    #[cfg(unix)]
    pub fn unix_only(&self) {}
}

#[dotnet_export]
impl Engine {
    #[cfg_attr(unix, cfg(target_pointer_width = "64"))]
    pub fn unix64_only(&self) {}
}

#[dotnet_export]
impl Engine {
    pub fn gated_param(&self, #[cfg(unix)] _fd: i32) {}
}

#[dotnet_export]
impl Engine {
    // Not exported, and harmless attributes: fine.
    #[cfg(unix)]
    fn private(&self) {}

    #[cfg(unix)]
    #[taskferry(skip)]
    pub fn skipped(&self) {}

    #[cfg_attr(unix, inline)]
    pub fn inlined(&self) {}
}

#[dotnet_export]
pub fn gated_arg(#[cfg(windows)] _handle: usize) {}

#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Point {
    pub x: f64,
    #[cfg(target_pointer_width = "64")]
    pub z: f64,
}

#[dotnet_export(data)]
pub struct Settings {
    pub name: String,
    #[cfg(debug_assertions)]
    pub trace: bool,
}

#[dotnet_export]
#[repr(u8)]
pub enum Mode {
    Fast,
    #[cfg(unix)]
    Unix,
}

fn main() {}
