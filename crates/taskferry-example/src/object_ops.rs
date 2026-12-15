//! Exports for `ObjectSurfaceTests`: exported objects returned from and passed to other
//! methods and free functions, and async constructors.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
