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
