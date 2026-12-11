using System.Runtime.CompilerServices;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary><c>bool</c> record fields (edge_ops.rs).</summary>
public class EdgeCaseTests
{
    /// <summary>Must match <c>switch_layout</c> in taskferry-example/src/edge_ops.rs (any pointer size).</summary>
    [Fact]
    public void BoolRecordLayoutParity()
    {
        Assert.Equal(3 * Abi.P, Unsafe.SizeOf<Switch>());
        // Field offsets: the generated load-time check compares them with Rust's (it would have thrown otherwise).
        using var ops = EdgeOps.Create();
        Assert.NotNull(NativeMethods.Library);
    }

    [Fact]
    public void BoolRecordFields_RoundTrip_ByValueAndInSlices()
    {
        using var ops = EdgeOps.Create();
        var s = new Switch(true, 41, false);
        Assert.True(s.On);
        Assert.Equal(new Switch(false, 42, false), ops.Flip(s));
        Assert.Equal(new Switch(true, 1, true), ops.Flip(new Switch(false, 0, true)));
        Assert.Equal("Switch { On = True, Count = 41, Visible = False }", s.ToString());
        Assert.Equal(2u, ops.CountOn([new(true, 0, false), new(false, 0, true), new(true, 0, true)]));
    }

    [Fact]
    public void BoolRecordFields_OtherThanZeroOrOne_AreRejected()
    {
        using var ops = EdgeOps.Create();
        var bad = new Switch(true, 0, false);
        Unsafe.As<Switch, byte>(ref bad) = 2; // `on` is the first byte
        var e = Assert.Throws<RustFfiException>(() => ops.Flip(bad));
        Assert.Equal(RustErrorCode.Error, e.Code);
        Assert.Contains("2 is not a valid `bool`", e.Message);
        Assert.Contains("not a valid `bool`", Assert.Throws<RustFfiException>(() => ops.CountOn([new(true, 0, true), bad])).Message);
    }
}
