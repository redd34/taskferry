//! `#[dotnet_export]`: generates `extern "C"` shims for a struct / impl block / record /
//! enum / free function and records their schema for the C# source generator.
//!
//! * A struct without `#[repr(C)]` is an opaque handle (a C# `SafeHandle` class); its
//!   `#[dotnet_export] impl` block's `pub` methods are bound.
//! * A `#[repr(C)] #[derive(Clone, Copy)]` struct of primitives / records is a record,
//!   passed by value (a C# `struct` with the same layout).
//! * A `#[dotnet_export(data)]` struct is copied by value and may hold strings, lists, maps,
//!   options and other data (a C# `record` class).
//! * A fieldless enum with an explicit integer `#[repr]` becomes a C# `enum`.
//! * A free `fn` becomes a static method of a C# static class.
//!
//! An exported stream must own its data. A `&self` / `&mut self` method returning `impl Stream<..>`
//! gets a `+ 'static` bound, unless its return type already has a lifetime or `use<..>` bound.
//!
//! Arguments:
//!
//! * `library = "name"` (structs, records, enums, functions): the native library .NET loads
//!   (default: the crate being compiled). Use it when the exports live in an rlib that a
//!   separate, thin cdylib re-exports (`pub use core::*;`).
//! * `namespace = "Acme.Tokenize"` (same items): the C# namespace (default: the MSBuild
//!   `TaskferryNamespace` property, else the PascalCase library name).
//! * `class = "Name"` (functions): the C# static class (default `<Library>Functions`).
//! * `mutable` (opaque structs): the object lives behind a Tokio mutex that every exported
//!   method takes for the whole call, so methods may take `&mut self` (see
//!   `taskferry_core::object`).
//!
//! Helper attributes on methods / functions (removed from the emitted item):
//!
//! * `#[taskferry(skip)]`: do not export this `pub` method.
//! * `#[taskferry(blocking)]`: run this `async fn` on Tokio's blocking pool (CPU-bound work).

mod codegen_meta;
mod codegen_rust;
mod parser;

use proc_macro::TokenStream;
use quote::quote;
use syn::spanned::Spanned;
use syn::{parse_macro_input, ImplItem, Item, LitStr};

use parser::ExportArgs;

fn name_arg(lit: LitStr, ok: impl Fn(&str) -> bool, expected: &str) -> syn::Result<LitStr> {
    if ok(&lit.value()) {
        Ok(lit)
    } else {
        Err(syn::Error::new(lit.span(), format!("expected {expected}")))
    }
}

fn is_ident(s: &str) -> bool {
    s.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[proc_macro_attribute]
pub fn dotnet_export(attr: TokenStream, item: TokenStream) -> TokenStream {
    let mut args = ExportArgs::default();
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("data") {
            args.data = Some(meta.path.span());
            return Ok(());
        }
        if meta.path.is_ident("mutable") {
            args.mutable = Some(meta.path.span());
            return Ok(());
        }
        let slot = if meta.path.is_ident("library") {
            &mut args.library
        } else if meta.path.is_ident("namespace") {
            &mut args.namespace
        } else if meta.path.is_ident("class") {
            &mut args.class
        } else {
            return Err(meta.error(
                "unsupported #[dotnet_export] argument; expected `data`, `mutable`, `library = \"..\"`, `namespace = \"..\"` or `class = \"..\"`",
            ));
        };
        let lit: LitStr = meta.value()?.parse()?;
        let lit = if meta.path.is_ident("library") {
            name_arg(
                lit,
                |v| {
                    !v.is_empty()
                        && v.chars()
                            .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
                },
                "a native library name such as \"my_engine\"",
            )?
        } else if meta.path.is_ident("namespace") {
            name_arg(
                lit,
                |v| v.split('.').all(is_ident),
                "a C# namespace such as \"Acme.Tokenize\"",
            )?
        } else {
            name_arg(lit, is_ident, "a C# class name such as \"Tokenize\"")?
        };
        *slot = Some(lit);
        Ok(())
    });
    parse_macro_input!(attr with parser);

    let mut item = parse_macro_input!(item as Item);
    let extra = expand(&mut item, &args).unwrap_or_else(|e| e.to_compile_error());
    quote!(#item #extra).into()
}

const MUTABLE_ONLY_ON_STRUCTS: &str =
    "`mutable` only applies to opaque #[dotnet_export] structs (not records, data structs, enums, impl blocks or functions)";

fn misplaced_flag(span: Option<proc_macro2::Span>) -> syn::Result<()> {
    match span {
        Some(span) => Err(syn::Error::new(span, MUTABLE_ONLY_ON_STRUCTS)),
        None => Ok(()),
    }
}

fn misplaced(lit: &Option<LitStr>, message: &str) -> syn::Result<()> {
    match lit {
        Some(lit) => Err(syn::Error::new(lit.span(), message)),
        None => Ok(()),
    }
}

/// Parses `item`, strips helper attributes from it (so it can be re-emitted even on
/// error) and returns the generated shims. Exported streams get a `'static` bound.
fn expand(item: &mut Item, args: &ExportArgs) -> syn::Result<proc_macro2::TokenStream> {
    let result = shims(item, args);
    match item {
        Item::Impl(i) => {
            for it in &mut i.items {
                if let ImplItem::Fn(f) = it {
                    // Before `strip_helpers` removes `#[taskferry(skip)]`.
                    if result.is_ok() && matches!(parser::exported(f), Ok(Some(_))) {
                        parser::make_stream_static(&mut f.sig);
                    }
                    parser::strip_helpers(&mut f.attrs);
                }
            }
        }
        Item::Fn(f) => parser::strip_helpers(&mut f.attrs),
        _ => {}
    }
    result
}

fn shims(item: &Item, args: &ExportArgs) -> syn::Result<proc_macro2::TokenStream> {
    if let (Some(span), false) = (args.data, matches!(item, Item::Struct(_))) {
        return Err(syn::Error::new(span, "`data` only applies to structs"));
    }
    match item {
        Item::Struct(s) => {
            misplaced(&args.class, "`class = ..` only applies to free functions")?;
            if args.data.is_some() {
                misplaced_flag(args.mutable)?;
                parser::parse_data(s).and_then(|export| {
                    codegen_meta::emit_data(&export, args)?;
                    Ok(codegen_rust::data_shims(&export))
                })
            } else if parser::is_record(s)? {
                misplaced_flag(args.mutable)?;
                parser::parse_record(s).and_then(|export| {
                    codegen_meta::emit_record(&export, args)?;
                    Ok(codegen_rust::record_shims(&export))
                })
            } else {
                parser::parse_struct(s).and_then(|export| {
                    codegen_meta::emit_struct(&export, args)?;
                    Ok(codegen_rust::struct_shims(
                        &export.name,
                        args.mutable.is_some(),
                    ))
                })
            }
        }
        Item::Enum(e) => {
            misplaced(&args.class, "`class = ..` only applies to free functions")?;
            misplaced_flag(args.mutable)?;
            parser::parse_enum(e).and_then(|export| {
                codegen_meta::emit_enum(&export, args)?;
                Ok(codegen_rust::enum_shims(&export))
            })
        }
        Item::Impl(i) => {
            misplaced(
                &args.library,
                "`library = ..` belongs on the #[dotnet_export] struct, not its impl block",
            )?;
            misplaced(
                &args.namespace,
                "`namespace = ..` belongs on the #[dotnet_export] struct, not its impl block",
            )?;
            misplaced(&args.class, "`class = ..` only applies to free functions")?;
            misplaced_flag(args.mutable)?;
            parser::parse_impl(i).and_then(|export| {
                codegen_meta::emit_impl(&export)?;
                Ok(codegen_rust::impl_shims(&export))
            })
        }
        Item::Fn(f) => {
            misplaced_flag(args.mutable)?;
            parser::parse_fn(f).and_then(|m| {
                codegen_meta::emit_function(&m, args)?;
                Ok(codegen_rust::function_shim(&m))
            })
        }
        other => Err(syn::Error::new_spanned(
            other,
            "#[dotnet_export] supports structs, enums, inherent impl blocks and free functions",
        )),
    }
}
