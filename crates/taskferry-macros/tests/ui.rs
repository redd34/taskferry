//! Compile-fail and run-pass checks of `#[dotnet_export]` expansions.

#[test]
fn ui() {
    // Expanding the macro writes a bindings manifest; keep these test crates out
    // of the workspace manifest that the .NET build reads.
    std::env::set_var("CARGO_TARGET_DIR", env!("CARGO_TARGET_TMPDIR"));
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/*.rs");
    t.pass("tests/run/*.rs");
}
