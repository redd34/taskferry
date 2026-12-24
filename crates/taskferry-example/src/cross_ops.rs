//! Exports for `CrossFeatureTests`: data structs and `bool` lists together with `mutable`
//! objects, .NET delegates and object arrays.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures::{stream, Stream, StreamExt};
use taskferry_core::{AsyncFunc, Callback, Func, RustResult};
use taskferry_macros::dotnet_export;

use crate::object_ops::Account;

/// `bool` lists in every place a data struct can hold one.
#[dotnet_export(data)]
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub name: String,
    pub flags: Vec<bool>,
    pub mask: Option<Vec<bool>>,
    pub rows: Vec<Vec<bool>>,
    pub answers: Vec<Option<bool>>,
    pub by_flag: BTreeMap<bool, Vec<bool>>,
}

/// Keeps data structs behind the lock of a `mutable` object.
#[dotnet_export(mutable)]
pub struct Recorder {
    samples: Vec<Sample>,
}

#[dotnet_export]
impl Recorder {
    pub fn new(samples: Vec<Sample>) -> Self {
        Recorder { samples }
    }

    pub fn push(&mut self, sample: Sample) -> Sample {
        self.samples.push(sample.clone());
        sample
    }

    /// Puts `sample` in place of the last one (`None` only removes it), which it returns.
    pub fn replace_last(&mut self, sample: Option<Sample>) -> Option<Sample> {
        let last = self.samples.pop();
        self.samples.extend(sample);
        last
    }

    pub fn samples(&self) -> Vec<Sample> {
        self.samples.clone()
    }

    /// Rust's view of the samples, to check that C# encodes what Rust decodes.
    pub fn describe(&self) -> String {
        format!("{:?}", self.samples)
    }

    /// `samples` is borrowed while the call waits for the lock, and across its own await.
    pub async fn extend_later(&mut self, samples: &[Sample], delay_ms: u64) -> Vec<Sample> {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        self.samples.extend_from_slice(samples);
        self.samples.clone()
    }

    pub async fn last_later(&self, delay_ms: u64) -> RustResult<Option<Sample>> {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        Ok(self.samples.last().cloned())
    }

    /// Negates the flags of every sample named like one of `these`, on the blocking pool.
    #[taskferry(blocking)]
    pub async fn invert(&mut self, these: &[Sample]) -> Vec<Sample> {
        let named = |s: &&mut Sample| these.iter().any(|t| t.name == s.name);
        for sample in self.samples.iter_mut().filter(named) {
            sample.flags.iter_mut().for_each(|f| *f = !*f);
        }
        self.samples.clone()
    }

    /// Moves the samples out into a stream that starts with `first`.
    pub fn drain(&mut self, first: Option<Sample>) -> impl Stream<Item = RustResult<Sample>> {
        let rest = std::mem::take(&mut self.samples);
        stream::iter(first.into_iter().chain(rest).map(Ok))
    }

    /// The samples from the first, second, .. on; `None` after the last.
    pub fn tails(&self) -> impl Stream<Item = RustResult<Option<Vec<Sample>>>> {
        let all = self.samples.clone();
        stream::iter((0..=all.len()).map(move |i| Ok((i < all.len()).then(|| all[i..].to_vec()))))
    }

    /// Sets the flags of `sample` to `rate(sample.name, balance)` of every account.
    pub fn push_rated(
        &mut self,
        mut sample: Sample,
        accounts: &[Arc<Account>],
        rate: Func<(String, i64), bool>,
    ) -> RustResult<Sample> {
        sample.flags = accounts
            .iter()
            .map(|a| rate.call((sample.name.clone(), a.balance())))
            .collect::<Result<_, _>>()?;
        Ok(self.push(sample))
    }

    /// `push_rated` for several samples and a delegate that Rust awaits while it holds the lock.
    pub async fn push_rated_later(
        &mut self,
        samples: &[Sample],
        accounts: &[Arc<Account>],
        rate: AsyncFunc<(String, i64), Option<bool>>,
    ) -> RustResult<Vec<Sample>> {
        for sample in samples {
            let mut answers = Vec::new();
            for account in accounts {
                answers.push(rate.call((sample.name.clone(), account.balance())).await?);
            }
            self.samples.push(Sample {
                answers,
                ..sample.clone()
            });
        }
        Ok(self.samples.clone())
    }

    /// Every kind of optional argument in one call: `sample` renamed to `name`, with `flags` mapped
    /// by `map`; `seen` gets the number of flags.
    pub fn push_optional(
        &mut self,
        sample: Option<Sample>,
        name: Option<&str>,
        flags: Option<&[bool]>,
        map: Option<Func<bool, bool>>,
        seen: Option<Callback<u32>>,
    ) -> RustResult<Option<Sample>> {
        let Some(mut sample) = sample else {
            return Ok(None);
        };
        sample.name = name.unwrap_or(&sample.name).to_owned();
        sample.flags = flags.unwrap_or(&sample.flags).to_vec();
        if let Some(map) = map {
            for flag in &mut sample.flags {
                *flag = map.call(*flag)?;
            }
        }
        if let Some(seen) = seen {
            seen.call(sample.flags.len() as u32);
        }
        Ok(Some(self.push(sample)))
    }

    /// `push_optional` that reads `name` and `flags` only after it has awaited `ready`.
    pub async fn push_optional_later(
        &mut self,
        sample: Option<Sample>,
        name: Option<&str>,
        flags: Option<&[bool]>,
        ready: Option<AsyncFunc<(), ()>>,
        seen: Option<Callback<u32>>,
    ) -> RustResult<Option<Sample>> {
        if let Some(ready) = ready {
            ready.invoke().await?;
        }
        self.push_optional(sample, name, flags, None, seen)
    }

    /// `base` with the mask `mask(balance)` for every account, called as the stream is pulled.
    pub fn masked(
        &self,
        base: Sample,
        accounts: Vec<Arc<Account>>,
        mask: AsyncFunc<i64, Option<Vec<bool>>>,
    ) -> impl Stream<Item = RustResult<Sample>> {
        stream::iter(accounts).then(move |account| {
            let (base, call) = (base.clone(), mask.call(account.balance()));
            async move {
                Ok(Sample {
                    mask: call.await?,
                    ..base
                })
            }
        })
    }
}

/// Everything at once on a free function: `base` with the flags of `flags()`, unless either is
/// missing; `done` gets the number of accounts.
#[dotnet_export(class = "CrossFunctions")]
pub fn flagged(
    base: Option<Sample>,
    accounts: Option<Vec<Arc<Account>>>,
    flags: Func<(), Option<Vec<bool>>>,
    done: Callback<i64>,
) -> RustResult<Option<Sample>> {
    done.call(accounts.map_or(-1, |a| a.len() as i64));
    Ok(match (base, flags.invoke()?) {
        (Some(base), Some(flags)) => Some(Sample { flags, ..base }),
        _ => None,
    })
}
