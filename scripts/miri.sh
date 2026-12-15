#!/usr/bin/env bash
# Runs taskferry-core's unit tests under Miri (see docs/ASSURANCE.md). Needs a nightly toolchain with miri:
#   rustup toolchain install nightly --component miri
#
# Passes:
#   1. Tree Borrows, strict provenance, host target: every test.
#   2. Stacked Borrows, strict provenance, host target: every test except the three whose test streams hit a
#      Stacked Borrows false positive in futures' `Unfold` (reproduced without any taskferry code; docs/ASSURANCE.md).
#   3. Tree Borrows on 32-bit targets (cross-interpreted, no 32-bit toolchain needed): the layout tests check
#      32-bit expectations (BUGS B6) and the bridges run with 4-byte pointers.
#
# MIRI_TARGETS overrides the 32-bit targets; extra MIRIFLAGS are appended; arguments go to the test harness.
set -euo pipefail
cd "$(dirname "$0")/.."

TOOLCHAIN=${TOOLCHAIN:-nightly}
MIRI_TARGETS=${MIRI_TARGETS:-"i686-unknown-linux-gnu i686-pc-windows-msvc"}
# Own target dir: Miri's build artifacts are not interchangeable with normal ones.
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-target/miri}
# -Zmiri-ignore-leaks: the global Tokio runtime (runtime.rs) lives for the whole process by design, so its worker
# threads are still running when the test harness exits, which Miri otherwise reports as an error.
BASE="-Zmiri-strict-provenance -Zmiri-ignore-leaks ${MIRIFLAGS:-}"

run() {
  local flags=$1
  shift
  echo "==> MIRIFLAGS='$flags' cargo miri test $*"
  MIRIFLAGS=$flags cargo "+$TOOLCHAIN" miri test -p taskferry-core "$@"
}

run "-Zmiri-tree-borrows $BASE" -- "$@"
run "$BASE" -- --skip batches_take_ready_items_and_defer_a_trailing_error \
  --skip ready_items_resolve_inline_and_pending_ones_on_tokio \
  --skip string_batches_keep_order_and_report_a_mid_batch_error_after_its_items "$@"
for target in $MIRI_TARGETS; do
  run "-Zmiri-tree-borrows $BASE" --target "$target" -- "$@"
done

echo "==> miri OK"
