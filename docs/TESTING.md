# Test report

Last full run: **2026-12-24**, macOS arm64, rustc 1.100.0, .NET SDK 11.0.101 with the .NET 8.0.34, 9.0.23 and
10.0.16 runtimes, via `./scripts/verify.sh`, on branch `feature/0.2.0-wave5`. Result: all checks passed.

| Suite | Tests | Passed |
|---|---:|---:|
| Rust unit tests (`taskferry-core` 76, `taskferry-macros` 15, `taskferry-example` 11) | 102 | 101 (1 ignored: the child-process helper `hook_child`) |
| Rust integration tests (`taskferry-core/tests/`: `runtime_configure`, `runtime_env`, `runtime_fallback`) | 3 | 3 |
| `trybuild` harness (`taskferry-macros/tests/ui.rs`: 59 compile-fail + 11 run-pass cases) | 1 | 1 |
| `Taskferry.Tests` on net8.0 | 209 | 209 |
| `Taskferry.Tests` on net9.0 | 209 | 209 |
| `Taskferry.Tests` on net10.0 | 209 | 209 |
| `Taskferry.Tests` on net11.0 | 209 | 209 |
| `Taskferry.Generator.Tests` | 93 | 93 |
| Quick-start sample (`samples/QuickStart`, net8.0 to net11.0) | 4 | 4 |
| NativeAOT publish + run (`Taskferry.AotSmoke`, net8.0 to net11.0) | 4 | 4 |

The same script runs in CI on every push ([workflow](../.github/workflows/ci.yml)): Ubuntu x64 and arm64,
macOS arm64 and x64 and Windows x64, on .NET 8, 9, 10 and 11, plus package-consumer, MSRV, rustfmt and clippy
jobs. It was green on GitHub for the 0.2.0 release commit (`b1f45cc`, 2027-01-01). Miri and ASan: see [Assurance](#assurance) and
[ASSURANCE.md](ASSURANCE.md) (run locally on 2026-12-24). 32-bit: the Rust layouts are verified under Miri for
i686; the win-x86 CI job is green on GitHub (tests on net8.0 to net11.0, NativeAOT on net9.0 to net11.0; 2026-12-24, the
last commit of the 0.2.0 pull request).

## What each area protects

```mermaid
flowchart TB
    subgraph Boundary["FFI boundary risks"]
        R1["Struct layout mismatch"]
        R2["GC moves pinned input"]
        R3["Object freed while a call is in flight"]
        R4["Callback fires 0 or 2 times"]
        R5["Rust panic unwinds into .NET"]
        R6["Cancelled work keeps running"]
        R7["Stream outlives its consumer"]
        R8["Buffer leaked or double-freed"]
        R9["Safe Rust keeps a borrow of .NET memory"]
    end
    R1 --> T1["LayoutParity, RecordLayoutParity<br/>layout_matches_csharp, record_layouts"]
    R2 --> T2["GcCompactionTorture_10kCallsPendingAtOnce<br/>AsyncInput_IsPinnedWithoutCopy_AcrossCompactingGcs"]
    R3 --> T3["MidFlightDispose_500PendingCalls_KeepRustStateAlive"]
    R4 --> T4["dropped_guard_fires_aborted_once<br/>CancellationRacingCompletion_10k_NoCrashNoLeak"]
    R5 --> T5["AsyncPanic / SyncPanic tests<br/>panicking_stream_is_dropped_and_later_pulls_end"]
    R6 --> T6["TaskCancellation_AbortsRustFutureImmediately"]
    R7 --> T7["EarlyBreak_DropsRustStreamWithin50ms<br/>StreamCancellation_DuringPendingPull_..."]
    R8 --> T8["Output_IsTheRustBuffer_AndDisposeFreesIt<br/>DisposingPinnedOwner_DefersFreeUntilAsyncCallCompletes"]
    R9 --> T9["trybuild: static_slice_param, async_static_slice_param,<br/>self_borrowing_stream, ..."]
```

## Mutation checks

The key tests were checked to fail when the property they protect is removed (done once by hand, not automated):

| Mutation | Result |
|---|---|
| Unpin the async input before the Rust future finishes | `GcCompactionTorture_10kCallsPendingAtOnce` fails (corrupted checksums) or the process crashes |
| Drop the `Arc` clone in the async shim | `MidFlightDispose_500PendingCalls_KeepRustStateAlive` fails |
| Remove `RunContinuationsAsynchronously` | `Continuations_DoNotRunOnTokioWorkers` fails |
| Rust never releases a callback delegate (`Handle::drop` skips `release`) | 8 of 9 `CallbackTests` fail |
| Revert the `ArgumentNullException` check before callback handles are allocated | `CallsThatFailOrNeverStart_StillReleaseTheCallback` fails |
| Read a Rust buffer after freeing it in `drop_vec` (`memory.rs`) | `./scripts/asan.sh --filter Output_IsTheRustBuffer` aborts with a heap-use-after-free report |

## Rust unit tests (102)

| Test | Verifies |
|---|---|
| `memory::tests::layout_matches_csharp` | Sizes and field offsets of every `#[repr(C)]` core type, in terms of the pointer size P and the `f64` alignment (any pointer size; the same rules are asserted in C#). `FfiError` is 8 + 12P |
| `memory::tests::error_codes_and_details_reach_the_ffi_error` | `ErrorCode` / `with_code`, location and backtrace reach `FfiError` |
| `memory::tests::string_vec_round_trips` | `Vec<String>` to the C-ABI string array and back |
| `memory::tests::option_values_and_bool_validation` | `FfiOption` encoding; bytes other than 0 / 1 are rejected as `bool` |
| `memory::slice_tests::borrow_accepts_empty_and_aligned_and_rejects_misaligned_or_null` | `FfiReadOnlySlice::borrow` (S3) |
| `memory::slice_tests::borrow_str_validates_utf8` | `borrow_str` rejects invalid UTF-8 |
| `memory::slice_tests::object_handles_borrow_clone_and_return` | `borrow_object` / `clone_object` reject null and take strong references correctly; `Arc<T>` returns |
| `memory::slice_tests::clone_objects_takes_a_reference_to_each_and_rejects_null` | Object-array arguments: one strong reference per handle, empty / null slices, a null handle releases the references already taken |
| `memory::slice_tests::object_vec_releases_the_handles_left_in_it` | `Vec<Arc<T>>` returns: freeing the slice releases the handles .NET did not take over (zeroed slots) |
| `elements::tests::borrow_valid_checks_every_element` | Slices of enums / records are validated element by element |
| `elements::tests::borrow_strs_validates_pointers_and_utf8` | `&[&str]` arguments: null / misaligned pointers and invalid UTF-8 rejected |
| `data::tests::values_survive_a_round_trip` | Data struct buffers: strings, lists, maps, options, nesting |
| `data::tests::malformed_buffers_are_errors` | Truncated and overlong buffers, huge counts, repeated map keys, invalid bools and UTF-8 are errors, never a panic or an out-of-bounds read |
| `data::tests::nesting_is_limited` | Deeply nested input cannot overflow the stack |
| `data::tests::a_panicking_key_comparison_is_an_error` | A panic in a map key's own `Ord` fails the call; async shims decode outside their panic guard |
| `data::tests::a_panicking_drop_after_encoding_is_contained` | A returned data struct whose `Drop` panics does not abort the process |
| `elements::tests::bool_accepts_only_zero_and_one` | Bytes other than 0 / 1 are rejected as `bool` elements |
| `elements::tests::misaligned_slices_are_copied_aligned_and_still_validated` | Misaligned slices, as 32-bit .NET can pass them, are copied to aligned memory and validated |
| `callback::tests::clones_share_one_release_and_calls_cross_threads` | `release` runs once, after the last clone; calls from other threads |
| `callback::tests::tuple_layouts` | `FfiTuple2` / `FfiTuple3` layouts |
| `callback::tests::tuples_and_strings_are_laid_out_in_order` | Tuple and string arguments as .NET reads them |
| `callback::func::tests::values_errors_and_strings` | `Func` calls: values, strings, a .NET exception, an invalid `bool` |
| `callback::func::tests::error_sinks_ask_for_and_keep_the_stack_trace` | The flag that asks .NET for a stack trace; first write is the message (also an empty one), second the stack trace |
| `callback::func::tests::lone_surrogates_become_replacement_characters` | Lone UTF-16 surrogates in a string from .NET become U+FFFD |
| `callback::func::tests::options_vectors_and_string_lists` | `Func` returning `Option<R>`, `Vec<T>`, `Option<Vec<T>>` and `Vec<String>`; invalid elements are an error |
| `callback::func::tests::misaligned_vectors_are_copied` | A vector .NET passes from misaligned memory is copied to aligned memory |
| `callback::func::tests::string_sink_layout` | `FfiStringSink` layout (mirrored by `FuncCallbackTests.LayoutParity`) |
| `callback::async_func::tests::synchronous_completion_needs_no_token` | `AsyncFunc` completed inside `start`: value, exception and cancelled outcomes; no token to release |
| `callback::async_func::tests::completion_from_another_thread_releases_the_token_uncancelled` | Completion from another thread wakes the awaiting future; the token is released once, uncancelled |
| `callback::async_func::tests::drop_before_completion_cancels_then_late_completion_is_discarded` | Dropping a pending call cancels its token once; the late completion writes and drops its result safely |
| `callback::async_func::tests::completion_racing_drop_is_exactly_once` | Completion on another thread racing drop / poll (1,000 rounds, 8 under Miri): exactly one token release |
| `callback::async_func::tests::every_return_form` | `()`, primitive, `bool` (and an invalid byte), `String`, `Option<bool>`, `Option<String>`, `Vec<String>`, `Vec<u32>`, `Option<Vec<u32>>` completed from another thread |
| `callback::async_func::tests::cancel_token_layout` | `FfiCancelToken` layout (mirrored by `AsyncCallbackTests.LayoutParity`) |
| `callback::async_func::tests::calls_are_send_and_static` | `AsyncFuncCall` is `Send + 'static`; `call_str` borrows only during `start` |
| `panic::tests::catch_sync_runs_inside_the_tokio_context` | Sync methods can use `tokio::spawn` (R1) |
| `panic::tests::catch_sync_converts_panics` | A sync panic becomes a panic error |
| `panic::tests::caught_panics_carry_their_location` | The panic location reaches the error (B4) |
| `panic::tests::backtrace_capture_can_be_reset_to_the_environment_default` | Backtrace capture turned on, off and back to the environment default |
| `panic::tests::a_panic_the_body_catches_itself_leaves_nothing_behind` | A panic the body catches itself leaves no captured location behind |
| `panic::tests::hook_keeps_shim_panics_off_stderr_and_chains_app_panics` | Child process: shim panics are silent, other panics reach the previous hook (B4) |
| `panic::tests::hook_prints_shim_panics_when_asked_and_captures_backtraces` | Child process: `TASKFERRY_PANIC_STDERR=1`, `TASKFERRY_BACKTRACE` |
| `panic::tests::hook_child` | Ignored; the body the two `hook_*` tests run in a child process |
| `runtime::tests::cell_is_shared_and_released_once_by_each_side` | `CancelCell` hand-off between Rust and .NET |
| `runtime::tests::thread_counts_parse_positive_integers_only` | `TASKFERRY_WORKER_THREADS` / `TASKFERRY_MAX_BLOCKING_THREADS` parsing |
| `runtime::tests::env_vars_size_the_default_builder` | The environment variables reach the builder |
| `runtime::tests::enter_pins_plain_threads_and_scopes_tokio_threads` | `runtime::enter`: a plain (.NET) thread is entered once for good and can `tokio::spawn`; on a Tokio worker the guard is scoped and dropped in order |
| `stream_bridge::tests::panicking_stream_is_dropped_and_later_pulls_end` | A panicking stream is dropped; the panic is reported once, then end-of-stream (R4) |
| `stream_bridge::tests::ready_items_resolve_inline_and_pending_ones_on_tokio` | Inline fast path for ready stream items |
| `stream_bridge::tests::batches_take_ready_items_and_defer_a_trailing_error` | Batched pulls stop at the first pending item; an error after items is delivered on the next pull |
| `stream_bridge::tests::string_batches_keep_order_and_report_a_mid_batch_error_after_its_items` | Batched `String` items (fast and slow path): order, an error after items reported by the next pull, the item behind it still delivered (F5) |
| `stream_bridge::tests::a_panicking_stream_drop_keeps_the_items_already_batched` | A stream whose `Drop` panics at its end: the items already batched are still delivered (not leaked), the panic comes with the next pull |
| `stream_bridge::tests::freeing_or_cancelling_a_stream_whose_drop_panics_does_not_abort` | A stream whose `Drop` panics can be freed and cancelled without aborting the process (`guarded_drop`) |
| `stream_bridge::tests::a_stream_panicking_mid_batch_keeps_the_items_before_it` | One `catch` per batch (H2): a `poll_next` panic mid-batch keeps the items before it, is reported by the next pull, and the stream is not polled again |
| `stream_bridge::tests::a_batch_whose_cursor_is_freed_meanwhile_still_delivers_its_items` | B24: a slow-path batch whose cursor .NET freed meanwhile (the stream's `Drop` panics when the pull drops the last reference) still succeeds, so its items are freed by the receiver |
| `stream_bridge::tests::cancel_resolves_a_pending_pull_and_later_pulls` | Stream cancellation |
| `task_bridge::tests::dropped_guard_fires_aborted_once` | A dropped `CompletionGuard` fires the callback exactly once, with an aborted outcome (B3) |
| `task_bridge::tests::aborted_task_resolves_as_aborted_not_cancelled` | An aborted Tokio task reports aborted, not cancelled (B3) |
| `task_bridge::tests::completed_guard_does_not_fire_again_on_drop` | `complete` suppresses the `Drop` callback |
| `task_bridge::tests::spawn_resolves_ok_panic_and_cancel` | A spawned future resolves with its value, a panic becomes a panic error, a cancelled cell aborts it |
| `task_bridge::tests::ready_future_completes_inline_and_pending_one_on_a_worker` | Inline first poll |
| `task_bridge::tests::future_is_dropped_before_the_callback_fires` | Drop order of `Bridged` (borrows end before .NET unpins) |
| `task_bridge::tests::run_blocking_returns_results_and_catches_panics` | `#[taskferry(blocking)]` runner |
| `task_bridge::tests::cancelling_a_blocking_call_resolves_promptly` | Cancel resolves while the blocking body finishes in the background |
| `task_bridge::tests::ready_inline_calls_reuse_one_allocation` | H1: ready-inline calls (ok, panic, pre-cancelled) allocate nothing once the thread has a spare task allocation |
| `task_bridge::tests::pending_calls_take_the_spare_and_resolve_on_a_worker` | A pending call takes the spare to Tokio; resolves (or panics) on a worker |
| `task_bridge::tests::a_panicking_future_drop_inline_resolves_aborted_and_recycles_the_allocation` | A future whose `Drop` panics during the inline poll: aborted outcome, allocation still recycled |
| `task_bridge::tests::size_classes_cover_their_layouts` | Size classes of the spare cache; a future larger than every class is allocated exactly |
| `codegen_meta::tests::async_func_schemas` | `AsyncFunc<A, R>` parameters are `asyncfunc<..->..>` in the manifest, distinct from `func<..>` |
| `codegen_meta::tests::cargo_build_writes_next_to_artifact` | Manifest path `<target>/[<triple>/]<profile>/taskferry-bindings.json` |
| `codegen_meta::tests::non_shipping_invocations_write_nothing` | `check`, `clippy`, `test`, rustdoc and rust-analyzer invocations write no manifest (B1) |
| `codegen_meta::tests::core_path_follows_direct_dependencies` | `::taskferry_core` vs `::taskferry::__core` (facade-only crates) |
| `codegen_meta::tests::argfiles_are_expanded` | rustc `@argfile` command lines are understood |
| `codegen_meta::tests::symbols_are_crate_prefixed_unrawed_and_signature_hashed` | Symbol scheme `tfy_<crate>__<Struct>__<fn>_<sighash8>` (C7, C8) |
| `codegen_meta::tests::signature_hash_is_stable` | The hash does not change between builds |
| `codegen_meta::tests::publish_merges_fragments_under_a_lock` | Concurrent crates merge their fragments without losing entries |
| `codegen_meta::tests::same_stem_with_other_content_is_a_clash` | A second export with a used name is a clash, re-expanding the same item is not (B21) |
| `codegen_meta::tests::callback_and_string_array_schemas` | Manifest 4 type strings `callback<..>`, `slice<str>`, `vec<string>` |
| `codegen_meta::tests::schemas_cover_the_kind_field_types_and_discriminants` | A changed field, field type, discriminant or kind (record / data struct) changes the schema symbol, also with the same layout |
| `codegen_meta::tests::object_schemas` | Object type strings: `ref<T>`, `option<ref<T>>` parameters, `vec<T>` for `Vec<Arc<T>>`, `option<T>` stream items, `slice<ref<T>>` / `vec<ref<T>>` / `option<vec<ref<T>>>` parameters, `option<vec<T>>` returns |
| `codegen_meta::tests::func_schemas` | Manifest type strings of `Func<A, R>` parameters |
| `codegen_meta::tests::optional_callback_schemas` | `Option` of each callback type is `option<callback<..>>`, `option<func<..>>`, `option<asyncfunc<..>>` |
| `parser::tests::make_stream_static_only_where_needed` | `+ 'static` is added only to `&self` / `&mut self` streams with no lifetime or `use<..>` bound (B29) |
| `types_ops::tests::record_layouts` | Example record layouts, any pointer size (mirrored by `RecordLayoutParity`) |
| `types_ops::tests::enums_validate_discriminants` | Out-of-range enum values are rejected |
| `callback_ops::tests::callback_arg_layouts` | Callback argument struct layouts (mirrored by `CallbackTests.LayoutParity`) |
| `callback_ops::tests::pixel_layout` | A record holding an enum (mirrored by `PixelLayoutParity`) |
| `callback_ops::tests::pixels_with_invalid_shapes_are_rejected` | Enum fields inside records are validated |
| `func_callback_ops::tests::func_layouts` | Layouts of the tuples passed to `Func` |
| `edge_ops::tests::switch_layout` | Layout of a record with `bool` fields |
| `edge_ops::tests::bool_fields_other_than_zero_or_one_are_rejected` | Bytes other than 0 / 1 are rejected as `bool` fields |
| `hf_tokenizer::tests::batch_matches_single_encodes` | `encode_batch` gives the same ids as per-text encodes |
| `hf_tokenizer::tests::batch_of_nothing_is_empty` | Empty batch |
| `hf_tokenizer::tests::batch_rejects_bad_ends_and_utf8` | Bad end offsets and invalid UTF-8 are errors |
| `object::tests::plain_handles_borrow_clone_and_release_without_a_lock` | The `Shared` receiver path: `&T` straight from the handle, async clone, release |
| `object::tests::sync_calls_lock_and_mutate` | `mutable` handles: sync `&mut self` / `&self` through the lock |
| `object::tests::a_reentrant_sync_call_fails_instead_of_deadlocking` | A sync call into an object locked further up the same thread's stack is an error; another object is not |
| `object::tests::async_holders_are_running_only_while_polled` | An async holder blocks re-entry only while it is polled; between polls another thread waits for the lock |
| `object::tests::async_calls_queue_for_the_lock` | An async call queues behind a sync holder and gets the lock when it is released |
| `object::tests::a_sync_call_waiting_on_a_worker_hands_over_its_queued_tasks` | A sync call that waits on a Tokio worker for an async call woken on that same worker does not deadlock |
| `object::tests::a_sync_call_waiting_on_a_worker_hands_over_the_timers` | The same for an async holder that sleeps while the waiting worker is the one driving the timers |
| `object::tests::a_sync_call_waits_where_tokio_forbids_blocking` | Waiting also works inside a user's current-thread runtime and `LocalSet`, where `block_in_place` panics |
| `object::tests::dropping_an_async_holder_counts_as_running_it` | A sync call made while a cancelled holder is dropped is re-entrant (an error), not a deadlock |

`verify.sh` also compiles the edition 2024 fixture, `tests/edition2024`: exported streams (B29) and the macro's run-pass
tests.

## Rust integration tests (3)

Each is its own test binary in `crates/taskferry-core/tests/`, so the global runtime is still unstarted when it runs.

| Test | Verifies |
|---|---|
| `runtime_configure::configure_applies_before_start_and_fails_after` | `runtime::configure` applies in order before the start and returns `RuntimeAlreadyStarted` after |
| `runtime_env::env_vars_size_the_runtime` | `TASKFERRY_WORKER_THREADS` and `TASKFERRY_MAX_BLOCKING_THREADS` size the started runtime |
| `runtime_fallback::panicking_configuration_falls_back_to_defaults` | A panicking configuration starts the default runtime instead of failing calls |

## Macro compile-fail and run-pass cases (`trybuild`)

`crates/taskferry-macros/tests/ui/` (each must fail with the recorded message): `async_static_slice_param`,
`blocking_sync`, `callback_borrowed_arg`, `callback_by_ref`, `callback_not_exported_arg`,
`callback_unsupported_arg`, `duplicate_type_name`, `enum_with_fields`, `enum_without_repr`, `free_fn_self_param`, `lifetime_generic`,
`misplaced_namespace`, `non_copy_record`, `not_exported_type`, `object_by_value`, `object_ref_slice_param`,
`object_vec_of_record`, `stream_object_slice_param`,
`old_blocking_marker`, `option_borrowed`, `option_borrowed_data`, `option_not_object`, `option_object_static`, `packed_record`, `ref_to_record`,
`reserved_param_name`, `self_borrowing_stream`, `self_borrowing_stream_inferred` (B29), `slice_of_not_exported`, `static_slice_param`, `static_str_param`,
`stream_borrowed_object`, `stream_option_borrowed`, `stream_optional_borrowed_object`, `stream_str_slice_param`, `unknown_helper`,
`unsupported_type`, `data_fields`, `data_misused` (data structs as objects, callback values or `impl` targets; `mutable` objects in
lists and data structs), `data_shape`, `func_borrowed_ret`, `func_missing_ret`, `func_not_exported_ret`, `func_option_ret`, `func_option_borrowed_ret`,
`func_unsupported_ret`, `async_func_by_ref`, `async_func_missing_ret`, `async_func_four_args`,
`async_func_borrowed_arg`, `async_func_borrowed_ret`, `async_func_not_exported_ret`, `option_callback_misplaced`
(returned, nested in another `Option`, borrowed, with a borrowed argument, as a data struct or record field),
`async_func_returned`, `mut_self` (`&mut self` without `mutable`, sync and async), `mutable_shared_access`
(`&T` / `Arc<T>` params, `self: Arc<Self>` and `Arc<T>` returns of a `mutable` struct), `mutable_misplaced`
(`mutable` on a record, data struct, enum, impl block, function), `mutable_not_send`, `typed_mut_self` (`self: &mut Self`).

`crates/taskferry-macros/tests/run/` (must compile and run): `shims.rs` (also an error that borrows from `self`), `types.rs`, `callbacks.rs`, `objects.rs`
(object returns, `&T` / `Arc<T>` arguments released mid-flight, async constructors, `Option<&T>` /
`Option<Arc<T>>` arguments with null, `Vec<Arc<Self>>` slots released by the slice, object-array arguments
(`&[Arc<Self>]` with a null handle, async `Vec<Arc<T>>` released mid-flight, `Option<Vec<Arc<T>>>`), `Option<Vec<Arc<Self>>>`
returns, a stream of objects), `named_like_callbacks.rs`
(a record named `Func` and an enum named `Callback` as parameters next to a real `Func<A, R>`; B27),
`bool_elements.rs` (`&[bool]` / `Vec<bool>` / `Option<Vec<bool>>` round trips; bytes other than 0 / 1 are an error; F9), `shadowed_names.rs`
(async methods named `clone`, `to_owned`, `as_ref`, `to_string` call the user's method, not `Arc`'s; freeing an object
whose `Drop` panics does not abort), `mutable.rs`
(`#[dotnet_export(mutable)]` with a `Send` but not `Sync` field: sync / async / blocking / stream `&mut self`, a
sync call waiting behind an async holder, errors that borrow from the object, a by-value return, release mid-flight), `async_funcs.rs` (`AsyncFunc`
on an async method, a free function and a sync method, completed inside `start` and from another thread; the
dropped call's token is cancelled), `optional_callbacks.rs` (`Option` of each callback type, null and non-null: `None`
never calls the trampoline or the release function, a delegate is released once, also when the method fails),
`callback_stack_traces.rs` (`CallbackError::stack_trace` of a throwing `Func` and a cancelled `AsyncFunc`, capture off, on
and off again; kind, message and `Display` do not change).

## .NET tests — `Taskferry.Tests` (209, on net8.0, net9.0, net10.0 and net11.0)

### ZeroCopyMemoryTests (7)

| Test | Verifies |
|---|---|
| `LayoutParity` | C# struct sizes and offsets equal the Rust ones, in terms of the pointer size (`Abi.cs`); asserts `TASKFERRY_EXPECT_POINTER_SIZE` when set |
| `HandWired_AsyncTransform_ReturnsZeroCopyMemoryOwner` | **Phase 1 gate.** A hand-written export driven through the runtime alone: buffer in, async transform on Tokio, `IMemoryOwner<byte>` out |
| `Input_IsPassedWithoutCopy` | The address Rust sees equals the pinned .NET array address (sync) |
| `AsyncInput_IsPinnedWithoutCopy_AcrossCompactingGcs` | Same for an async call held pending while compacting GCs run |
| `Output_IsTheRustBuffer_AndDisposeFreesIt` | Returned memory is Rust's own buffer (pointer identity, sync and async, 1 MB); `Dispose` frees it once; double dispose is safe; use after dispose throws |
| `DisposedOwner_CannotBePinned` | A `Memory<T>` taken before `Dispose` cannot pin the disposed owner's buffer, while an earlier pin defers the free or after it |
| `EmptyBuffers_RoundTrip` | Empty spans and empty strings cross the boundary safely |

### ConcurrencyAndGcTests (5)

| Test | Verifies |
|---|---|
| `SyncCalls_RoundTrip` | Primitives, `bool`, UTF-8 strings, tokenizer encode/decode; a parameter named `handle` does not shadow the object pointer |
| `GcCompactionTorture_10kConcurrentEncodes` | 10,000 concurrent tokenizer `EncodeAsync` calls with random payloads while another thread runs aggressive compacting GCs: 0 corrupted results, 0 leaked GCHandles, 0 leaked buffers |
| `GcCompactionTorture_10kCallsPendingAtOnce` | **Phase 4.** 10,000 calls held pending at once on a Rust gate (asserted) while at least 25 compacting gen-2 GCs run; payloads up to 1 MB, about 175 MB pinned; every checksum verified after release; GCHandles and Rust's in-flight count back to 0 |
| `MidFlightDispose_500PendingCalls_KeepRustStateAlive` | **Phase 4.** 500 calls parked on a gate, the object disposed: the Rust struct is still alive, all 500 complete correctly, and it is dropped exactly once afterwards |
| `Continuations_DoNotRunOnTokioWorkers` | `await` continuations resume on the .NET thread pool, never on a Tokio worker (cannot pass vacuously: the call is pending) |

### StreamingAndCancelTests (8)

| Test | Verifies |
|---|---|
| `Stream_Yields10kItemsInOrder_ThenDropsRustStream` | **Phase 3 gate.** 10,000 items arrive in order; the Rust stream is dropped at the end |
| `EarlyBreak_DropsRustStreamWithin50ms` | **Phase 3 gate.** Breaking out at item 5 drops the Rust stream within 50 ms (measured about 0.1 ms) |
| `TokenizerStream_YieldsTokenIds` | The Hugging Face tokenizer streams the expected ids |
| `StreamError_SurfacesAfterPrecedingItems` | Items before an error are delivered, then `RustFfiException` is thrown |
| `StreamCancellation_DuringPendingPull_ThrowsAndDropsRustStream` | Cancelling while a pull is pending in Rust (asserted) throws `OperationCanceledException` with the caller's token and drops the stream |
| `TaskCancellation_AbortsRustFutureImmediately` | Cancelling a 60 s Rust sleep completes the call as cancelled promptly and the Rust future is actually dropped |
| `PreCancelledToken_CancelsWithoutRunning` | An already-cancelled token cancels the call and the Rust body never runs |
| `CancellableCall_ThatCompletes_ReturnsNormally` | Cancelling after completion is harmless; a Rust parameter named `cancellation_token` works |

### PanicSafetyTests (8)

| Test | Verifies |
|---|---|
| `AsyncPanic_BecomesRustFfiException_AndRuntimeSurvives` | **Phase 4.** `panic!("boom")` mid-await surfaces as `RustFfiException` containing "boom"; later calls still work |
| `SyncPanic_BecomesRustFfiException` | Same for a synchronous method |
| `RustError_BecomesRustFfiException` | An `Err` carries its message (non-ASCII included) and the message buffer is freed |
| `ConstructorError_Throws` | A failing constructor throws instead of returning a handle |
| `DisposedHandle_ThrowsWithoutLeaking` | Sync, async and stream calls on a disposed object throw `ObjectDisposedException` and leak no handles |
| `PanickingDrop_OnDispose_DoesNotAbort` | Disposing an object whose Rust `Drop` panics (`DropBomb`) does not abort the process; later calls work |
| `PanickingStreamDrop_OnEarlyBreak_DoesNotAbort` | Same for a stream freed by an early `break` |
| `PanickingStreamDrop_OnCancel_DoesNotAbort` | Same for a stream dropped by cancelling between pulls |

### HotPathTests (10)

| Test | Verifies |
|---|---|
| `PooledContexts_10kConcurrentCalls_WithGcChurn` | Pooled `ValueTask` contexts reused across rounds of mixed inline-ready and pending calls under GC churn |
| `ValueTask_AwaitedTwice_Throws_AndDoesNotStealAnotherCallsResult` | A stale `ValueTask` copy cannot observe the pooled context's next call |
| `ReadyFuture_CompletesSynchronously` | A ready future completes before the method returns |
| `CancellationRacingCompletion_10k_NoCrashNoLeak` | 10,000 cancels racing completion: no crash, no leaked handles or cancel cells |
| `CancelledPendingCall_ReleasesItsCell` | A cancelled pending call releases its `CancelCell` |
| `ReadyStreamItems_AreDeliveredSynchronously` | Inline stream fast path |
| `MixedReadyAndPendingStreamItems_StayInOrder` | Ordering across inline and Tokio-resolved items |
| `BatchedStream_LongRun_EarlyBreak_NoLeak` | Batched pulls over a long stream, early break, no leaks |
| `BatchedEnumerator_DisposedWhilePulling_CompletesTheLatePullWithoutLeaking` | Disposal during a pending batch pull |
| `StringArguments_SmallLargeAndManyPins_RoundTrip` | `&str` arguments: stack, pooled and native-buffer paths |

### RuntimeHardeningTests (10)

| Test | Verifies |
|---|---|
| `DisposingPinnedOwner_DefersFreeUntilAsyncCallCompletes` | S2: an async call keeps a Rust buffer it was given alive past the owner's `Dispose` |
| `Pins_AreRefCounted` | The buffer is freed by the last `Unpin`, once |
| `ConcurrentMoveNextAsync_Throws` | N1 (batch enumerator) |
| `ResultAfterDispose_IsFreed` | N5: a pull result delivered after `DisposeAsync` is freed (batch enumerator) |
| `ThrowingUnpin_FailsTaskWithoutLeakingResult` | N2 |
| `CallContext_CannotBeDerivedOutsideRuntime` | N3 |
| `ToException_FreesMessageWhenDecodingThrows` | N4 |
| `AlreadyCancelledToken_CompletesAsCancelled` | Pre-cancelled token returns `ValueTask.FromCanceled` without native work |
| `AbiVersion_MatchesLoadedLibrary` | A2: handshake with the real library |
| `AbiVersion_MismatchOrMissing_Throws` | A2: mismatch and missing export throw a clear error |

### DataTests (16)

`#[dotnet_export(data)]` structs (`data_ops.rs`).

| Test | Verifies |
|---|---|
| `EveryFieldKind_SurvivesARoundTrip` (2 cases) | Every supported field kind, set and empty / null, comes back unchanged |
| `Rust_SeesTheValuesThatWereSet` | Rust's `Debug` output of what C# encoded |
| `OptionsAndLists_CrossInBothDirections` | `Option<T>`, `Option<Vec<T>>`, `&[T]`, `Vec<T>` |
| `AsyncAndBlockingCalls_KeepTheirArguments` | 200 concurrent calls whose bodies read borrowed data after an await or on the blocking pool |
| `Streams_YieldData_AndFreeWhatIsNotConsumed` (2 cases) | Data stream items, to the end and with an early break |
| `InvalidInput_ThrowsBeforeRustIsCalled` | Null arguments and fields; an undefined enum value is an error from Rust |
| `Nesting_IsLimitedInBothDirections` | 128 levels; deeper or cyclic data throws instead of overflowing the stack |
| `Nesting_CountsDataStructsOnly` | Records inside data structs do not count, so C# and Rust stop at the same depth |
| `KeysThatAreEqualInRust_AreAnError` (2 cases) | Map keys that differ in C# but are equal in Rust: an error, not a lost entry |
| `InvalidText_IsAnErrorInBothDirections` | Unpaired surrogates and invalid UTF-8 are not replaced |
| `ADictionaryThatGrowsWhileItIsCopied_IsAnError` | The count written is the count checked |
| `MalformedBuffers_AreErrors_WithoutLargeAllocations` | Huge counts are rejected before anything is allocated; repeated map keys; bool and option bytes other than 0 / 1 |
| `AStaleSchema_IsReported` | A record or enum whose schema symbol is missing fails when the library loads |

### TypeSurfaceTests (10)

| Test | Verifies |
|---|---|
| `OptionLayoutParity` | `FfiOption<T>` layouts match Rust |
| `RecordLayoutParity` | Example record layouts match Rust (and the generated load-time check agrees) |
| `Records_PassByValue_AndAsZeroCopySlices` | Records by value, in `&[T]` and in returned `Vec<T>` |
| `Enums_RoundTrip_AndRejectOutOfRangeValues` | Enum values round trip; a value Rust has no variant for is an error |
| `Options_MapToNullable` | `Option<T>` parameters and returns as `T?` |
| `StringVectors_DecodeToArrays_AndFreeTheRustBuffers` | `Vec<String>` returns as `string[]`, Rust buffers freed |
| `FreeFunctions_AreStaticMethods_InConfiguredClassesAndNamespaces` | `<Library>Functions`, `class = ..`, `namespace = ..` |
| `SkippedMethods_AreNotBound` | `#[taskferry(skip)]` |
| `ArcSelfStream_OutlivesDispose` | A `self: Arc<Self>` stream keeps the object alive after `Dispose` |
| `MisalignedRecordSlices_AreCopiedNotRejected` | A misaligned record span is copied to aligned memory and still validated |

### ObjectSurfaceTests (22: 21 methods, one theory with 2 cases)

| Test | Verifies |
|---|---|
| `ObjectReturns_SyncAsyncOptionalAndFreeFunction` | Exported objects returned from sync / async methods, `-> Self` methods and free functions; Rust objects freed on `Dispose` |
| `ObjectReturns_ErrorsBecomeExceptionsWithoutLeaking` | `RustResult<Object>` errors (sync and async) throw `RustFfiException`, nothing leaks |
| `SharedArcObjects_RegisterAndFind` | `Arc<T>` parameters keep a Rust-side reference; `Option<Arc<T>>` returns share one Rust object between wrappers |
| `ObjectParameters_SyncAndAsync` | `&T` / `&Self` parameters on sync and async methods and free functions |
| `DisposingArgumentsMidFlight_KeepsRustStateAlive` | Disposing object arguments while 21 async calls are in flight: the calls finish with live state, then the objects drop |
| `DisposedArguments_ThrowObjectDisposedException` | Disposed arguments (and `this`) throw `ObjectDisposedException` before any native work, `null` throws `ArgumentNullException`; no handle leaks |
| `AsyncConstructors_SuccessErrorAndCancellation` | `CreateAsync` / `OpenAsync`: success, Rust error, cancellation (pending and pre-cancelled) |
| `UnobservedObjectResults_AreReleasedByTheFinalizer` | Undisposed returned objects are freed by the SafeHandle finalizer |
| `StreamOfObjects_ArrivesInOrder_OneWrapperPerItem` (theory: all ready / one per pull) | A stream of new objects arrives in order, one wrapper per item owned by the consumer |
| `StreamOfObjects_EarlyBreak_ReleasesPrefetchedObjects` | Breaking out of `await foreach` releases the objects prefetched with the batch (Rust live count back to baseline) |
| `StreamOfObjects_DisposeOrCancel_ReleasesPrefetchedObjects` | `DisposeAsync` after one pull, cancel-and-drain, and cancel-then-dispose all release every prefetched object; `LiveHandles` 0 |
| `StreamOfObjects_ErrorMidStream_AfterTheItemsBeforeIt` | An error after ready objects surfaces after them; nothing leaks |
| `StreamsOfSharedOptionalAndVecObjects` | Streams of `Arc<T>`, `Option<Arc<T>>` (with early break) and `Vec<Arc<T>>` items; prefetched items released, no buffer leaks |
| `VecOfObjects_SyncAndAsync` | `Vec<Arc<T>>` returns as `T[]` of wrappers sharing the Rust objects |
| `ObjectArrayParameters_RoundTrip_SyncAsyncAndStream` | `&[Arc<T>]` / `Vec<Arc<T>>` / `&[Arc<Self>]` parameters (empty, repeated elements), sync, async and on a stream method |
| `ObjectArrayParameters_TenThousandHandles` | 10,000 objects in one array argument, sync and async; the callee keeps its own references |
| `ObjectArrayParameters_NullOrDisposedElement_ThrowsAndLeaksNoReference` | A null / disposed element throws before the native call and releases the AddRefs already taken (the live elements free their Rust objects on `Dispose`) |
| `ObjectArrayParameters_DisposedRightAfterAsyncStart_StayAliveInRust` | Async object-array arguments disposed right after the call starts stay alive until it finishes |
| `OptionalObjectArrays_NoneVersusEmpty_ParametersAndReturns` | `Option<Vec<Arc<T>>>` parameters and returns (sync, async, stream items with early break): `null` vs empty array |
| `OptionalObjectParameters_NullSomeAndDisposed` | `Option<&T>` / `Option<Arc<T>>` parameters, sync and async: null is `None`, a disposed argument throws `ObjectDisposedException` |
| `OptionalObjectParameters_AsyncKeepsTheArgumentAlive` | An async `Option<&T>` argument disposed mid-flight stays alive until the call finishes |

### ErrorReportingTests (9: 8 methods, one theory with 2 cases)

| Test | Verifies |
|---|---|
| `SyncPanic_CarriesLocation` | `RustLocation` points at the `panic!` in a sync method |
| `AsyncPanic_CarriesLocation` (inline first poll, Tokio worker) | Same for an async body, on both paths |
| `StreamPanic_CarriesLocation` | Same for a stream item |
| `Backtrace_IsCapturedOnlyWhenEnabled_AndFreed` | `SetBacktraceCapture` / `ResetBacktraceCapture`; no backtrace when off; native strings freed |
| `ToString_CapsTheRustBacktrace_ButRustBacktraceKeepsAllOfIt` | `ToString()` keeps 20 backtrace lines plus a count; `RustBacktrace` is complete (B16) |
| `ErrorCodes_RoundTrip` | `with_code` and the `ErrorCode` trait reach `RustFfiException.ErrorCode`, sync and async |
| `AbortedTask_IsNotACancellation` | An aborted Rust task throws `RustFfiException { IsAborted }` (B3) |
| `Aborted_MapsToCancellationOnlyWhenTheTokenWasCancelled` | Aborted plus a cancelled token is a cancellation |

### CallbackTests (13)

| Test | Verifies |
|---|---|
| `LayoutParity` | Callback argument structs match Rust, any pointer size |
| `InlineCalls_RunOnTheCallingThread_AndAreReleasedAfterTheCall` | Callbacks in a sync method run on the caller's thread; released afterwards |
| `FanOut_10kCallsFromTokioWorkers_WhileCompactingGcsRun` | 3 rounds of 10,000 calls from 8 Tokio tasks during compacting gen-2 GCs |
| `StoredCallback_SurvivesGc_FiresFromRustLater_AndIsReleasedByClear` | A delegate Rust stores stays alive and is released when Rust drops it |
| `DisposingTheObject_ReleasesItsStoredCallback` | Freeing the Rust object releases stored delegates |
| `ThrowingDelegate_RaisesUnhandledException_AndRustContinues` | `RustCallbacks.UnhandledException`; Rust keeps going |
| `Arguments_RoundTrip_StringsRecordsEnumsTuplesAndUnit` | Every argument shape |
| `Stream_OwnsItsCallback_UntilTheStreamIsDropped` | A stream holding a callback releases it when the stream is dropped |
| `CallsThatFailOrNeverStart_StillReleaseTheCallback` | Errors, disposed objects and null delegates leave `LiveCallbacks` unchanged |
| `OptionalDelegates_NullIsNone_AndRegistersNothing` | `Option<Callback<A>>` on sync, async and stream methods: `null` is `None` and leaves `LiveCallbacks` unchanged, also next to a required delegate |
| `OptionalDelegates_AreReleased_WhenTheCallFailsOrNeverStarts` | A Rust error, a missing required delegate and a disposed object, each with a null and a non-null optional delegate |
| `ReleaseAfterProcessExit_IsANoOp` | After `ProcessExit` a release from Rust leaves the handle alone (B17; flag set directly) |
| `DelegatesAreNotCalledAfterProcessExit` | After `ProcessExit` the generated `Action` trampoline returns without calling the delegate and the `Func` trampoline returns 1 with `ProcessExitingMessage` (B23; trampolines called directly, flag set directly) |

### FuncCallbackTests (17)

| Test | Verifies |
|---|---|
| `LayoutParity` | `Func` argument structs and `FfiStringSink` match Rust, any pointer size |
| `SyncCalls_ReturnPrimitivesBoolsRecordsEnumsAndStrings` | `Func<.., R>` returning each supported `R`, on methods and a free function |
| `Strings_RoundTrip` | Empty, ASCII, non-ASCII and 100k-character strings both ways; borrowed `&str` arguments |
| `Strings_NullIsAnError_LoneSurrogatesAreReplaced` | A `null` return is an `Err`; lone surrogates become U+FFFD |
| `ThrowingDelegate_IsAnErrInRust_NotAnUnhandledException` | A throwing delegate is `Err(CallbackError)` in Rust, not `RustCallbacks.UnhandledException` |
| `StackTrace_ReachesRustOnlyWhileBacktraceCaptureIsOn` | `CallbackError::stack_trace` names the throwing method with capture on and is `None` with it off; the text and `?` do not change; a throwing `StackTrace` getter |
| `UndefinedEnumValues_AreAnErrInRust` | Out-of-range enum returns, alone and in a record |
| `AsyncMethods_CallFromTokioWorkers` | Calls from Tokio workers; 200 concurrent async calls |
| `FanOut_10kConcurrentCallsFrom8Threads` | 10k calls from 8 blocking-pool threads |
| `OptionReturns_SomeAndNone` | `Func` returning `Option` of a primitive, `bool`, `String`, enum and record |
| `VecReturns_AreCopiedIntoRust_EmptyAndLarge` | `Func` returning `Vec<T>`, `Option<Vec<T>>` and `Vec<String>`: empty, a million elements, a slice of an array; the result is a copy |
| `InvalidOrNullVecReturns_AreAnErrInRust` | Invalid enum and `bool` elements, a throwing delegate, a `null` array or element are `Err` in Rust |
| `VecDelegatesAreNotCalledAfterProcessExit` | After `ProcessExit` a vector-returning trampoline reports `ProcessExitingMessage` instead of calling the delegate (B23) |
| `OptionalFunc_NullIsNone` | `Option<Func<A, R>>` with a delegate, `null` and a throwing delegate |
| `Stream_OwnsItsFunc_AndSurfacesItsErrors` | A stream holding a `Func`; its errors end the stream |

Every test checks that live callbacks, handles and buffers return to their baseline.

### AsyncCallbackTests (16)

| Test | Verifies |
|---|---|
| `LayoutParity` | `FfiCancelToken` matches Rust, any pointer size |
| `SynchronousCompletion_InlineAndOnTokio` | A delegate that finishes synchronously: inline on the calling thread (the exported call completes before returning) and from a Tokio worker; nothing handed to Rust; 0 bytes allocated per inline call after warm-up |
| `AsynchronousCompletion_AfterYieldDelayAndPooledSources` | Completion after `Task.Yield` / `Task.Delay` and from a pooled `IValueTaskSource` (`Channel.ReadAsync`) |
| `ReturnsEveryCategory` | Unit, `bool`, `string` (borrowed `&str` argument), record, enum, record with enum, `Option` of a primitive / string, `Vec<u32>`, `Vec<String>` |
| `Exceptions_SyncThrowFaultedTaskAndCancelledTask_AreErrsInRust` | Synchronous throw and faulted task are `Exception`, cancelled tasks `Cancelled`; a null string is an error; nothing on `UnhandledException` |
| `StackTrace_ReachesRustOnlyWhileBacktraceCaptureIsOn` (theory) | As for `Func`, capture off and on: a synchronous throw, a faulted and a cancelled task |
| `UndefinedEnumValues_AreAnErrInRust` | Out-of-range enum results, alone and in a record |
| `CancellingTheExportedCall_CancelsTheDelegatesToken` | Cancelling the exported call cancels the delegate's token and the call throws `OperationCanceledException`; a delegate ignoring its token is discarded safely |
| `RegistrationsOnTheTokenOfASynchronousCall_EndWithTheCall` | What a delegate registered on its token is removed before the next call reuses the token's source (B30) |
| `ThousandConcurrentCalls` | 1,000 exported calls each awaiting a delegate; 1,000 delegate calls pending at once in one Rust future |
| `Stream_AwaitsOneCallPerItem_BreakAndCancelStopIt` | A stream awaiting a call per item; early break; cancelling the enumeration cancels the pending item's token; a faulted task ends the stream |
| `OptionalAsyncFunc_NullIsNone` | `Option<AsyncFunc<A, R>>` completing synchronously and later, `null`, cancelled while pending and before the start |
| `DisposingTheOwnerMidFlight_TheCallStillCompletes` | Disposing the object (and a compacting GC) while its call awaits the delegate |
| `SynchronousExport_LeavesTheCallToATokioTask` | A sync method starts a call and spawns it on Tokio |
| `DelegatesAreNotCalledAfterProcessExit` | After `ProcessExit` the start trampoline completes with `ProcessExitingMessage` without calling the delegate and token releases are skipped (B23 / B17; trampoline called directly with a fake `complete`); a pending call's late result still completes |

Every test checks that pending calls, cancellation sources, live callbacks, handles and buffers return to their baseline.

### EdgeCaseTests (3)

| Test | Verifies |
|---|---|
| `BoolRecordLayoutParity` | A record with `bool` fields matches Rust (3 pointer sizes; load-time offset check) |
| `BoolRecordFields_RoundTrip_ByValueAndInSlices` | `bool` record fields by value and in `&[T]`; `bool` properties and `ToString` |
| `BoolRecordFields_OtherThanZeroOrOne_AreRejected` | A byte other than 0 / 1 is a `RustFfiException`, by value and in a slice |

### BoolElementTests (4)

| Test | Verifies |
|---|---|
| `BoolElementsAreOneByte` | A C# `bool` element is one byte, like Rust's |
| `RoundTrip_SyncAndAsync` | `&[bool]` / `Vec<bool>` / `Option<Vec<bool>>` on sync, async and blocking methods; Rust returns only 0 / 1 bytes |
| `InvalidBytes_AreRejectedByRust` | An element byte other than 0 / 1 is a `RustFfiException` on every path (sync, async, blocking, `Option`, stream) |
| `Stream_YieldsBoolChunks` | A stream of `Vec<bool>`; early break frees prefetched chunks |

### OptionBorrowedTests (6)

| Test | Verifies |
|---|---|
| `NullEmptyAndNonEmpty_StayDistinct` | `Option<&str>` / `Option<&[T]>` on sync, blocking and async methods: null is `None`, empty is `Some` |
| `NullArray_IsEmptyNotNone_LikeOptionVec` | A null `T[]` converts to empty memory, so Rust sees `Some`, also for `Option<Vec<T>>` |
| `RecordEnumAndBoolElements_AreValidatedInPlace` | Record, enum and `bool` elements; invalid values are a `RustFfiException` |
| `SyncInput_IsPassedWithoutCopy` | The address Rust sees equals the .NET array address |
| `AsyncInput_IsPinnedWithoutCopy_AcrossCompactingGcs` | As above for a pending async call, after compacting GCs |
| `AsyncInput_IsUnpinnedOnCompletion` | The pin alone keeps a disposed owner's buffer alive, until the call completes |

### StringAndEnumSurfaceTests (5)

| Test | Verifies |
|---|---|
| `PixelLayoutParity` | A record holding an enum matches Rust |
| `StringArrays_RoundTrip_SyncAsyncAndStream` | `&[&str]` / `Vec<String>` parameters on sync, async and stream methods |
| `EnumSlicesAndVectors_AreValidatedInRust` | Enum slices and vectors; invalid values rejected |
| `RecordsHoldingEnums_PassByValueInSlicesAndVectors_AndAreValidated` | Enum fields in records, by value and in slices |
| `OptionalStrings_NullEmptyShortAndLong_RoundTrip` | `Option<String>` parameters through `Utf8Arg` (B12) |

### RuntimeConfigTests (9)

| Test | Verifies |
|---|---|
| `ConfigureRuntime_AfterStart_Throws_AndRuntimeKeepsDefaults` | `ConfigureRuntime` after the first call throws `InvalidOperationException` |
| `ConfigureRuntime_BeforeStart_AppliesToAFreshLibraryCopy` | A copy of the cdylib under another name (its own unstarted runtime): two `ConfigureRuntime` calls, the later wins (3 workers); `RustDiagnostics.LiveBuffers` sums both libraries |
| `Diagnostics_AggregateTheExistingCounters` | `RustDiagnostics` agrees with the per-library counters |
| `LeakTracking_ReportsAnUndisposedOwner_WithItsCreationStack` | `LeakDetected` fires with type, length and creation stack (B2) |
| `LeakTracking_Disabled_AllocatesNothingPerOwner` | Tracking off: an owner stays 64 B |
| `ContextPool_GrowsToTheConfiguredHighWaterMark_ThenStopsAllocating` | `MaxPooledContexts` (B11) |
| `LoweringMaxPooledContexts_TrimsIdleContextsAtOnce` | Lowering the bound with no call in flight releases the idle contexts above it (B25) |
| `ContextPool_DefaultBound_Holds1000InFlightCalls_AndStatsReset` | The default bound (1024) is in effect; 1,000 calls in flight reuse pooled contexts with no allocation; `ResetPoolStats` zeroes the counters (B18) |
| `Switches_ReadAppContextFirst_ThenTheEnvironment` | An AppContext switch overrides the environment variable; `1` / `true` enable, anything else does not |

### BatchedStreamTests (8)

| Test | Verifies |
|---|---|
| `Strings_ArriveInOrder_AndAreAllFreed` | Batched `String` stream: order; every Rust buffer freed |
| `Vecs_BecomeOneOwnerEach_InOrder` | Batched `Vec<u8>` stream: one `IMemoryOwner` per item, each holding its own buffer until disposed |
| `OptionalStrings_AndStringLists_InOrder` | Batched `Option<String>` (nulls in place) and `Vec<String>` streams |
| `ErrorAfterReadyItems_SurfacesAfterThoseItems` | An error behind ready items surfaces after them; the stream then yields the item after the error |
| `EarlyBreak_FreesPrefetchedItems` | Prefetch is observed (live buffers above one) and breaking out frees the prefetched items |
| `CancellationWithItemsBuffered_StopsAtOnce_AndFreesThem` | Cancelling with items buffered throws at the next pull instead of serving them; they are freed on dispose |
| `DisposeDuringAPull_FreesWhateverTheLatePullDelivers` | 300 disposals racing a pull over a mixed ready/pending stream: no leaked buffers or handles |
| `CancellationDuringAPendingPull_ThrowsAndLeaksNothing` | Cancelling the token while a pull waits throws `OperationCanceledException`; nothing leaks |

### TokenizerBatchTests (2)

| Test | Verifies |
|---|---|
| `EncodeBatch_MatchesPerTextIds_SyncAndAsync` | `EncodeBatch` / `EncodeBatchAsync` unpack to the per-text ids |
| `EncodeBatch_BadOffsetsOrUtf8_Throw` | Bad end offsets and invalid UTF-8 throw `RustFfiException` |

### MutableObjectTests (12)

| Test | Verifies |
|---|---|
| `SyncMutation_IsVisibleToLaterCalls` | Sync `&mut self` mutations of plain fields |
| `AsyncMutation_AndAsyncSharedAccess` | Async `&mut self` and async `&self` on a `mutable` object |
| `ConcurrentSyncAndAsyncCallers_NeverLoseAnUpdate` | 2,000 async read-yield-write calls and 8 threads of sync calls: exact total and count, every async call saw a distinct total |
| `DisposeMidFlight_KeepsTheObjectAliveUntilPendingCallsFinish` | Pending async calls complete after `Dispose`; the object is then freed |
| `Cancellation_WhileQueuedForTheLock_NeverRunsTheMethod` | A call cancelled while it waits for the lock is cancelled promptly and never runs |
| `Cancellation_WhileHoldingTheLock_ReleasesIt` | Cancelling the holder releases the lock |
| `SyncCall_WaitsForAnAsyncCallHoldingTheLock` | A sync call blocks until an async holder finishes, then sees its update |
| `Reentrancy_FromACallback_IsAnErrorNotADeadlock` | Sync re-entry from a callback (sync method, `&self` method, async method) throws "re-entrant"; an async call from the callback queues and runs afterwards |
| `AsyncDelegate_CallingItsOwnObject_WaitsUntilTheOuterCallIsCancelled` | An async delegate that calls the object awaiting it waits (B31); cancelling the outer call ends both |
| `BlockingMethod_GetsExclusiveAccess` | A `#[taskferry(blocking)]` `&mut self` method takes the lock in call order |
| `DataStructAndAsyncDelegate_WhileHoldingTheLock` | An async `&mut self` method takes and returns a data struct and awaits an `AsyncFunc`; a queued call waits for it; a failing delegate releases the lock |
| `StreamMethod_AndByValueReturn` | A `&mut self` stream method, a `mutable` object returned by value, no leaks |

### CrossFeatureTests (9: 8 methods, one theory with 2 cases)

Data structs with `bool` lists (`Sample`) together with `mutable` objects (`Recorder`), delegates and object arrays.

| Test | Verifies |
|---|---|
| `BoolLists_InsideDataStructs_CrossInBothDirections` | `Vec<bool>`, `Option<Vec<bool>>`, nested, optional-element and map-value lists; bytes other than 0 / 1 are normalised |
| `MutableObject_TakesAndReturnsDataStructs` | Constructor, `&mut self` and `&self` methods with `T`, `Option<T>` and `Vec<T>` of a data struct |
| `AsyncMethods_BorrowDataStructs_WhileTheyWaitForTheLock` | 50 calls queued for the lock keep their `&[Sample]` through a GC, and run in order; one cancelled in the queue never runs |
| `StreamMethods_YieldDataStructs` (2 cases) | Data structs and `Option<Vec<T>>` of them as items; also when the loop stops early |
| `DataStructs_WithDelegatesAndObjectArrays` | A data struct with a `Func`, `AsyncFunc` or `Callback` and an object array: sync, async, stream and free function |
| `ObjectArrays_ChangedByTheCallsOwnDelegate` | A delegate that replaces and clears elements of the object array passed to its own call (sync and async): Rust sees the original objects, and exactly those are released |
| `OptionalArguments_OfEveryKind_InOneCall` | `Option<Sample>`, `Option<&str>`, `Option<&[bool]>` and two optional delegates on one sync and one async method: all null, all set, empty, pending across a compacting GC, failed and never started |
| `FailedCalls_ReleaseEveryArgument` | Throwing delegates and disposed objects leave no delegate, object or buffer behind |

## Generator tests — `Taskferry.Generator.Tests` (93)

Snapshot-style tests over hand-written manifests; generated code is compiled with Roslyn.

| Test | Verifies |
|---|---|
| `StructNamedLikeAFrameworkType_Compiles` (10 cases) | `Task`, `Memory`, `String`, `RustLibrary`, ... as struct names (C5) |
| `AllShapes_Compile_AndExposeIdiomaticApi` | Every method shape compiles to the expected public API |
| `StaticMethods_AndUnitReturningAsync_Compile` | Static methods, `ValueTask`-returning unit async |
| `KeywordAndRawIdentifierNames_Compile` | C# keywords and Rust raw identifiers (C7) |
| `MethodHidingSafeHandleMember_ReportsTfy002_AndKeepsTheRest` (8 cases) | C6 |
| `DuplicateMemberNames_ReportTfy002` | B7 |
| `TaskferryLibrary_FiltersToNamedLibraries` | C2 |
| `RlibOnlyExports_BindToTheSingleTaskferryLibrary_UnlessNamedExplicitly` | C2 |
| `ImplsJoinStructsByCrate` | An impl binds to the struct of its own crate; TFY003 otherwise |
| `TypeSurface_Compiles_AndExposesIdiomaticApi` | Records, enums, `Option`, `string[]`, free functions |
| `Records_AreSequentialStructs_CheckedAgainstRustAtLoad` | Generated record structs and load-time layout check |
| `BoolRecordFields_AreBytesBehindBoolProperties` | `bool` record fields are `byte` storage with `bool` properties |
| `CallbackShapeNames_DoNotCollide_ForRecordsNamedLikeJoinedShapes` | `callback<A__B>` and `callback<A,B>` get distinct trampolines |
| `Enums_KeepUnderlyingTypeAndValues` | Generated enums |
| `OptionParameters_PassAFlagAndAValue` | `Option` parameter lowering |
| `OptionBorrowedParameters_PassAFlag_AndArePinnedForAsyncCalls` | `option<str>` / `option<slice<T>>` parameters; pinned by the call context on async methods |
| `Namespaces_FromAttribute_ThenTaskferryNamespace_ThenLibrary` | Namespace precedence |
| `TypeNamedLikeItsNamespace_ReportsTfy005` | TFY005 |
| `UnknownType_ReportsTfy006_AndSkipsOnlyThatMember` | TFY006 |
| `DuplicateType_ReportsTfy007` | TFY007 |
| `SameNameInTwoNamespaces_ReportsTfy009_AndBindsNothingThatUsesIt` | B21: two records named alike in different namespaces report TFY009; neither they nor a record field, parameter or `vec<..>` return using the name is generated |
| `SameNameAcrossKindsAndCrates_ReportsTfy009` | B21: an object in another crate and an enum with the same name |
| `MalformedManifest_ReportsTfy001WithLocation` (9 cases) | Truncated / invalid JSON, wrong manifest version (versions other than 6 are rejected), missing fields |
| `Callbacks_MapToActions_WithOneTrampolinePerShape` | `Callback<A>` to `Action<..>`; one trampoline and one argument struct per shape; `ThrowIfNull` before the first handle is allocated; no delegate call after `ProcessExit` (B23) |
| `CallbackOfUnknownType_ReportsTfy006_AndEmitsNoTrampoline` | TFY006 for a callback argument that is not exported |
| `StringArrays_AreSpansOrArrays_EncodedForTheCallOnly` | `ReadOnlySpan<string>` / `string[]` lowering |
| `SyncShims_SkipZeroingTheOutcomeAndStackBuffers` | Sync methods and stream opens are `[SkipLocalsInit]` with an `Unsafe.SkipInit` outcome; async methods are not (H3) |
| `TypesNamedFuncOrCallback_AreOrdinaryParameters` | A record `Func` and an enum `Callback` bind as value types next to `callback<..>` / `func<..>` (B27) |
| `EnumsInRecordsAndSlices_AreBlittableMirrors` | Enum record fields and enum slices |
| `DataStructs_AreRecords_WithOptionalOptionFields` | Data structs in every position compile; leaving out a required property does not |
| `DataFieldsWithoutACSharpForm_AreReported` (4 cases) | TFY008, TFY006 and TFY002 for data struct fields |
| `DataStructs_InCallbacks_AreReportedAsTfy008` (6 cases) | A data struct as an argument or (wrapped) return value of `callback`, `func` and `asyncfunc` |
| `Visibility_AppliesToEveryGeneratedType` (3 cases), `UnknownVisibility_IsReported` | `TaskferryVisibility` |
| `InternalVisibility_CompilesWithDataDelegatesObjectsAndBoolLists` | Internal bindings with data structs, `Func` / `AsyncFunc`, object arrays and `bool` lists in one method |
| `Objects_ReturnAndPassWrappers_AndAsyncConstructors` | Object returns (`option<..>` too), `ref<..>` parameters AddRef'd for the call, async constructors (`new` -> `CreateAsync`) |
| `Objects_ByValue_AreReportedAsTfy008` | Objects by value, in `Option<T>` / slice / `Vec` parameters, callbacks and records (TFY008) |
| `Objects_ArrayParametersAndOptionalArrayReturns` | `slice<ref<T>>` / `vec<ref<T>>` parameters (`ReadOnlySpan<T>`, `T[]` on streams), `option<vec<ref<T>>>` parameters (`T[]?`), `option<vec<T>>` returns and stream items |
| `Objects_StreamItemsOptionalParametersAndVecs` | Object stream items (plain, optional, `Vec`), `option<ref<T>>` parameters (null = handle 0, no AddRef), `vec<T>` object returns |
| `Funcs_MapToFuncDelegates_WithOneTrampolinePerShape` | `func<..->..>` to `Func<.., R>`; one value-returning trampoline per shape; argument structs not shared with callbacks; an error instead of a delegate call after `ProcessExit` (B23) |
| `FuncReturns_OptionsAndVectors_WriteThroughOptionsAndSinks` | `func<..->option<..>>` / `vec<..>` returns to `T?`, `ReadOnlyMemory<T>` and `string[]`, written through options and sinks |
| `FuncReturningUnsupportedWrappedTypes_IsReported` (theory) | TFY006 / TFY008 for an `Option` or `Vec` return type without bindings |
| `BoolElements_MapToBoolSpansAndMemoryOwners` | `slice<bool>` / `vec<bool>` to `ReadOnlySpan<bool>`, `ReadOnlyMemory<bool>` and `IMemoryOwner<bool>` |
| `FuncOfUnknownType_ReportsTfy006` (theory) | TFY006 for a `Func` argument or return type that is not exported |
| `FuncWithoutReturnType_IsAnInvalidManifest` | `func<..>` without `->` is rejected (TFY001) |
| `AsyncFuncs_MapToValueTaskDelegates_WithStartTrampolinesAndSharedWriters` | `asyncfunc<..->..>` to `Func<.., CancellationToken, ValueTask<R>>` (`ValueTask` for unit); start trampolines named apart from `func` shapes; one writer per return type; argument structs shared with `func`; on async, sync and stream methods |
| `AsyncFuncOfUnsupportedType_IsReported` (theory) | TFY006 / TFY008 for an `AsyncFunc` argument or return type without bindings |
| `OptionalCallbacks_AreNullableDelegates_WithHandleZeroForNull` | `option<callback<..>>`, `option<func<..>>`, `option<asyncfunc<..>>` to nullable delegates: no null check, handle 0 for null, freed only if allocated; the trampolines are shared with required delegates |
| `OptionalCallbackOfUnsupportedType_IsReported` (theory) | TFY006 / TFY008 as for the callback inside the `Option` |
| `AsyncFuncWithoutReturnType_IsAnInvalidManifest` | `asyncfunc<..>` without `->` is rejected (TFY001) |
| `ExportsResolveLazily_AMissingSymbolFailsOnlyItsOwnCall` | Lazy per-method export resolution (B1) |

## NativeAOT smoke test (4)

**Phase 2 gate.** `dotnet/Taskferry.AotSmoke` is published with `PublishAot=true` for net8.0, net9.0,
net10.0 and net11.0 and the native binaries are executed. It exercises a sync call, a string round trip, an async zero-copy call, a 100-item
stream, a caught panic, callbacks (inline, from Tokio workers, with a string argument; all released afterwards),
async callbacks (completing synchronously and after an await; cancelling the call cancels the delegate's token),
optional callbacks, a .NET stack trace in Rust, `Option<&str>` / `Option<&[T]>`, a string array parameter and an enum
inside a record. Result: all four published and printed `AOT OK`.

## Other checks

| Check | Result |
|---|---|
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 warnings |
| `cargo fmt --all --check` | Pass |
| Independent review of all unsafe code (before the audit) | 2 memory-safety bugs found and fixed; see [BUGS.md](BUGS.md) |
| Pre-release audit | Findings S1–S3, R1, R4, N1–N5, A2, C2, C5–C8, B1 fixed with regression tests; see [BUGS.md](BUGS.md) |

## Assurance

Details, flags and their reasons are in [ASSURANCE.md](ASSURANCE.md).

| Check | Where | Result |
|---|---|---|
| `./scripts/miri.sh`: Tree Borrows + strict provenance, host (aarch64-apple-darwin) | local, 2026-12-11 (`wave4-hotpath`) | Pass (core: 46 passed, 3 ignored: `hook_child` and the two child-process `hook_*` tests) |
| Same, Stacked Borrows, host | local, 2026-12-11 | Pass (the three `unfold` + `yield_now` stream tests skipped: a Stacked Borrows false positive reproduced without taskferry code) |
| Same, Tree Borrows, `i686-unknown-linux-gnu` and `i686-pc-windows-msvc` | local, 2026-12-11 | Pass, including the 32-bit layout expectations |
| `./scripts/miri.sh`, all three passes (adds the `callback::async_func` completion tests) | local, 2026-12-18 (`wave5-async-callbacks`) | Pass (core, Tree Borrows: 63 passed, 3 ignored on the host and on both i686 targets; Stacked Borrows: 60 passed, 3 ignored, 3 skipped) |
| Same, everything in 0.2.0 together | local, 2026-12-24 (`feature/0.2.0-wave5`) | Pass (core, Tree Borrows: 73 passed, 3 ignored on the host and on both i686 targets; Stacked Borrows: 70 passed, 3 ignored, 3 skipped) |
| `./scripts/asan.sh`: `Taskferry.Tests` against an AddressSanitizer build of the example cdylib | local macOS arm64, 2026-12-11 (`wave4-hotpath`) | 117/117, no reports |
| Same, net10.0, everything in 0.2.0 together | local macOS arm64, 2026-12-24 (`feature/0.2.0-wave5`) | 208/208, no reports |
| CI `asan` job (Linux x64, net8.0 and net11.0) | `.github/workflows/assurance.yml` | Green on GitHub for `main` (`e627ec3`, 2026-12-21) with net8.0 and net9.0; net11.0 passed on [PR #12](https://github.com/redd34/taskferry/pull/12) |
| CI `x86` job (Windows, i686 Rust tests, 32-bit .NET suite with `TASKFERRY_EXPECT_POINTER_SIZE=4`) | `.github/workflows/assurance.yml` | Green on GitHub for `main` (`e627ec3`, 2026-12-21) on net8.0 and net9.0; net10.0 and net11.0 passed on [PR #12](https://github.com/redd34/taskferry/pull/12) |

Miri runs with `-Zmiri-ignore-leaks` and so reports no leaks ([BUGS.md](BUGS.md), B20).

## Benchmarks

Run on 2026-12-11 with `./scripts/bench.sh` (BenchmarkDotNet 0.14.0 default job, in-process), Apple M1 Pro
(8 cores), macOS 15.7.4, .NET 9.0.7 (SDK 9.0.303), Rust 1.100.0 release build, branch `wave4` (ABI 3). The machine
was not idle (load average 4–11 from other applications). The 64 B `Taskferry_Async` row is from a re-run of that
benchmark alone: the first run had a warm-up outlier (268 µs mean, 242 µs standard deviation).
The tokenizer comparison is in [SHOWCASE.md](SHOWCASE.md).
"Native Allocated" is what the Rust library allocated per operation (its counting allocator).

Baselines are hand-written `[LibraryImport]` calls to plain `extern "C"` functions in the same library:
`RawLibraryImport_Sync` (a no-op), `TaskRun_RawLibraryImport` (the same no-op inside `Task.Run`, the usual way to make
a blocking native call awaitable), `PinnedSpanIn_CallerSpanOut` (input pinned, output written into a caller-provided
span: no copies, no allocation; the fastest shape a hand-written binding can have) and
`MarshalledByteArray_Copying` (a real marshalled `byte[]` parameter; the native result is copied into a new
`byte[]`).

### Call overhead (`CallOverheadBenchmarks`)

| Method | Mean | Managed allocated | Native allocated |
|---|---:|---:|---:|
| `RawLibraryImport_Sync` (baseline) | 3.98 ns | 0 B | 0 B |
| `Taskferry_Sync` (no-op) | 22.55 ns | 0 B | 0 B |
| `TaskRun_RawLibraryImport` | 1,462 ns | 64 B | 0 B |
| `Taskferry_Async` (no-op, completes inline) | 127.4 ns | 0 B | 0 B |
| `Taskferry_Async_WithToken` (cancellable token) | 218.2 ns | 0 B | 48 B |

### Buffer round trips (`BufferBenchmarks`)

| Size | `PinnedSpanIn_CallerSpanOut` (baseline) | `MarshalledByteArray_Copying` | `Taskferry_Sync` | `Taskferry_Async` (pending, Tokio hop) |
|---:|---:|---:|---:|---:|
| 64 B | 7.44 ns | 52.1 ns (88 B) | 79.3 ns (64 B) | 17.1 µs (185 B) |
| 4 KB | 96.7 ns | 457 ns (4,120 B) | 183 ns (64 B) | 15.8 µs (185 B) |
| 64 KB | 1,254 ns | 5,461 ns (65,560 B) | 1,261 ns (64 B) | 16.6 µs (187 B) |
| 1 MB | 27.8 µs | 125.3 µs (1,049,023 B) | 29.8 µs (64 B) | 45.9 µs (242 B) |

Values in parentheses are managed bytes allocated per call. Every taskferry row also allocates the output buffer
in Rust (`Size` bytes; the async rows about 1.1 KB more for the pending task, its pinned input and the Tokio task
cell); the copying baseline's output buffer is managed. The output is XOR of the input. `transform_async` does
`tokio::task::yield_now().await` before the work, so it is always genuinely pending: these rows include the Tokio
wake-up and the .NET thread-pool hop, which an async call whose future is already ready avoids.

### Streams (`StreamBenchmarks`)

| Method | Mean per item | Managed allocated | Native allocated |
|---|---:|---:|---:|
| `Taskferry_StreamU32` (10,000 ready `u32` items, batched pulls) | 42.90 ns | 0 B | 0 B |

### Compared with the previous full run (2026-11-29, branch `audit-fixes`, before ABI 3)

| Benchmark | 2026-11-29 | 2026-12-11 |
|---|---:|---:|
| `Taskferry_Sync` (no-op) | 22.07 ns | 22.55 ns |
| `Taskferry_Async` (inline) | 104.4 ns, 200 B native | 127.4 ns, 0 B native |
| `Taskferry_Async_WithToken` | 170.9 ns, 248 B native | 218.2 ns, 48 B native |
| `Taskferry_StreamU32` per item | 30.57 ns | 42.90 ns |
| `RawLibraryImport_Sync` (baseline, machine noise check) | 3.08 ns | 3.98 ns |

The baselines are also 15–30% slower in this run, so part of the difference is machine load. The async and stream
rows are slower by more than that; this is tracked as H10 in [OPEN_ITEMS.md](OPEN_ITEMS.md).

### Hot paths (2026-11-29 run)

`HotPathBenchmarks` (BenchmarkDotNet short run, 8 iterations, 1,000 operations per invocation; indicative):

| Method | Mean per op | Managed allocated |
|---|---:|---:|
| `SyncNoop` | 22.15 ns | 0 B |
| `AsyncNoop` (awaited one at a time) | 103.5 ns | 0 B |
| `AsyncNoopWithToken` | 172.7 ns | 0 B |
| `AsyncNoopPipelined` (1,000 in flight, more than the context pool's former default bound) | 208.2 ns | 189 B |
| `AsyncNoopPipelinedWithToken` | 272.8 ns | 189 B |
| `SyncStr` (32-byte `&str`) | 31.33 ns | 0 B |
| `AsyncStr` (32-byte `&str`) | 151.4 ns | 0 B |
| `StreamItem` | 30.16 ns | 0 B |

### Wave 3 performance work (`wave3-perf`)

`HotPathBenchmarks` on 2026-12-11, same machine (Apple M1 Pro, .NET 9.0.7, Rust 1.100.0 release), run A/B: the
build before the change and the build after it alternated, each twice (`--filter '*HotPathBenchmarks*'`). The
machine was shared with other jobs (load average 6–30), so absolute numbers are higher than in the table above
(e.g. `SyncNoop` 35 ns instead of 22 ns); compare the columns with each other. Mean per op, run 1 / run 2; managed
bytes allocated per op where not zero.

| Method | Before | After | Change |
|---|---:|---:|---|
| `SyncNoop` | 36.4 / 35.4 ns | 26.4 / 26.7 ns | −9 ns: threads enter the Tokio context once |
| `SyncStr` (32-byte `&str`) | 52.7 / 52.5 ns | 43.5 / 44.0 ns | −9 ns: same |
| `AsyncNoop` | 161.2 / 161.0 ns | 141.2 / 142.8 ns | −19 ns: context entry, outcome read in place |
| `AsyncNoopWithToken` | 274.5 / 265.5 ns | 244.4 / 246.0 ns | −25 ns |
| `AsyncStr` | 230.0 / 238.4 ns | 221.6 / 210.9 ns | −18 ns (noisy) |
| `AsyncNoopPipelined` (1,000 in flight) | 299.0 / 283.6 ns, 189 B | 162.6 / 163.2 ns, 0 B | default pool bound 1024 (B18) |
| `AsyncNoopPipelinedWithToken` | 395.9 / 391.1 ns, 189 B | 255.5 / 291.0 ns, 0 B | same |
| `StreamItem` (100k ready `u32`) | 46.9 / 47.8 ns | 45.7 / 45.7 ns | unchanged (already batched) |
| `StreamString` (10k ready `String`s) | 258.8 / 251.1 ns, 32 B | 145.1 / 146.2 ns, 32 B | −44%: batched pulls (F5) |
| `StreamVec` (10k ready 16-byte `Vec<u8>`s) | 200.2 / 200.8 ns, 64 B | 108.0 / 105.7 ns, 64 B | −47% |
| `StreamOptionString` (10k ready `Option<String>`s) | 225.3 / 225.5 ns, 21 B | 121.0 / 119.0 ns, 21 B | −47% |

The remaining managed allocation of the owned-item streams is the item itself (the decoded `string`, the
`RustMemoryManager` per `Vec`). Notes:

- **Tokio context entry.** `Runtime::enter` took about 15 of the 19 ns of `catch_sync` (Rust micro-benchmark): it
  locks Tokio's seed-generator mutex, shared by all threads, and clones the handle's `Arc`. A thread outside any
  Tokio context now enters once and stays entered (`runtime::enter`), which also removes a cross-thread mutex from
  every call.
- **ABI 3 error part.** Building `FfiOutcome::ok` (with an empty 104-byte `FfiError`) costs about 3 ns in Rust; the
  .NET side copied the whole outcome per completion. Completions and batch pulls now read it in place and touch the
  error part only on failure. Not worth an ABI change for the remaining Rust-side cost.
- **Batch size for owned items.** 16 instead of 64, so a fast producer of large buffers keeps at most 16 alive
  ahead of the consumer; at 16 the per-pull cost is already amortised below the cost of the item itself.

### Wave 4 hot-path work (`wave4-hotpath`: H1, H2, H4)

`HotPathBenchmarks` plus `CallOverheadBenchmarks.Taskferry_Async*` (for the native allocation column) on 2026-12-11,
same machine, net9.0, ShortRun. Four runs of each build, alternating (before, after, before, after, after, before,
after, before) under load average 4–50. One run of each build (the first "after", the last "before") was uniformly
60–80 ns slower on every async row; both are left out as a machine-noise mode. Mean per op of the remaining three
runs of each build:

| Method | Before | After | Change |
|---|---:|---:|---|
| `Taskferry_Async` native allocated | 256 B | 0 B | H1: ready-inline call reuses the thread's spare task allocation |
| `Taskferry_Async_WithToken` native allocated | 304 B | 48 B | H1 (the 48 B left is the `CancelCell`) |
| `Taskferry_Async` | 145.9 / 145.9 / 143.2 ns | 132.5 / 146.3 / 135.7 ns | about −5 ns (noisy) |
| `AsyncNoop` | 142.3 / 139.5 / 141.9 ns | 126.6 / 136.9 / 130.0 ns | about −10 ns |
| `AsyncNoopWithToken` | 242.0 / 240.1 / 237.7 ns | 228.3 / 230.3 / 227.5 ns | about −11 ns |
| `AsyncNoopPipelined` | 165.4 / 162.9 / 163.1 ns | 152.4 / 159.1 / 151.5 ns | about −9 ns |
| `AsyncStr` (32-byte `&str`) | 227.5 / 210.5 / 220.4 ns | 161.5 / 161.1 / 166.5 ns | about −55 ns (larger future: larger `malloc` / `free` saved) |
| `SyncNoop` | 27.1 / 26.6 / 26.9 ns | 24.5 / 24.9 / 24.2 ns | about −2.5 ns: H4, no empty error written |
| `SyncStr` | 43.5 / 45.8 / 43.4 ns | 41.7 / 43.6 / 43.3 ns | within noise |
| `StreamItem` (100k ready `u32`) | 50.2 / 45.5 / 47.2 ns | 44.9 / 42.6 / 42.3 ns | about −4 ns: H2 + H4 |
| `StreamString` | 160.9 / 149.7 / 145.3 ns | 216.3* / 152.2 / 142.0 ns | unchanged (*load spike in that run) |
| `StreamVec` | 116.0 / 107.1 / 106.0 ns | 139.5* / 102.6 / 101.7 ns | about −4 ns |
| `StreamOptionString` | 132.2 / 123.3 / 119.0 ns | 124.8 / 118.1 / 117.3 ns | about −3 ns |

Managed allocation is unchanged on every row. The pending path is unchanged (still two native allocations:
the task allocation and Tokio's task cell; OPEN_ITEMS H8).

For comparison, the same machine before the hot-path work (Task-based API, a cancellation handle per call, one
Tokio hop per call and per stream item): async no-op 6.44 µs / 168 B managed, with token 7.68 µs, stream `u32`
9.63 µs per item, sync no-op 13.6 ns (raw P/Invoke 3.1 ns).

How to read this: the synchronous bridge costs about 19 ns over a raw P/Invoke for a no-op. An async call whose
Rust future is already complete costs about 100 ns and no managed allocation, because it is polled inline and
never reaches Tokio. An async call that is genuinely pending costs about 12–18 µs, almost all of it the Tokio
wake-up and the .NET thread-pool hop; that is the case to plan for with real async work. For large buffers the
synchronous zero-copy path is close to the hand-written pinned-span baseline (22.8 vs 19.1 µs at 1 MB), and both
are well ahead of a marshalled `byte[]` that copies its result (114.6 µs and a 1 MB managed allocation).

Raw reports: `BenchmarkDotNet.Artifacts/results/*-report-github.md` after running `./scripts/bench.sh`
(`--quick` for a short, indicative run).

### Sync shims without zeroing (H3, `wave4-dotnet`)

Generated sync methods are `[SkipLocalsInit]` and declare the outcome with `Unsafe.SkipInit` instead of zeroing it
(and the `stackalloc` UTF-8 buffer of a string argument). Measured on 2026-12-11 in one process (a temporary
BenchmarkDotNet class calling the same exports through a copy of the old and the new generated body, 15
iterations, three runs, load average 19–25): `noop` 27.5 / 27.6 / 32.9 ns before, 25.8 / 24.8 / 25.7 ns after
(about −2.5 ns); 32-byte `str_len` 44.3 / 45.1 / 45.4 ns before, 39.9 / 40.4 / 40.9 ns after (about −4.5 ns, the
512-byte stack buffer is no longer cleared).
