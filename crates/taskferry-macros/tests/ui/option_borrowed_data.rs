use taskferry_macros::dotnet_export;

#[dotnet_export(data)]
pub struct Filter {
    pub field: String,
}

/// A data struct is copied, never read in place: take `Option<Vec<Filter>>`.
#[dotnet_export]
pub fn count(filters: Option<&[Filter]>) -> usize {
    filters.map_or(0, <[Filter]>::len)
}

fn main() {}
