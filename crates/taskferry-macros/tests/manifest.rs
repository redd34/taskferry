//! Drives real `cargo build`s of a generated workspace (a cdylib `app` that depends on an
//! exporting rlib `helper`) and checks the bindings manifest the macro writes as a side effect.
//! Takes a few seconds once the dependencies are built (they stay cached in the target dir).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Workspace {
    dir: PathBuf,
    target: PathBuf,
}

impl Workspace {
    fn new() -> Self {
        let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let ws = Self {
            dir: tmp.join("manifest-ws"),
            target: tmp.join("manifest-target"),
        };
        let _ = fs::remove_dir_all(&ws.dir);
        // Keep the built dependencies, drop what earlier runs left of the generated crates.
        let _ = fs::remove_dir_all(ws.bindings());
        let _ = fs::remove_file(ws.manifest_path());
        ws.write(
            "Cargo.toml",
            "[workspace]\nresolver = \"2\"\nmembers = [\"app\", \"helper\"]\n",
        );
        ws.write("app/Cargo.toml", &ws.app_toml("app"));
        ws.write(
            "app/src/lib.rs",
            "pub use helper::*;\n\
             #[taskferry_macros::dotnet_export]\npub fn app_add(a: i32, b: i32) -> i32 { a + b }\n",
        );
        ws.write("helper/Cargo.toml", &ws.package("helper", ""));
        ws.write(
            "helper/src/lib.rs",
            "#[taskferry_macros::dotnet_export]\npub fn helper_twice(a: i32) -> i32 { a * 2 }\n",
        );
        // The repository's lock file, so that nothing has to be resolved or downloaded.
        let lock = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
        fs::copy(lock, ws.dir.join("Cargo.lock")).unwrap();
        ws
    }

    fn package(&self, name: &str, more: &str) -> String {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        // Literal strings: Windows paths contain backslashes.
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n{more}\n\
             [dependencies.taskferry-core]\npath = '{}'\n\
             [dependencies.taskferry-macros]\npath = '{}'\n",
            crates.join("taskferry-core").display(),
            crates.join("taskferry-macros").display()
        )
    }

    fn app_toml(&self, name: &str) -> String {
        self.package(name, "[lib]\ncrate-type = [\"cdylib\"]\n")
            + "[dependencies.helper]\npath = '../helper'\n"
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Runs `cargo <args>` in the workspace and returns its stderr.
    fn cargo(&self, args: &[&str]) -> String {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let out = Command::new(cargo)
            .args(args)
            .arg("--offline")
            .arg("--target-dir")
            .arg(&self.target)
            .current_dir(&self.dir)
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "cargo {args:?} failed:\n{stderr}");
        stderr
    }

    fn bindings(&self) -> PathBuf {
        self.target.join("debug/taskferry-bindings")
    }

    fn manifest_path(&self) -> PathBuf {
        self.target.join("debug/taskferry-bindings.json")
    }

    fn manifest(&self) -> String {
        fs::read_to_string(self.manifest_path()).unwrap()
    }

    /// Lock and temp files that a finished build must not leave behind.
    fn leftovers(&self) -> Vec<String> {
        let names = |dir: PathBuf| {
            fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let mut left = names(self.bindings());
        left.extend(names(self.target.join("debug")));
        left.retain(|n| n == ".lock" || n.contains(".tmp"));
        left
    }
}

#[test]
fn cargo_builds_write_the_manifest() {
    let ws = Workspace::new();
    let has = |name: &str| ws.manifest().contains(&format!(r#""name":"{name}""#));

    // A first build: both crates' exports, bound to the cdylib.
    ws.cargo(&["build"]);
    assert!(
        ws.manifest()
            .starts_with(r#"{"version":6,"default_library":"app","entries":["#),
        "{}",
        ws.manifest()
    );
    assert!(has("app_add") && has("helper_twice"), "{}", ws.manifest());
    assert_eq!(ws.leftovers(), [""; 0]);

    // BUGS B13 / B32: cargo does not know the manifest, so a build that compiles nothing
    // does not bring it back...
    fs::remove_dir_all(ws.bindings()).unwrap();
    fs::remove_file(ws.manifest_path()).unwrap();
    ws.cargo(&["build"]);
    assert!(!ws.manifest_path().exists());
    // ...and the documented way out is to recompile every exporting crate.
    ws.cargo(&["clean", "-p", "app", "-p", "helper"]);
    ws.cargo(&["build"]);
    assert!(has("app_add") && has("helper_twice"), "{}", ws.manifest());

    // A lock left by a rustc that was killed (its process id is free again) is broken without
    // waiting for it to age, and without a note.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let mut child = Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();
        let lock = ws.bindings().join(".lock");
        fs::write(&lock, gone.to_string()).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(5);
        let file = fs::File::options().write(true).open(&lock).unwrap();
        file.set_modified(old).unwrap();
    }

    // The cdylib is renamed in place. Its old fragment stays (nothing proves it stale), but
    // `default_library` follows the crate that was compiled, although "app" sorts first.
    ws.write("app/Cargo.toml", &ws.app_toml("zapp"));
    let stderr = ws.cargo(&["build"]);
    // "taskferry: " is the prefix of the macro's notes and warnings (the checkout path may contain the name).
    assert!(!stderr.contains("taskferry: "), "{stderr}");
    assert!(
        ws.manifest()
            .starts_with(r#"{"version":6,"default_library":"zapp","entries":["#),
        "{}",
        ws.manifest()
    );
    assert!(ws.manifest().contains(r#""crate":"zapp""#));
    assert!(has("helper_twice"));
    assert_eq!(ws.leftovers(), [""; 0]);
}
