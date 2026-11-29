use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn count(&self, words: Vec<String>) -> usize {
        words.len()
    }
}

fn main() {}
