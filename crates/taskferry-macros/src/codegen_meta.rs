//! Emits the FFI schema consumed by `Taskferry.Generator`.
//!
//! # When and where the manifest is written
//!
//! A proc macro runs inside rustc, so `std::env::args()` is rustc's command line. The manifest
//! must describe the binary cargo actually ships, so it is only written when that command line
//! is a real code-generating build of a library crate:
//!
//! * `--emit` includes `link` (skips `cargo check`, `clippy`, `cargo doc`'s metadata builds),
//! * no `--test` (skips unit-test harness builds),
//! * a library `--crate-type` and an `--out-dir` are present (skips rustdoc, rust-analyzer's
//!   long-lived proc-macro server and anything else that is not rustc - see BUGS B1).
//!
//! It is written next to the artifact: cargo's out dir is `<target>/[<triple>/]<profile>/deps`
//! (or `.../<profile>/build/<pkg>/<hash>/out` in cargo's newer layout), so the manifest lands in `<target>/[<triple>/]<profile>/taskferry-bindings.json`, built from
//! per-crate fragments in `<target>/[<triple>/]<profile>/taskferry-bindings/<crate>.json`. That
//! honours `--target-dir`, `build.target-dir`, profiles and cross builds, and a debug or
//! feature-variant build can no longer overwrite the release manifest. (If cargo's `build-dir`
//! is configured apart from the target dir, the manifest is in the build dir; point the MSBuild
//! `TaskferryManifest` property at it.)
//!
//! What this cannot detect: a compile that fails *after* macro expansion still rewrites the
//! manifest, and a crate whose last export was removed leaves its fragment behind (no macro
//! runs to delete it). Likewise nothing runs when cargo reuses a cached build, so the manifest
//! keeps describing the configuration compiled last (BUGS B13, B32). All of it fails closed on
//! the .NET side: every method export is resolved lazily (a missing one fails only the call
//! that needs it, with a "rebuild" message), records / data / enums are checked when the
//! library loads, and symbol names carry a signature hash, so a stale entry can never call
//! into a changed ABI.
//!
//! Fragments are never deleted here: nothing known during macro expansion proves that another
//! crate's fragment is stale (its artifact may not be linked yet, or cargo may still hold it in
//! its cache). Only the choice of `default_library` uses a hint, see [`publish`].

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use syn::ext::IdentExt;
use syn::LitStr;

use crate::codegen_rust::{
    free_symbol, function_symbol, layout_symbol, method_symbol, schema_symbol,
};
use crate::parser::{
    DataExport, EnumExport, ExportArgs, ImplExport, Kind, Method, RecordExport, StructExport,
};

/// Bumped whenever the manifest shape changes; the generator rejects other versions.
/// 3: records, enums, free functions, `namespace`, `option<..>` / `vec<string>` / named types.
/// 4: `callback<..>`, `slice<str>` and `vec<string>` parameters, enums as record fields and
///    slice / vec elements.
/// 5: exported objects: `ref<Struct>` parameters (`&T` / `Arc<T>`), struct names as return
///    types (also inside `option<..>`), and `async` methods without `self` returning their own
///    struct (async constructors); `func<..->..>` parameters (`Func<A, R>`).
/// 6: `data` entries (`#[dotnet_export(data)]` structs), usable wherever a record is;
///    `bool` slice / vec elements (`slice<bool>`, `vec<bool>`);
///    object arrays: `slice<ref<Struct>>` / `vec<ref<Struct>>` / `option<vec<ref<Struct>>>`
///    parameters (`&[Arc<T>]` / `Vec<Arc<T>>` / `Option<Vec<Arc<T>>>`), `option<vec<Struct>>`
///    returns;
///    `option<str>` and `option<slice<..>>` parameters (`Option<&str>` / `Option<&[T]>`);
///    `func<..->option<..>>`, `func<..->vec<..>>` and `func<..->option<vec<..>>>` returns;
///    `asyncfunc<..->..>` parameters (`AsyncFunc<A, R>`, the same argument and return types as
///    `func`);
///    `option<callback<..>>`, `option<func<..->..>>` and `option<asyncfunc<..->..>>` parameters.
const VERSION: u32 = 6;

/// What we learned from rustc's command line.
#[derive(Debug, PartialEq)]
struct Invocation {
    crate_name: Option<String>,
    cdylib: bool,
    /// `<target>/[<triple>/]<profile>`, or `None` when this is not a build that ships a library.
    out_root: Option<PathBuf>,
    /// Crate names passed with `--extern` (the crate's direct dependencies).
    externs: Vec<String>,
    /// The crate's root source file as cargo passed it (the first `*.rs` argument).
    source: Option<String>,
}

/// Path the generated code uses for the runtime crate: `::taskferry_core` when the exporting
/// crate depends on it directly, else `::taskferry::__core` when it only depends on the
/// `taskferry` facade. Outside rustc (e.g. rust-analyzer) there are no `--extern` flags, so the
/// crate's `Cargo.toml` is checked for a `taskferry-core` dependency instead.
pub fn core_path() -> proc_macro2::TokenStream {
    static FACADE: OnceLock<bool> = OnceLock::new();
    let facade =
        *FACADE.get_or_init(|| uses_facade(&invocation().externs, manifest_text().as_deref()));
    if facade {
        quote::quote!(::taskferry::__core)
    } else {
        quote::quote!(::taskferry_core)
    }
}

fn manifest_text() -> Option<String> {
    fs::read_to_string(Path::new(&std::env::var_os("CARGO_MANIFEST_DIR")?).join("Cargo.toml")).ok()
}

fn uses_facade(externs: &[String], manifest: Option<&str>) -> bool {
    let has = |name: &str| externs.iter().any(|e| e == name);
    if !externs.is_empty() {
        return !has("taskferry_core") && has("taskferry");
    }
    manifest.is_some_and(|m| {
        !m.contains("taskferry-core") && !m.contains("taskferry_core") && m.contains("taskferry")
    })
}

fn invocation() -> &'static Invocation {
    static INV: OnceLock<Invocation> = OnceLock::new();
    INV.get_or_init(|| parse_invocation(expand_argfiles(std::env::args().skip(1))))
}

/// rustc accepts `@path` argument files (cargo uses them for long command lines).
fn expand_argfiles(args: impl Iterator<Item = String>) -> Vec<String> {
    args.flat_map(|a| match a.strip_prefix('@').map(fs::read_to_string) {
        Some(Ok(file)) => file.lines().map(str::to_owned).collect(),
        _ => vec![a],
    })
    .collect()
}

fn parse_invocation(args: Vec<String>) -> Invocation {
    let mut crate_name = None;
    let (mut types, mut emit, mut out_dir, mut test) = (Vec::new(), Vec::new(), None, false);
    let (mut externs, mut source) = (Vec::new(), None);
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg, None),
        };
        let mut value = || inline.clone().or_else(|| it.next());
        match flag.as_str() {
            "--crate-name" => crate_name = value(),
            "--crate-type" => {
                types.extend(value().iter().flat_map(|v| v.split(',').map(str::to_owned)))
            }
            // `--emit link=path` names the output; only the kind matters.
            "--emit" => emit.extend(value().iter().flat_map(|v| {
                v.split(',')
                    .map(|e| e.split('=').next().unwrap_or("").to_owned())
            })),
            "--out-dir" => out_dir = value().map(PathBuf::from),
            "--test" => test = true,
            // `--extern name=path` or `--extern name`.
            "--extern" => {
                externs.extend(value().map(|v| v.split('=').next().unwrap_or("").to_owned()))
            }
            // cargo passes the root source file before any flag that takes a separate value.
            file if source.is_none() && !file.starts_with('-') && file.ends_with(".rs") => {
                source = Some(flag.clone())
            }
            _ => {}
        }
    }
    let lib = types.iter().any(|t| {
        matches!(
            t.as_str(),
            "lib" | "rlib" | "cdylib" | "dylib" | "staticlib"
        )
    });
    let ships = lib && !test && emit.iter().any(|e| e == "link");
    let out_root = out_dir.filter(|_| ships).map(profile_dir);
    Invocation {
        crate_name,
        cdylib: types.iter().any(|t| t == "cdylib"),
        out_root,
        externs,
        source,
    }
}

/// The `<target>/[<triple>/]<profile>` directory cargo uplifts the artifact into, from rustc's
/// `--out-dir`: `<profile>/deps` (classic layout) or `<profile>/build/<pkg>/<hash>/out`
/// (cargo's newer build-dir layout). Anything else (plain rustc) is used as is.
fn profile_dir(out: PathBuf) -> PathBuf {
    let up = |p: &Path, n: usize| p.ancestors().nth(n).map(Path::to_path_buf);
    let named = |p: &Path, n: &str| p.file_name().is_some_and(|f| f == n);
    if named(&out, "deps") {
        return up(&out, 1).unwrap_or(out);
    }
    match up(&out, 3) {
        Some(build) if named(&out, "out") && named(&build, "build") => up(&build, 1).unwrap_or(out),
        _ => out,
    }
}

/// Name of the crate being compiled (rustc's `--crate-name`, which is also the cdylib's name).
pub fn crate_name() -> String {
    invocation()
        .crate_name
        .clone()
        .or_else(|| std::env::var("CARGO_CRATE_NAME").ok())
        .unwrap_or_else(|| "crate".into())
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Ctor => "ctor",
        Kind::Sync => "sync",
        Kind::Async => "async",
        Kind::Stream => "stream",
    }
}

/// 8 hex digits over everything that shapes the method's C ABI (not parameter names).
pub fn signature_hash(m: &Method) -> String {
    let params: Vec<String> = m.params.iter().map(|p| p.ty.schema()).collect();
    let sig = format!(
        "{}|{}|{}|{}",
        kind_name(m.kind),
        m.has_self,
        params.join(","),
        m.ret.schema()
    );
    hash8(&sig)
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
    })
}

/// `"crate":..,"library":..,"library_attr":..,"cdylib":..,"namespace":..` shared by every
/// entry .NET binds to a library (structs, records, enums, functions). `namespace` is
/// empty unless `#[dotnet_export(namespace = "..")]` sets it.
fn library_fields(args: &ExportArgs) -> String {
    format!(
        r#""crate":"{}","library":"{}","library_attr":{},"cdylib":{},"namespace":"{}""#,
        crate_name(),
        args.library
            .as_ref()
            .map(LitStr::value)
            .unwrap_or_else(crate_name),
        args.library.is_some(),
        invocation().cdylib,
        args.namespace
            .as_ref()
            .map(LitStr::value)
            .unwrap_or_default(),
    )
}

pub fn emit_struct(export: &StructExport, args: &ExportArgs) -> syn::Result<()> {
    let name = export.name.unraw();
    let json = format!(
        r#"{{"kind":"struct",{},"name":"{}","free":"{}","doc":"{}"}}"#,
        library_fields(args),
        name,
        free_symbol(&export.name),
        escape(&export.doc)
    );
    write_fragment(&type_stem(&name), &json, &export.name)
}

pub fn emit_record(export: &RecordExport, args: &ExportArgs) -> syn::Result<()> {
    let name = export.name.unraw();
    let fields: Vec<String> = export
        .fields
        .iter()
        .map(|f| {
            format!(
                r#"{{"name":"{}","type":"{}","doc":"{}"}}"#,
                f.name.unraw(),
                f.ty.schema(),
                escape(&f.doc)
            )
        })
        .collect();
    let json = format!(
        r#"{{"kind":"record",{},"name":"{}","layout":"{}","check":"{}","fields":[{}],"doc":"{}"}}"#,
        library_fields(args),
        name,
        layout_symbol(&export.name),
        schema_symbol(&export.name, &export.schema()),
        fields.join(","),
        escape(&export.doc)
    );
    write_fragment(&type_stem(&name), &json, &export.name)
}

/// 8 hex digits, to tell a stale symbol from a current one.
pub fn hash8(text: &str) -> String {
    format!("{:08x}", fnv1a(text.as_bytes()) as u32)
}

pub fn emit_data(export: &DataExport, args: &ExportArgs) -> syn::Result<()> {
    let name = export.name.unraw();
    let fields: Vec<String> = export
        .fields
        .iter()
        .map(|f| {
            format!(
                r#"{{"name":"{}","type":"{}","doc":"{}"}}"#,
                f.name.unraw(),
                f.schema,
                escape(&f.doc)
            )
        })
        .collect();
    let json = format!(
        r#"{{"kind":"data",{},"name":"{}","check":"{}","fields":[{}],"doc":"{}"}}"#,
        library_fields(args),
        name,
        schema_symbol(&export.name, &export.schema()),
        fields.join(","),
        escape(&export.doc)
    );
    write_fragment(&type_stem(&name), &json, &export.name)
}

/// Values are JSON strings: a `u64` / `i64` discriminant does not survive a JSON double.
pub fn emit_enum(export: &EnumExport, args: &ExportArgs) -> syn::Result<()> {
    let name = export.name.unraw();
    let variants: Vec<String> = export
        .variants
        .iter()
        .map(|v| {
            format!(
                r#"{{"name":"{}","value":"{}","doc":"{}"}}"#,
                v.name.unraw(),
                v.value,
                escape(&v.doc)
            )
        })
        .collect();
    let json = format!(
        r#"{{"kind":"enum",{},"name":"{}","check":"{}","repr":"{}","variants":[{}],"doc":"{}"}}"#,
        library_fields(args),
        name,
        schema_symbol(&export.name, &export.schema()),
        export.repr,
        variants.join(","),
        escape(&export.doc)
    );
    write_fragment(&type_stem(&name), &json, &export.name)
}

/// `class`: the C# static class (`#[dotnet_export(class = "..")]`), empty for the default.
pub fn emit_function(m: &Method, args: &ExportArgs) -> syn::Result<()> {
    let json = format!(
        r#"{{"kind":"function",{},"class":"{}","method":{}}}"#,
        library_fields(args),
        args.class.as_ref().map(LitStr::value).unwrap_or_default(),
        method_json(m, &function_symbol(m).to_string())
    );
    write_fragment(&format!("fn.{}", m.name.unraw()), &json, &m.name)
}

fn method_json(m: &Method, symbol: &str) -> String {
    let params: Vec<String> = m
        .params
        .iter()
        .map(|p| {
            format!(
                r#"{{"name":"{}","type":"{}"}}"#,
                p.name.unraw(),
                p.ty.schema()
            )
        })
        .collect();
    format!(
        r#"{{"name":"{}","symbol":"{}","kind":"{}","has_self":{},"params":[{}],"ret":"{}","doc":"{}"}}"#,
        m.name.unraw(),
        symbol,
        kind_name(m.kind),
        m.has_self,
        params.join(","),
        m.ret.schema(),
        escape(&m.doc)
    )
}

pub fn emit_impl(export: &ImplExport) -> syn::Result<()> {
    let Some(first) = export.methods.first() else {
        return Ok(());
    };
    let name = export.name.unraw();
    let methods: Vec<String> = export
        .methods
        .iter()
        .map(|m| method_json(m, &method_symbol(&export.name, m).to_string()))
        .collect();
    let json = format!(
        "{{\"kind\":\"impl\",\"crate\":\"{}\",\"struct\":\"{}\",\"methods\":[\n  {}\n]}}",
        crate_name(),
        name,
        methods.join(",\n  ")
    );
    // Keyed by the first method so several impl blocks of one struct don't collide.
    write_fragment(
        &format!("{name}.impl.{}", first.name.unraw()),
        &json,
        &export.name,
    )
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Records, enums and structs share one stem per name: the manifest (and every signature in it)
/// names types by their bare Rust name, so two of them named alike cannot both be bound.
fn type_stem(name: &syn::Ident) -> String {
    format!("{name}.type")
}

/// Fragments emitted by this compiler process, keyed by stem. One rustc process
/// expands every `#[dotnet_export]` of a crate, so after the last expansion this
/// holds exactly the crate's current exports - nothing stale survives a rebuild.
static FRAGMENTS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// Adds a fragment; `false` when another item of this compilation already holds `stem` with
/// different content (same-named exports in different modules, BUGS B21). Expanding the same
/// item again yields the same content and is fine.
fn insert_fragment(fragments: &mut BTreeMap<String, String>, stem: &str, json: &str) -> bool {
    match fragments.get(stem) {
        Some(existing) => existing == json,
        None => {
            fragments.insert(stem.to_owned(), json.to_owned());
            true
        }
    }
}

/// Fails on a name clash within the crate; writing is best effort: a failed write must not
/// break compilation (e.g. read-only target dirs).
fn write_fragment(stem: &str, json: &str, name: &syn::Ident) -> syn::Result<()> {
    // Only inside rustc, which expands one crate per process: rust-analyzer's long-lived
    // proc-macro server expands edited items and other crates in the same process.
    let inv = invocation();
    if inv.crate_name.is_none() && inv.out_root.is_none() {
        return Ok(());
    }
    let mut fragments = FRAGMENTS.lock().unwrap_or_else(|e| e.into_inner());
    if !insert_fragment(&mut fragments, stem, json) {
        return Err(syn::Error::new(
            name.span(),
            format!(
                "another #[dotnet_export] item in this crate is already named `{}`; exported names must be unique per crate (the .NET bindings name types and functions without their module path), so rename one of them",
                name.unraw()
            ),
        ));
    }
    if let Some(root) = &inv.out_root {
        let entries = fragments.values().cloned().collect::<Vec<_>>().join(",\n");
        drop(fragments);
        publish(root, &crate_name(), &entries, origin().as_deref());
    }
    Ok(())
}

/// Identifies the cargo target being compiled: its package directory and root source file. A
/// package has one library target and cargo warns about a file shared by two targets, so two
/// crate names with the same origin are one target before and after a rename.
fn origin() -> Option<String> {
    let dir = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    Some(format!("{dir}\n{}\n", invocation().source.as_ref()?))
}

/// Writes `<root>/taskferry-bindings/<krate>.json` and rebuilds `<root>/taskferry-bindings.json`
/// from all fragments. Crates compile in parallel, so the read-merge-write runs under a lock.
///
/// `origin` (see [`origin`]) is kept in `<krate>.origin`. A crate that publishes marks every
/// other fragment with the same origin as superseded (`<other>.superseded`): that is the same
/// cargo target under its previous name. Superseded fragments stay in the manifest (cargo may
/// still hold the old name in its cache, e.g. after switching branches) but are not picked as
/// `default_library`. Fragments written by taskferry 0.2.0 have no origin and are never marked.
fn publish(root: &Path, krate: &str, entries: &str, origin: Option<&str>) {
    let dir = root.join("taskferry-bindings");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let _lock = DirLock::acquire(&dir.join(".lock"));
    write_if_changed(&dir.join(format!("{krate}.json")), entries);

    let Ok(files) = fs::read_dir(&dir) else {
        return;
    };
    let with_extension = |files: &[PathBuf], ext: &str| -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = files
            .iter()
            .filter(|p| p.extension().is_some_and(|x| x == ext))
            .cloned()
            .collect();
        paths.sort();
        paths
    };
    let files: Vec<PathBuf> = files.filter_map(|e| Some(e.ok()?.path())).collect();

    // This crate is being compiled right now, so it is current.
    let _ = fs::remove_file(dir.join(format!("{krate}.superseded")));
    match origin {
        Some(origin) => {
            write_if_changed(&dir.join(format!("{krate}.origin")), origin);
            for other in with_extension(&files, "origin") {
                if other.file_stem().is_some_and(|s| s != krate)
                    && fs::read_to_string(&other).ok().as_deref() == Some(origin)
                {
                    write_if_changed(&other.with_extension("superseded"), krate);
                }
            }
        }
        // An origin from an earlier compile no longer describes this crate.
        None => {
            let _ = fs::remove_file(dir.join(format!("{krate}.origin")));
        }
    }

    let fragments: Vec<(bool, String)> = with_extension(&files, "json")
        .iter()
        .filter_map(|p| {
            let superseded = p.with_extension("superseded").exists();
            Some((superseded, fs::read_to_string(p).ok()?))
        })
        .collect();
    // The MSBuild targets default TaskferryLibrary to this: the first library that is a cdylib
    // (or named explicitly), not an rlib that only exists to be re-exported.
    let default_library = fragments
        .iter()
        .filter(|(superseded, _)| !superseded)
        .flat_map(|(_, text)| text.lines())
        .filter(|l| {
            l.contains(r#""library":""#)
                && (l.contains(r#""cdylib":true"#) || l.contains(r#""library_attr":true"#))
        })
        .find_map(|l| l.split(r#""library":""#).nth(1)?.split('"').next())
        .unwrap_or("");
    let merged = fragments
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join(",\n");
    let manifest = format!(
        "{{\"version\":{VERSION},\"default_library\":\"{default_library}\",\"entries\":[\n{merged}\n]}}\n"
    );
    write_if_changed(&root.join("taskferry-bindings.json"), &manifest);
}

/// Cross-process lock: an exclusively created file holding its owner's process id, removed on
/// drop. A lock whose owner no longer runs (a rustc that was killed; checked on the usual Unix
/// hosts) is broken once it is `ORPHANED` old, any lock once it is `STALE` old; after `WAIT` we
/// proceed without it (a lost update is better than a hung build).
struct DirLock(Option<PathBuf>);

impl DirLock {
    const STALE: Duration = Duration::from_secs(30);
    const WAIT: Duration = Duration::from_secs(10);
    /// A publish holds the lock for milliseconds. The margin covers an owner whose process id
    /// is not visible from here (a container sharing the target directory).
    const ORPHANED: Duration = Duration::from_secs(1);
    const NOTE_AFTER: Duration = Duration::from_secs(2);

    fn acquire(path: &Path) -> Self {
        let start = Instant::now();
        let mut noted = false;
        loop {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(mut file) => {
                    let _ = write!(file, "{}", std::process::id());
                    return Self(Some(path.to_owned()));
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists && start.elapsed() < Self::WAIT => {
                    let age = fs::metadata(path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| SystemTime::now().duration_since(t).ok());
                    // Empty while its owner is between creating and writing it.
                    let owner = fs::read_to_string(path)
                        .ok()
                        .and_then(|pid| pid.trim().parse::<u32>().ok());
                    let older = |limit| age.is_some_and(|a| a > limit);
                    if older(Self::STALE)
                        || (older(Self::ORPHANED) && owner.is_some_and(process_is_gone))
                    {
                        let _ = fs::remove_file(path);
                        continue;
                    }
                    if !noted && start.elapsed() > Self::NOTE_AFTER {
                        noted = true;
                        note_lock_wait(path, owner);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return Self(None),
            }
        }
    }
}

impl Drop for DirLock {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}

/// Printed once per rustc process: cargo passes a compiler's plain stderr lines through.
fn note_lock_wait(path: &Path, owner: Option<u32>) {
    static NOTED: AtomicBool = AtomicBool::new(false);
    if !NOTED.swap(true, Ordering::Relaxed) {
        let owner = owner.map_or(String::new(), |pid| format!(" (held by process {pid})"));
        eprintln!(
            "note: taskferry: waiting for the bindings manifest lock `{}`{owner}; if no other build is running, it is left over from an interrupted one and is ignored once it is {} s old (or delete it)",
            path.display(),
            DirLock::STALE.as_secs()
        );
    }
}

/// `true` only when the system says that no process has this id (`kill(pid, 0)` fails with
/// `ESRCH`). A process of another user, or one that reuses the id, counts as running.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
fn process_is_gone(pid: u32) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const ESRCH: i32 = 3;
    // 0 and negative ids address process groups.
    let Some(pid) = i32::try_from(pid).ok().filter(|pid| *pid > 0) else {
        return false;
    };
    // SAFETY: `kill` is the POSIX function `int kill(pid_t, int)`, and `pid_t` is `i32` on
    // the targets listed above. Signal 0 only checks that the process exists: nothing is
    // delivered, and no memory is passed.
    let result = unsafe { kill(pid, 0) };
    result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(ESRCH)
}

/// Elsewhere (Windows) there is no check without a system crate: the lock just ages out.
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
)))]
fn process_is_gone(_pid: u32) -> bool {
    false
}

/// Atomic (temp file + rename), and a no-op when unchanged so .NET builds stay incremental.
/// `false` when the file could not be replaced, e.g. on Windows while another program holds
/// it open: the first time that is retried for a moment (later writes of this process try
/// once), then the temp file is removed and one warning goes to stderr. Never fails the
/// compile.
fn write_if_changed(path: &Path, content: &str) -> bool {
    static FAILED: AtomicBool = AtomicBool::new(false);
    if fs::read_to_string(path).ok().as_deref() == Some(content) {
        return true;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    // Not reported: a target directory that cannot be written to fails the build anyway.
    if fs::write(&tmp, content).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    let retries = if FAILED.load(Ordering::Relaxed) {
        0
    } else {
        10
    };
    let mut result = fs::rename(&tmp, path);
    for _ in 0..retries {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        result = fs::rename(&tmp, path);
    }
    let Err(error) = result else {
        return true;
    };
    let _ = fs::remove_file(&tmp);
    if !FAILED.swap(true, Ordering::Relaxed) {
        eprintln!(
            "warning: taskferry: could not replace `{}` ({error}), so it may not match this build; close the programs that hold it open, then rebuild this crate",
            path.display()
        );
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inv(cmd: &str) -> Invocation {
        parse_invocation(cmd.split_whitespace().map(str::to_owned).collect())
    }

    #[test]
    fn cargo_build_writes_next_to_artifact() {
        let i = inv("--crate-name app --edition=2021 src/lib.rs --crate-type cdylib --emit=dep-info,link -C opt-level=3 --out-dir /t/release/deps");
        assert_eq!(i.crate_name.as_deref(), Some("app"));
        assert!(i.cdylib);
        assert_eq!(i.out_root, Some(PathBuf::from("/t/release")));

        let cross = inv("--crate-name app --crate-type=rlib --crate-type cdylib --emit=dep-info,metadata,link --out-dir=/alt/aarch64-apple-darwin/release/deps");
        assert_eq!(
            cross.out_root,
            Some(PathBuf::from("/alt/aarch64-apple-darwin/release"))
        );

        // cargo's build-dir layout (cargo 1.9x+).
        let new_layout = inv("--crate-name app --crate-type cdylib --emit=dep-info,link --out-dir /t/release/build/app/0123abcd/out");
        assert_eq!(new_layout.out_root, Some(PathBuf::from("/t/release")));

        let plain =
            inv("--crate-name app --crate-type lib --emit link=/x/libapp.rlib --out-dir /x");
        assert!(!plain.cdylib);
        assert_eq!(plain.out_root, Some(PathBuf::from("/x")));
    }

    #[test]
    fn root_source_file_is_the_first_rs_argument() {
        let i = inv("--crate-name app --edition=2021 app/src/lib.rs --crate-type cdylib --emit=dep-info,link -C link-arg=other.rs --out-dir /t/release/deps");
        assert_eq!(i.source.as_deref(), Some("app/src/lib.rs"));
        assert_eq!(inv("--crate-name app --crate-type cdylib").source, None);
    }

    #[test]
    fn non_shipping_invocations_write_nothing() {
        for cmd in [
            // cargo check / clippy
            "--crate-name app --crate-type cdylib --emit=dep-info,metadata --out-dir /t/debug/deps",
            // cargo test (unit-test harness)
            "--crate-name app --emit=dep-info,link --test --out-dir /t/debug/deps",
            "--crate-name app --crate-type cdylib --emit=dep-info,link --test --out-dir /t/debug/deps",
            // binaries, rust-analyzer's proc-macro server, rustdoc
            "--crate-name app --crate-type bin --emit=dep-info,link --out-dir /t/debug/deps",
            "",
            "--crate-name app --crate-type lib -o /t/doc",
        ] {
            assert_eq!(inv(cmd).out_root, None, "{cmd}");
        }
    }

    #[test]
    fn same_stem_with_other_content_is_a_clash() {
        let mut f = BTreeMap::new();
        assert!(insert_fragment(&mut f, "Point.type", r#"{"x":"f64"}"#));
        // Re-expanding the same item is not a clash.
        assert!(insert_fragment(&mut f, "Point.type", r#"{"x":"f64"}"#));
        // A different item with the same name (B21): the first one is kept, not overwritten.
        assert!(!insert_fragment(&mut f, "Point.type", r#"{"x":"u8"}"#));
        assert_eq!(f["Point.type"], r#"{"x":"f64"}"#);
        assert!(insert_fragment(&mut f, "Line.type", r#"{}"#));
    }

    #[test]
    fn core_path_follows_direct_dependencies() {
        let ext = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(!uses_facade(&ext(&["taskferry_core", "taskferry"]), None));
        assert!(!uses_facade(&ext(&["taskferry_core"]), None));
        assert!(uses_facade(&ext(&["taskferry", "tokio"]), None));
        assert!(uses_facade(
            &[],
            Some("[dependencies]\ntaskferry = \"0.1\"\n")
        ));
        assert!(!uses_facade(
            &[],
            Some("[dependencies]\ntaskferry-core = \"0.1\"\n")
        ));
        assert_eq!(
            parse_invocation(ext(&[
                "--extern",
                "taskferry=/x/libtaskferry.rlib",
                "--extern=tokio"
            ]))
            .externs,
            ext(&["taskferry", "tokio"])
        );
    }

    #[test]
    fn argfiles_are_expanded() {
        let dir = std::env::temp_dir().join(format!("tfy-argfile-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("args");
        fs::write(
            &file,
            "--crate-type\ncdylib\n--emit=link\n--out-dir\n/t/release/deps\n",
        )
        .unwrap();
        let args = expand_argfiles(vec![format!("@{}", file.display())].into_iter());
        assert_eq!(
            parse_invocation(args).out_root,
            Some(PathBuf::from("/t/release"))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn symbols_are_crate_prefixed_unrawed_and_signature_hashed() {
        let item: syn::ItemImpl = syn::parse_quote! {
            impl Foo {
                pub fn r#type(&self, a: i32) -> i32 { a }
                pub fn r#type2(&self, a: i64) -> i32 { 0 }
                pub fn bar_baz(&self) {}
            }
        };
        let export = crate::parser::parse_impl(&item).unwrap();
        let name = crate_name();
        let [t, t2, bb] = &export.methods[..] else {
            panic!()
        };
        let sym = method_symbol(&export.name, t).to_string();
        assert_eq!(sym, format!("tfy_{name}__Foo__type_{}", signature_hash(t)));
        assert_eq!(signature_hash(t).len(), 8);
        // Same shape, different name: same hash; different param type: different hash.
        assert_ne!(signature_hash(t), signature_hash(t2));
        assert!(method_symbol(&export.name, bb)
            .to_string()
            .starts_with(&format!("tfy_{name}__Foo__bar_baz_")));
        assert_eq!(
            free_symbol(&export.name).to_string(),
            format!("tfy_{name}__Foo__free")
        );
        // `Foo::bar_baz` and `Foo_bar::baz` no longer collide.
        let other: syn::Ident = syn::parse_quote!(Foo_bar);
        assert_ne!(
            free_symbol(&other).to_string(),
            free_symbol(&export.name).to_string()
        );
    }

    /// Stale bindings are noticed also where size and offsets stay the same.
    #[test]
    fn schemas_cover_the_kind_field_types_and_discriminants() {
        let record = |item| crate::parser::parse_record(&item).unwrap().schema();
        assert_eq!(
            record(syn::parse_quote!(
                #[repr(C)]
                struct Point {
                    x: u32,
                    r#type: Shape,
                }
            )),
            "record|x:u32,type:Shape"
        );
        let data = |item| crate::parser::parse_data(&item).unwrap().schema();
        assert_eq!(
            data(syn::parse_quote!(
                struct Query {
                    text: String,
                    at: Option<Point>,
                }
            )),
            "data|text:string,at:option<Point>"
        );
        // The same fields cross differently as a record and as a data struct.
        assert_ne!(
            record(syn::parse_quote!(
                #[repr(C)]
                struct Sample {
                    amount: u32,
                }
            )),
            data(syn::parse_quote!(
                struct Sample {
                    amount: u32,
                }
            ))
        );
        let shape = |item| crate::parser::parse_enum(&item).unwrap().schema();
        assert_eq!(
            shape(syn::parse_quote!(
                #[repr(u8)]
                enum Shape {
                    Circle = 1,
                    Square = 4,
                }
            )),
            "enum|u8,Circle=1,Square=4"
        );
        let name = syn::parse_quote!(Point);
        let symbol = schema_symbol(&name, "x:u32").to_string();
        assert_eq!(
            symbol,
            format!("tfy_{}__Point__schema_{}", crate_name(), hash8("x:u32"))
        );
        assert_ne!(symbol, schema_symbol(&name, "x:f32").to_string());
    }

    #[test]
    fn callback_and_string_array_schemas() {
        let item: syn::ItemImpl = syn::parse_quote! {
            impl Foo {
                pub fn f(
                    &self,
                    a: Callback<()>,
                    b: Callback<u32>,
                    c: Callback<(Point, String, bool)>,
                    d: &[&str],
                    e: Vec<String>,
                    g: &[Shape],
                    h: Option<&str>,
                    i: Option<&[Shape]>,
                ) {}
            }
        };
        let export = crate::parser::parse_impl(&item).unwrap();
        let types: Vec<String> = export.methods[0]
            .params
            .iter()
            .map(|p| p.ty.schema())
            .collect();
        assert_eq!(
            types,
            [
                "callback<unit>",
                "callback<u32>",
                "callback<Point,string,bool>",
                "slice<str>",
                "vec<string>",
                "slice<Shape>",
                "option<str>",
                "option<slice<Shape>>"
            ]
        );
    }

    #[test]
    fn object_schemas() {
        let item: syn::ItemImpl = syn::parse_quote! {
            impl Foo {
                pub fn f(&self, a: &Bar, b: Arc<Self>, c: Option<&Bar>, d: Option<Arc<Self>>) -> Vec<Arc<Self>> {}
                pub fn g(&self) -> impl Stream<Item = RustResult<Option<Arc<Bar>>>> {}
                pub fn h(&self, a: &[Arc<Bar>], b: Vec<Arc<Self>>, c: Option<Vec<Arc<Bar>>>) -> Option<Vec<Arc<Bar>>> {}
            }
        };
        let export = crate::parser::parse_impl(&item).unwrap();
        let types: Vec<String> = export.methods[0]
            .params
            .iter()
            .map(|p| p.ty.schema())
            .collect();
        assert_eq!(
            types,
            [
                "ref<Bar>",
                "ref<Foo>",
                "option<ref<Bar>>",
                "option<ref<Foo>>"
            ]
        );
        assert_eq!(export.methods[0].ret.schema(), "vec<Foo>");
        assert_eq!(export.methods[1].ret.schema(), "option<Bar>");
        let types: Vec<String> = export.methods[2]
            .params
            .iter()
            .map(|p| p.ty.schema())
            .collect();
        assert_eq!(
            types,
            ["slice<ref<Bar>>", "vec<ref<Foo>>", "option<vec<ref<Bar>>>"]
        );
        assert_eq!(export.methods[2].ret.schema(), "option<vec<Bar>>");
    }

    #[test]
    fn func_schemas() {
        let item: syn::ItemImpl = syn::parse_quote! {
            impl Foo {
                pub fn f(
                    &self,
                    a: Func<(), u32>,
                    b: Func<String, String>,
                    c: Func<(Point, bool), Shape>,
                    d: Func<u8, ()>,
                    e: Func<(), bool>,
                    f: Func<u32, Option<Shape>>,
                    g: Func<(), Option<String>>,
                    h: Func<(), Vec<Point>>,
                    i: Func<(), Option<Vec<u8>>>,
                    j: Func<(), Vec<String>>,
                ) {}
            }
        };
        let export = crate::parser::parse_impl(&item).unwrap();
        let types: Vec<String> = export.methods[0]
            .params
            .iter()
            .map(|p| p.ty.schema())
            .collect();
        assert_eq!(
            types,
            [
                "func<unit->u32>",
                "func<string->string>",
                "func<Point,bool->Shape>",
                "func<u8->unit>",
                "func<unit->bool>",
                "func<u32->option<Shape>>",
                "func<unit->option<string>>",
                "func<unit->vec<Point>>",
                "func<unit->option<vec<u8>>>",
                "func<unit->vec<string>>"
            ]
        );
    }

    #[test]
    fn async_func_schemas() {
        let item: syn::ItemImpl = syn::parse_quote! {
            impl Foo {
                pub async fn f(
                    &self,
                    a: AsyncFunc<(), ()>,
                    b: AsyncFunc<(String, u32), Option<Vec<Point>>>,
                    c: Func<u32, u32>,
                    d: AsyncFunc<u32, u32>,
                ) {}
            }
        };
        let export = crate::parser::parse_impl(&item).unwrap();
        let types: Vec<String> = export.methods[0]
            .params
            .iter()
            .map(|p| p.ty.schema())
            .collect();
        assert_eq!(
            types,
            [
                "asyncfunc<unit->unit>",
                "asyncfunc<string,u32->option<vec<Point>>>",
                "func<u32->u32>",
                "asyncfunc<u32->u32>"
            ]
        );
    }

    #[test]
    fn optional_callback_schemas() {
        let item: syn::ItemImpl = syn::parse_quote! {
            impl Foo {
                pub fn f(
                    &self,
                    a: Option<Callback<(u32, String)>>,
                    b: Option<Func<(), Option<u32>>>,
                    c: Option<AsyncFunc<u32, ()>>,
                ) {}
            }
        };
        let export = crate::parser::parse_impl(&item).unwrap();
        let types: Vec<String> = export.methods[0]
            .params
            .iter()
            .map(|p| p.ty.schema())
            .collect();
        assert_eq!(
            types,
            [
                "option<callback<u32,string>>",
                "option<func<unit->option<u32>>>",
                "option<asyncfunc<u32->unit>>"
            ]
        );
    }

    #[test]
    fn signature_hash_is_stable() {
        // Pinned to the FNV-1a reference values: changing the hash silently renames every export.
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn publish_merges_fragments_under_a_lock() {
        let root = std::env::temp_dir().join(format!("tfy-publish-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let threads: Vec<_> = (0..16)
            .map(|i| {
                let root = root.clone();
                std::thread::spawn(move || {
                    let entry = format!(
                        r#"{{"kind":"struct","crate":"c{i:02}","library":"c{i:02}","library_attr":false,"cdylib":{},"name":"S"}}"#,
                        i == 7
                    );
                    publish(&root, &format!("c{i:02}"), &entry, None);
                })
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        let manifest = fs::read_to_string(root.join("taskferry-bindings.json")).unwrap();
        for i in 0..16 {
            assert!(
                manifest.contains(&format!(r#""crate":"c{i:02}""#)),
                "lost update for c{i:02}:\n{manifest}"
            );
        }
        assert!(manifest.contains(r#""default_library":"c07""#));
        assert!(!root.join("taskferry-bindings/.lock").exists());
        let _ = fs::remove_dir_all(&root);
    }

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("tfy-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn cdylib_entry(krate: &str) -> String {
        format!(
            r#"{{"kind":"struct","crate":"{krate}","library":"{krate}","library_attr":false,"cdylib":true,"name":"S"}}"#
        )
    }

    /// A renamed cdylib keeps its old fragment (nothing proves that it is stale), but the old
    /// name no longer wins `default_library` by sorting first.
    #[test]
    fn a_renamed_crate_is_not_the_default_library() {
        let root = scratch("renamed");
        let manifest = || fs::read_to_string(root.join("taskferry-bindings.json")).unwrap();
        let origin = "/ws/app\nsrc/lib.rs\n";
        publish(&root, "app", &cdylib_entry("app"), Some(origin));
        assert!(manifest().contains(r#""default_library":"app""#));

        publish(&root, "zapp", &cdylib_entry("zapp"), Some(origin));
        assert!(manifest().contains(r#""default_library":"zapp""#));
        assert!(manifest().contains(r#""crate":"app""#), "{}", manifest());

        // Another target of the same package (an example cdylib) and other crates change nothing.
        publish(
            &root,
            "aaa",
            &cdylib_entry("aaa"),
            Some("/ws/app\nexamples/aaa.rs\n"),
        );
        assert!(manifest().contains(r#""default_library":"aaa""#));
        fs::remove_file(root.join("taskferry-bindings/aaa.json")).unwrap();
        publish(&root, "other", "{}", Some("/ws/other\nsrc/lib.rs\n"));
        assert!(manifest().contains(r#""default_library":"zapp""#));

        // Renamed back: the crate that compiled last is the current one.
        publish(&root, "app", &cdylib_entry("app"), Some(origin));
        assert!(manifest().contains(r#""default_library":"app""#));
        assert!(manifest().contains(r#""crate":"zapp""#));
        let _ = fs::remove_dir_all(&root);
    }

    /// Fragments written by taskferry 0.2.0 carry no origin: they are merged as before.
    #[test]
    fn fragments_without_origin_keep_the_alphabetical_default() {
        let root = scratch("no-origin");
        let dir = root.join("taskferry-bindings");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("app.json"), cdylib_entry("app")).unwrap();
        publish(
            &root,
            "zapp",
            &cdylib_entry("zapp"),
            Some("/ws/app\nsrc/lib.rs\n"),
        );
        assert_eq!(
            fs::read_to_string(root.join("taskferry-bindings.json")).unwrap(),
            format!(
                "{{\"version\":{VERSION},\"default_library\":\"app\",\"entries\":[\n{},\n{}\n]}}\n",
                cdylib_entry("app"),
                cdylib_entry("zapp")
            )
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_held_lock_names_its_owner_and_is_removed_on_drop() {
        let root = scratch("lock-owner");
        let path = root.join(".lock");
        let lock = DirLock::acquire(&path);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            std::process::id().to_string()
        );
        drop(lock);
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&root);
    }

    /// A rustc that was killed leaves its lock behind; it used to stall the next build for 30 s.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_lock_left_by_a_dead_process_is_broken_at_once() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();
        assert!(process_is_gone(gone));
        assert!(!process_is_gone(std::process::id()));
        assert!(!process_is_gone(0));

        let root = scratch("lock-orphan");
        let path = root.join(".lock");
        fs::write(&path, gone.to_string()).unwrap();
        let old = SystemTime::now() - 2 * DirLock::ORPHANED;
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let start = Instant::now();
        let lock = DirLock::acquire(&path);
        assert!(start.elapsed() < DirLock::ORPHANED, "{:?}", start.elapsed());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            std::process::id().to_string()
        );
        drop(lock);
        let _ = fs::remove_dir_all(&root);
    }

    /// A manifest that cannot be replaced (held open on Windows; a directory here) is reported
    /// as not written and leaves no temp file behind.
    #[test]
    fn a_failed_replace_cleans_up_its_temp_file() {
        let root = scratch("replace");
        let path = root.join("taskferry-bindings.json");
        assert!(write_if_changed(&path, "one"));
        assert!(write_if_changed(&path, "one"));
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(!write_if_changed(&path, "two"));
        let left: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["taskferry-bindings.json"]);
        let _ = fs::remove_dir_all(&root);
    }
}
