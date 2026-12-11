use taskferry_macros::dotnet_export;

mod a {
    use super::*;

    #[dotnet_export]
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Point {
        pub x: f64,
        pub y: f64,
    }
}

mod b {
    use super::*;

    #[dotnet_export]
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Point {
        pub x: u8,
    }
}

fn main() {}
