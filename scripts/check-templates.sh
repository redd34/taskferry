#!/usr/bin/env bash
# Creates a project from each `dotnet new` template and runs it, using the crates and NuGet packages of this checkout.
# Also packs the library template's package and runs its demo from that package without cargo.
# Then checks builds for another platform with a stand-in for cargo.
# TEMPLATE_TFM overrides the target framework (default: the template's own).
set -euo pipefail
unset CDPATH CARGO_BUILD_TARGET CARGO_TARGET_DIR
cd "$(dirname "$0")/.."
REPO=$PWD

die() { echo "check-templates: $*" >&2; exit 1; }

# As in check-docs.sh: WORK is a new folder of ours, outside this repository.
NEW_DIR=$(mktemp -d) || die "mktemp failed"
[ -n "$NEW_DIR" ] && [ -d "$NEW_DIR" ] || die "mktemp returned no folder"
WORK=$(cd "$NEW_DIR" && pwd -P)
# On Windows a build server can still hold a file here; that must not fail the check.
trap 'rm -rf "$WORK" || true' EXIT

version=$(sed -n 's:.*<Version>\(.*\)</Version>.*:\1:p' Directory.Build.props)
content=dotnet/Taskferry.Templates/content
grep -rhoE 'Include="Taskferry.Runtime" Version="[^"]*"' "$content" | grep -v "\"$version\"" &&
  die "a template references another Taskferry.Runtime version than $version"
grep -rhE '^taskferry = ' "$content" | grep -v "\"${version%.*}\"" &&
  die "a template references another taskferry crate version than ${version%.*}"

echo "==> pack"
for p in Generator Runtime Templates; do
  dotnet pack "dotnet/Taskferry.$p" -c Release -o "$WORK/feed" --nologo -v quiet
done
# A Windows path where MSBuild and cargo need one.
native_path() { if command -v cygpath >/dev/null; then cygpath -m "$1"; else echo "$1"; fi; }
FEED=$(native_path "$WORK/feed")
CRATES=$(native_path "$REPO/crates")

mkdir "$WORK/projects"
cd "$WORK/projects"
# The crates and packages of this checkout, never the published ones.
cat > Directory.Build.props <<XML
<Project>
  <PropertyGroup>
    <RestoreAdditionalProjectSources>$FEED;\$(RestoreAdditionalProjectSources)</RestoreAdditionalProjectSources>
    <RestorePackagesPath>$(native_path "$WORK")/packages</RestorePackagesPath>
  </PropertyGroup>
</Project>
XML
mkdir .cargo
cat > .cargo/config.toml <<TOML
[patch.crates-io]
taskferry = { path = "$CRATES/taskferry" }
taskferry-core = { path = "$CRATES/taskferry-core" }
taskferry-macros = { path = "$CRATES/taskferry-macros" }
TOML

hive=(--debug:custom-hive "$WORK/hive")
dotnet new install "$WORK/feed/Taskferry.Templates.$version.nupkg" "${hive[@]}" > /dev/null
tfm=(); if [ -n "${TEMPLATE_TFM:-}" ]; then tfm=(--Framework "$TEMPLATE_TFM"); fi

cat > expected <<'TXT'
Hello from Rust, C#!
3
2
1
Rust error 1: the name is empty
TXT
expect() { diff -u --strip-trailing-cr expected "$1" || die "unexpected output from $2"; }

check_app() {
  # A name with a dot, a dash and a capital, to test the names derived from it.
  dotnet new taskferry -n My-App.Demo "${tfm[@]+"${tfm[@]}"}" "${hive[@]}"
  (cd My-App.Demo && dotnet run) > app.out || { cat app.out; die "the app template does not run"; }
  expect app.out "the app template"
}

check_lib() {
  dotnet new taskferry-lib -n FancyEngine "${tfm[@]+"${tfm[@]}"}" "${hive[@]}"
  cd FancyEngine
  dotnet build --nologo -v quiet
  dotnet run --project demo > ../lib.out || { cat ../lib.out; die "the library template's demo does not run"; }
  (cd .. && expect lib.out "the library template")

  # From its package, as a user without Rust.
  rid=$(dotnet msbuild demo -getProperty:NETCoreSdkPortableRuntimeIdentifier | tr -d '\r')
  dotnet pack src/FancyEngine -c Release -o artifacts --nologo -v quiet
  # A zip file stores its entry names uncompressed, and Git Bash on Windows has no unzip.
  grep -aq "runtimes/$rid/native/[^/]*fancy_engine_native" artifacts/FancyEngine.0.1.0.nupkg ||
    die "the package has no native library for $rid"
  rm -rf demo/bin demo/obj
  dotnet run --project demo -p:DemoPackageVersion=0.1.0 -p:TaskferryCargo=no-such-cargo \
    "-p:RestoreAdditionalProjectSources=$(native_path "$PWD")/artifacts%3B$FEED" > ../package.out ||
    { cat ../package.out; die "the demo does not run from the package"; }
  (cd .. && expect package.out "the library template's package")
}

# Builds for another platform than this machine's: which target cargo gets, and which library ends up where. A stand-in for
# cargo writes the target and profile it was called with into the "library", so no cross toolchain is needed.
check_cross() {
  # A dash in the name, and the newest framework this SDK can build.
  dotnet new taskferry-lib -n Fancy-Engine --Framework "net$(dotnet --version | cut -d. -f1).0" "${hive[@]}"
  cd Fancy-Engine
  dotnet build --nologo -v quiet

  # The workflow's SDK must be able to build every framework the template offers.
  newest=$(grep -oE '"choice": "net[0-9]+' "$REPO/$content/lib/.template.config/template.json" | grep -oE '[0-9]+$' | sort -n | tail -1)
  sdks=$(grep -oE '(dotnet-version: |dotnet/sdk:)[0-9]+' .github/workflows/build.yml | grep -oE '[0-9]+$' | sort -u)
  [ "$sdks" = "$newest" ] || die "the library template's workflow uses .NET SDK $sdks, but net$newest.0 can be chosen"

  local os lib host other other_triple host_triple
  host=$(dotnet msbuild demo -getProperty:NETCoreSdkPortableRuntimeIdentifier)
  case $host in
    osx-*) os=osx; lib=libfancy_engine_native.dylib ;;
    linux-*) os=linux; lib=libfancy_engine_native.so ;;
    *) echo "skipping the cross-platform checks: the stand-in for cargo is a shell script"; return ;;
  esac
  triple() { case $1 in
    osx-x64) echo x86_64-apple-darwin ;; osx-arm64) echo aarch64-apple-darwin ;;
    linux-x64) echo x86_64-unknown-linux-gnu ;; linux-arm64) echo aarch64-unknown-linux-gnu ;;
  esac; }
  case $host in *-x64) other=$os-arm64 ;; *) other=$os-x64 ;; esac
  host_triple=$(triple "$host") other_triple=$(triple "$other")

  cp native/target/release/taskferry-bindings.json "$WORK/manifest.json"
  cat > "$WORK/cargo" <<SH
#!/bin/sh
target=
while [ \$# -gt 0 ]; do
  case \$1 in --target-dir) dir=\$2 ;; --profile) profile=\$2 ;; --target) target=\$2 ;; esac
  shift
done
out=\$dir/\${target:+\$target/}\$(echo "\$profile" | sed 's/^dev\$/debug/')
mkdir -p "\$out"
cp "$WORK/manifest.json" "\$out/taskferry-bindings.json"
echo "\${target:-host} \$profile" > "\$out/$lib"
env | grep '_RUSTFLAGS=' > "\$out/rustflags" || true
SH
  chmod +x "$WORK/cargo"
  local fake=("-p:TaskferryCargo=$WORK/cargo" --nologo -v quiet) src=src/Fancy-Engine pkg=out/Fancy-Engine.0.1.0.nupkg
  is() { [ "$2" = "$3" ] || die "$1: expected the library '$3', got '$2'"; }
  fails() { # <code> <command..>
    local code=$1; shift
    if "$@" > fails.log 2>&1; then die "expected $code from: $*"; fi
    grep -q "$code" fails.log || { cat fails.log; die "expected $code from: $*"; }
  }
  fresh() { rm -rf out native/target src/*/bin src/*/obj demo/bin demo/obj; }

  fresh # The platform reaches the library through the app's project reference.
  dotnet publish demo -r "$other" --no-self-contained -o out "${fake[@]}"
  is "publish -r $other" "$(cat "out/$lib")" "$other_triple release"
  fresh # Another profile does not change the platform.
  dotnet build "$src" -r "$other" -p:TaskferryCargoProfile=debug -o out "${fake[@]}"
  is "build -r $other, debug" "$(cat "out/$lib")" "$other_triple dev"
  fails TASKFERRY007 dotnet msbuild "$src" -t:TaskferryNativeLibrary -p:RuntimeIdentifier=linux-s390x "${fake[@]}"

  # A musl target links its C runtime statically by default, which rules out a cdylib: cargo gets the flag that turns
  # that off, for that target only, unless the user has set rustc flags.
  local musl=native/target/x86_64-unknown-linux-musl/release/rustflags
  local musl_flags="CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS=-C target-feature=-crt-static"
  is "rustflags for $other" "$(cat "native/target/$other_triple/debug/rustflags")" ""
  dotnet msbuild "$src" -t:TaskferryCargoBuild -p:RuntimeIdentifier=linux-musl-x64 "${fake[@]}"
  is "rustflags for linux-musl-x64" "$(cat $musl)" "$musl_flags"
  dotnet msbuild "$src" -t:TaskferryCargoBuild -p:TaskferryCargoProfile=x86_64-unknown-linux-musl/release "${fake[@]}"
  is "rustflags for a musl triple in TaskferryCargoProfile" "$(cat $musl)" "$musl_flags"
  RUSTFLAGS="-C opt-level=3" dotnet msbuild "$src" -t:TaskferryCargoBuild -p:RuntimeIdentifier=linux-musl-x64 "${fake[@]}"
  is "rustflags for linux-musl-x64 with RUSTFLAGS set" "$(cat $musl)" "RUSTFLAGS=-C opt-level=3"
  # An SDK for musl (Alpine) building for its own platform: no --target, the same flag for the host's triple.
  dotnet msbuild "$src" -t:TaskferryCargoBuild -p:NETCoreSdkRuntimeIdentifier=linux-musl-arm64 "${fake[@]}"
  is "rustflags on a musl host" "$(cat native/target/release/rustflags)" \
    "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS=-C target-feature=-crt-static"
  dotnet msbuild "$src" -t:TaskferryCargoBuild "${fake[@]}"
  is "rustflags on this host" "$(cat native/target/release/rustflags)" ""

  # A failed cargo build is one error, which names the rustup target of a build for another platform.
  fails "TASKFERRY006.*exit code 1 .*rustup target add $other_triple" dotnet msbuild "$src" -t:TaskferryCargoBuild \
    -p:RuntimeIdentifier="$other" -p:TaskferryCargo=false --nologo -v quiet -clp:NoSummary
  is "errors of a failed cargo build" "$(grep -c TASKFERRY006 fails.log)" 1

  local both="-p:TaskferryPackRids=\"$host;$other\"" cross="-p:TaskferryCargoProfile=$other_triple/release"
  fresh # Built for the other platform only: this machine's library is missing, not replaced by it.
  fails "TASKFERRY003.*for RID '$host'" dotnet pack "$src" -o out "$both" "$cross" "${fake[@]}"
  "$WORK/cargo" --target-dir native/target --profile release --target "$host_triple"
  dotnet pack "$src" -o out "$both" "$cross" "${fake[@]}"
  is "pack, $host" "$(unzip -p "$pkg" "runtimes/$host/native/$lib")" "$host_triple release"
  is "pack, $other" "$(unzip -p "$pkg" "runtimes/$other/native/$lib")" "$other_triple release"
  fresh # Naming this machine's platform changes nothing.
  dotnet pack "$src" -o out -p:RuntimeIdentifier="$host" "${fake[@]}"
  is "pack -r $host" "$(unzip -p "$pkg" "runtimes/$host/native/$lib")" "host release"
}

# Names that need care: characters or dots that a package id or C# namespace cannot have, the name of the demo project,
# C# keywords, and names of types the templates use.
check_names() {
  local name id crate failed=0
  # <project> <crate directory> <out>: warnings are errors, e.g. a type named like its namespace (TFY005). One target
  # directory, so the dependencies are built once.
  run() {
    crate=$(sed -n 's/^name = "\(.*\)"/\1/p' "$2/Cargo.toml" | head -1 | tr -d '\r')
    dotnet run --project "$1" -p:TreatWarningsAsErrors=true "-p:TaskferryCargoTargetDir=$(native_path "$WORK")/names-target" \
      "-p:TaskferryLibrary=$crate" > "$3" && (expect "$3" "'$name'")
  }
  mkdir -p names/app names/lib
  for name in "Foo..Bar" Greeter Console Program class My.string; do
    dotnet new taskferry -n "$name" -o "names/app/$name" "${hive[@]}"
    run "names/app/$name" "names/app/$name/native" names/app/out || { cat names/app/out; echo "app '$name' does not run"; failed=1; }
  done
  for name in "My Package" "Foo..Bar" Demo Greeter Program class; do
    id=$(echo "$name" | sed 's/ /-/g; s/\.\.*/./g')
    dotnet new taskferry-lib -n "$name" -o "names/lib/$name" "${hive[@]}"
    dotnet sln "names/lib/$name/$id.slnx" list
    grep -q "dotnet pack \"src/$id\"" "names/lib/$name/.github/workflows/build.yml" ||
      { echo "the workflow for '$name' does not pack src/$id"; failed=1; }
    run "names/lib/$name/demo" "names/lib/$name/native" names/lib/out || { cat names/lib/out; echo "library '$name' does not run"; failed=1; }
    # Without the crate: only the package id matters here.
    dotnet pack "names/lib/$name/src/$id" -o "names/lib/$name/out" -p:TaskferryCrate= -p:TaskferryPackRids= --nologo -v quiet
    [ -f "names/lib/$name/out/$id.0.1.0.nupkg" ] || { echo "the package of '$name' is not called $id"; failed=1; }
  done
  [ "$failed" = 0 ] || die "a project name does not work"
}

# Independent projects, so they are checked at the same time.
echo "==> taskferry, taskferry-lib and builds for another platform"
(set -e; check_app) > app.log 2>&1 & app=$!
(set -e; check_lib) > lib.log 2>&1 & lib=$!
(set -e; check_cross) > cross.log 2>&1 & cross=$!
(set -e; check_names) > names.log 2>&1 & names=$!
failed=0
wait "$app" || failed=1
wait "$lib" || failed=1
wait "$cross" || failed=1
wait "$names" || failed=1
echo "--- taskferry"; cat app.log
echo "--- taskferry-lib"; cat lib.log
echo "--- another platform"; cat cross.log
echo "--- names"; cat names.log
[ "$failed" = 0 ] || die "a template check failed"

echo "==> check-templates OK"
