using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary>Exported objects as return values and parameters, and async constructors (object_ops.rs).</summary>
public class ObjectSurfaceTests
{
    private static async Task<Ledger> NewLedger(string name = "main") => await Ledger.CreateAsync(name, 0);

    [Fact]
    public async Task ObjectReturns_SyncAsyncOptionalAndFreeFunction()
    {
        long before = ObjectFunctions.LiveAccounts();
        using (Ledger ledger = await NewLedger())
        {
            using Account a = ledger.OpenAccount(7, 50);
            Assert.Equal(7u, a.Id());
            Assert.Equal(50, a.Balance());

            using Account b = await ledger.OpenAccountAsync(8, 1);
            Assert.Equal(8u, b.Id());
            Assert.Equal(100, b.Balance());

            using Account c = ledger.TryOpenAccount(9);
            Assert.Equal(9u, c.Id());

            using Account d = ObjectFunctions.MakeAccount(10, 5);
            Assert.Equal(5, d.Balance());

            // A method returning a new object of its own type.
            using Account e = a.Split(20);
            Assert.Equal(1007u, e.Id());
            Assert.Equal(20, e.Balance());
            Assert.Equal(30, a.Balance());

            Assert.Equal(before + 5, ObjectFunctions.LiveAccounts());
        }
        Assert.Equal(before, ObjectFunctions.LiveAccounts());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task ObjectReturns_ErrorsBecomeExceptionsWithoutLeaking()
    {
        long before = ObjectFunctions.LiveAccounts();
        using Ledger ledger = await NewLedger();
        var sync = Assert.Throws<RustFfiException>(() => ledger.TryOpenAccount(0));
        Assert.Contains("reserved", sync.Message);
        var async = await Assert.ThrowsAsync<RustFfiException>(async () => await ledger.OpenAccountAsync(0, 1));
        Assert.Contains("reserved", async.Message);
        Assert.Equal(before, ObjectFunctions.LiveAccounts());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task SharedArcObjects_RegisterAndFind()
    {
        long before = ObjectFunctions.LiveAccounts();
        using (Ledger ledger = await NewLedger())
        {
            using (Account a = ledger.OpenAccount(1, 10))
            {
                ledger.Register(a); // Arc<Account> parameter: the ledger keeps its own reference
            }
            // The .NET wrapper is gone but the ledger still holds the account.
            Assert.Equal(before + 1, ObjectFunctions.LiveAccounts());
            Assert.Null(ledger.Find(2));
            using (Account? found = ledger.Find(1))
            {
                Assert.NotNull(found);
                Assert.Equal(10, found.Balance());
                using Account? again = ledger.Find(1);
                // Both wrappers share one Rust object.
                found.Split(4).Dispose();
                Assert.Equal(6, again!.Balance());
            }
            ledger.Clear();
            Assert.Equal(before, ObjectFunctions.LiveAccounts());
        }
        Assert.Equal(before, ObjectFunctions.LiveAccounts());
    }

    [Fact]
    public async Task ObjectParameters_SyncAndAsync()
    {
        using Ledger ledger = await NewLedger("one");
        using Ledger twin = await NewLedger("one");
        using Ledger other = await NewLedger("two");
        using Account from = ledger.OpenAccount(1, 100);
        using Account to = ledger.OpenAccount(2, 5);

        Assert.Equal(100, ledger.BalanceOf(from));
        Assert.True(ledger.SameName(twin));
        Assert.False(ledger.SameName(other));

        Assert.Equal(35, await ledger.TransferAsync(from, to, 30, 1));
        Assert.Equal(70, from.Balance());
        var error = await Assert.ThrowsAsync<RustFfiException>(async () => await ledger.TransferAsync(from, to, 1000, 0));
        Assert.Contains("insufficient", error.Message);
        Assert.Equal(105, await ObjectFunctions.TotalAsync(from, to, 1));
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task DisposingArgumentsMidFlight_KeepsRustStateAlive()
    {
        long before = ObjectFunctions.LiveAccounts();
        using Ledger ledger = await NewLedger();
        Account from = ledger.OpenAccount(1, 100);
        Account to = ledger.OpenAccount(2, 0);
        var transfers = Enumerable.Range(0, 20).Select(_ => ledger.TransferAsync(from, to, 1, 50).AsTask()).ToList();
        var total = ObjectFunctions.TotalAsync(from, to, 300).AsTask(); // reads after the transfers
        from.Dispose();
        to.Dispose();
        Assert.True(from.IsClosed);
        // The in-flight calls hold their own references: the accounts are still alive.
        Assert.Equal(before + 2, ObjectFunctions.LiveAccounts());

        long[] results = await Task.WhenAll(transfers);
        Assert.Equal(Enumerable.Range(1, 20).Select(i => (long)i), results.Order());
        Assert.Equal(100, await total);
        Assert.Equal(before, ObjectFunctions.LiveAccounts());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task DisposedArguments_ThrowObjectDisposedException()
    {
        long before = ObjectFunctions.LiveAccounts();
        using Ledger ledger = await NewLedger();
        using Account live = ledger.OpenAccount(1, 10);
        Account dead = ledger.OpenAccount(2, 10);
        dead.Dispose();

        Assert.Throws<ObjectDisposedException>(() => ledger.BalanceOf(dead));
        Assert.Throws<ObjectDisposedException>(() => ledger.Register(dead));
        Assert.Throws<ObjectDisposedException>(() => ledger.TransferAsync(live, dead, 1, 0));
        Assert.Throws<ObjectDisposedException>(() => ObjectFunctions.TotalAsync(dead, live, 0));
        Assert.Throws<ArgumentNullException>(() => ledger.BalanceOf(null!));

        Ledger closed = await NewLedger();
        closed.Dispose();
        Assert.Throws<ObjectDisposedException>(() => ledger.SameName(closed));
        Assert.Throws<ObjectDisposedException>(() => closed.OpenAccount(3, 0));

        // Nothing started: no call context or Rust reference leaked, and the live account still works.
        Assert.Equal(10, ledger.BalanceOf(live));
        Assert.Equal(before + 1, ObjectFunctions.LiveAccounts());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task AsyncConstructors_SuccessErrorAndCancellation()
    {
        long ledgers = ObjectFunctions.LiveLedgers(), accounts = ObjectFunctions.LiveAccounts();

        using (Ledger ledger = await Ledger.CreateAsync("books", 5))
        using (Account account = await Account.OpenAsync(3, 42, 5))
        {
            Assert.Equal("books", ledger.Name());
            Assert.Equal(42, account.Balance());
            Assert.Equal(ledgers + 1, ObjectFunctions.LiveLedgers());
        }

        var error = await Assert.ThrowsAsync<RustFfiException>(async () => await Ledger.CreateAsync("", 0));
        Assert.Contains("needs a name", error.Message);
        await Assert.ThrowsAsync<RustFfiException>(async () => await Account.OpenAsync(0, 1, 0));

        using var cts = new CancellationTokenSource();
        var pending = Account.OpenAsync(4, 1, 60_000, cts.Token).AsTask();
        cts.Cancel();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => pending);
        await Assert.ThrowsAnyAsync<OperationCanceledException>(async () => await Ledger.CreateAsync("x", 0, cts.Token));

        Assert.Equal(ledgers, ObjectFunctions.LiveLedgers());
        Assert.Equal(accounts, ObjectFunctions.LiveAccounts());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Theory]
    [InlineData(0)] // every item ready: pulled in batches
    [InlineData(1)] // one item per pull
    public async Task StreamOfObjects_ArrivesInOrder_OneWrapperPerItem(int delayMs)
    {
        long before = ObjectFunctions.LiveAccounts();
        using Ledger ledger = await NewLedger();
        var accounts = new List<Account>();
        await foreach (Account account in ledger.OpenAccounts(1, 40, 0, (ulong)delayMs)) accounts.Add(account);
        Assert.Equal(Enumerable.Range(1, 40).Select(i => (uint)i), accounts.Select(a => a.Id()));
        Assert.Equal(Enumerable.Range(1, 40).Select(i => (long)i), accounts.Select(a => a.Balance()));
        // The consumer owns every yielded wrapper.
        Assert.Equal(before + 40, ObjectFunctions.LiveAccounts());
        accounts.ForEach(a => a.Dispose());
        Assert.Equal(before, ObjectFunctions.LiveAccounts());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task StreamOfObjects_EarlyBreak_ReleasesPrefetchedObjects()
    {
        long before = ObjectFunctions.LiveAccounts();
        using Ledger ledger = await NewLedger();
        await foreach (Account account in ledger.OpenAccounts(1, 1_000, 0, 0))
        {
            using (account)
            {
                // Ready items were prefetched with this one: Rust objects not yet handed out.
                Assert.True(ObjectFunctions.LiveAccounts() > before + 1);
                if (account.Id() == 3) break;
            }
        }
        Assert.Equal(before, ObjectFunctions.LiveAccounts());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task StreamOfObjects_DisposeOrCancel_ReleasesPrefetchedObjects()
    {
        long before = ObjectFunctions.LiveAccounts();
        using Ledger ledger = await NewLedger();

        // Dispose after the first pull.
        var e = ledger.OpenAccounts(1, 1_000, 0, 0).GetAsyncEnumerator();
        Assert.True(await e.MoveNextAsync());
        e.Current.Dispose();
        Assert.True(ObjectFunctions.LiveAccounts() > before);
        await e.DisposeAsync();
        Assert.Equal(before, ObjectFunctions.LiveAccounts());

        // Cancel, then drain: the prefetched items still come, then the cancellation.
        using var cts = new CancellationTokenSource();
        int seen = 0;
        await Assert.ThrowsAnyAsync<OperationCanceledException>(async () =>
        {
            await foreach (Account account in ledger.OpenAccounts(1, 1_000, 0, 0, cts.Token))
            {
                account.Dispose();
                if (++seen == 2) cts.Cancel();
            }
        });
        Assert.True(seen < 1_000);
        Assert.Equal(before, ObjectFunctions.LiveAccounts());

        // Cancel, then dispose without draining.
        using var cts2 = new CancellationTokenSource();
        e = ledger.OpenAccounts(1, 1_000, 0, 0, cts2.Token).GetAsyncEnumerator(cts2.Token);
        Assert.True(await e.MoveNextAsync());
        e.Current.Dispose();
        cts2.Cancel();
        await e.DisposeAsync();
        Assert.Equal(before, ObjectFunctions.LiveAccounts());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task StreamOfObjects_ErrorMidStream_AfterTheItemsBeforeIt()
    {
        long before = ObjectFunctions.LiveAccounts();
        using Ledger ledger = await NewLedger();
        var ids = new List<uint>();
        var error = await Assert.ThrowsAsync<RustFfiException>(async () =>
        {
            await foreach (Account account in ledger.OpenAccounts(1, 100, 6, 0))
            {
                using (account) ids.Add(account.Id());
            }
        });
        Assert.Contains("cannot open account 6", error.Message);
        Assert.Equal([1u, 2, 3, 4, 5], ids);
        Assert.Equal(before, ObjectFunctions.LiveAccounts());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task StreamsOfSharedOptionalAndVecObjects()
    {
        long before = ObjectFunctions.LiveAccounts(), buffers = NativeMethods.Library.LiveBuffers;
        using (Ledger ledger = await NewLedger())
        {
            for (uint id = 1; id <= 3; id++)
            {
                using Account a = ledger.OpenAccount(id, id * 10);
                ledger.Register(a);
            }

            // Arc<T> items: the ledger's own accounts.
            var balances = new List<long>();
            await foreach (Account account in ledger.Registered())
            {
                using (account) balances.Add(account.Balance());
            }
            Assert.Equal([10L, 20, 30], balances);

            // Option<Arc<T>> items, and an early break that leaves some prefetched.
            var found = new List<uint?>();
            await foreach (Account? account in ledger.Lookup(new uint[] { 2, 9, 1, 3, 3, 3 }))
            {
                using (account) found.Add(account?.Id());
                if (found.Count == 3) break;
            }
            Assert.Equal([2u, null, 1u], found);

            // Vec<Arc<T>> items: a disposed array per item, and prefetched arrays released on break.
            int rounds = 0;
            await foreach (Account[] snapshot in ledger.Snapshots(10))
            {
                Assert.Equal([1u, 2, 3], snapshot.Select(a => a.Id()));
                foreach (Account a in snapshot) a.Dispose();
                if (++rounds == 2) break;
            }

            ledger.Clear();
            Assert.Equal(before, ObjectFunctions.LiveAccounts());
        }
        Assert.Equal(buffers, NativeMethods.Library.LiveBuffers);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task VecOfObjects_SyncAndAsync()
    {
        long before = ObjectFunctions.LiveAccounts();
        using (Ledger ledger = await NewLedger())
        {
            Assert.Empty(ledger.Accounts());
            foreach (uint id in new uint[] { 3, 1, 2 })
            {
                using Account a = ledger.OpenAccount(id, id);
                ledger.Register(a);
            }
            Account[] sync = ledger.Accounts();
            Account[] async = await ledger.AccountsAsync(1);
            Assert.Equal([1u, 2, 3], sync.Select(a => a.Id()));
            Assert.Equal([1u, 2, 3], async.Select(a => a.Id()));
            // Shared: the wrappers of both arrays point at the ledger's objects.
            sync[0].Split(1).Dispose();
            Assert.Equal(0, async[0].Balance());
            ledger.Clear();
            Assert.Equal(before + 3, ObjectFunctions.LiveAccounts());
            foreach (Account a in sync.Concat(async)) a.Dispose();
        }
        Assert.Equal(before, ObjectFunctions.LiveAccounts());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task OptionalObjectParameters_NullSomeAndDisposed()
    {
        long before = ObjectFunctions.LiveAccounts();
        using (Ledger ledger = await NewLedger())
        {
            using Account account = ledger.OpenAccount(1, 42);
            Assert.Equal(42, ledger.BalanceOr(account, -1));
            Assert.Equal(-1, ledger.BalanceOr(null, -1));
            Assert.Equal(42, await ledger.BalanceOrAsync(account, -1, 1));
            Assert.Equal(-1, await ledger.BalanceOrAsync(null, -1, 1));

            Assert.False(ledger.RegisterMaybe(null));
            Assert.False(await ledger.RegisterMaybeAsync(null, 1));
            Assert.True(ledger.RegisterMaybe(account));
            using (Account other = ledger.OpenAccount(2, 0))
            {
                Assert.True(await ledger.RegisterMaybeAsync(other, 1));
            }
            // The ledger keeps its own references (Option<Arc<T>>).
            Assert.Equal([1u, 2], ledger.Accounts().Select(a => { using (a) return a.Id(); }));

            Account dead = ledger.OpenAccount(3, 0);
            dead.Dispose();
            Assert.Throws<ObjectDisposedException>(() => ledger.BalanceOr(dead, 0));
            Assert.Throws<ObjectDisposedException>(() => ledger.RegisterMaybe(dead));
            Assert.Throws<ObjectDisposedException>(() => ledger.BalanceOrAsync(dead, 0, 0));
            Assert.Throws<ObjectDisposedException>(() => ledger.RegisterMaybeAsync(dead, 0));
            ledger.Clear();
        }
        Assert.Equal(before, ObjectFunctions.LiveAccounts());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task OptionalObjectParameters_AsyncKeepsTheArgumentAlive()
    {
        long before = ObjectFunctions.LiveAccounts();
        using Ledger ledger = await NewLedger();
        Account account = ledger.OpenAccount(1, 7);
        var pending = ledger.BalanceOrAsync(account, -1, 50).AsTask();
        account.Dispose();
        Assert.Equal(before + 1, ObjectFunctions.LiveAccounts());
        Assert.Equal(7, await pending);
        Assert.Equal(before, ObjectFunctions.LiveAccounts());
    }

    [Fact]
    public async Task UnobservedObjectResults_AreReleasedByTheFinalizer()
    {
        long before = ObjectFunctions.LiveAccounts();
        using Ledger ledger = await NewLedger();
        Drop(ledger);
        Assert.True(await Poll.Until(() =>
        {
            GC.Collect();
            GC.WaitForPendingFinalizers();
            return ObjectFunctions.LiveAccounts() == before;
        }, TimeSpan.FromSeconds(10)));

        static void Drop(Ledger ledger)
        {
            _ = ledger.OpenAccount(1, 1);
            _ = ledger.OpenAccountAsync(2, 0).AsTask().Result;
        }
    }
}
