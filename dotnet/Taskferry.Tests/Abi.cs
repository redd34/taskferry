using System.Runtime.InteropServices;

namespace Taskferry.Tests;

/// <summary>
/// Pointer-size and alignment rules the layout-parity tests are written in, so they hold on 32-bit
/// (win-x86) as well as 64-bit processes. The same rules are asserted on the Rust side
/// (<c>layout_matches_csharp</c> in taskferry-core/src/memory.rs, <c>record_layouts</c> in
/// taskferry-example/src/types_ops.rs).
/// </summary>
internal static class Abi
{
    /// <summary>Pointer / <c>usize</c> size: 8 or 4.</summary>
    public static readonly int P = IntPtr.Size;

    /// <summary><c>f64</c> alignment: 4 on 32-bit x86 outside Windows (i386 SysV ABI), else 8.</summary>
    public static readonly int DoubleAlign =
        RuntimeInformation.ProcessArchitecture == Architecture.X86 && !OperatingSystem.IsWindows() ? 4 : 8;
}
