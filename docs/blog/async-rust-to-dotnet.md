# Calling async Rust from C# without lying to either runtime

*Draft - not yet published.*

Suppose you have a Rust library built on Tokio and you want to call it from .NET. The synchronous part is easy: `extern "C"`, a blittable struct or two, done. The async part is where it gets hard. You want `await engine.EncodeAsync(bytes)` to give you a real awaitable (`ValueTask<T>`, as it turned out). You want the input buffer to go to Rust without being copied, and the `Vec<u32>` that comes back to reach C# without being copied either. And you don't want to hand-write a `GCHandle` + `TaskCompletionSource` state machine for every method.

taskferry is an experimental attempt at that. You put a `#[dotnet_export]` attribute on a Rust struct and its impl block. The proc-macro generates `extern "C"` shims and writes a JSON manifest, and a Roslyn source generator reads the manifest and emits the C# classes. This post is mostly about the places where that bridge nearly went wrong, including one use-after-free that compiled without a warning.

## What it looks like

This is the Rust side of the tokenizer example (`crates/taskferry-example/src/hf_tokenizer.rs`, trimmed):

```rust
#[dotnet_export]
pub struct TokenizerEngine {
    tokenizer: Tokenizer,
}

#[dotnet_export]
impl TokenizerEngine {
    pub fn new(vocab_json: &[u8]) -> RustResult<Self> {
        Ok(Self { tokenizer: Tokenizer::from_bytes(vocab_json)? })
    }

    #[taskferry(blocking)] // CPU-bound: run on Tokio's blocking pool
    pub async fn encode_async(&self, text: &[u8]) -> RustResult<Vec<u32>> {
        self.ids(std::str::from_utf8(text)?)
    }

    pub fn stream_tokens(&self, prompt: String) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(match self.ids(&prompt) {
            Ok(ids) => ids.into_iter().map(Ok).collect(),
            Err(e) => vec![Err(e)],
        })
    }
}
```

And this is the C# that uses the generated bindings:

```csharp
using var engine = TokenizerEngine.Create(vocabBytes);

using IMemoryOwner<uint> tokens = await engine.EncodeAsync(inputMemory, cancellationToken);
ReadOnlySpan<uint> ids = tokens.Memory.Span;       // Rust's buffer, not a copy

await foreach (uint token in engine.StreamTokens("Hello world", cancellationToken))
    Console.WriteLine(token);                       // breaking out drops the Rust stream
```

`new` becomes a static `Create`. The async method takes a `ReadOnlyMemory<byte>` and returns `ValueTask<IMemoryOwner<uint>>`, which wraps the Rust `Vec` directly. For an ordinary `async fn` the input stays pinned, not copied, until the call finishes; this one is marked `#[taskferry(blocking)]`, so its input is copied once (more on why below). The stream becomes an `IAsyncEnumerable<uint>`. A `RustResult::Err` or a panic becomes a `RustFfiException`, and cancelling the token drops the Rust future instead of just abandoning the task.

Under the hood, the C# side calls one generated shim per method. The shim polls the future once, right there on the calling thread (inside the Tokio runtime context). If it is already finished, the outcome comes back before the shim returns and nothing is spawned. Otherwise the future is handed to a global multi-threaded Tokio runtime. Either way, Rust calls back into .NET exactly once with the outcome.

That first inline poll has a consequence worth stating plainly: everything an async body does before its first pending `.await` runs on the caller's thread, exactly like a C# `async` method before its first `await`. Tokenizing is CPU-bound and never awaits, so `encode_async` would run entirely on the caller's thread. `#[taskferry(blocking)]` moves the body to Tokio's blocking pool instead. Because a blocking thread cannot be interrupted, cancellation resolves the .NET side at once and lets the body finish in the background, which is why its borrowed inputs are copied rather than pinned.

## Lifetime trap one: Dispose right after the call

The first problem comes from very ordinary C#:

```csharp
var task = engine.EncodeAsync(data);
engine.Dispose();
await task;
```

The Rust object behind `engine` is an `Arc::into_raw(Arc<TokenizerEngine>)`. `Dispose` releases the `SafeHandle`, which calls `free_TokenizerEngine`, which drops .NET's single strong reference. If the spawned future only held a raw `&TokenizerEngine`, it would now be reading freed memory.

The generated async shim prevents this by taking its own strong count synchronously, before anything is spawned (`codegen_rust.rs`):

```rust
// SAFETY: .NET holds a SafeHandle reference for the duration of this
// synchronous shim, so the Arc is alive; taking our own strong count
// here keeps the state alive until the Tokio task finishes even if
// .NET disposes the handle right after this call returns.
let __this = unsafe {
    ::std::sync::Arc::increment_strong_count(__this as *const #ty);
    ::std::sync::Arc::from_raw(__this as *const #ty)
};
```

On the C# side, the generated method wraps the native call in `DangerousAddRef` / `DangerousRelease`, so the handle can't be released while the shim is running. When the shim returns, the spawned task owns a clone. `MidFlightDispose_500PendingCalls_KeepRustStateAlive` holds 500 calls pending on a Rust-side gate, disposes the object, checks that the Rust struct is still alive, then opens the gate and checks that all 500 complete and the struct is dropped exactly once. (Removing the `Arc` clone makes that test fail, which is the point of holding the calls pending.)

## Lifetime trap two: pinned .NET memory inside a Rust future

The input is the harder case. `text: &[u8]` points into a .NET array that has been pinned with `Memory<T>.Pin()`. The C# completion handler unpins it. That means the Rust future, which holds the borrow, must be dropped **before** the callback fires, on every path: success, error, panic, cancellation, and the task being dropped without finishing.

The hand-wired Phase 1 export in `lib.rs` spells out the lie the shim has to tell the type system:

```rust
// SAFETY: .NET keeps `data` pinned until the callback, which only fires
// after the future below (the sole user of `data`) has been dropped.
let data: &'static [u8] = unsafe { data.as_slice() };
```

The slice isn't `'static`. It's valid until the callback. (Generated shims no longer tell that lie; see the last section.) Two pieces in `task_bridge.rs` make the difference safe. The first is `CompletionGuard`, which fires exactly once. `complete` consumes the guard, and `Drop` covers every other path:

```rust
pub fn complete(self, outcome: FfiOutcome<T>) {
    // `Drop` must not fire a second time.
    let this = ManuallyDrop::new(self);
    this.fire(outcome);
}

impl<T> Drop for CompletionGuard<T> {
    fn drop(&mut self) {
        self.fire(FfiOutcome::cancelled());
    }
}
```

If the guard is dropped without completing, .NET still gets a cancelled outcome, so it never leaks the `GCHandle` or leaves a task hanging forever. (An earlier version guarded this with an `AtomicBool`; ownership does the same job for free.) The second piece is the wrapper that actually runs:

```rust
pin_project! {
    /// Future + guard with a fixed drop order: the future (which may borrow
    /// .NET-pinned memory) is always dropped *before* the callback unpins it.
    struct Bridged<T, F> {
        #[pin]
        fut: Option<F>,
        guard: Option<CompletionGuard<T>>,
    }
}
```

On the normal path, `poll` sets `fut` to `None` in place before it calls `guard.complete(...)`. If Tokio drops the task without finishing it, Rust drops struct fields in declaration order: `fut` goes first, then `guard`, and the guard's `Drop` fires the cancelled callback. Either way, the borrow is gone before anyone unpins. Cancellation uses the same path. `spawn_task` races the work against a one-shot `CancelCell` in a `biased` `tokio::select!`, and the losing branch is dropped when the select resolves, before the outer future returns. Panics are caught with `FutureExt::catch_unwind` inside the future, so they become an error outcome and never unwind across `extern "C"`.

The test for this is `GcCompactionTorture_10kCallsPendingAtOnce`: 10,000 calls with payloads up to 1 MB (about 175 MB pinned) are held pending on a Rust gate while at least 25 compacting gen-2 collections run, then released, with every result checksummed and the `GCHandle` and Rust in-flight counts back at zero. Unpinning early makes it fail or crash.

## One callback for every `T`

The callback is a C# method marked `[UnmanagedCallersOnly]`, which is how you get a function pointer that native code can call without delegate marshalling. Such methods can't be generic, and they can't be declared inside a generic type. But the outcome type changes from method to method: `FfiOutcome<FfiOwnedSlice>` for a `Vec`, `FfiOutcome<ulong>` for a `u64`, and so on.

So the Rust callback signature erases the type:

```rust
pub type CompletionCallback = unsafe extern "C" fn(state: *mut c_void, outcome: *const c_void);
```

That lets a single static C# method serve every task and every stream pull:

```csharp
[UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
private static void OnComplete(nint state, void* outcome)
{
    try
    {
        GCHandle handle = GCHandle.FromIntPtr(state);
        var context = (RustCallContext)handle.Target!;
        handle.Target = null; // unroot; the handle is reused by the context's next call
        Interlocked.Decrement(ref RustCallContext.s_liveHandles);
        context.InvokeComplete(outcome);
    }
    catch (Exception e)
    {
        Environment.FailFast($"Taskferry: unhandled exception in the Rust completion callback: {e}", e);
    }
}
```

The type comes back through the `GCHandle` target. `RustTaskContext<TNative, T, TConv>` knows its own `TNative`, so its `Complete` override casts `void*` to `FfiOutcome<TNative>*` and copies the value out while the pointer is still valid. Rust's outcome lives on the stack of `fire`, so it's only valid for the duration of the call. `Complete` catches everything, because a managed exception must never escape into Rust; the `FailFast` is only for a bug in the runtime itself.

The contexts are pooled. Each one implements `IValueTaskSource<T>` over a `ManualResetValueTaskSourceCore<T>` and owns one long-lived `GCHandle`, so a call that completes inline allocates nothing on the managed heap. The price is the usual `ValueTask` rule: await it once (a second await throws rather than reading another call's result).

`OnComplete` usually runs on a Tokio worker thread, which is why the source core has `RunContinuationsAsynchronously = true`. Without it, `SetResult` would run the caller's `await` continuation inline on that worker, and arbitrary .NET code would end up blocking the Tokio runtime. `Continuations_DoNotRunOnTokioWorkers` checks this; removing the flag makes it fail.

## Streams are pulled, not pushed

A Rust stream could push every item into a .NET callback as soon as it's produced. Then a slow consumer means unbounded buffering on the .NET side. taskferry uses a pull cursor instead: when its buffer is empty, `MoveNextAsync` calls `taskferry_stream_next_batch`, Rust polls `stream.next()` (inline if the item is ready, otherwise on Tokio) and keeps taking items while they are already ready, up to a batch of 64 (16 for items that own Rust memory), and the batch comes back through the same `OnComplete` callback. The consumer then reads buffered items without a native call. Rust never waits for an item the consumer hasn't asked for, so backpressure is built in; the cost is a bounded prefetch of items that were already ready.

On the C# side, the enumerator is itself the call context, and it implements `IValueTaskSource<bool>` over a reused `ManualResetValueTaskSourceCore<bool>`, so a pull doesn't allocate a new `Task`. A second `MoveNextAsync` while one is in flight throws `InvalidOperationException` instead of corrupting that source.

For streams of primitives and records, a pull is batched: `taskferry_stream_next_batch` waits for the first item as usual, then copies up to 63 more items that are *already ready* into a native buffer, and later `MoveNextAsync` calls are served from it. That turns one native round trip per item into one per batch for fast streams. It is bounded read-ahead, not unbounded buffering: the stream is never polled for more once an item would have to wait.

When the consumer leaves `await foreach` early, `DisposeAsync` releases the cursor's `SafeHandle`, and `taskferry_stream_free` cancels and drops the stream right away. The exception is when a pull is still in flight: that pull holds the stream's lock, sees the cancelled token, and drops the stream itself. `EarlyBreak_DropsRustStreamWithin50ms` breaks at item 5 and requires a `Drop` counter inside the Rust stream to increment within 50 ms; it measured about 0.1 ms.

## The bug that compiled cleanly

This is the part I'd want to read if I were you.

Synchronous shims borrow the object for the duration of the call. Before an independent review of the unsafe code, they did that by dereferencing the raw handle directly, the equivalent of `let __this = unsafe { &*(__this as *const T) };`. For a sync method returning an owned value, that's fine. Stream methods are synchronous too, though. They return a stream that outlives the call, and their shim hands that stream straight to the cursor:

```rust
quote!(::core::result::Result::Ok(#core::stream_bridge::FfiStreamCursor::new(#call)))
```

where `#call` expands to `TokenizerEngine::stream_tokens(&*__this, prompt)`, and `FfiStreamCursor::new` requires `S: Stream<..> + Send + 'static`.

Here's the inference. Dereferencing a raw pointer produces a reference with an *unbounded* lifetime: nothing ties it to the pointer, a local, or the function body. The borrow checker is free to pick whatever lifetime satisfies the constraints. Now suppose a user writes a stream that really does borrow `self`. The workspace is on edition 2021, so that means adding `+ '_` to the return type (this example is hypothetical, not from the repo):

```rust
pub fn bytes(&self) -> impl Stream<Item = RustResult<u8>> + '_ { /* reads self */ }
```

The `'static` bound on `FfiStreamCursor::new` requires that `'_` outlive `'static`. The unbounded lifetime from `&*ptr` can satisfy that, so the compiler quietly picks `&'static TokenizerEngine`. No error, no warning. The stream is boxed into a cursor that .NET can keep using after `engine.Dispose()` has dropped the last `Arc`. That's a use-after-free, and the only unsafe code involved was a raw-pointer deref with a `// SAFETY:` comment that was true for every case except this one.

The fix is to put an upper bound on the lifetime (`memory.rs`):

```rust
/// Borrows the object behind an exported handle for no longer than `_scope`.
/// The explicit lifetime stops a shim from inferring `&'static T`, which would
/// let e.g. a returned stream keep borrowing the object after .NET frees it.
pub unsafe fn borrow_handle<'a, T>(_scope: &'a (), handle: *const c_void) -> &'a T {
    unsafe { &*(handle as *const T) }
}
```

and to borrow through a stack local in the shim:

```rust
let __scope = ();
let __this = unsafe { #core::memory::borrow_handle::<#ty>(&__scope, __this) };
```

Now `'a` can't outlive `__scope`, which dies at the end of the shim's closure, so `'_: 'static` can't be satisfied and the self-borrowing stream fails to compile. Streams that don't borrow `self` are unaffected. `stream_tokens` above collects its ids eagerly, and on edition 2021 its plain `impl Stream` doesn't capture `&self`'s lifetime at all.

The async shims used to have the same unbounded-lifetime pattern on purpose: their `as_slice()` calls on pinned inputs were inferred as `'static`, because `spawn_task` requires `F: 'static`, and `Bridged`'s drop order backed that up. A later audit found the hole in that reasoning. A user could write `text: &'static [u8]` as the parameter type, and the shim would happily hand them a `'static` borrow that safe code could stash anywhere. Now the macro rejects named lifetimes on borrowed parameters, and every shim, sync or async, borrows inputs through a local scope (`slice.borrow(&__scope)`, created inside the future), so `'static` can't be inferred even if that check were bypassed. Both rejections are `trybuild` compile-fail tests now (`self_borrowing_stream`, `static_slice_param`, `async_static_slice_param`, and 19 others).

## A Roslyn gotcha: generators don't feed generators

The original plan was for the generator to emit `[LibraryImport]` partial methods, the NativeAOT-friendly replacement for `DllImport`. It doesn't work. `[LibraryImport]` is implemented by another source generator, and one source generator's output isn't visible to the others, so the emitted partials are never implemented and the build fails.

The generator emits blittable unmanaged function pointers instead, each resolved through `NativeLibrary` the first time it is used:

```csharp
private static nint __s_tfy_..._encode_async_1a2b3c4d;
internal static delegate* unmanaged[Cdecl]<...> tfy_..._encode_async_1a2b3c4d
    => (...)(__s_... != 0 ? __s_... : Resolve(ref __s_..., "tfy_..._encode_async_1a2b3c4d"));
```

(Abbreviated; the generator builds it in `BindingGenerator.cs`.) Every type in these signatures is blittable, so no marshalling stubs are needed and there's no reflection. `verify.sh` publishes a smoke-test app with `PublishAot=true` on .NET 8 and .NET 9 and runs the resulting native binaries.

Symbols are `tfy_<crate>__<Struct>__<fn>_<hash>`, where the hash covers the Rust signature. An earlier version resolved every symbol at type initialization, so one stale entry in the manifest (rust-analyzer used to write those) broke the whole class with a `TypeInitializationException`. Now a missing export fails only the call that needs it, with an `EntryPointNotFoundException` that names the symbol, and a changed signature can't be called through an old binding because its name changed too. The manifest itself is only written by real `cargo build`s, next to the library it describes.

<!-- TODO: comparison section. Use the table in README.md ("How it compares"); do not claim to be first. -->

## Numbers and limits

The last full run, on 2026-11-29, passed everything `verify.sh` runs: 28 Rust unit tests, a `trybuild` harness with 22 compile-fail and 2 run-pass cases, 53 xUnit tests on .NET 8 and the same 53 on .NET 9, 41 generator tests, the quick-start sample, and the NativeAOT smoke test on both runtimes. That was on **macOS arm64 only**, with rustc 1.100.0 and .NET SDK 9.0.303. CI last ran green on Linux x64, macOS arm64 and Windows x64 before the audit fixes; the current workflow (which adds Linux arm64, macOS x64 and a package-consumer job) hasn't run on GitHub yet. 32-bit targets haven't been run at all, and the layout parity assertions only exist for 64-bit.

These are the benchmark numbers from the same day (BenchmarkDotNet default job, Apple M1 Pro, .NET 9.0.7). The baselines are hand-written `[LibraryImport]` calls into the same library.

| Case | taskferry | Hand-written baseline |
|---|---:|---:|
| Sync no-op call | 22.1 ns | 3.1 ns (raw `[LibraryImport]`) |
| Async no-op, future already ready | 104 ns, 0 B managed | 1,120 ns, 64 B (`Task.Run` around the raw call) |
| Async no-op with a cancellable token | 171 ns, 0 B managed | — |
| Stream of `u32`, per item | 30.6 ns, 0 B managed | — |
| 1 MB round trip, sync | 22.8 µs, 56 B managed | 19.1 µs pinned span in / caller span out; 114.6 µs and 1 MB managed for a marshalled `byte[]` that copies its result |
| 1 MB round trip, async, genuinely pending | 48.5 µs, 227 B managed | — |

Before the hot-path work, the same async no-op cost 6.44 µs and 168 B, and a stream item 9.63 µs, because every call and every item went through a Tokio task and a .NET thread-pool hop. That hop hasn't gone away: an async call whose future is genuinely pending still costs about 12–18 µs. What changed is that ready work no longer pays for it.

Some limits matter for real use:

- **The synchronous prefix of an async body runs on the caller's thread** (B8). It's the price of completing ready futures without a Tokio hop. CPU-heavy bodies should be `#[taskferry(blocking)]`, and those keep running after cancellation, with the result discarded (B9).
- **`RustMemoryManager<T>` has no finalizer.** A `Span<T>` doesn't keep its `MemoryManager` alive, so a finalizer could free Rust memory while a span over it is still being read (CA2015). Forgetting to `Dispose` an `IMemoryOwner<T>` therefore leaks native memory instead of risking corruption (B2). `RustLibrary.LiveBuffers` reports the live count.
- **Dropped tasks look cancelled (B3).** A `CompletionGuard` dropped without completing surfaces as a cancellation with a default token. You can't tell it apart from real cancellation, although task abort isn't reachable today because the runtime never shuts down.
- **Panics print to stderr and carry no backtrace (B4).** `RustFfiException` contains only the panic message.
- **Overloads are rejected (B7).** Two Rust methods that map to the same C# name fail the build with `TFY002`.
- **The supported surface is still limited:** primitives, `bool`, slices, strings, `Vec<T>`, `Option<T>`, `#[repr(C)]` `Copy` records, fieldless enums, `Vec<String>` returns, free functions, and `&self` / `self: Arc<Self>` receivers. There's no `&mut self`, no exported objects as parameters, no async constructors, and no overloads.
- Nothing has been run under Miri or ASan yet (W6).

## Try it

The code is at https://github.com/redd34/taskferry. **No packages are published yet**, neither on crates.io nor on NuGet. To use it today, depend on the crates by git or path, build a `cdylib`, reference `Taskferry.Runtime` (it brings the generator with it), and set one MSBuild property, `TaskferryCargoTargetDir`, to the cargo target directory; that adds the manifest to the build and copies the native library to the output, NativeAOT publish included. `docs/GETTING_STARTED.md` walks through it, and `samples/QuickStart` is a working template. `./scripts/verify.sh` runs the whole pipeline, and `docs/BUGS.md` and `docs/OPEN_ITEMS.md` list what's known to be missing or broken. Bug reports from Linux and Windows would be especially useful.
