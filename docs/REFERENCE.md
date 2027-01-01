# Reference

What `#[dotnet_export]` accepts, what it becomes in C#, and what is guaranteed. To set a project up, see
[GETTING_STARTED.md](GETTING_STARTED.md).

- [Supported types](#supported-types)
- [Data structs](#data-structs)
- [Callbacks](#callbacks)
- [Errors and panics](#errors-and-panics)
- [Arrow and other C interfaces](#arrow-and-other-c-interfaces)
- [How it works](#how-it-works)

## Supported types

| Rust | C# (sync method) | C# (async / stream method) |
|---|---|---|
| `u8`…`u64`, `i8`…`i64`, `usize`, `isize`, `f32`, `f64` | matching primitive | same |
| `bool` | `bool` | same |
| `&[T]` | `ReadOnlySpan<T>` | `ReadOnlyMemory<T>` (pinned until completion; not allowed on streams) |
| `&str` | `string` | `string` (not allowed on streams) |
| `String`, `Vec<T>` parameters (copied into Rust) | `string`, `ReadOnlySpan<T>` | `string`, `ReadOnlyMemory<T>` |
| `&[&str]`, `Vec<String>` parameters (copied into Rust during the call) | `ReadOnlySpan<string>` | `ReadOnlySpan<string>` (async), `string[]` (stream; `&[&str]` not allowed on streams) |
| `Vec<T>` return (not copied) | `IMemoryOwner<T>` | `ValueTask<IMemoryOwner<T>>` |
| `String` return (copied into a .NET string) | `string` | `ValueTask<string>` |
| `Vec<String>` return (copied) | `string[]` | `ValueTask<string[]>` |
| `Option<T>` (`T`: primitive, `bool`, `String`, `Vec<T>`, record, enum) | `T?` (`int?`, `string?`, `ReadOnlyMemory<T>?` / `IMemoryOwner<T>?`, …) | same |
| `Option<&str>`, `Option<&[T]>` parameters (`T`: primitive, `bool`, record, enum) | `string?`, `ReadOnlyMemory<T>?` (`null` → `None`, empty → `Some`; `&[T]` not copied) | same (pinned until completion; not allowed on streams) |
| `#[repr(C)] #[derive(Clone, Copy)]` record | `struct` with the same layout (by value; in `&[T]` / `Vec<T>`) | same |
| `#[dotnet_export(data)]` struct, also in `Option`, `&[T]` and `Vec<T>` ([below](#data-structs)) | `sealed record` (copied); lists are `ReadOnlySpan<T>` in and `T[]` out | same; lists are `T[]` on streams |
| fieldless enum with `#[repr(u8 / i32 / …)]` | `enum` with the same underlying type and values (out-of-range values are an error) | same |
| `RustResult<T>` | throws `RustFfiException` on `Err` | faulted `ValueTask` |
| `Self` / `RustResult<Self>` (no receiver) | static factory (`new` → `Create`) | `async fn` → `static ValueTask<T>` (`new` → `CreateAsync`, `open` → `OpenAsync`) |
| `#[dotnet_export]` struct `T` / `Arc<T>` return (also in `Option` / `RustResult`) | the generated class (the caller disposes it) | `ValueTask<T>` |
| `Vec<Arc<T>>` return (`T` a `#[dotnet_export]` struct; also in `Option`: `T[]?`) | `T[]` (the caller disposes each element) | `ValueTask<T[]>` |
| `&T` / `Arc<T>` parameter (`T` a `#[dotnet_export]` struct) | the generated class (disposed → `ObjectDisposedException`) | same; async calls take their own reference, so the argument may be disposed mid-flight (`&T` not allowed on streams) |
| `Option<&T>` / `Option<Arc<T>>` parameter | `T?` (`null` → `None`; disposed → `ObjectDisposedException`) | same (`Option<&T>` not allowed on streams) |
| `&[Arc<T>]` / `Vec<Arc<T>>` parameter | `ReadOnlySpan<T>` (a null element → `ArgumentNullException`, a disposed one → `ObjectDisposedException`) | same; `T[]` on streams (`&[Arc<T>]` not allowed on streams). Rust takes its own reference to each object before the call returns |
| `Option<Vec<Arc<T>>>` parameter | `T[]?` (`null` → `None`, empty → `Some(vec![])`) | same |
| `impl Stream<Item = RustResult<T>>` | — | `IAsyncEnumerable<T>`; `T` may be an exported object (`T` / `Arc<T>`, also in `Option` / `Vec<Arc<T>>`): the consumer disposes each item, items prefetched but not consumed are released on break / dispose / cancellation |
| `Callback<A>` parameter | `Action<..>` (`Action` for `Callback<()>`) | same |
| `Func<A, R>` parameter | `Func<.., R>` (`Func<R>` for `A = ()`, `Action<..>` for `R = ()`) | same |
| `AsyncFunc<A, R>` parameter | `Func<.., CancellationToken, ValueTask<R>>` (`ValueTask` for `R = ()`) | same |
| `Option<Callback<A>>`, `Option<Func<A, R>>`, `Option<AsyncFunc<A, R>>` parameter | the same delegate, nullable (`Action<..>?`, `Func<..>?`; `null` → `None`) | same |

Methods take `&self`, `self: Arc<Self>` (e.g. a stream that keeps the object alive) or no
receiver; free `#[dotnet_export] fn`s become static methods of `<Library>Functions` (or
`#[dotnet_export(class = "..")]`). `T` in slices and vectors is a numeric primitive, `bool`, a record, a data struct or a
`#[dotnet_export]` enum (enum and `bool` values coming from .NET are validated); records may contain enum fields.
`#[taskferry(skip)]` leaves a `pub` method out; `#[taskferry(blocking)]` runs an `async fn` on
Tokio's blocking pool. Borrowed parameters must use elided lifetimes (`&[u8]`, not `&'static [u8]`); stream
methods cannot take borrowed parameters. Exported objects cannot be record fields, by-value slice / `Vec` elements
(take `&[Arc<T>]` / `Vec<Arc<T>>`) or callback arguments (TFY008).

Where the C# parameter is `ReadOnlyMemory<T>?` (`Option<&[T]>`, and `Option<Vec<T>>` of primitives, `bool`, records and
enums), a null `T[]` variable is not `None`: C# converts it to empty memory, and Rust gets `Some` of an empty slice. Pass
`null` itself or `array?.AsMemory()`. Lists of data structs and objects are `T[]?`, where null is `None`.

`&mut self` needs `#[dotnet_export(mutable)]` on the struct. The object is then kept behind a lock that every exported
method holds for its whole call, async ones across their awaits, and it cannot be a `&T` / `Arc<T>` parameter or an
`Arc<T>` return ([BUGS.md](BUGS.md), B31). A C# async delegate (`AsyncFunc`) that such a method awaits must not call the
same object: the method holds the lock until the delegate has finished, so both would wait forever.

Not supported yet: `Option` of `&[&str]`, `&[Arc<T>]` or a slice of data structs, `&[&T]`, overloads (TFY002),
`Func` / `AsyncFunc` returning objects, data structs, `Option<Vec<String>>` or nested `Option`s, and callbacks inside
records or return types.

## Data structs

Options, requests and results usually hold strings, lists and optional values. Mark such a struct
`#[dotnet_export(data)]` and it becomes a C# `record`:

```rust
#[dotnet_export(data)]
pub struct SearchOptions {
    pub query: String,
    pub limit: u32,
    pub language: Option<String>,
    pub fields: Vec<String>,
    pub boosts: HashMap<String, f32>,
}

#[dotnet_export]
impl Index {
    pub async fn search(&self, options: SearchOptions) -> RustResult<Vec<Hit>> { /* .. */ }
}
```

```csharp
Hit[] hits = await index.SearchAsync(new SearchOptions
{
    Query = "rust",
    Limit = 10,
    Fields = ["title", "body"],
    Boosts = new Dictionary<string, float> { ["title"] = 2 },
});   // Language is an Option, so it may be left out
```

| Field in Rust | Property in C# |
|---|---|
| primitive, `bool`, `String` | the matching type, `required` |
| `Option<T>` | `T?`, may be left out |
| `Vec<T>` | `T[]` |
| `HashMap<K, V>`, `BTreeMap<K, V>` | `IReadOnlyDictionary<K, V>` |
| data struct, record, enum | the generated type |

These nest, and a data struct may contain itself through `Vec` or a map (up to 128 levels). Data is **copied** through
one buffer in both directions; for large blocks of numbers use a `Vec<T>` or a slice, which are not. Data structs
cannot be record fields, callback arguments or callback return values, cannot hold exported objects, and cannot have
exported methods (use free functions). C# compares two such records by
reference where a property is an array or a dictionary. Changing the fields of a data struct or record, or the values of
an enum, changes a symbol in the native library, so bindings generated for others fail when the library loads instead of
misreading data.

A map whose keys are different in C# but equal in Rust (data structs that hold arrays) is an error, and so is text with
unpaired surrogates. Do not change a dictionary while it is being passed: only a different number of entries is noticed.
Pass a copy of a dictionary that other threads change.

## Callbacks

```rust
use taskferry::{dotnet_export, Callback, RustResult};

#[dotnet_export]
impl Ops {
    /// Calls `cb` with every value in 0..total from `workers` Tokio tasks.
    pub async fn fan_out_async(&self, cb: Callback<u32>, total: u32, workers: u32) -> RustResult<u32> { /* cb.call(i) */ }
}
```

```csharp
uint total = await ops.FanOutAsync(v => Interlocked.Increment(ref seen), 10_000, 8);
```

`A` is `()`, a primitive, `bool`, `String`, a `#[dotnet_export]` record or `Copy` enum, or a 2- or 3-tuple of
those. A `String` argument is lent to .NET as UTF-8 for the duration of the call. Rust may store, clone and call
a `Callback` from any thread; the .NET delegate is released when the last clone is dropped.

- A callback runs synchronously on the Rust thread that calls it: a Tokio worker, a blocking-pool thread, or
  the .NET caller's thread for a call made during a synchronous method. The delegate must be thread-safe and
  quick; a slow one stalls that Tokio worker ([BUGS.md](BUGS.md), B15).
- An exception thrown by the delegate does not reach Rust. It is raised on the static event
  `RustCallbacks.UnhandledException` (written to stderr if nothing is subscribed), and Rust continues.
- `RustCallbacks.LiveCallbacks` counts the delegates Rust currently holds.

### Callbacks that return a value: `Func<A, R>`

```rust
use taskferry::{dotnet_export, Func, RustResult};

#[dotnet_export]
impl Ops {
    /// `f(0) + .. + f(n - 1)`; `?` turns a delegate exception into this method's error.
    pub fn sum_mapped(&self, n: u32, f: Func<u32, i32>) -> RustResult<i64> {
        (0..n).try_fold(0i64, |sum, i| Ok(sum + i64::from(f.call(i)?)))
    }
}
```

```csharp
long sum = ops.SumMapped(10, i => (int)i * 2);
```

`R` is `()`, a primitive, `bool`, `String`, a `#[dotnet_export]` record or `Copy` enum, an `Option` of one of those
(C# `T?`), `Vec<T>` / `Option<Vec<T>>` of a primitive, record or enum (C# `ReadOnlyMemory<T>` / `ReadOnlyMemory<T>?`),
or `Vec<String>` (`string[]`); arguments, threads, cloning and release are as for `Callback<A>`. `call` returns
`Result<R, CallbackError>`:

- If the delegate throws, Rust gets `Err` with `kind: Exception` and the message `"<exception type>: <message>"`.
  The exception is *not* raised on `RustCallbacks.UnhandledException` (Rust handles it).
- While backtrace capture is on (off by default, [below](#errors-and-panics)), `CallbackError::stack_trace()` returns
  the .NET stack trace of a failed `Func` or `AsyncFunc` delegate. It is not part of the error's text, so `?` does not
  pass it on.
- An enum value with no Rust variant (also inside a record) is `Err` with `kind: InvalidReturn`. A `null`
  string, `string[]` or array element is reported as an exception.
- A delegate that returns a null `T[]` where `ReadOnlyMemory<T>` or `ReadOnlyMemory<T>?` is expected (`Vec<T>`,
  `Option<Vec<T>>`) returns empty memory: C# converts it, and Rust gets an empty `Vec`, not `None`. Return `null` itself
  or `array?.AsMemory()`.
- A returned `string` is copied into a Rust `String` during the call (lone surrogates become U+FFFD), and returned
  memory into a Rust `Vec`, so the delegate may reuse it afterwards; no buffer crosses allocators.

### Async callbacks: `AsyncFunc<A, R>`

```rust
use taskferry::{dotnet_export, AsyncFunc, RustResult};

#[dotnet_export]
impl Ops {
    /// Awaits a .NET async delegate; dropping the call (cancellation) cancels the delegate's token.
    pub async fn lookup_async(&self, key: String, fetch: AsyncFunc<String, Option<String>>) -> RustResult<String> {
        Ok(fetch.call(key).await?.unwrap_or_default())
    }
}
```

```csharp
string value = await ops.LookupAsync("k", async (key, ct) => await cache.GetAsync(key, ct), cancellationToken);
```

Arguments and `R` are as for `Func<A, R>`; the delegate also gets a `CancellationToken` and returns a `ValueTask<R>`
(`ValueTask` for `R = ()`). `call` invokes the delegate at once (its synchronous part runs on the calling Rust
thread, as for any callback) and returns a future (`AsyncFuncCall<R>`, `Send + 'static`) of
`Result<R, CallbackError>`:

- The task may finish on any .NET thread; that thread only hands the result to Rust and wakes the awaiting task.
- An exception (thrown synchronously or by the task) is `Err` with `kind: Exception`; a cancelled task (any
  `OperationCanceledException`) is `kind: Cancelled`; invalid values are `InvalidReturn`, as for `Func`.
- Dropping the future before it resolves (the exported call was cancelled, the stream was dropped, a `select!`
  lost) cancels the delegate's `CancellationToken`; its late result is discarded.
- Do not keep the token after the task finishes: the token of a call that finished synchronously is reused
  ([BUGS.md](BUGS.md), B30).
- `RustCallbacks.PendingAsyncCalls` and `RustCallbacks.LiveCancellationSources` count calls in flight.

## Errors and panics

A method that returns `RustResult<T>` throws `RustFfiException` (`using Taskferry.Runtime;`) on `Err`. A plain `?` works for any error that
implements `Display` (`ErrorCode` 0). To give .NET a code to switch on:

```rust
return Err(RustError::with_code(404, "not found"));
// or: impl ErrorCode for MyError { fn error_code(&self) -> i32 { .. } }, then
lookup(key).map_err(RustError::from_coded)?;
```

How outcomes reach .NET:

| Rust | .NET |
|---|---|
| `Err(e)` | `RustFfiException { Code = Error, ErrorCode }` |
| `panic!` | `RustFfiException { Code = Panic, RustLocation, RustBacktrace }`; the process keeps running |
| future dropped by cancellation | `OperationCanceledException` / `TaskCanceledException` |
| task dropped without completing, nobody cancelled (abort, runtime shutdown) | `RustFfiException { Code = Aborted, IsAborted = true }` |

`RustLocation` is the panic's `file:line:col`. `RustBacktrace` is set only when capture is on:
`RUST_BACKTRACE` / `RUST_LIB_BACKTRACE`, overridden by `TASKFERRY_BACKTRACE` (`0` disables), overridden by
`NativeMethods.Library.SetBacktraceCapture(bool)` (or `taskferry::panic::set_backtrace_capture`). The same setting
turns on `CallbackError::stack_trace()`.
`ToString()` appends both. Caught panics are not printed to stderr; `TASKFERRY_PANIC_STDERR=1` prints them as
well. The environment variables must be set before the process starts: .NET's
`Environment.SetEnvironmentVariable` does not reach the native environment on Linux and macOS.

## Arrow and other C interfaces

Arrow data crosses through the [C data interface](https://arrow.apache.org/docs/format/CDataInterface.html), without a
copy. Both sides already implement it, so Taskferry only carries two addresses. Export an object that holds the batch:

```rust
use arrow::array::{Array, RecordBatch, StructArray};
use arrow::ffi::{to_ffi, FFI_ArrowArray, FFI_ArrowSchema};   // arrow with the "ffi" feature

#[dotnet_export]
pub struct Batch(RecordBatch);

#[dotnet_export]
impl Batch {
    pub fn export_to(&self, array: usize, schema: usize) -> RustResult<()> {
        let (a, s) = to_ffi(&StructArray::from(self.0.clone()).to_data())?;
        // SAFETY: .NET passes the addresses of two empty, writable structs that it owns.
        unsafe {
            std::ptr::write(array as *mut FFI_ArrowArray, a);
            std::ptr::write(schema as *mut FFI_ArrowSchema, s);
        }
        Ok(())
    }
}

#[dotnet_export]
pub fn query(sql: String) -> impl Stream<Item = RustResult<Batch>> { /* .. */ }
```

and turn it into an `Apache.Arrow.RecordBatch`:

```csharp
using Apache.Arrow;
using Apache.Arrow.C;

public static unsafe RecordBatch ToRecordBatch(this Batch batch)
{
    CArrowSchema* schema = CArrowSchema.Create();
    CArrowArray* array = CArrowArray.Create();
    try
    {
        using (batch) batch.ExportTo((nuint)array, (nuint)schema);
        return CArrowArrayImporter.ImportRecordBatch(array, CArrowSchemaImporter.ImportSchema(schema));
    }
    finally
    {
        CArrowArray.Free(array);
        CArrowSchema.Free(schema);
    }
}
```

`await foreach (Batch batch in Functions.Query("..")) { using var rows = batch.ToRecordBatch(); .. }` then streams
record batches with backpressure. Tried with arrow 60.2 and Apache.Arrow 23.0; it is not part of this repository's
tests. The same shape works for any library with a C interface.

## How it works

Which versions of the crates and the NuGet packages work together, and how a mismatch is reported:
[Versioning and compatibility](../README.md#versioning-and-compatibility).

```mermaid
flowchart LR
    subgraph Rust
        A["#[dotnet_export]<br/>struct + impl"] --> B["taskferry-macros"]
        B --> C["extern C shims<br/>in your cdylib"]
        B --> D["bindings manifest<br/>taskferry-bindings.json"]
        C --> E["taskferry-core<br/>runtime, task + stream bridges"]
    end
    subgraph .NET
        D --> F["Taskferry.Generator<br/>(Roslyn)"]
        F --> G["Generated C# classes"]
        G --> H["Taskferry.Runtime"]
    end
    H <-- "function pointers" --> C
```

An async call, end to end:

```mermaid
sequenceDiagram
    participant CS as C# caller
    participant RT as Taskferry.Runtime
    participant Shim as Rust shim
    participant Tokio as Tokio worker

    CS->>RT: TransformAsync(memory, ct)
    RT->>RT: rent pooled context, pin memory
    RT->>Shim: shim(this, slice, cancel slot, state, callback)
    Shim->>Shim: clone Arc of the object
    Shim->>Shim: poll future once, on the caller's thread
    alt already ready
        Shim->>RT: callback(state, outcome)
        RT-->>CS: ValueTask already completed
    else pending
        Shim->>Tokio: spawn future
        Shim-->>CS: returns pending ValueTask
        Tokio->>Tokio: run future (or abort on cancel)
        Tokio->>Tokio: drop future
        Tokio->>RT: callback(state, outcome) exactly once
        RT->>RT: unpin, return context to pool
        RT-->>CS: continuation runs on the thread pool
    end
```

Key guarantees, each with the test that covers it (details in [TESTING.md](TESTING.md)):

- **No copy for slices and vectors:** `&[T]` / `Option<&[T]>` parameters are pinned .NET memory that Rust reads in place
  (`ZeroCopyMemoryTests.Input_IsPassedWithoutCopy`), and `Vec<T>` returns are Rust's buffer wrapped in a
  `MemoryManager<T>` and freed on `Dispose` (`ZeroCopyMemoryTests.Output_IsTheRustBuffer_AndDisposeFreesIt`).
  `String` and `Vec<T>` *parameters* and `String` *returns* are copied.
  The exception is misaligned input: 32-bit .NET only guarantees 4-byte alignment for arrays of
  structs Rust aligns to 8 (records holding `f64`/`i64`), and `MemoryMarshal.Cast` over an offset buffer can
  misalign on any platform. Such slices are copied once into an aligned buffer (and validated there) instead
  of being rejected.
- **Pinned input survives compacting GCs:** 10,000 calls are held pending in Rust while at least 25 compacting
  gen-2 collections run; every checksum is verified afterwards
  (`ConcurrencyAndGcTests.GcCompactionTorture_10kCallsPendingAtOnce`).
- **No use-after-free on early dispose:** every async call holds its own `Arc` of the Rust object
  (`ConcurrencyAndGcTests.MidFlightDispose_500PendingCalls_KeepRustStateAlive`).
- **Exactly one completion callback**, even if the Rust task is dropped or cancellation races completion
  (`task_bridge::tests::dropped_guard_fires_aborted_once`, `HotPathTests.CancellationRacingCompletion_10k_NoCrashNoLeak`).
- **Panics never cross the boundary:** they become `RustFfiException` with the panic's `file:line:col`
  (`PanicSafetyTests.AsyncPanic_BecomesRustFfiException_AndRuntimeSurvives`, `SyncPanic_BecomesRustFfiException`,
  `ErrorReportingTests.*Panic_CarriesLocation`).
- **Every callback delegate is released exactly once**, also when the call fails or never starts
  (`CallbackTests.CallsThatFailOrNeverStart_StillReleaseTheCallback`, `callback::tests::clones_share_one_release_and_calls_cross_threads`).
- **Cancellation aborts the Rust future** rather than just abandoning the `Task`
  (`StreamingAndCancelTests.TaskCancellation_AbortsRustFutureImmediately`).
- **Backpressure:** streams are pulled by `MoveNextAsync`, and leaving `await foreach` drops the Rust stream
  (`StreamingAndCancelTests.EarlyBreak_DropsRustStreamWithin50ms`, measured about 0.1 ms). Streams read ahead
  only items that are already ready, up to 64 per native call (16 for strings and vectors)
  ([BUGS.md](BUGS.md), B10).

Where the code runs: an async body is polled once on the calling thread before anything is spawned, so a future
that is already complete returns a completed `ValueTask` without touching Tokio. Everything before the first
pending `.await` therefore runs on the caller's thread, like a C# `async` method before its first `await`. Mark
CPU-heavy methods `#[taskferry(blocking)]` to run them on Tokio's blocking pool ([BUGS.md](BUGS.md), B8, B9).
Returned `ValueTask`s are backed by pooled contexts and must be awaited once.
