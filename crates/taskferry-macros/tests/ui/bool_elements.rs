use taskferry_macros::dotnet_export;

#[dotnet_export]
pub fn count_flags(flags: &[bool]) -> usize {
    flags.len()
}

#[dotnet_export]
pub fn keep_flags(flags: Vec<bool>) -> usize {
    flags.len()
}

#[dotnet_export]
pub fn make_flags() -> Vec<bool> {
    vec![true]
}

fn main() {}
