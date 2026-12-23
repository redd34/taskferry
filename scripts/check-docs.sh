#!/usr/bin/env bash
# Builds and runs the example in README.md and docs/GETTING_STARTED.md the way a new user would: a `cargo new`
# crate, and a .NET app that uses the packed NuGet packages. Fails if the two files disagree, if the example does
# not build, or if it prints something other than the documented output.
# The tested blocks follow a `<!-- docs-check: <name> -->` line.
# DOCS_TFM overrides the app's target framework (e.g. DOCS_TFM=net11.0).
set -euo pipefail
# With CDPATH set, `cd my-engine` can enter another project, whose files this script would then overwrite.
unset CDPATH
cd "$(dirname "$0")/.."
REPO=$PWD
GUIDE=docs/GETTING_STARTED.md

die() { echo "check-docs: $*" >&2; exit 1; }

# Outside this repository and any other Cargo workspace: inside one, `cargo new` would add the crate to it, and here
# MSBuild would pick up Directory.Build.props.
NEW_DIR=$(mktemp -d) || die "mktemp failed"
[ -n "$NEW_DIR" ] && [ -d "$NEW_DIR" ] || die "mktemp returned no folder"
WORK=$(cd "$NEW_DIR" && pwd -P)
dir=$WORK
while dir=$(dirname "$dir"); do
  if [ -e "$dir/Cargo.toml" ]; then
    rmdir "$NEW_DIR"
    die "the temporary folder $NEW_DIR is inside the Cargo package or workspace $dir; point TMPDIR elsewhere"
  fi
  case $dir in / | . | ?:) break ;; esac
done
# Only from here on is WORK known to be a new folder of ours that may be deleted.
CARGO_PID=
cleanup() {
  if [ -n "$CARGO_PID" ]; then kill "$CARGO_PID" 2>/dev/null || true; wait "$CARGO_PID" 2>/dev/null || true; fi
  rm -rf "$WORK"
}
trap cleanup EXIT
# The example expects my-engine/target/release, so override any other target, build folder or build target.
unset CARGO_BUILD_TARGET
export CARGO_TARGET_DIR=my-engine/target CARGO_BUILD_BUILD_DIR=my-engine/target   # relative to $WORK/app

# block <file> <name>: the fenced block after the marker line.
block() {
  awk -v marker="<!-- docs-check: $2 -->" '
    { sub(/\r$/, "") }
    state == 2 && /^```/ { state = 3 }
    state == 2 { print }
    state == 1 { if (!/^```/) exit; state = 2 }
    $0 == marker { if (state) { state = 9; exit } state = 1 }
    END { exit state != 3 }
  ' "$1" || die "$1: expected exactly one fenced block marked 'docs-check: $2'"
}

echo "==> documented blocks"
mkdir -p "$WORK/readme" "$WORK/doc" "$WORK/app/MyApp"
for f in my-engine/src/lib.rs MyApp/Program.cs; do
  name=$(basename "$f")
  block "$GUIDE" "$f" > "$WORK/doc/$name"
  block README.md "$f" > "$WORK/readme/$name"
  diff -u "$WORK/readme/$name" "$WORK/doc/$name" || die "$f differs between README.md and $GUIDE"
done
block "$GUIDE" my-engine/Cargo.toml > "$WORK/doc/lib.toml"
block "$GUIDE" MyApp/MyApp.csproj > "$WORK/doc/MyApp.csproj"
block "$GUIDE" expected-output > "$WORK/doc/expected"

version=$(sed -n 's:.*<Version>\(.*\)</Version>.*:\1:p' Directory.Build.props)
documented=$(sed -n 's:.*Include="Taskferry.Runtime" Version="\([^"]*\)".*:\1:p' "$WORK/doc/MyApp.csproj")
[ -n "$version" ] && [ "$documented" = "$version" ] ||
  die "$GUIDE references Taskferry.Runtime '$documented', but Directory.Build.props says '$version'"

echo "==> cargo new + build (log shown on failure)"
cd "$WORK/app"
cargo new --quiet --lib my-engine
(
  cd my-engine
  cargo add --quiet --path "$REPO/crates/taskferry"
  cargo add --quiet futures
  { echo; cat "$WORK/doc/lib.toml"; } >> Cargo.toml
  cp "$WORK/doc/lib.rs" src/lib.rs
)
grep '^edition' my-engine/Cargo.toml
cargo build --release --manifest-path my-engine/Cargo.toml > "$WORK/cargo.log" 2>&1 &
CARGO_PID=$!

echo "==> pack Taskferry.Generator and Taskferry.Runtime"
for p in Generator Runtime; do
  dotnet pack "$REPO/dotnet/Taskferry.$p" -c Release -o "$WORK/feed" --nologo -v quiet
done

if ! wait "$CARGO_PID"; then CARGO_PID=; cat "$WORK/cargo.log" >&2; die "the documented Rust crate does not build"; fi
CARGO_PID=
[ -f my-engine/target/release/taskferry-bindings.json ] ||
  die "cargo did not build into target/release; if your Cargo configuration sets build.target, remove it for this check"

echo "==> .NET app"
# Taskferry.* only from the feed just packed, never the published package of the same version.
cat > NuGet.config <<'XML'
<configuration>
  <packageSources>
    <clear />
    <add key="local" value="../feed" />
    <add key="nuget.org" value="https://api.nuget.org/v3/index.json" />
  </packageSources>
  <packageSourceMapping>
    <packageSource key="local"><package pattern="Taskferry.*" /></packageSource>
    <packageSource key="nuget.org"><package pattern="*" /></packageSource>
  </packageSourceMapping>
</configuration>
XML
cp "$WORK/doc/Program.cs" MyApp/Program.cs
cp "$WORK/doc/MyApp.csproj" MyApp/MyApp.csproj
if [ -n "${DOCS_TFM:-}" ]; then
  sed "s:<TargetFramework>.*</TargetFramework>:<TargetFramework>$DOCS_TFM</TargetFramework>:" \
    "$WORK/doc/MyApp.csproj" > MyApp/MyApp.csproj
fi
grep '<TargetFramework>' MyApp/MyApp.csproj
cd MyApp
# A private package folder, so a cached Taskferry package of the same version is never used.
dotnet build -c Release --nologo -v quiet "-p:RestorePackagesPath=$WORK/packages" || die "the documented .NET app does not build"
dotnet run -c Release --no-build > "$WORK/actual" || die "the documented .NET app failed"
diff -u --strip-trailing-cr "$WORK/doc/expected" "$WORK/actual" || die "the app's output differs from the documented output"

echo "==> check-docs OK"
