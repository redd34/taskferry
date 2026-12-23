use std::collections::HashMap;

use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Object {}

pub struct NotExported {}

#[dotnet_export(data)]
pub struct Borrowed {
    pub name: &'static str,
}

#[dotnet_export(data)]
pub struct NestedOption {
    pub maybe: Option<Option<u32>>,
}

#[dotnet_export(data)]
pub struct ListKey {
    pub by_list: HashMap<Vec<u8>, u32>,
}

#[dotnet_export(data)]
pub struct HoldsOthers {
    pub object: Object,
    pub plain: Vec<NotExported>,
}

fn main() {}
