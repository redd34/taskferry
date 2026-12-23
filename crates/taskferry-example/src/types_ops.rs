//! Exports for `TypeSurfaceTests`: records, enums, `Option`, `Vec<String>`, free
//! functions, namespaces, `#[taskferry(skip)]` and `self: Arc<Self>` streams.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::{stream, Stream, StreamExt};
use taskferry_core::{RustError, RustResult};
use taskferry_macros::dotnet_export;

/// A 2D point.
#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// Horizontal coordinate.
    pub x: f64,
    pub y: f64,
}

/// Nested record with padding (`u8` then two `Point`s, then a `u32`).
#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Segment {
    pub kind: u8,
    pub from: Point,
    pub to: Point,
    pub id: u32,
}

/// A `u8`-backed enum with gaps in its values.
#[dotnet_export]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Circle = 1,
    Square = 4,
    /// Three sides.
    Triangle,
}

/// Negative and implicit discriminants; lives in its own C# namespace.
#[dotnet_export(namespace = "TaskferryExample.Levels")]
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Level {
    Low = -1,
    Mid,
    High = 10,
}

/// Type-surface operations used by `TypeSurfaceTests`.
#[dotnet_export]
#[derive(Default)]
pub struct TypeOps {
    pulled: Arc<AtomicU64>,
}

#[dotnet_export]
impl TypeOps {
    pub fn new() -> Self {
        Self::default()
    }

    // ---- records

    pub fn translate(&self, p: Point, dx: f64, dy: f64) -> Point {
        Point {
            x: p.x + dx,
            y: p.y + dy,
        }
    }

    pub fn length(&self, s: Segment) -> f64 {
        (s.to.x - s.from.x).hypot(s.to.y - s.from.y)
            + f64::from(s.kind) * 0.0
            + f64::from(s.id) * 0.0
    }

    pub fn segment(&self, from: Point, to: Point, id: u32) -> Segment {
        Segment {
            kind: 7,
            from,
            to,
            id,
        }
    }

    pub fn centroid(&self, points: &[Point]) -> RustResult<Point> {
        if points.is_empty() {
            return Err(RustError::new("no points"));
        }
        let n = points.len() as f64;
        Ok(Point {
            x: points.iter().map(|p| p.x).sum::<f64>() / n,
            y: points.iter().map(|p| p.y).sum::<f64>() / n,
        })
    }

    pub fn grid(&self, n: u32) -> Vec<Point> {
        (0..n * n)
            .map(|i| Point {
                x: f64::from(i % n),
                y: f64::from(i / n),
            })
            .collect()
    }

    pub async fn translate_all_async(&self, points: Vec<Point>, dx: f64) -> Vec<Point> {
        tokio::task::yield_now().await;
        points
            .into_iter()
            .map(|p| Point {
                x: p.x + dx,
                y: p.y,
            })
            .collect()
    }

    // ---- enums

    pub fn sides(&self, shape: Shape) -> u32 {
        match shape {
            Shape::Circle => 0,
            Shape::Square => 4,
            Shape::Triangle => 3,
        }
    }

    pub fn next_shape(&self, shape: Shape) -> Shape {
        match shape {
            Shape::Circle => Shape::Square,
            Shape::Square => Shape::Triangle,
            Shape::Triangle => Shape::Circle,
        }
    }

    pub fn level_of(&self, x: i32) -> Level {
        match x {
            i32::MIN..=0 => Level::Low,
            1..=9 => Level::Mid,
            _ => Level::High,
        }
    }

    pub async fn level_value_async(&self, level: Level) -> i32 {
        level as i32
    }

    // ---- Option

    pub fn half(&self, x: Option<i32>) -> Option<i32> {
        x.map(|v| v / 2)
    }

    pub fn flip(&self, b: Option<bool>) -> Option<bool> {
        b.map(|b| !b)
    }

    pub fn shout(&self, name: Option<String>) -> Option<String> {
        name.map(|n| n.to_uppercase())
    }

    pub fn reversed(&self, data: Option<Vec<u8>>) -> Option<Vec<u8>> {
        data.map(|mut d| {
            d.reverse();
            d
        })
    }

    pub async fn mirror_async(&self, p: Option<Point>) -> Option<Point> {
        tokio::task::yield_now().await;
        p.map(|p| Point { x: -p.x, y: -p.y })
    }

    pub async fn shout_async(&self, name: Option<String>) -> RustResult<Option<String>> {
        tokio::time::sleep(Duration::from_millis(1)).await;
        Ok(name.map(|n| n.to_uppercase()))
    }

    pub fn maybe_shape(&self, s: Option<Shape>) -> Option<Shape> {
        s.map(|s| self.next_shape(s))
    }

    // ---- Vec<String>

    pub fn words(&self, text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    pub async fn words_async(&self, text: String) -> Vec<String> {
        tokio::task::yield_now().await;
        text.split_whitespace().map(str::to_owned).collect()
    }

    // ---- skip / Arc<Self>

    /// Rust-only helper: `&mut` parameters cannot be exported, so it is skipped.
    #[taskferry(skip)]
    pub fn push_into(&self, out: &mut Vec<u32>) {
        out.push(1);
    }

    /// Uses the skipped helper: 1.
    pub fn pushed(&self) -> u32 {
        let mut out = Vec::new();
        self.push_into(&mut out);
        out.len() as u32
    }

    /// Streams `0..n`; the stream owns the object, so it outlives `Dispose()`.
    pub fn owned_count(self: Arc<Self>, n: u32) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(0..n).then(move |i| {
            let this = self.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(1)).await;
                this.pulled.fetch_add(1, Ordering::SeqCst);
                Ok(i)
            }
        })
    }

    pub fn pulled(&self) -> u64 {
        self.pulled.load(Ordering::SeqCst)
    }
}

/// The crate version.
#[dotnet_export]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

#[dotnet_export]
pub async fn add_async(a: i32, b: i32) -> i32 {
    tokio::task::yield_now().await;
    a.wrapping_add(b)
}

/// The origin, in a custom class and namespace.
#[dotnet_export(namespace = "TaskferryExample.Geometry", class = "Geo")]
pub fn origin() -> Point {
    Point { x: 0.0, y: 0.0 }
}

#[dotnet_export(namespace = "TaskferryExample.Geometry", class = "Geo")]
pub fn distance(a: Point, b: Point) -> f64 {
    (b.x - a.x).hypot(b.y - a.y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// Must match `TypeSurfaceTests.RecordLayoutParity`.
    #[test]
    fn record_layouts() {
        // `f64` alignment: 4 on 32-bit x86 outside Windows, else 8 (as in core's
        // `layout_matches_csharp` and `Abi.DoubleAlign` in dotnet/Taskferry.Tests).
        const A: usize = if cfg!(all(target_arch = "x86", not(windows))) {
            4
        } else {
            8
        };
        assert_eq!(size_of::<Point>(), 16);
        assert_eq!(size_of::<Segment>(), (A + 36).next_multiple_of(A));
        assert_eq!(offset_of!(Segment, from), A);
        assert_eq!(offset_of!(Segment, to), A + 16);
        assert_eq!(offset_of!(Segment, id), A + 32);
    }

    #[test]
    fn enums_validate_discriminants() {
        use taskferry_core::FfiValue;
        // SAFETY: enums cross as plain integers.
        let (triangle, invalid, mid) =
            unsafe { (Shape::from_ffi(5), Shape::from_ffi(2), Level::from_ffi(0)) };
        assert_eq!(triangle.unwrap(), Shape::Triangle);
        assert!(invalid.unwrap_err().message.contains("not a valid `Shape`"));
        assert_eq!(mid.unwrap(), Level::Mid);
    }
}
