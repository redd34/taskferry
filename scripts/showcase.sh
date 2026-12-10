#!/usr/bin/env bash
# Tokenizer showcase (docs/SHOWCASE.md): taskferry + Hugging Face tokenizers vs Microsoft.ML.Tokenizers
# on a real corpus. Downloads the data on first use (scripts/fetch-showcase-data.sh), builds Release, runs.
#   showcase.sh                 id parity check, then the 1/8/64-caller throughput tables
#   showcase.sh parity          parity only (exit code 1 on an unexpected mismatch)
#   showcase.sh throughput      throughput only (--seconds <s> per run, default 2)
#   showcase.sh bdn [--quick]   BenchmarkDotNet per-call suite (other args go to BenchmarkDotNet;
#                               default --filter '*'); reports land in BenchmarkDotNet.Artifacts/
set -euo pipefail
cd "$(dirname "$0")/.."

args=()
for arg in "$@"; do
  if [ "$arg" = --quick ]; then export TASKFERRY_BENCH_QUICK=1; else args+=("$arg"); fi
done
if [ "${args[0]:-}" = bdn ] && [ ${#args[@]} -eq 1 ]; then args+=(--filter '*'); fi

./scripts/fetch-showcase-data.sh
cargo build --release -p taskferry-example
dotnet build samples/TokenizerShowcase -c Release --nologo -v quiet   # also copies the native library
dotnet samples/TokenizerShowcase/bin/Release/net9.0/TokenizerShowcase.dll --data target/showcase-data ${args[@]+"${args[@]}"}
