# Security policy

taskferry is FFI code: it moves pointers, lifetimes and ownership between Rust and .NET. Memory-safety bugs
(use-after-free, double free, data races, out-of-bounds access, a panic or exception unwinding across the
boundary) are security issues even when they need an unusual call pattern to trigger.

## Reporting a vulnerability

Please report privately, not in a public issue:

1. Go to https://github.com/redd34/taskferry/security/advisories/new ("Report a vulnerability" on the
   repository's Security tab).
2. Include the version or commit, the platform, and a minimal reproduction (Rust and C# snippets) if you have one.

You should get an acknowledgement within 7 days. Fixes are released as a new version of the affected crates and
packages, with a GitHub security advisory crediting the reporter unless you prefer otherwise.

## Supported versions

The project is pre-1.0; only the latest released version receives fixes.

## Scope

In scope: `taskferry`, `taskferry-core`, `taskferry-macros`, `Taskferry.Runtime`, `Taskferry.Generator`,
`Taskferry.Templates` (the templates and the workflow they generate), and the
code they generate. Out of scope: the example crate's dependencies (report those upstream) and bugs in user code
that the bindings faithfully expose.
