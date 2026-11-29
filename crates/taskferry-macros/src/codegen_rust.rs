//! Generates the `extern "C"` shims. ABI summary (mirrored by the C# generator):
//!
//! * `tfy_<crate>__<Struct>__free(this)`
//! * sync / ctor / stream-open: `<method symbol>([this,] args.., out: *mut FfiOutcome<T>)`
//! * async: `<method symbol>([this,] args.., cancel_out, state, callback)`; `cancel_out` is null or
//!   receives a `CancelCell` reference that .NET releases (see `taskferry_core::runtime::CancelCell`)
//!
//! Method symbols are `tfy_<crate>__<Struct>__<fn>_<sighash8>` (see `method_symbol`).
//!
//! `this` is `Arc::into_raw(Arc<Struct>)`.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::Ident;

use crate::parser::{ImplExport, Kind, Method, Ty};

/// `tfy_<crate>__<Struct>__free`. Crate-prefixed so exports of different crates linked into
/// one cdylib cannot collide; `__` separators so `Foo::bar_baz` and `Foo_bar::baz` differ.
pub fn free_symbol(ty: &Ident) -> Ident {
    format_ident!("tfy_{}__{}__free", crate::codegen_meta::crate_name(), ty.unraw())
}

/// `tfy_<crate>__<Struct>__<fn>_<sighash8>`. The signature hash makes a stale .NET binding
/// for a changed signature fail with "symbol not found" instead of calling the wrong ABI.
pub fn method_symbol(ty: &Ident, m: &Method) -> Ident {
    let hash = crate::codegen_meta::signature_hash(m);
    format_ident!("tfy_{}__{}__{}_{}", crate::codegen_meta::crate_name(), ty.unraw(), m.name.unraw(), hash)
}

pub fn struct_shims(name: &Ident) -> TokenStream {
    let free = free_symbol(name);
    quote! {
        // Handles are shared across .NET threads and Tokio workers.
        const _: fn() = || {
            fn assert_shareable<T: ::core::marker::Send + ::core::marker::Sync + 'static>() {}
            assert_shareable::<#name>();
        };

        #[doc(hidden)]
        #[no_mangle]
        #[allow(non_snake_case, clippy::missing_safety_doc)]
        pub unsafe extern "C" fn #free(this: *const ::core::ffi::c_void) {
            // SAFETY: `this` came from `Arc::into_raw` in a constructor shim and
            // SafeHandle.ReleaseHandle releases .NET's single reference exactly once.
            // In-flight async calls hold their own clones.
            let this = unsafe { ::std::sync::Arc::from_raw(this as *const #name) };
            ::taskferry_core::panic::guarded_drop(move || drop(this));
        }
    }
}

pub fn impl_shims(export: &ImplExport) -> TokenStream {
    export.methods.iter().map(|m| method_shim(&export.name, m)).collect()
}

fn method_shim(ty: &Ident, m: &Method) -> TokenStream {
    let core = quote!(::taskferry_core);
    let void = quote!(::core::ffi::c_void);
    let symbol = method_symbol(ty, m);
    let name = &m.name;

    // Per parameter: C-ABI declaration, an owned copy made synchronously in the
    // async shim before it returns (`pre`), and a conversion inside the caught
    // body (`inner`). Conversions are fallible (null / misaligned pointer, bad
    // UTF-8) and surface as a `RustError`, i.e. a `RustFfiException` in .NET.
    //
    // SAFETY (all `borrow` / `borrow_str` below): .NET keeps the memory pinned for
    // the whole synchronous call, and for async calls until the completion
    // callback has run - which `Bridged` only fires after dropping the future.
    // Borrows are tied to a local `()` scope (`__scope` in the body, `__copy_scope`
    // in the shim), never to a caller-chosen lifetime, so a method that tried to
    // keep the data (`&'static [u8]`) cannot type-check even if the parser's
    // lifetime check were bypassed. `Blocking<..>` bodies may outlive a
    // cancelled task, so their borrowed parameters are copied in the shim too.
    let is_async = m.kind == Kind::Async;
    let to_owned = quote!(::std::borrow::ToOwned::to_owned);
    let mut ffi_params = Vec::new();
    let mut pre = Vec::new();
    let mut inner = Vec::new();
    let mut args = Vec::new();
    for p in &m.params {
        let n = &p.name;
        args.push(quote!(#n));
        let (elem, borrow) = match &p.ty {
            Ty::Prim(t) => {
                let t = format_ident!("{}", t);
                ffi_params.push(quote!(#n: #t));
                continue;
            }
            Ty::Bool => {
                ffi_params.push(quote!(#n: u8));
                inner.push(quote!(let #n = #n != 0;));
                continue;
            }
            Ty::Slice(t) | Ty::Vec(t) => (format_ident!("{}", t), quote!(borrow)),
            Ty::Str | Ty::String => (format_ident!("u8"), quote!(borrow_str)),
            Ty::Unit | Ty::Handle => unreachable!("rejected by the parser"),
        };
        ffi_params.push(quote!(#n: #core::FfiReadOnlySlice<#elem>));
        let owned = matches!(p.ty, Ty::Vec(_) | Ty::String);
        if is_async && (owned || m.blocking) {
            pre.push(quote!(let #n = unsafe { #n.#borrow(&__copy_scope) }.map(#to_owned);));
            inner.push(quote!(let #n = #n?;));
            if !owned {
                inner.push(quote!(let #n = &*#n;));
            }
        } else if owned {
            inner.push(quote!(let #n = #to_owned(unsafe { #n.#borrow(&__scope) }?);));
        } else {
            inner.push(quote!(let #n = unsafe { #n.#borrow(&__scope) }?;));
        }
    }

    let this_param = m.has_self.then(|| quote!(__this: *const #void,));
    let call = if m.has_self {
        quote!(#ty::#name(&*__this, #(#args),*))
    } else {
        quote!(#ty::#name(#(#args),*))
    };
    let call = if m.kind == Kind::Async { quote!(#call.await) } else { call };

    // `r_ty` is the Rust success type; its `IntoFfi::Ffi` is what crosses the boundary.
    let ret_syn = &m.ret_syn;
    let (r_ty, result) = match m.kind {
        Kind::Ctor => {
            let into_handle = quote!(::std::sync::Arc::into_raw(::std::sync::Arc::new(v)) as *const #void);
            let result = if m.fallible {
                quote!(#call.map_err(::core::convert::Into::into).map(|v| #into_handle))
            } else {
                quote!({ let v = #call; ::core::result::Result::Ok(#into_handle) })
            };
            (quote!(*const #void), result)
        }
        Kind::Stream => (
            quote!(*const #void),
            quote!(::core::result::Result::Ok(#core::stream_bridge::FfiStreamCursor::new(#call))),
        ),
        Kind::Sync | Kind::Async => {
            let result = if m.fallible {
                quote!(#call.map_err(::core::convert::Into::into))
            } else {
                quote!(::core::result::Result::Ok(#call))
            };
            (quote!(#ret_syn), result)
        }
    };
    let ffi_ret = quote!(<#r_ty as #core::IntoFfi>::Ffi);
    let this_borrow = (m.has_self && !is_async).then(|| quote! {
        // SAFETY: .NET holds a SafeHandle reference (DangerousAddRef) for the
        // duration of this synchronous call, so the Arc allocation is alive.
        // `borrow_handle` ties the borrow to `__scope`, so nothing returned from
        // the call (e.g. a stream) can keep borrowing the object.
        let __this = unsafe { #core::memory::borrow_handle::<#ty>(&__scope, __this) };
    });
    let body = quote! {
        let __scope = ();
        #this_borrow
        #(#inner)*
        let __result: #core::RustResult<#r_ty> = #result;
        __result
    };
    let attrs = quote! {
        #[doc(hidden)]
        #[no_mangle]
        #[allow(non_snake_case, clippy::missing_safety_doc)]
    };

    // Stable, hash-free Rust path to the shim for Rust-side tests and tools
    // (the exported C symbol keeps its signature hash).
    let alias = format_ident!("__tfy_{}__{}", ty.unraw(), m.name.unraw());
    let alias = quote! {
        #[doc(hidden)]
        #[allow(unused_imports, non_snake_case)]
        pub use self::#symbol as #alias;
    };

    let shim = if is_async {
        let work = if m.blocking {
            quote!(#core::task_bridge::run_blocking(async move { #body }))
        } else {
            quote!(async move { #body })
        };
        let this_clone = m.has_self.then(|| quote! {
            // SAFETY: .NET holds a SafeHandle reference for the duration of this
            // synchronous shim, so the Arc is alive; taking our own strong count
            // here keeps the state alive until the Tokio task finishes even if
            // .NET disposes the handle right after this call returns.
            let __this = unsafe {
                ::std::sync::Arc::increment_strong_count(__this as *const #ty);
                ::std::sync::Arc::from_raw(__this as *const #ty)
            };
        });
        quote! {
            #attrs
            pub unsafe extern "C" fn #symbol(
                #this_param
                #(#ffi_params,)*
                __cancel: *mut *const #core::runtime::CancelCell,
                __state: *mut #void,
                __callback: #core::CompletionCallback,
            ) {
                // SAFETY: .NET passes its call context's GCHandle and its static completion callback.
                let __guard = unsafe { #core::CompletionGuard::<#ffi_ret>::new(__state, __callback) };
                #this_clone
                let __copy_scope = ();
                #(#pre)*
                // SAFETY: `__cancel` is null or points to .NET stack storage for one pointer;
                // .NET releases the cell it receives (see `CancelCell`).
                let __cancel = unsafe { #core::runtime::CancelCell::export(__cancel) };
                // May complete inline: the callback can fire before this shim returns.
                #core::spawn_task::<#r_ty, _>(__guard, __cancel, #work);
            }
        }
    } else {
        quote! {
            #attrs
            pub unsafe extern "C" fn #symbol(
                #this_param
                #(#ffi_params,)*
                __out: *mut #core::FfiOutcome<#ffi_ret>,
            ) {
                let __outcome = #core::panic::catch_sync::<#r_ty, _>(|| { #body });
                // SAFETY: `__out` points to caller stack storage for one outcome.
                unsafe { __out.write(__outcome) };
            }
        }
    };
    quote!(#shim #alias)
}
