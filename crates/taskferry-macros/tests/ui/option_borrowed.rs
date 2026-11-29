use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn len(&self, data: Option<&[u8]>) -> usize {
        data.map_or(0, <[u8]>::len)
    }
}

fn main() {}
