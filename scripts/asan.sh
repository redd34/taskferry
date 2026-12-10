#!/usr/bin/env bash
# Builds the example cdylib with AddressSanitizer (nightly, -Zsanitizer=address) and runs the .NET test suite
# (Taskferry.Tests) against it, with the ASan runtime injected into the dotnet process. See docs/ASSURANCE.md.
#
# Linux and macOS only. Output goes to target/asan (cargo) and target/asan-dotnet (MSBuild artifacts), so the
# regular build in target/release and dotnet/*/bin is untouched.
#
#   TFM=net8.0 ./scripts/asan.sh        # one target framework (default: net9.0)
#   ASAN_RT=/path/libasan.so ./scripts/asan.sh   # Linux: a specific shared ASan runtime
#   extra args are passed to `dotnet test` (e.g. --filter LayoutParity)
set -euo pipefail
cd "$(dirname "$0")/.."

TOOLCHAIN=${TOOLCHAIN:-nightly}
TFM=${TFM:-net9.0}
HOST=$(rustc "+$TOOLCHAIN" -vV | sed -n 's/^host: //p')
TARGET_DIR=target/asan

echo "==> cargo build (ASan, $HOST)"
# --target keeps RUSTFLAGS off build scripts and proc macros (they must not be instrumented).
RUSTFLAGS="-Zsanitizer=address -Cforce-frame-pointers=yes ${RUSTFLAGS:-}" \
  cargo "+$TOOLCHAIN" build --release -p taskferry-example --target "$HOST" --target-dir "$TARGET_DIR"

# Injecting the runtime into dotnet: Rust links ASan into executables (and, on macOS, makes a dylib depend on the
# shared runtime), but the dotnet host itself is not instrumented, so the runtime must be the first library loaded.
case "$(uname -s)" in
  Darwin)
    RT=${ASAN_RT:-$(rustc "+$TOOLCHAIN" --print sysroot)/lib/rustlib/$HOST/lib/librustc-$TOOLCHAIN"_rt.asan.dylib"}
    PRELOAD_VAR=DYLD_INSERT_LIBRARIES
    ;;
  Linux)
    # A cdylib does not carry the runtime on Linux; preload a shared one. Prefer LLVM's (same instrumentation ABI
    # as rustc), else GCC's libasan.
    ARCH=$(uname -m)
    if [ -z "${ASAN_RT:-}" ]; then
      for cand in "$(clang -print-file-name="libclang_rt.asan-$ARCH.so" 2>/dev/null || true)" \
                  "$(clang -print-file-name=libclang_rt.asan.so 2>/dev/null || true)" \
                  "$(gcc -print-file-name=libasan.so 2>/dev/null || true)"; do
        if [ -n "$cand" ] && [ -f "$cand" ]; then ASAN_RT=$cand; break; fi
      done
    fi
    RT=${ASAN_RT:-}
    PRELOAD_VAR=LD_PRELOAD
    ;;
  *) echo "asan.sh: unsupported OS $(uname -s) (Linux or macOS only)" >&2; exit 1 ;;
esac
if [ -z "$RT" ] || [ ! -f "$RT" ]; then
  echo "asan.sh: no shared ASan runtime found ('$RT'); set ASAN_RT" >&2
  exit 1
fi
echo "    ASan runtime: $RT"

echo "==> dotnet build ($TFM, against the ASan cdylib)"
DOTNET_PROPS=(
  -c Release -f "$TFM"
  --artifacts-path "$PWD/target/asan-dotnet"
  "-p:TaskferryCargoTargetDir=$PWD/$TARGET_DIR"
  "-p:TaskferryCargoProfile=$HOST/release"
)
dotnet build dotnet/Taskferry.Tests "${DOTNET_PROPS[@]}" --nologo -v quiet

echo "==> dotnet test under ASan"
# CoreCLR turns SIGSEGV (null dereference) and other signals into managed exceptions, so ASan must not install
# its own handlers. Leak detection is off: the runtime, the global Tokio runtime and CoreCLR keep memory for the
# process lifetime, and LSan is not supported on macOS anyway. See docs/ASSURANCE.md for the full rationale.
# A caller-provided ASAN_OPTIONS comes last, so it can override these.
export ASAN_OPTIONS="detect_leaks=0:handle_segv=0:handle_sigbus=0:handle_sigfpe=0:handle_sigill=0:allow_user_segv_handler=1:use_sigaltstack=0:detect_stack_use_after_return=0:abort_on_error=1:halt_on_error=1:print_summary=1${ASAN_OPTIONS:+:}${ASAN_OPTIONS:-}"
# The variable is handed to the test host through run settings: vstest does not pass DYLD_* variables of its own
# environment on to the test host it launches (on macOS), and the runner itself should not run under ASan.
TEST_DLL=target/asan-dotnet/bin/Taskferry.Tests/release_$TFM/Taskferry.Tests.dll
dotnet test "$TEST_DLL" --nologo "$@" -- "RunConfiguration.EnvironmentVariables.$PRELOAD_VAR=$RT"

echo "==> asan OK"
