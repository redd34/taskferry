//! Exports for `DataTests`: `#[dotnet_export(data)]` structs in every position they may take.

use std::collections::{BTreeMap, HashMap};

use futures::{stream, Stream};
use taskferry_core::{RustError, RustResult};
use taskferry_macros::dotnet_export;

use crate::types_ops::{Point, Shape};

/// One field of every supported kind.
#[dotnet_export(data)]
#[derive(Clone, Debug, PartialEq)]
pub struct SearchOptions {
    /// What to look for.
    pub query: String,
    pub limit: u32,
    pub exact: bool,
    /// Left out: no minimum.
    pub min_score: Option<f64>,
    pub language: Option<String>,
    pub fields: Vec<String>,
    pub weights: Vec<f32>,
    pub headers: HashMap<String, String>,
    pub buckets: BTreeMap<u16, Vec<i64>>,
    pub shape: Shape,
    pub shapes: Vec<Shape>,
    pub origin: Point,
    pub area: Option<Vec<Point>>,
    pub filter: Option<Filter>,
}

/// Refers to itself through `any`.
#[dotnet_export(data)]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub field: String,
    pub any: Vec<Filter>,
}

#[dotnet_export]
pub fn echo_options(options: SearchOptions) -> SearchOptions {
    options
}

/// Rust's view of the value, to check that C# encodes what Rust decodes.
#[dotnet_export]
pub fn describe_options(options: SearchOptions) -> String {
    format!("{options:?}")
}

#[dotnet_export]
pub fn echo_optional_filter(filter: Option<Filter>) -> Option<Filter> {
    filter
}

#[dotnet_export]
pub fn echo_optional_filters(filters: Option<Vec<Filter>>) -> Option<Vec<Filter>> {
    filters
}

#[dotnet_export]
pub fn filter_fields(filters: &[Filter]) -> Vec<String> {
    filters.iter().map(|f| f.field.clone()).collect()
}

#[dotnet_export]
pub fn nested_filter(depth: u32) -> Filter {
    (1..depth).fold(Filter::default(), |child, _| Filter {
        field: String::new(),
        any: vec![child],
    })
}

/// Holds its borrowed arguments across an await.
#[dotnet_export]
pub async fn tag_filters_async(filters: &[Filter], tag: Filter) -> RustResult<Vec<Filter>> {
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    if tag.field.is_empty() {
        return Err(RustError::new("empty tag"));
    }
    Ok(filters
        .iter()
        .map(|f| Filter {
            field: format!("{}:{}", tag.field, f.field),
            any: f.any.clone(),
        })
        .collect())
}

/// Runs after the shim has returned, on another thread.
#[dotnet_export]
#[taskferry(blocking)]
pub async fn first_filter_async(filters: &[Filter], or: Option<Filter>) -> Option<Filter> {
    filters.first().cloned().or(or)
}

#[dotnet_export]
pub fn stream_filters(
    filters: Vec<Filter>,
    times: u32,
) -> impl Stream<Item = RustResult<Filter>> + Send + 'static {
    let total = filters.len() * times as usize;
    stream::iter((0..total).map(move |i| Ok(filters[i % filters.len()].clone())))
}

/// A map key that Rust compares by content and C# by reference (it holds an array).
#[dotnet_export(data)]
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TermKey {
    pub terms: Vec<u32>,
}

#[dotnet_export(data)]
#[derive(Clone, Debug, PartialEq)]
pub struct TermCounts {
    pub hashed: HashMap<TermKey, u32>,
    pub sorted: BTreeMap<TermKey, u32>,
}

#[dotnet_export]
pub fn echo_term_counts(counts: TermCounts) -> TermCounts {
    counts
}

/// Nested data structs that also hold a record.
#[dotnet_export(data)]
#[derive(Clone, Debug, PartialEq)]
pub struct TreeNode {
    pub at: Point,
    pub children: Vec<TreeNode>,
}

#[dotnet_export]
pub fn echo_tree(tree: TreeNode) -> TreeNode {
    tree
}
