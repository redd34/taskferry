#!/usr/bin/env bash
# Runs the BenchmarkDotNet suite (dotnet/Taskferry.Tests/FfiBenchmarks.cs) in Release mode.
#   --quick   short run (3 iterations): indicative only, for local iteration
# Other args go to BenchmarkDotNet (default: --filter '*'). Reports land in BenchmarkDotNet.Artifacts/.
set -euo pipefail
cd "$(dirname "$0")/.."

args=()
for arg in "$@"; do
  if [ "$arg" = --quick ]; then export TASKFERRY_BENCH_QUICK=1; else args+=("$arg"); fi
done
[ ${#args[@]} -eq 0 ] && args=(--filter '*')

cargo build --release --workspace
dotnet build dotnet/Taskferry.Tests -c Release --nologo -v quiet   # also copies the native library
dotnet dotnet/Taskferry.Tests/bin/Release/net9.0/Taskferry.Tests.dll "${args[@]}"
