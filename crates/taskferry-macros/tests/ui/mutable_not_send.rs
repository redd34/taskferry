use std::rc::Rc;

use taskferry_macros::dotnet_export;

/// Mutable objects are used by one call at a time but still move between threads.
#[dotnet_export(mutable)]
pub struct Local {
    shared: Rc<i64>,
}

fn main() {}
