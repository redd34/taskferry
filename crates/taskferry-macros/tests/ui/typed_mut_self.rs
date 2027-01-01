use taskferry_macros::dotnet_export;

#[dotnet_export(mutable)]
pub struct Counter {
    n: u64,
}

#[dotnet_export]
impl Counter {
    pub fn bump(self: &mut Self) {
        self.n += 1;
    }
}

fn main() {}
