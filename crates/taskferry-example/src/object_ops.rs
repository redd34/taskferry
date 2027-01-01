//! Exports for `ObjectSurfaceTests`: exported objects returned from and passed to other
//! methods and free functions, and async constructors.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{stream, Stream, StreamExt};
use taskferry_core::{RustError, RustResult};
use taskferry_macros::dotnet_export;

/// Live `Account` / `Ledger` values (incremented on creation, decremented on drop).
static LIVE_ACCOUNTS: AtomicI64 = AtomicI64::new(0);
static LIVE_LEDGERS: AtomicI64 = AtomicI64::new(0);

/// An account handed out by a `Ledger` and passed back into it.
#[dotnet_export]
pub struct Account {
    id: u32,
    balance: AtomicI64,
}

impl Account {
    fn create(id: u32, balance: i64) -> Self {
        LIVE_ACCOUNTS.fetch_add(1, Ordering::Relaxed);
        Account {
            id,
            balance: AtomicI64::new(balance),
        }
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        LIVE_ACCOUNTS.fetch_sub(1, Ordering::Relaxed);
    }
}

#[dotnet_export]
impl Account {
    pub fn new(id: u32, balance: i64) -> Self {
        Account::create(id, balance)
    }

    /// Async constructor (`OpenAsync`): fails for id 0, honours cancellation while it waits.
    pub async fn open(id: u32, balance: i64, delay_ms: u64) -> RustResult<Self> {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if id == 0 {
            return Err(RustError::new("account id 0 is reserved"));
        }
        Ok(Account::create(id, balance))
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn balance(&self) -> i64 {
        self.balance.load(Ordering::SeqCst)
    }

    /// A new object of the method's own type.
    pub fn split(&self, amount: i64) -> Self {
        self.balance.fetch_sub(amount, Ordering::SeqCst);
        Account::create(self.id + 1000, amount)
    }
}

/// Owns accounts and moves money between them.
#[dotnet_export]
pub struct Ledger {
    name: String,
    accounts: Mutex<HashMap<u32, Arc<Account>>>,
}

impl Drop for Ledger {
    fn drop(&mut self) {
        LIVE_LEDGERS.fetch_sub(1, Ordering::Relaxed);
    }
}

#[dotnet_export]
impl Ledger {
    /// Async `new` (`CreateAsync`): fails for an empty name, honours cancellation.
    pub async fn new(name: String, delay_ms: u64) -> RustResult<Self> {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if name.is_empty() {
            return Err(RustError::new("a ledger needs a name"));
        }
        LIVE_LEDGERS.fetch_add(1, Ordering::Relaxed);
        Ok(Ledger {
            name,
            accounts: Mutex::new(HashMap::new()),
        })
    }

    pub fn name(&self) -> String {
        self.name.clone()
    }

    /// Sync object return (a new, unshared account).
    pub fn open_account(&self, id: u32, balance: i64) -> Account {
        Account::create(id, balance)
    }

    /// Sync `RustResult<Object>` return.
    pub fn try_open_account(&self, id: u32) -> RustResult<Account> {
        if id == 0 {
            return Err(RustError::new("account id 0 is reserved"));
        }
        Ok(Account::create(id, 0))
    }

    /// Async object return.
    pub async fn open_account_async(&self, id: u32, delay_ms: u64) -> RustResult<Account> {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if id == 0 {
            return Err(RustError::new("account id 0 is reserved"));
        }
        Ok(Account::create(id, 100))
    }

    /// `Arc<T>` parameter: the ledger keeps its own reference.
    pub fn register(&self, account: Arc<Account>) {
        self.accounts.lock().unwrap().insert(account.id(), account);
    }

    /// `Option<Arc<T>>` return: shares a registered account with .NET.
    pub fn find(&self, id: u32) -> Option<Arc<Account>> {
        self.accounts.lock().unwrap().get(&id).cloned()
    }

    pub fn clear(&self) {
        self.accounts.lock().unwrap().clear();
    }

    /// Sync `&T` parameter.
    pub fn balance_of(&self, account: &Account) -> i64 {
        account.balance()
    }

    /// Async `&T` parameters: both accounts stay alive until the transfer finishes even if
    /// .NET disposes them while it waits.
    pub async fn transfer(
        &self,
        from: &Account,
        to: &Account,
        amount: i64,
        delay_ms: u64,
    ) -> RustResult<i64> {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if from.balance() < amount {
            return Err(RustError::new("insufficient funds"));
        }
        from.balance.fetch_sub(amount, Ordering::SeqCst);
        Ok(to.balance.fetch_add(amount, Ordering::SeqCst) + amount)
    }

    /// `&Self` parameter: an object of the method's own type.
    pub fn same_name(&self, other: &Self) -> bool {
        self.name == other.name
    }

    /// `Option<&T>` parameter: the account's balance, or `fallback` for none.
    pub fn balance_or(&self, account: Option<&Account>, fallback: i64) -> i64 {
        account.map_or(fallback, Account::balance)
    }

    /// Async `Option<&T>`: the account stays alive while the call waits.
    pub async fn balance_or_async(
        &self,
        account: Option<&Account>,
        fallback: i64,
        delay_ms: u64,
    ) -> i64 {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        account.map_or(fallback, Account::balance)
    }

    /// `Option<Arc<T>>` parameter: registers the account if there is one.
    pub fn register_maybe(&self, account: Option<Arc<Account>>) -> bool {
        account.map(|a| self.register(a)).is_some()
    }

    /// Async `Option<Arc<T>>`: the ledger keeps the account after the call.
    pub async fn register_maybe_async(&self, account: Option<Arc<Account>>, delay_ms: u64) -> bool {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        self.register_maybe(account)
    }

    /// `Vec<Arc<T>>` return: the registered accounts by id.
    pub fn accounts(&self) -> Vec<Arc<Account>> {
        let mut accounts: Vec<Arc<Account>> =
            self.accounts.lock().unwrap().values().cloned().collect();
        accounts.sort_by_key(|a| a.id);
        accounts
    }

    /// Async `Vec<Arc<T>>` return.
    pub async fn accounts_async(&self, delay_ms: u64) -> RustResult<Vec<Arc<Account>>> {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        Ok(self.accounts())
    }

    /// `&[Arc<T>]` parameter: the sum of the balances.
    pub fn total(&self, accounts: &[Arc<Account>]) -> i64 {
        accounts.iter().map(|a| a.balance()).sum()
    }

    /// `Vec<Arc<T>>` parameter: the ledger keeps every account; returns how many it holds.
    pub fn register_all(&self, accounts: Vec<Arc<Account>>) -> usize {
        let mut map = self.accounts.lock().unwrap();
        map.extend(accounts.into_iter().map(|a| (a.id, a)));
        map.len()
    }

    /// Async `&[Arc<T>]`: the accounts stay alive while the call waits, even if .NET disposes them.
    pub async fn total_async(&self, accounts: &[Arc<Account>], delay_ms: u64) -> i64 {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        self.total(accounts)
    }

    /// Async `Vec<Arc<T>>`.
    pub async fn register_all_async(&self, accounts: Vec<Arc<Account>>, delay_ms: u64) -> usize {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        self.register_all(accounts)
    }

    /// `&[Arc<Self>]`: how many of `others` share this ledger's name.
    pub fn count_same_name(&self, others: &[Arc<Self>]) -> u32 {
        others.iter().filter(|o| o.name == self.name).count() as u32
    }

    /// `Option<Vec<Arc<T>>>` parameter: the number of accounts, or -1 for none.
    pub fn count_or(&self, accounts: Option<Vec<Arc<Account>>>) -> i64 {
        accounts.map_or(-1, |a| a.len() as i64)
    }

    /// Async `Option<Vec<Arc<T>>>`: the sum of the balances, or -1 for none.
    pub async fn total_or_async(&self, accounts: Option<Vec<Arc<Account>>>, delay_ms: u64) -> i64 {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        accounts.map_or(-1, |a| self.total(&a))
    }

    /// `Option<Vec<Arc<T>>>` return: the registered accounts with these ids, or none if one is
    /// missing (so no ids is `Some` of none).
    pub fn find_all(&self, ids: Vec<u32>) -> Option<Vec<Arc<Account>>> {
        ids.into_iter().map(|id| self.find(id)).collect()
    }

    /// Async `RustResult<Option<Vec<Arc<T>>>>`.
    pub async fn find_all_async(
        &self,
        ids: Vec<u32>,
        delay_ms: u64,
    ) -> RustResult<Option<Vec<Arc<Account>>>> {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        Ok(self.find_all(ids))
    }

    /// Stream of optional object vectors: for each length, the first `len` registered accounts,
    /// or none for a negative length.
    pub fn prefixes(
        self: Arc<Self>,
        lens: Vec<i32>,
    ) -> impl Stream<Item = RustResult<Option<Vec<Arc<Account>>>>> {
        stream::iter(lens).map(move |len| {
            Ok(usize::try_from(len)
                .ok()
                .map(|len| self.accounts().into_iter().take(len).collect()))
        })
    }

    /// Stream taking `Vec<Arc<T>>`: the balance of each account, read as the stream is pulled.
    pub fn balances(accounts: Vec<Arc<Account>>) -> impl Stream<Item = RustResult<i64>> {
        stream::iter(accounts).map(|a| Ok(a.balance()))
    }

    /// Stream of new objects: accounts `first..first + count` (balance = id), all ready at
    /// once (so .NET prefetches them in batches) or one every `delay_ms`; fails instead of
    /// yielding the account `fail_at` (0: never).
    pub fn open_accounts(
        &self,
        first: u32,
        count: u32,
        fail_at: u32,
        delay_ms: u64,
    ) -> impl Stream<Item = RustResult<Account>> {
        stream::iter(first..first + count).then(move |id| async move {
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            if id == fail_at {
                return Err(RustError::new(format!("cannot open account {id}")));
            }
            Ok(Account::create(id, id as i64))
        })
    }

    /// Stream of shared objects: the registered accounts by id.
    pub fn registered(self: Arc<Self>) -> impl Stream<Item = RustResult<Arc<Account>>> {
        stream::iter(self.accounts().into_iter().map(Ok))
    }

    /// Stream of optional objects: the registered account for each id, or none.
    pub fn lookup(
        self: Arc<Self>,
        ids: Vec<u32>,
    ) -> impl Stream<Item = RustResult<Option<Arc<Account>>>> {
        stream::iter(ids).map(move |id| Ok(self.find(id)))
    }

    /// Stream of object vectors: the registered accounts, `rounds` times.
    pub fn snapshots(
        self: Arc<Self>,
        rounds: u32,
    ) -> impl Stream<Item = RustResult<Vec<Arc<Account>>>> {
        stream::iter(0..rounds).map(move |_| Ok(self.accounts()))
    }
}

/// Free function returning an object.
#[dotnet_export(class = "ObjectFunctions")]
pub fn make_account(id: u32, balance: i64) -> Account {
    Account::create(id, balance)
}

/// Free async function taking objects.
#[dotnet_export(class = "ObjectFunctions")]
pub async fn total_async(a: &Account, b: &Account, delay_ms: u64) -> i64 {
    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    a.balance() + b.balance()
}

#[dotnet_export(class = "ObjectFunctions")]
pub fn live_accounts() -> i64 {
    LIVE_ACCOUNTS.load(Ordering::Relaxed)
}

#[dotnet_export(class = "ObjectFunctions")]
pub fn live_ledgers() -> i64 {
    LIVE_LEDGERS.load(Ordering::Relaxed)
}
