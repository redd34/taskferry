//! `#[dotnet_export]`: generates `extern "C"` shims for a struct / impl block
//! and records their schema for the C# source generator.
//!
//! On a struct, `#[dotnet_export(library = "name")]` sets the native library .NET loads for it
//! (default: the crate being compiled). Use it when the exports live in an rlib that a separate,
//! thin cdylib re-exports (`pub use core::*;`).

mod codegen_meta;
mod codegen_rust;
mod parser;

use proc_macro::TokenStream;
use quote::quote;
use syn::{parse_macro_input, Item, LitStr};

#[proc_macro_attribute]
pub fn dotnet_export(attr: TokenStream, item: TokenStream) -> TokenStream {
    let mut library: Option<LitStr> = None;
    let args = syn::meta::parser(|meta| {
        if meta.path.is_ident("library") {
            let lit: LitStr = meta.value()?.parse()?;
            let ok = !lit.value().is_empty()
                && lit.value().chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c));
            if !ok {
                return Err(syn::Error::new(lit.span(), "expected a native library name such as \"my_engine\""));
            }
            library = Some(lit);
            Ok(())
        } else {
            Err(meta.error("unsupported #[dotnet_export] argument; expected `library = \"name\"`"))
        }
    });
    parse_macro_input!(attr with args);

    let item = parse_macro_input!(item as Item);
    let extra = match &item {
        Item::Struct(s) => parser::parse_struct(s).map(|export| {
            codegen_meta::emit_struct(&export, library.as_ref().map(LitStr::value).as_deref());
            codegen_rust::struct_shims(&export.name)
        }),
        Item::Impl(_) if library.is_some() => Err(syn::Error::new(
            library.as_ref().unwrap().span(),
            "`library = ..` belongs on the #[dotnet_export] struct, not its impl block",
        )),
        Item::Impl(i) => parser::parse_impl(i).map(|export| {
            codegen_meta::emit_impl(&export);
            codegen_rust::impl_shims(&export)
        }),
        other => Err(syn::Error::new_spanned(
            other,
            "#[dotnet_export] supports structs and inherent impl blocks",
        )),
    }
    .unwrap_or_else(|e| e.to_compile_error());
    quote!(#item #extra).into()
}
