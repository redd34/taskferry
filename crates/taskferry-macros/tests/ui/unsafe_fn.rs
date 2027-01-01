use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Engine;

#[dotnet_export]
impl Engine {
    pub unsafe fn read(&self, at: usize) -> u8 {
        // SAFETY: the caller passes the address of a live byte.
        unsafe { *(at as *const u8) }
    }
}

#[dotnet_export]
pub unsafe fn peek(at: usize) -> u8 {
    // SAFETY: the caller passes the address of a live byte.
    unsafe { *(at as *const u8) }
}

fn main() {}
