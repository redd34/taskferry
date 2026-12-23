#!/usr/bin/env bash
# Creates a project from each `dotnet new` template and runs it, using the crates and NuGet packages of this checkout.
# Also packs the library template's package and runs its demo from that package without cargo.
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

# Independent projects, so they are checked at the same time.
echo "==> taskferry and taskferry-lib"
(set -e; check_app) > app.log 2>&1 & app=$!
(set -e; check_lib) > lib.log 2>&1 & lib=$!
failed=0
wait "$app" || failed=1
wait "$lib" || failed=1
echo "--- taskferry"; cat app.log
echo "--- taskferry-lib"; cat lib.log
[ "$failed" = 0 ] || die "a template check failed"

echo "==> check-templates OK"
