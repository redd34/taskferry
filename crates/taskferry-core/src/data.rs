//! `#[dotnet_export(data)]` structs: plain data with strings, lists, maps and options, copied across
//! the boundary in one buffer.
//!
//! Format, shared with `RustData.cs`. Both ends run in the same process, so numbers are in native
//! byte order and `usize` has the native width; nothing is aligned.
//!
//! * integers, floats and enums: their bytes; `bool`: one byte, 0 or 1
//! * `String`: `u32` byte count, then UTF-8
//! * `Vec<T>`, maps: `u32` item count, then the items (a map's as key, value)
//! * `Option<T>`: one byte, 0 or 1, then the value if 1
//! * structs: their fields in declaration order
//!
//! No value is empty (a struct has at least one field), so a count larger than the number of bytes left is
//! invalid. `#[dotnet_export(data)]` structs count towards the nesting limit; records do not, as they cannot
//! contain themselves.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

use crate::memory::{FfiOwnedSlice, FfiReadOnlySlice, RustError, RustResult};

/// Nesting allowed in data coming from .NET, so that it cannot overflow the stack.
/// Same value as `RustData.MaxDepth`.
const MAX_DEPTH: u32 = 128;

/// Types a `#[dotnet_export(data)]` struct may hold. Implemented by the macro for data structs,
/// records and enums.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be a field of a #[dotnet_export(data)] struct",
    label = "not data that can be copied to .NET",
    note = "fields may be primitives, bool, String, #[dotnet_export(data)] structs, #[dotnet_export] records and enums, and Option, Vec, HashMap and BTreeMap of those"
)]
pub trait FfiData: Sized {
    /// Must not panic: return values are encoded outside the shim's panic guard.
    fn encode(&self, out: &mut Vec<u8>);
    fn decode(input: &mut DataReader<'_>) -> RustResult<Self>;

    /// The items of a `Vec<Self>`, without their count. Numbers copy the whole block.
    #[doc(hidden)]
    fn encode_items(items: &[Self], out: &mut Vec<u8>) {
        items.iter().for_each(|item| item.encode(out));
    }
    #[doc(hidden)]
    fn decode_items(count: usize, input: &mut DataReader<'_>) -> RustResult<Vec<Self>> {
        (0..count).map(|_| Self::decode(input)).collect()
    }
}

/// The part of a data buffer that has not been read yet. Reading past its end is an error.
pub struct DataReader<'a> {
    bytes: &'a [u8],
    depth: u32,
}

impl<'a> DataReader<'a> {
    fn take(&mut self, len: usize) -> RustResult<&'a [u8]> {
        let (head, tail) = self.bytes.split_at_checked(len).ok_or_else(ends_early)?;
        self.bytes = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> RustResult<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    /// A number of items (or bytes) that follow, each at least one byte long.
    fn count(&mut self) -> RustResult<usize> {
        let count = u32::from_ne_bytes(self.array()?) as usize;
        if count > self.bytes.len() {
            return Err(ends_early());
        }
        Ok(count)
    }

    /// Decodes the fields of a `#[dotnet_export(data)]` struct (called by generated code).
    #[doc(hidden)]
    pub fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> RustResult<T>) -> RustResult<T> {
        if self.depth == MAX_DEPTH {
            return Err(invalid("it is nested too deeply"));
        }
        self.depth += 1;
        let value = read(self);
        self.depth -= 1;
        value
    }
}

fn ends_early() -> RustError {
    invalid("it ends too early")
}

fn invalid(reason: &str) -> RustError {
    RustError::new(format!("invalid data from .NET: {reason}"))
}

/// Saturates, so that a list .NET could not hold anyway fails there instead of being misread.
fn encode_count(count: usize, out: &mut Vec<u8>) {
    out.extend_from_slice(&u32::try_from(count).unwrap_or(u32::MAX).to_ne_bytes());
}

/// Encodes a value into a buffer that .NET frees. The value is dropped here, outside the shim's
/// panic guard, so a panic in a user's `Drop` is caught.
pub fn encode<T: FfiData>(value: T) -> FfiOwnedSlice<u8> {
    let mut out = Vec::new();
    value.encode(&mut out);
    crate::panic::guarded_drop(move || drop(value));
    out.into()
}

/// Decodes a whole buffer .NET passed. Async shims call this outside their panic guard, and maps
/// run the `Eq`, `Hash` and `Ord` of their keys, so a panic is caught here.
///
/// # Safety
/// As for [`FfiReadOnlySlice::borrow_valid`], for the duration of this call.
pub unsafe fn decode<T: FfiData>(data: FfiReadOnlySlice<u8>) -> RustResult<T> {
    let scope = ();
    // SAFETY: forwarded caller contract; the borrow ends with this call.
    let bytes = unsafe { data.borrow_valid(&scope) }?;
    let mut input = DataReader {
        bytes: &bytes,
        depth: 0,
    };
    crate::panic::catch(|| {
        let value = T::decode(&mut input)?;
        if input.bytes.is_empty() {
            Ok(value)
        } else {
            Err(invalid("it is longer than expected"))
        }
    })
    .and_then(|r| r)
}

macro_rules! numbers {
    ($($t:ty),*) => {$(
        impl FfiData for $t {
            fn encode(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_ne_bytes());
            }
            fn decode(input: &mut DataReader<'_>) -> RustResult<$t> {
                input.array().map(<$t>::from_ne_bytes)
            }
            fn encode_items(items: &[$t], out: &mut Vec<u8>) {
                // SAFETY: a slice of integers or floats is `size_of_val` initialized bytes without
                // padding, and `u8` has no alignment requirement.
                out.extend_from_slice(unsafe {
                    std::slice::from_raw_parts(items.as_ptr().cast::<u8>(), size_of_val(items))
                });
            }
            fn decode_items(count: usize, input: &mut DataReader<'_>) -> RustResult<Vec<$t>> {
                const SIZE: usize = size_of::<$t>();
                let len = count.checked_mul(SIZE).ok_or_else(|| invalid("a list is too long"))?;
                Ok(input
                    .take(len)?
                    .chunks_exact(SIZE)
                    .map(|b| <$t>::from_ne_bytes(std::array::from_fn(|i| b[i])))
                    .collect())
            }
        }
    )*};
}
numbers!(u8, i8, u16, i16, u32, i32, u64, i64, usize, isize, f32, f64);

impl FfiData for bool {
    fn encode(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }
    fn decode(input: &mut DataReader<'_>) -> RustResult<bool> {
        match input.array()? {
            [0] => Ok(false),
            [1] => Ok(true),
            [v] => Err(invalid(&format!("{v} is not a bool"))),
        }
    }
}

impl FfiData for String {
    fn encode(&self, out: &mut Vec<u8>) {
        encode_count(self.len(), out);
        out.extend_from_slice(self.as_bytes());
    }
    fn decode(input: &mut DataReader<'_>) -> RustResult<String> {
        let len = input.count()?;
        match std::str::from_utf8(input.take(len)?) {
            Ok(s) => Ok(s.to_owned()),
            Err(e) => Err(invalid(&e.to_string())),
        }
    }
}

impl<T: FfiData> FfiData for Option<T> {
    fn encode(&self, out: &mut Vec<u8>) {
        self.is_some().encode(out);
        if let Some(value) = self {
            value.encode(out);
        }
    }
    fn decode(input: &mut DataReader<'_>) -> RustResult<Option<T>> {
        bool::decode(input)?.then(|| T::decode(input)).transpose()
    }
}

impl<T: FfiData> FfiData for Vec<T> {
    fn encode(&self, out: &mut Vec<u8>) {
        encode_count(self.len(), out);
        T::encode_items(self, out);
    }
    fn decode(input: &mut DataReader<'_>) -> RustResult<Vec<T>> {
        let count = input.count()?;
        T::decode_items(count, input)
    }
}

fn encode_map<'a, K: FfiData + 'a, V: FfiData + 'a>(
    entries: impl ExactSizeIterator<Item = (&'a K, &'a V)>,
    out: &mut Vec<u8>,
) {
    encode_count(entries.len(), out);
    for (key, value) in entries {
        key.encode(out);
        value.encode(out);
    }
}

/// `insert` returns the value that was there before, as the maps' own `insert` does. .NET may consider
/// keys different that are equal in Rust (records that hold arrays); neither entry may be lost.
fn decode_map<K: FfiData, V: FfiData>(
    input: &mut DataReader<'_>,
    mut insert: impl FnMut(K, V) -> Option<V>,
) -> RustResult<()> {
    for _ in 0..input.count()? {
        if insert(K::decode(input)?, V::decode(input)?).is_some() {
            return Err(invalid("a map has the same key twice"));
        }
    }
    Ok(())
}

impl<K: FfiData + Eq + Hash, V: FfiData, S: BuildHasher + Default> FfiData for HashMap<K, V, S> {
    fn encode(&self, out: &mut Vec<u8>) {
        encode_map(self.iter(), out);
    }
    fn decode(input: &mut DataReader<'_>) -> RustResult<Self> {
        let mut map = Self::default();
        decode_map(input, |key, value| map.insert(key, value))?;
        Ok(map)
    }
}

impl<K: FfiData + Ord, V: FfiData> FfiData for BTreeMap<K, V> {
    fn encode(&self, out: &mut Vec<u8>) {
        encode_map(self.iter(), out);
    }
    fn decode(input: &mut DataReader<'_>) -> RustResult<Self> {
        let mut map = Self::default();
        decode_map(input, |key, value| map.insert(key, value))?;
        Ok(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq)]
    struct Node {
        name: String,
        weights: Vec<f64>,
        parent: Option<i64>,
        tags: BTreeMap<String, bool>,
        children: Vec<Node>,
    }

    // What `#[dotnet_export(data)]` generates.
    impl FfiData for Node {
        fn encode(&self, out: &mut Vec<u8>) {
            self.name.encode(out);
            self.weights.encode(out);
            self.parent.encode(out);
            self.tags.encode(out);
            self.children.encode(out);
        }
        fn decode(input: &mut DataReader<'_>) -> RustResult<Node> {
            input.nested(|input| {
                Ok(Node {
                    name: FfiData::decode(input)?,
                    weights: FfiData::decode(input)?,
                    parent: FfiData::decode(input)?,
                    tags: FfiData::decode(input)?,
                    children: FfiData::decode(input)?,
                })
            })
        }
    }

    fn node() -> Node {
        Node {
            name: "héllo".into(),
            weights: vec![1.5, -0.0, f64::MAX],
            parent: Some(-7),
            tags: BTreeMap::from([("a".into(), true), ("".into(), false)]),
            children: vec![Node::default(), Node::default()],
        }
    }

    fn read<T: FfiData>(bytes: &[u8]) -> RustResult<T> {
        // SAFETY: `bytes` is a live slice for the whole call.
        unsafe {
            decode(FfiReadOnlySlice {
                ptr: bytes.as_ptr(),
                len: bytes.len(),
            })
        }
    }

    fn bytes<T: FfiData>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out);
        out
    }

    #[test]
    fn values_survive_a_round_trip() {
        assert_eq!(read::<Node>(&bytes(&node())).unwrap(), node());
        let map = HashMap::from([(1u8, vec![Some("x".to_owned()), None])]);
        assert_eq!(
            read::<HashMap<u8, Vec<Option<String>>>>(&bytes(&map)).unwrap(),
            map
        );
    }

    /// Every truncation, and trailing bytes, are errors: never a panic or an out-of-bounds read.
    #[test]
    fn malformed_buffers_are_errors() {
        let mut valid = bytes(&node());
        for len in 0..valid.len() {
            assert!(read::<Node>(&valid[..len]).is_err(), "length {len}");
        }
        valid.push(0);
        assert!(read::<Node>(&valid).is_err());

        let huge = u32::MAX.to_ne_bytes();
        assert!(read::<Vec<u64>>(&huge).is_err());
        assert!(read::<Vec<Node>>(&huge).is_err());
        assert!(read::<String>(&huge).is_err());
        assert!(read::<bool>(&[2]).is_err());
        assert!(read::<BTreeMap<u8, bool>>(&[2, 0, 0, 0, 7, 1, 7, 0]).is_err());
        assert!(read::<String>(&[1, 0, 0, 0, 0xFF]).is_err());
    }

    /// A map key's own `Ord` runs while an async shim decodes its arguments, outside its panic guard.
    #[test]
    fn a_panicking_key_comparison_is_an_error() {
        #[derive(PartialEq, Eq)]
        struct Key(u8);
        impl Ord for Key {
            fn cmp(&self, _: &Key) -> std::cmp::Ordering {
                panic!("not comparable")
            }
        }
        impl PartialOrd for Key {
            fn partial_cmp(&self, other: &Key) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }
        impl FfiData for Key {
            fn encode(&self, out: &mut Vec<u8>) {
                self.0.encode(out);
            }
            fn decode(input: &mut DataReader<'_>) -> RustResult<Key> {
                FfiData::decode(input).map(Key)
            }
        }
        let err = read::<BTreeMap<Key, bool>>(&[2, 0, 0, 0, 7, 1, 8, 0])
            .err()
            .unwrap();
        assert_eq!(err.code, crate::memory::CODE_PANIC);
        assert_eq!(err.message, "not comparable");
    }

    #[test]
    fn a_panicking_drop_after_encoding_is_contained() {
        struct Bomb(u8);
        impl Drop for Bomb {
            fn drop(&mut self) {
                panic!("drop")
            }
        }
        impl FfiData for Bomb {
            fn encode(&self, out: &mut Vec<u8>) {
                self.0.encode(out);
            }
            fn decode(input: &mut DataReader<'_>) -> RustResult<Bomb> {
                FfiData::decode(input).map(Bomb)
            }
        }
        let encoded = encode(vec![Bomb(7)]);
        // SAFETY: the slice is live until `drop_fn`, which is called once.
        unsafe {
            let bytes = std::slice::from_raw_parts(encoded.ptr, encoded.len);
            assert_eq!(bytes, [1, 0, 0, 0, 7]);
            (encoded.drop_fn)(encoded.ptr, encoded.len, encoded.cap);
        }
    }

    #[test]
    fn nesting_is_limited() {
        let nested = |depth: u32| {
            (1..depth).fold(Node::default(), |child, _| Node {
                children: vec![child],
                ..Node::default()
            })
        };
        assert!(read::<Node>(&bytes(&nested(MAX_DEPTH))).is_ok());
        let err = read::<Node>(&bytes(&nested(MAX_DEPTH + 1))).unwrap_err();
        assert!(err.message.contains("nested too deeply"), "{}", err.message);
    }
}
