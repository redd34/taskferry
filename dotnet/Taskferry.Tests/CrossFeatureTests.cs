using System.Runtime.CompilerServices;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary>
/// Data structs and <c>bool</c> lists together with <c>mutable</c> objects, delegates and object arrays (cross_ops.rs).
/// </summary>
public class CrossFeatureTests
{
    private static Sample S(string name, params bool[] flags) => new()
    {
        Name = name,
        Flags = flags,
        Rows = [],
        Answers = [],
        ByFlag = new Dictionary<bool, bool[]>(),
    };

    private static Sample Full() => new()
    {
        Name = "é",
        Flags = [true, false, true],
        Mask = [],
        Rows = [[true], [], [false, false]],
        Answers = [null, true, false],
        ByFlag = new Dictionary<bool, bool[]> { [true] = [false], [false] = [] },
    };

    private static string Show(Sample? s) => s is null ? "-" : s.Name + ":" + Bits(s.Flags);

    private static string Show(IEnumerable<Sample>? samples) => samples is null ? "-" : string.Join(" ", samples.Select(Show));

    private static string Bits(IEnumerable<bool> flags) => string.Concat(flags.Select(f => f ? '1' : '0'));

    [Fact]
    public void BoolLists_InsideDataStructs_CrossInBothDirections()
    {
        using var recorder = Recorder.Create([]);
        // xUnit compares arrays and dictionaries by content.
        Assert.Equivalent(Full(), recorder.Push(Full()), strict: true);
        Assert.Equivalent(S("", true), recorder.Push(S("", true)), strict: true);
        Assert.Equal(
            "[Sample { name: \"é\", flags: [true, false, true], mask: Some([]), rows: [[true], [], [false, false]], " +
            "answers: [None, Some(true), Some(false)], by_flag: {false: [], true: [false]} }, " +
            "Sample { name: \"\", flags: [true], mask: None, rows: [], answers: [], by_flag: {} }]", recorder.Describe());

        // A C# bool holding another byte is `true`, and crosses as 1.
        bool two = true;
        Unsafe.As<bool, byte>(ref two) = 2;
        Assert.Equal([1, 0], recorder.Push(S("odd", two, false)).Flags.Select(f => Unsafe.As<bool, byte>(ref f)));
    }

    [Fact]
    public void MutableObject_TakesAndReturnsDataStructs()
    {
        using var recorder = Recorder.Create([S("a", true), S("b")]);
        Assert.Equal("a:1 b:", Show(recorder.Samples()));
        Assert.Equal("b:", Show(recorder.ReplaceLast(S("c", false))));
        Assert.Equal("c:0", Show(recorder.ReplaceLast(null)));
        Assert.Equal("a:1", Show(recorder.ReplaceLast(null)));
        Assert.Null(recorder.ReplaceLast(null));
        Assert.Empty(recorder.Samples());

        // An argument that cannot be encoded never reaches the object, and does not keep its lock.
        Assert.Throws<ArgumentNullException>(() => recorder.Push(null!));
        Assert.Throws<ArgumentException>(() => recorder.Push(S("x") with { Rows = null! }));
        Assert.Equal("d:", Show(recorder.Push(S("d"))));
    }

    [Fact]
    public async Task AsyncMethods_BorrowDataStructs_WhileTheyWaitForTheLock()
    {
        using var recorder = Recorder.Create([]);
        using var account = Account.Create(1, 5);
        var release = new TaskCompletionSource<bool?>(TaskCreationOptions.RunContinuationsAsynchronously);
        var holder = recorder.PushRatedLaterAsync([S("held")], [account], (_, _, _) => new ValueTask<bool?>(release.Task));

        var calls = Enumerable.Range(0, 50).Select(i => recorder.ExtendLaterAsync([S($"{i}", true, false), S("-")], 0).AsTask()).ToArray();
        using var cts = new CancellationTokenSource();
        var cancelled = recorder.ExtendLaterAsync([S("cancelled")], 0, cts.Token);
        var last = recorder.LastLaterAsync(0);
        cts.Cancel();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(async () => await cancelled);
        GC.Collect();
        Assert.DoesNotContain(calls, c => c.IsCompleted);
        release.SetResult(null);
        await holder;
        for (int i = 0; i < calls.Length; i++) Assert.Equal(2 * (i + 1) + 1, (await calls[i]).Length);
        Assert.Equal("-:", Show(await last));
        Assert.Equal("held: " + string.Join(" ", Enumerable.Range(0, 50).Select(i => $"{i}:10 -:")), Show(recorder.Samples()));

        // On the blocking pool: 1 and 2, not -.
        Assert.Equal("held: 0:10 -: 1:01 -: 2:01 -:", Show((await recorder.InvertAsync([S("1"), S("2"), S("none")])).Take(7)));

        using var empty = Recorder.Create([]);
        Assert.Null(await empty.LastLaterAsync(0));
    }

    [Theory]
    [InlineData(int.MaxValue)]
    [InlineData(3)]
    public async Task StreamMethods_YieldDataStructs(int take)
    {
        long buffers = RustDiagnostics.LiveBuffers;
        using var recorder = Recorder.Create(Enumerable.Range(0, 40).Select(i => S($"{i}", i % 2 == 0)).ToArray());
        var tails = new List<int?>();
        await foreach (Sample[]? tail in recorder.Tails())
        {
            tails.Add(tail?.Length);
            if (tails.Count == take) break;
        }
        Assert.Equal(Enumerable.Range(0, 40).Select(i => (int?)(40 - i)).Append(null).Take(take), tails);

        var drained = new List<string>();
        await foreach (Sample sample in recorder.Drain(S("first")))
        {
            drained.Add(Show(sample));
            if (drained.Count == take) break;
        }
        Assert.Equal(Enumerable.Range(0, 40).Select(i => $"{i}:{(i % 2 == 0 ? 1 : 0)}").Prepend("first:").Take(take), drained);
        Assert.Empty(recorder.Samples()); // moved into the stream, also what was not consumed
        Assert.Equal(buffers, RustDiagnostics.LiveBuffers);
    }

    [Fact]
    public async Task DataStructs_WithDelegatesAndObjectArrays()
    {
        long callbacks = RustCallbacks.LiveCallbacks, accounts = ObjectFunctions.LiveAccounts();
        using (var poor = Account.Create(1, 5))
        using (var rich = Account.Create(2, 500))
        using (var recorder = Recorder.Create([]))
        {
            // Sync: `&[Arc<T>]` and a Func.
            Assert.Equal("s:01", Show(recorder.PushRated(S("s"), [poor, rich], (name, balance) => name == "s" && balance > 100)));

            // Async: the delegate finishes later, on another thread, while the call holds the lock.
            var rated = recorder.PushRatedLaterAsync([S("a"), S("b")], [poor, rich], async (name, balance, ct) =>
            {
                await Task.Delay(1, ct);
                return name == "a" ? balance > 100 : null;
            });
            var after = recorder.LastLaterAsync(0);
            Sample[] all = await rated;
            Assert.Equal([], all[0].Answers);
            Assert.Equal([false, true], all[1].Answers);
            Assert.Equal([null, null], all[2].Answers);
            Assert.Equal("b:", Show(await after));

            // Stream: owns the objects, the data struct and the delegate.
            var masks = new List<string>();
            await foreach (var sample in recorder.Masked(S("m", true), [poor, rich, poor],
                (balance, ct) => ValueTask.FromResult(balance > 100 ? new ReadOnlyMemory<bool>([true, false]) : (ReadOnlyMemory<bool>?)null)))
            {
                masks.Add($"{Show(sample)}/{(sample.Mask is null ? "-" : Bits(sample.Mask))}");
            }
            Assert.Equal(["m:1/-", "m:1/10", "m:1/-"], masks);

            // Free function: all of it optional.
            var counts = new List<long>();
            Assert.Equal("f:110", Show(CrossFunctions.Flagged(S("f"), [poor], () => new[] { true, true, false }, counts.Add)));
            Assert.Null(CrossFunctions.Flagged(S("f"), [], () => null, counts.Add));
            Assert.Null(CrossFunctions.Flagged(null, null, () => new[] { true }, counts.Add));
            Assert.Equal([1, 0, -1], counts);
        }
        Assert.True(SpinWait.SpinUntil(() => RustCallbacks.LiveCallbacks == callbacks, 5_000));
        Assert.Equal(accounts, ObjectFunctions.LiveAccounts());
    }

    [Fact]
    public async Task ObjectArrays_ChangedByTheCallsOwnDelegate()
    {
        long accounts = ObjectFunctions.LiveAccounts();
        using (var recorder = Recorder.Create([]))
        using (var a = Account.Create(1, 5))
        using (var b = Account.Create(2, 500))
        {
            // Rust sees the objects that were passed, and only their references are released afterwards.
            Account[] passed = [a, a];
            void Change() => (passed[0], passed[1]) = (b, null!);
            Assert.Equal("s:00", Show(recorder.PushRated(S("s"), passed, (_, balance) => { Change(); return balance > 100; })));

            passed = [a, a];
            // Called in the inline first poll, before PushRatedLaterAsync returns.
            Sample[] all = await recorder.PushRatedLaterAsync([S("t")], passed, (_, balance, _) => { Change(); return new ValueTask<bool?>(balance > 100); });
            Assert.Equal([false, false], all[1].Answers);

            Assert.Equal((5, 500), (a.Balance(), b.Balance()));
        }
        Assert.Equal(accounts, ObjectFunctions.LiveAccounts());
    }

    [Fact]
    public async Task OptionalArguments_OfEveryKind_InOneCall()
    {
        long callbacks = RustCallbacks.LiveCallbacks;
        var seen = new List<uint>();
        using (var recorder = Recorder.Create([]))
        {
            Assert.Null(recorder.PushOptional(null, null, null, null, null));
            Assert.Equal("s:10", Show(recorder.PushOptional(S("s", true, false), null, null, null, null)));
            // Empty is not null: it replaces the name and the flags.
            Assert.Equal(":", Show(recorder.PushOptional(S("s", true, false), "", ReadOnlyMemory<bool>.Empty, null, seen.Add)));
            Assert.Equal("é:01", Show(recorder.PushOptional(S("s"), "é", new[] { true, false }, f => !f, seen.Add)));
            Assert.Equal([0u, 2u], seen);

            Assert.Null(await recorder.PushOptionalLaterAsync(null, null, null, null, null));
            Assert.Equal("s:10", Show(await recorder.PushOptionalLaterAsync(S("s", true, false), null, null, null, null)));

            // Pending on the delegate: Rust still reads the pinned name and flags afterwards.
            var ready = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var pending = recorder.PushOptionalLaterAsync(S("s"), "later", new[] { true, true, false }, _ => new ValueTask(ready.Task), seen.Add);
            GC.Collect(2, GCCollectionMode.Forced, blocking: true, compacting: true);
            Assert.False(pending.IsCompleted);
            ready.SetResult();
            Assert.Equal("later:110", Show(await pending));
            Assert.Equal([0u, 2u, 3u], seen);

            // Failed by one delegate, or never started: the other one is released too.
            Assert.Throws<RustFfiException>(() => recorder.PushOptional(S("s", true), null, null, _ => throw new InvalidOperationException(), seen.Add));
            recorder.Dispose();
            Assert.Throws<ObjectDisposedException>(() => recorder.PushOptional(S("s"), "s", new[] { true }, null, seen.Add));
            Assert.Throws<ObjectDisposedException>(() => { _ = recorder.PushOptionalLaterAsync(S("s"), "s", new[] { true }, _ => default, null); });
        }
        Assert.True(SpinWait.SpinUntil(() => RustCallbacks.LiveCallbacks == callbacks, 5_000));
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task FailedCalls_ReleaseEveryArgument()
    {
        long callbacks = RustCallbacks.LiveCallbacks, accounts = ObjectFunctions.LiveAccounts();
        using (var account = Account.Create(1, 5))
        using (var recorder = Recorder.Create([]))
        {
            var disposed = Account.Create(2, 5);
            disposed.Dispose();
            Func<string, long, bool> rate = (_, _) => true;
            Func<string, long, CancellationToken, ValueTask<bool?>> rateLater = (_, _, _) => throw new InvalidOperationException("no rate");

            // Before the native call: the data struct, then an element of the object array.
            Assert.Throws<ArgumentNullException>(() => recorder.PushRated(null!, [account], rate));
            Assert.Throws<ArgumentNullException>(() => recorder.PushRated(S("s"), [account, null!], rate));
            Assert.Throws<ObjectDisposedException>(() => recorder.PushRated(S("s"), [account, disposed], rate));
            Assert.Throws<ArgumentNullException>(() => recorder.PushRated(S("s"), [account], null!));
            Assert.Throws<ObjectDisposedException>(() => { _ = recorder.PushRatedLaterAsync([S("s")], [disposed], rateLater); });

            // In the delegate, while the object is locked.
            var e = Assert.Throws<RustFfiException>(() => recorder.PushRated(S("s"), [account], (_, _) => throw new InvalidOperationException("no rate")));
            Assert.Contains("no rate", e.Message);
            e = await Assert.ThrowsAsync<RustFfiException>(async () => await recorder.PushRatedLaterAsync([S("s")], [account], rateLater));
            Assert.Contains("no rate", e.Message);
            e = Assert.Throws<RustFfiException>(() => recorder.PushRated(S("s"), [account], (_, _) => recorder.Samples().Length == 0));
            Assert.Contains("re-entrant", e.Message);

            // Cancelled while Rust awaits the delegate: its token is cancelled and the lock is free again.
            using var cts = new CancellationTokenSource();
            var token = new TaskCompletionSource<CancellationToken>(TaskCreationOptions.RunContinuationsAsynchronously);
            var pending = recorder.PushRatedLaterAsync([S("s")], [account], async (_, _, ct) =>
            {
                token.SetResult(ct);
                await Task.Delay(Timeout.Infinite, ct);
                return true;
            }, cts.Token);
            cts.Cancel();
            await Assert.ThrowsAnyAsync<OperationCanceledException>(async () => await pending);
            Assert.True(SpinWait.SpinUntil(() => token.Task.Result.IsCancellationRequested, 5_000));
            Assert.Empty(recorder.Samples());
        }
        Assert.True(SpinWait.SpinUntil(() => RustCallbacks.LiveCallbacks == callbacks && ObjectFunctions.LiveAccounts() == accounts, 5_000));
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }
}
