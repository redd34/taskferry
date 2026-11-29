use std::collections::HashMap;

use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn add(&self, x: HashMap<u32, u32>) -> i32 {
        x.len() as i32
    }
}

fn main() {}
