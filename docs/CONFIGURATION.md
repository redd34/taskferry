# Configuration and diagnostics

## The Tokio runtime

Each native library (cdylib) has one global multi-thread Tokio runtime. It starts with the first call into
the library, any exported call, sync ones included. Until then it can be configured; afterwards the settings are
fixed for the life of the process.

Defaults: one worker thread per CPU core, Tokio's blocking-pool limit (512), threads named `taskferry`, Rust's
default thread stack size (2 MiB), all drivers enabled (`enable_all`).

Settings apply in this order, later ones winning:

1. Defaults.
2. Environment variables, read when the runtime starts:

   | Variable | Meaning |
   |---|---|
   | `TASKFERRY_WORKER_THREADS` | Async worker threads (positive integer) |
   | `TASKFERRY_MAX_BLOCKING_THREADS` | Blocking-pool limit, which bounds concurrent `#[taskferry(blocking)]` bodies (positive integer). A low limit can deadlock `mutable` objects ([BUGS.md](BUGS.md), B31) |

   An invalid value is ignored, with a message on stderr. They must be in the process environment before it
   starts: `Environment.SetEnvironmentVariable` in .NET does not change the native environment on Linux / macOS,
   so set them in the launching shell, container or service definition.
3. Code, before the first call:

   **From .NET**

   ```csharp
   // NativeMethods.Library is generated in your bindings' namespace; resolving it does not start the runtime.
   NativeMethods.Library.ConfigureRuntime(new RustRuntimeOptions
   {
       WorkerThreads = 4,          // 0 = keep the default / environment value
       MaxBlockingThreads = 16,
       ThreadStackSize = 4 << 20,  // bytes
       ThreadName = "tokenizer",
   });
   ```

   It throws `InvalidOperationException` once the runtime has started (call it early, e.g. at the top of `Main`
   or in your host's startup), and `ArgumentOutOfRangeException` for negative values.

   **From Rust**

   ```rust
   taskferry::runtime::configure(|builder| {
       builder.worker_threads(4).on_thread_start(|| { /* e.g. set thread priority */ });
   })?; // Err(RuntimeAlreadyStarted) once started
   ```

   The closure receives the builder with the defaults and environment variables applied. Several calls before
   the start all apply, in order. It cannot be called from a `#[dotnet_export]` function to configure that same
   runtime: every exported call starts the runtime before its body runs. Use it from Rust code that runs first
   (a Rust host, tests), or use `ConfigureRuntime` from .NET, which goes through the
   `taskferry_runtime_configure` export of `taskferry-core`.

If the configuration panics or the configured runtime fails to build, the library logs to stderr and starts with
the defaults instead, so calls keep working.

## Async call context pool

Every async call rents a call context (its `IValueTaskSource`, pinned inputs and cancellation bridge) from a pool
per async signature. Calls beyond the pool size that are in flight at the same time allocate a context (about
190 B plus a `GCHandle`), which is discarded when the call completes.

The pool bound is `RustTaskBridge.MaxPooledContexts`, per async signature (generic instantiation of
`RustTaskContext`). Pools start empty and grow up to the bound as contexts are returned; they never give memory
back unless the bound is lowered. Default: 1024 (`RustTaskBridge.DefaultMaxPooledContexts`). A pool holds only as
many contexts as were in flight at once, so the bound costs nothing until that concurrency is reached; at the bound
one signature retains about 0.2 MB (0.7 MB once string arguments were passed). To change it:

- in code, at any time (takes effect for later returns): `RustTaskBridge.MaxPooledContexts = 1024;`
- in the project file (runtimeconfig, works with NativeAOT):

  ```xml
  <ItemGroup>
    <RuntimeHostConfigurationOption Include="Taskferry.MaxPooledContexts" Value="1024" />
  </ItemGroup>
  ```
- with the environment variable `TASKFERRY_MAX_POOLED_CONTEXTS=1024`.

Raise it if your application keeps more calls of one signature in flight at once, lower it to cap retained
memory; each pooled context
retains about 190 B, a `GCHandle` and, once a string argument was passed, a 512 B native scratch buffer.
`RustDiagnostics.PoolStats` reports `ContextsAllocated` (pool misses), `ContextsTrimmed` (returns to a full pool)
and `HighWater` (most idle contexts one pool held), summed over all signatures; `RustDiagnostics.ResetPoolStats()`
zeroes them, e.g. to measure one phase of a workload.

## Diagnostics

`RustDiagnostics` gathers the counters:

| Member | Meaning |
|---|---|
| `LiveHandles` | Async calls and stream pulls Rust has not called back yet |
| `LiveBuffers` | Rust buffers owned by .NET (such as undisposed `IMemoryOwner<T>`s), all loaded libraries |
| `LiveCancelCells` | Cancellation cells allocated, all loaded libraries |
| `PoolStats` | Call context pool counters (above) |
| `TrackLeaks`, `LeaksDetected`, `LeakDetected` | Leak tracking (below) |

`RustTaskBridge.LiveHandles` and `RustLibrary.LiveBuffers` / `LiveCancelCells` (one library) still work.

### Finding undisposed `IMemoryOwner<T>`s

An `IMemoryOwner<T>` returned by Rust owns a Rust buffer and must be disposed. It has no finalizer, on purpose:
a `Span<T>` over it does not keep it alive, so freeing from the garbage collector could pull the memory from under
code still reading it (CA2015). A forgotten `Dispose` therefore leaks the buffer; `LiveBuffers` grows.

Leak tracking finds the culprit:

```csharp
RustDiagnostics.TrackLeaks = true;
RustDiagnostics.LeakDetected += (_, leak) => logger.LogWarning("{Leak}", leak); // type, length, creation stack
```

or, without code changes, `TASKFERRY_TRACK_LEAKS=1` (or the AppContext switch `Taskferry.TrackLeaks`, e.g.
`<RuntimeHostConfigurationOption Include="Taskferry.TrackLeaks" Value="true" />`).

While it is on, every owner created records its creation stack trace. When an owner is garbage collected without
having been disposed, `LeakDetected` is raised on the finalizer thread (handlers must be quick; exceptions are
ignored) and `LeaksDetected` is incremented. The buffer is still not freed. Owners created while tracking was off
are not tracked. Off, tracking costs one static field read per owner and no allocation; on, each owner also
allocates a stack trace, so keep it for debugging and tests.
