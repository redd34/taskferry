//! Generates the `extern "C"` shims. ABI summary (mirrored by the C# generator):
//!
//! * `tfy_<crate>__<Struct>__free(this)`
//! * sync / ctor / stream-open: `<method symbol>([this,] args.., out: *mut FfiOutcome<T>)`
//! * async: `<method symbol>([this,] args.., cancel_out, state, callback)`; `cancel_out` is null or
//!   receives a `CancelCell` reference that .NET releases (see `taskferry_core::runtime::CancelCell`)
//!
//! Method symbols are `tfy_<crate>__<Struct>__<fn>_<sighash8>` (see `method_symbol`), free
//! functions `tfy_<crate>__fn__<fn>_<sighash8>`. Records export `tfy_<crate>__<Record>__layout()`
//! (size and field offsets, checked by .NET at load).
//!
//! `this` is `Arc::into_raw(Arc<Struct>)`. Parameter lowering:
//!
//! * primitives as is; `bool` as `u8`; records / enums as `<T as FfiValue>::Ffi` (the record
//!   as `MaybeUninit<Record>` / the enum's integer, validated by `FfiValue::from_ffi`);
//! * `&[T]`, `&str`, `Vec<T>`, `String` as `FfiReadOnlySlice<T>` (elements validated by
//!   `FfiField::validate`, so enums and records holding enums are checked in place);
//! * `&[&str]`, `Vec<String>` as `FfiReadOnlySlice<FfiReadOnlySlice<u8>>`;
//! * `&T` / `Arc<T>` of an exported object as its handle (`*const c_void`); `Option<&T>` /
//!   `Option<Arc<T>>` likewise, null for `None`;
//! * other `Option<T>` as two arguments: `__some_<name>: u8`, then `T` lowered as above;
//! * `Callback<A>` as three arguments: `<name>: *mut c_void` (the delegate's GCHandle),
//!   `__cbcall_<name>: CallbackFn`, `__cbrelease_<name>: ReleaseFn`. The shim takes ownership
//!   of them before anything else can fail (see `taskferry_core::callback`). `Func<A, R>`
//!   likewise, with a `FuncCallFn` trampoline;
//!
//! Return values cross as `<T as IntoFfi>::Ffi` (`Option<T>` as `FfiOption`, `Vec<String>` as
//! an `FfiOwnedSlice` of UTF-8 `FfiOwnedSlice`s, `Vec<Arc<T>>` as an `FfiOwnedSlice` of handles).

use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::Ident;

use crate::parser::{DataExport, Elem, EnumExport, ImplExport, Kind, Method, RecordExport, Ty};

/// `tfy_<crate>__<Struct>__free`. Crate-prefixed so exports of different crates linked into
/// one cdylib cannot collide; `__` separators so `Foo::bar_baz` and `Foo_bar::baz` differ.
pub fn free_symbol(ty: &Ident) -> Ident {
    format_ident!(
        "tfy_{}__{}__free",
        crate::codegen_meta::crate_name(),
        ty.unraw()
    )
}

/// `tfy_<crate>__<Struct>__<fn>_<sighash8>`. The signature hash makes a stale .NET binding
/// for a changed signature fail with "symbol not found" instead of calling the wrong ABI.
pub fn method_symbol(ty: &Ident, m: &Method) -> Ident {
    let hash = crate::codegen_meta::signature_hash(m);
    format_ident!(
        "tfy_{}__{}__{}_{}",
        crate::codegen_meta::crate_name(),
        ty.unraw(),
        m.name.unraw(),
        hash
    )
}

/// `tfy_<crate>__fn__<fn>_<sighash8>` for a free function (`fn` cannot be a struct name).
pub fn function_symbol(m: &Method) -> Ident {
    let hash = crate::codegen_meta::signature_hash(m);
    format_ident!(
        "tfy_{}__fn__{}_{}",
        crate::codegen_meta::crate_name(),
        m.name.unraw(),
        hash
    )
}

/// `tfy_<crate>__<Record>__layout`: returns `[size_of, offset_of(field)..]` of the record.
pub fn layout_symbol(ty: &Ident) -> Ident {
    format_ident!(
        "tfy_{}__{}__layout",
        crate::codegen_meta::crate_name(),
        ty.unraw()
    )
}

/// `tfy_<crate>__<Struct>__data_<fieldhash8>`: exists so .NET can tell that its bindings match.
pub fn data_symbol(d: &DataExport) -> Ident {
    format_ident!(
        "tfy_{}__{}__data_{}",
        crate::codegen_meta::crate_name(),
        d.name.unraw(),
        crate::codegen_meta::data_hash(d)
    )
}

impl Elem {
    fn tokens(&self) -> TokenStream {
        match self {
            Elem::Prim(p) => {
                let p = format_ident!("{}", p);
                quote!(#p)
            }
            Elem::Named(_, t) => quote!(#t),
        }
    }

    /// `tokens`, plus (for a named element) a check spanned at the type that it is an
    /// element type, so `&[NotExported]` fails with the `FfiElement` diagnostic at the parameter.
    fn checked_tokens(&self, checks: &mut Vec<TokenStream>) -> TokenStream {
        if let Elem::Named(_, t) = self {
            let core = crate::codegen_meta::core_path();
            checks.push(quote_spanned!(t.span()=>
                const _: fn() = || {
                    fn __ffi_element<T: #core::FfiElement>() {}
                    __ffi_element::<#t>();
                };
            ));
        }
        self.tokens()
    }
}

impl Ty {
    /// The Rust type of a by-value parameter (an `FfiValue` implementor).
    fn value_tokens(&self) -> TokenStream {
        match self {
            Ty::Prim(p) => Elem::Prim(p.clone()).tokens(),
            Ty::Bool => quote!(bool),
            Ty::Named(_, t) => quote!(#t),
            _ => unreachable!("not a by-value type"),
        }
    }
}

/// Impls shared by records and enums, whose slices are read in place.
fn in_place_impls(name: &Ident) -> TokenStream {
    let core = crate::codegen_meta::core_path();
    quote! {
        impl #core::FfiElement for #name {
            type Raw = #name;
            unsafe fn borrow(
                slice: #core::FfiReadOnlySlice<#name>,
                scope: &(),
            ) -> #core::RustResult<#core::elements::SliceParam<'_, #name>> {
                // SAFETY: forwarded caller contract.
                unsafe { slice.borrow_valid(scope) }
            }
            fn into_vec(param: #core::elements::SliceParam<'_, #name>) -> ::std::vec::Vec<#name> {
                match param {
                    #core::elements::SliceParam::Borrowed(items) => {
                        // SAFETY: records are `Copy` (checked by the macro); enums have no fields, so
                        // a second copy owns nothing, and they need not be `Clone`.
                        items.iter().map(|item| unsafe { ::core::ptr::read(item) }).collect()
                    }
                    #core::elements::SliceParam::Copied(items) => items,
                }
            }
        }

        impl #core::IntoFfiVec for #name {
            type Ffi = #core::FfiOwnedSlice<#name>;
            fn vec_into_ffi(items: ::std::vec::Vec<#name>) -> #core::FfiOwnedSlice<#name> {
                items.into()
            }
        }
    }
}

/// `FfiData` of a struct: its fields in order.
fn data_impl(name: &Ident, fields: &[&Ident]) -> TokenStream {
    let core = crate::codegen_meta::core_path();
    quote! {
        impl #core::FfiData for #name {
            #[allow(unused_variables)]
            fn encode(&self, __out: &mut ::std::vec::Vec<u8>) {
                #(#core::FfiData::encode(&self.#fields, __out);)*
            }
            fn decode(__in: &mut #core::data::DataReader<'_>) -> #core::RustResult<#name> {
                __in.nested(|__in| ::core::result::Result::Ok(#name {
                    #(#fields: #core::FfiData::decode(__in)?,)*
                }))
            }
        }
    }
}

pub fn data_shims(d: &DataExport) -> TokenStream {
    let core = crate::codegen_meta::core_path();
    let name = &d.name;
    let check = data_symbol(d);
    let checks = d.fields.iter().map(|f| {
        let t = &f.ty;
        quote_spanned!(t.span()=> __field::<#t>();)
    });
    let fields: Vec<&Ident> = d.fields.iter().map(|f| &f.name).collect();
    let data_impl = data_impl(name, &fields);
    quote! {
        const _: fn() = || {
            fn __field<T: #core::FfiData>() {}
            #(#checks)*
        };

        #data_impl

        impl #core::IntoFfi for #name {
            type Ffi = #core::FfiOwnedSlice<u8>;
            fn into_ffi(self) -> #core::FfiOwnedSlice<u8> {
                #core::data::encode(&self)
            }
        }

        impl #core::IntoFfiVec for #name {
            type Ffi = #core::FfiOwnedSlice<u8>;
            fn vec_into_ffi(items: ::std::vec::Vec<#name>) -> #core::FfiOwnedSlice<u8> {
                #core::data::encode(&items)
            }
        }

        impl #core::FfiValue for #name {
            type Ffi = #core::FfiReadOnlySlice<u8>;
            unsafe fn from_ffi(value: #core::FfiReadOnlySlice<u8>) -> #core::RustResult<#name> {
                // SAFETY: forwarded caller contract.
                unsafe { #core::data::decode(value) }
            }
        }

        impl #core::FfiElement for #name {
            type Raw = u8;
            unsafe fn borrow(
                slice: #core::FfiReadOnlySlice<u8>,
                _scope: &(),
            ) -> #core::RustResult<#core::elements::SliceParam<'_, #name>> {
                // SAFETY: forwarded caller contract.
                unsafe { #core::data::decode(slice) }.map(#core::elements::SliceParam::Copied)
            }
            fn into_vec(param: #core::elements::SliceParam<'_, #name>) -> ::std::vec::Vec<#name> {
                match param {
                    #core::elements::SliceParam::Copied(items) => items,
                    // `borrow` always copies.
                    #core::elements::SliceParam::Borrowed(_) => ::std::vec::Vec::new(),
                }
            }
        }

        #[doc(hidden)]
        #[no_mangle]
        #[allow(non_snake_case)]
        pub extern "C" fn #check() {}
    }
}

pub fn record_shims(r: &RecordExport) -> TokenStream {
    let core = crate::codegen_meta::core_path();
    let name = &r.name;
    let layout = layout_symbol(name);
    let checks = r.fields.iter().map(|f| {
        let t = f.ty.tokens();
        quote_spanned!(f.span=> __field::<#t>();)
    });
    let field_tys: Vec<TokenStream> = r.fields.iter().map(|f| f.ty.tokens()).collect();
    let fields: Vec<&Ident> = r.fields.iter().map(|f| &f.name).collect();
    let len = r.fields.len() + 1;
    let alias = format_ident!("__tfy_layout__{}", name.unraw());
    let copy = quote_spanned!(name.span()=> __copy::<#name>(););
    let in_place = in_place_impls(name);
    let data = data_impl(name, &fields);
    quote! {
        #in_place
        #data

        // Every field must itself be an element type (primitive, bool, record or enum).
        const _: fn() = || {
            fn __field<T: #core::FfiField>() {}
            #(#checks)*
        };
        // Records are plain data, read in place out of .NET memory.
        const _: fn() = || {
            fn __copy<T: ::core::marker::Copy>() {}
            #copy
        };

        // SAFETY: the macro only accepts plain `#[repr(C)]` (no packed / align) and the check
        // above proves every field is `FfiField`, so the layout is C-compatible (and checked
        // against the C# mirror at load). `validate` checks every field in place through raw
        // pointers (never reading an unvalidated field as its type), and the record is always
        // valid exactly when all its fields are.
        unsafe impl #core::FfiField for #name {
            const ALWAYS_VALID: bool = true #(&& <#field_tys as #core::FfiField>::ALWAYS_VALID)*;
            unsafe fn validate(ptr: *const #name) -> #core::RustResult<()> {
                #(
                    // SAFETY: `ptr` is non-null, aligned and readable for the whole record
                    // (caller contract), so each field projection is too.
                    unsafe { <#field_tys as #core::FfiField>::validate(::core::ptr::addr_of!((*ptr).#fields)) }?;
                )*
                ::core::result::Result::Ok(())
            }
        }

        /// By value from .NET as raw bytes: an enum field may hold a value Rust has no variant for.
        impl #core::FfiValue for #name {
            type Ffi = ::core::mem::MaybeUninit<#name>;
            unsafe fn from_ffi(value: ::core::mem::MaybeUninit<#name>) -> #core::RustResult<#name> {
                // SAFETY: `value` holds the record's bytes as .NET passed them (every field
                // initialized); `validate` proves they form a valid record before it is read.
                unsafe {
                    <#name as #core::FfiField>::validate(value.as_ptr())?;
                    ::core::result::Result::Ok(value.assume_init())
                }
            }
        }

        impl #core::IntoFfi for #name {
            type Ffi = #name;
            fn into_ffi(self) -> #name {
                self
            }
        }

        /// `[size_of, offset_of(field)..]`, compared with the C# mirror when .NET loads the library.
        #[doc(hidden)]
        #[no_mangle]
        #[allow(non_snake_case)]
        pub extern "C" fn #layout() -> *const usize {
            static LAYOUT: [usize; #len] = [::core::mem::size_of::<#name>(), #(::core::mem::offset_of!(#name, #fields)),*];
            LAYOUT.as_ptr()
        }

        #[doc(hidden)]
        #[allow(unused_imports, non_snake_case)]
        pub use self::#layout as #alias;
    }
}

pub fn enum_shims(e: &EnumExport) -> TokenStream {
    let core = crate::codegen_meta::core_path();
    let (name, repr) = (&e.name, &e.repr);
    let variants: Vec<&Ident> = e.variants.iter().map(|v| &v.name).collect();
    let values = e
        .variants
        .iter()
        .map(|v| proc_macro2::Literal::i128_unsuffixed(v.value));
    let message = format!("{{}} is not a valid `{}` value", name.unraw());
    let in_place = in_place_impls(name);
    quote! {
        #in_place

        impl #core::FfiData for #name {
            fn encode(&self, out: &mut ::std::vec::Vec<u8>) {
                // SAFETY: a fieldless `#[repr(#repr)]` enum has the layout of `#repr`.
                let value = unsafe { ::core::ptr::from_ref(self).cast::<#repr>().read() };
                #core::FfiData::encode(&value, out);
            }
            fn decode(input: &mut #core::data::DataReader<'_>) -> #core::RustResult<#name> {
                let value = <#repr as #core::FfiData>::decode(input)?;
                // SAFETY: any integer may be passed; it is checked against the variants.
                unsafe { <#name as #core::FfiValue>::from_ffi(value) }
            }
        }

        // The manifest (and so the C# enum) carries these values.
        const _: () = { #(assert!(#name::#variants as #repr == #values);)* };

        /// Validates discriminants coming from .NET: an out-of-range value is an error, not UB.
        impl #core::FfiValue for #name {
            type Ffi = #repr;
            unsafe fn from_ffi(value: #repr) -> #core::RustResult<#name> {
                #(if value == #name::#variants as #repr {
                    return ::core::result::Result::Ok(#name::#variants);
                })*
                ::core::result::Result::Err(#core::RustError::new(::std::format!(#message, value)))
            }
        }

        impl #core::IntoFfi for #name {
            type Ffi = #repr;
            fn into_ffi(self) -> #repr {
                self as #repr
            }
        }

        // SAFETY: a fieldless `#[repr(#repr)]` enum has the layout of `#repr`, and
        // `validate` reads the bytes as that integer and accepts only declared discriminants.
        unsafe impl #core::FfiField for #name {
            const ALWAYS_VALID: bool = false;
            unsafe fn validate(ptr: *const #name) -> #core::RustResult<()> {
                // SAFETY: `ptr` is aligned and readable for `size_of::<#repr>()` initialized
                // bytes (caller contract); any integer value may be read.
                let value = unsafe { ptr.cast::<#repr>().read() };
                // SAFETY: any integer may be passed; it is checked against the variants.
                unsafe { <#name as #core::FfiValue>::from_ffi(value) }.map(::core::mem::drop)
            }
        }
    }
}

pub fn struct_shims(name: &Ident) -> TokenStream {
    let free = free_symbol(name);
    let core = crate::codegen_meta::core_path();
    let alias = format_ident!("__tfy_free__{}", name.unraw());
    quote! {
        // Handles are shared across .NET threads and Tokio workers.
        const _: fn() = || {
            fn assert_shareable<T: ::core::marker::Send + ::core::marker::Sync + 'static>() {}
            assert_shareable::<#name>();
        };

        // SAFETY: an opaque `#[dotnet_export]` struct: every handle .NET holds is
        // `Arc::into_raw(Arc<#name>)` and `#free` releases it with `Arc::from_raw`.
        unsafe impl #core::FfiObject for #name {}

        /// Returned by value: boxed into a new `Arc` exactly like a constructor's result.
        impl #core::IntoFfi for #name {
            type Ffi = *const ::core::ffi::c_void;
            fn into_ffi(self) -> *const ::core::ffi::c_void {
                ::std::sync::Arc::into_raw(::std::sync::Arc::new(self)) as *const ::core::ffi::c_void
            }
        }

        #[doc(hidden)]
        #[no_mangle]
        #[allow(non_snake_case, clippy::missing_safety_doc)]
        pub unsafe extern "C" fn #free(this: *const ::core::ffi::c_void) {
            // SAFETY: `this` came from `Arc::into_raw` in a constructor shim and
            // SafeHandle.ReleaseHandle releases .NET's single reference exactly once.
            // In-flight async calls hold their own clones.
            let this = unsafe { ::std::sync::Arc::from_raw(this as *const #name) };
            #core::panic::guarded_drop(move || drop(this));
        }

        #[doc(hidden)]
        #[allow(unused_imports, non_snake_case)]
        pub use self::#free as #alias;
    }
}

pub fn impl_shims(export: &ImplExport) -> TokenStream {
    export
        .methods
        .iter()
        .map(|m| method_shim(Some(&export.name), m))
        .collect()
}

pub fn function_shim(m: &Method) -> TokenStream {
    method_shim(None, m)
}

/// `ty`: the impl's struct, or `None` for a free function.
fn method_shim(ty: Option<&Ident>, m: &Method) -> TokenStream {
    let core = crate::codegen_meta::core_path();
    let void = quote!(::core::ffi::c_void);
    let symbol = match ty {
        Some(ty) => method_symbol(ty, m),
        None => function_symbol(m),
    };
    let name = &m.name;

    // Per parameter: C-ABI declaration, an owned copy made synchronously in the
    // async shim before it returns (`pre`), and a conversion inside the caught
    // body (`inner`). Conversions are fallible (null / misaligned pointer, bad
    // UTF-8) and surface as a `RustError`, i.e. a `RustFfiException` in .NET.
    //
    // SAFETY (all `FfiElement::borrow` / `borrow_str` / `borrow_strs` below): .NET keeps the
    // memory pinned for the whole synchronous call, and for async calls until the
    // completion callback has run - which `Bridged` only fires after dropping the future.
    // (`borrow_object` / `clone_object`: an object argument is null or `Arc::into_raw` of a
    // live object, which .NET keeps alive with `DangerousAddRef` for the synchronous call;
    // async shims clone it before returning, so the future owns its own reference.)
    // (String arrays are only kept for the call: async shims copy them before returning.)
    // (By-value data arguments are decoded, i.e. copied, before an async shim returns.)
    // Borrows are tied to a local `()` scope (`__scope` in the body, `__copy_scope`
    // in the shim), never to a caller-chosen lifetime, so a method that tried to
    // keep the data (`&'static [u8]`) cannot type-check even if the parser's
    // lifetime check were bypassed. `#[taskferry(blocking)]` bodies may outlive a
    // cancelled task, so their borrowed parameters are copied in the shim too.
    let is_async = m.kind == Kind::Async;
    let to_owned = quote!(::std::borrow::ToOwned::to_owned);
    let mut ffi_params = Vec::new();
    // Callbacks: owned by the shim before anything that can fail (exactly-once release).
    let mut early = Vec::new();
    let mut pre = Vec::new();
    let mut inner = Vec::new();
    let mut args = Vec::new();
    for p in &m.params {
        let n = &p.name;
        args.push(quote!(#n));
        // The C element type, the borrowing function and the conversion to an owned value.
        let element = |e: &Elem, checks: &mut Vec<TokenStream>| {
            let t = e.checked_tokens(checks);
            (
                quote!(<#t as #core::FfiElement>::Raw),
                quote!(<#t as #core::FfiElement>::borrow),
                quote!(<#t as #core::FfiElement>::into_vec),
            )
        };
        let string = || {
            (
                quote!(u8),
                quote!(#core::FfiReadOnlySlice::borrow_str),
                to_owned.clone(),
            )
        };
        let (raw, borrow, own) = match &p.ty {
            Ty::Callback { arg, ret, .. } => {
                let call = format_ident!("__cbcall_{}", n.unraw());
                let release = format_ident!("__cbrelease_{}", n.unraw());
                let (call_ty, cb_ty) = match ret {
                    None => (
                        quote!(#core::callback::CallbackFn),
                        quote!(#core::Callback::<#arg>),
                    ),
                    Some((_, r)) => {
                        inner.push(quote_spanned!(r.span()=>
                            const _: fn() = || {
                                fn __callback_return<T: #core::CallbackReturn>() {}
                                __callback_return::<#r>();
                            };
                        ));
                        (
                            quote!(#core::callback::FuncCallFn),
                            quote!(#core::Func::<#arg, #r>),
                        )
                    }
                };
                ffi_params.push(quote!(#n: *mut #void));
                ffi_params.push(quote!(#call: #call_ty));
                ffi_params.push(quote!(#release: #core::callback::ReleaseFn));
                inner.push(quote_spanned!(arg.span()=>
                    const _: fn() = || {
                        fn __callback_arg<T: #core::CallbackArg>() {}
                        __callback_arg::<#arg>();
                    };
                ));
                early.push(quote! {
                    // SAFETY: .NET passes a GCHandle to the delegate together with the
                    // trampoline generated for this argument (and return) shape and the release
                    // function; ownership moves here, so the delegate is released exactly once.
                    let #n = unsafe { #cb_ty::from_raw(#n, #call, #release) };
                });
                continue;
            }
            Ty::StrSlice | Ty::VecString => {
                ffi_params.push(quote!(#n: #core::FfiReadOnlySlice<#core::FfiReadOnlySlice<u8>>));
                let borrow_strs = quote!(#core::elements::borrow_strs);
                let strings = quote!(::std::vec::Vec<::std::string::String>);
                let strs = format_ident!("__strs_{}", n.unraw());
                let is_slice = matches!(p.ty, Ty::StrSlice);
                if is_async {
                    pre.push(quote! {
                        let #n = unsafe { #borrow_strs(#n, &__copy_scope) }
                            .map(|v| v.into_iter().map(#to_owned).collect::<#strings>());
                    });
                    inner.push(quote!(let #n = #n?;));
                    if is_slice {
                        inner.push(quote! {
                            let #strs: ::std::vec::Vec<&str> = #n.iter().map(::std::string::String::as_str).collect();
                            let #n: &[&str] = &#strs;
                        });
                    }
                } else if is_slice {
                    inner.push(quote! {
                        let #strs = unsafe { #borrow_strs(#n, &__scope) }?;
                        let #n: &[&str] = &#strs;
                    });
                } else {
                    inner.push(quote! {
                        let #n = unsafe { #borrow_strs(#n, &__scope) }?.into_iter().map(#to_owned).collect::<#strings>();
                    });
                }
                continue;
            }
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
            Ty::Named(_, t) => {
                ffi_params.push(quote_spanned!(t.span()=> #n: <#t as #core::FfiValue>::Ffi));
                let value = quote!(unsafe { <#t as #core::FfiValue>::from_ffi(#n) });
                if is_async {
                    pre.push(quote!(let #n = #value;));
                    inner.push(quote!(let #n = #n?;));
                } else {
                    inner.push(quote!(let #n = #value?;));
                }
                continue;
            }
            Ty::Object { ty: t, arc, .. } => {
                ffi_params.push(quote!(#n: *const #void));
                // A new strong reference (`Arc<T>` parameters, and every object argument of
                // an async call, taken before the shim returns), else a scoped borrow.
                let clone = quote_spanned!(t.span()=> #core::memory::clone_object::<#t>(#n));
                if is_async {
                    pre.push(quote!(let #n = unsafe { #clone };));
                    inner.push(quote!(let #n = #n?;));
                } else if *arc {
                    inner.push(quote!(let #n = unsafe { #clone }?;));
                } else {
                    let borrow = quote_spanned!(t.span()=> #core::memory::borrow_object::<#t>);
                    inner.push(quote!(let #n = unsafe { #borrow(&__scope, #n) }?;));
                }
                if is_async && !*arc {
                    inner.push(quote!(let #n: &#t = &#n;));
                }
                continue;
            }
            Ty::Option(o) if matches!(**o, Ty::Object { .. }) => {
                let Ty::Object { ty: t, arc, .. } = &**o else {
                    unreachable!()
                };
                // One pointer, null for `None`; otherwise exactly like an object argument.
                ffi_params.push(quote!(#n: *const #void));
                let clone = quote_spanned!(t.span()=> #core::memory::clone_object::<#t>(#n));
                let clone = quote! {
                    (!#n.is_null()).then(|| unsafe { #clone }).transpose()
                };
                if is_async {
                    pre.push(quote!(let #n = #clone;));
                    inner.push(quote!(let #n = #n?;));
                    if !*arc {
                        inner.push(quote!(let #n: ::core::option::Option<&#t> = #n.as_deref();));
                    }
                } else if *arc {
                    inner.push(quote!(let #n = #clone?;));
                } else {
                    let borrow = quote_spanned!(t.span()=> #core::memory::borrow_object::<#t>);
                    inner.push(quote! {
                        let #n = (!#n.is_null()).then(|| unsafe { #borrow(&__scope, #n) }).transpose()?;
                    });
                }
                continue;
            }
            Ty::Option(t) => {
                let some = format_ident!("__some_{}", n.unraw());
                ffi_params.push(quote!(#some: u8));
                let (raw, borrow, own) = match &**t {
                    Ty::Vec(e) => element(e, &mut inner),
                    Ty::String => string(),
                    value => {
                        let t = value.value_tokens();
                        ffi_params.push(quote!(#n: <#t as #core::FfiValue>::Ffi));
                        let value = quote! {
                            (#some != 0).then(|| unsafe { <#t as #core::FfiValue>::from_ffi(#n) }).transpose()
                        };
                        if is_async {
                            pre.push(quote!(let #n = #value;));
                            inner.push(quote!(let #n = #n?;));
                        } else {
                            inner.push(quote!(let #n = #value?;));
                        }
                        continue;
                    }
                };
                ffi_params.push(quote!(#n: #core::FfiReadOnlySlice<#raw>));
                // Owned payloads: copied before an async shim returns, else inside the body.
                let copy = |scope: TokenStream| {
                    quote! {
                        if #some != 0 {
                            unsafe { #borrow(#n, &#scope) }.map(|v| ::core::option::Option::Some(#own(v)))
                        } else {
                            ::core::result::Result::Ok(::core::option::Option::None)
                        }
                    }
                };
                if is_async {
                    let c = copy(quote!(__copy_scope));
                    pre.push(quote!(let #n = #c;));
                    inner.push(quote!(let #n = #n?;));
                } else {
                    let c = copy(quote!(__scope));
                    inner.push(quote!(let #n = #c?;));
                }
                continue;
            }
            Ty::Slice(e) | Ty::Vec(e) => element(e, &mut inner),
            Ty::Str | Ty::String => string(),
            Ty::Unit | Ty::Handle => unreachable!("rejected by the parser"),
        };
        // `FfiElement::borrow` yields a `SliceParam` (borrowed, or a copy of misaligned or
        // encoded input): `into_vec` owns it, `&*` views it as `&[T]`.
        ffi_params.push(quote!(#n: #core::FfiReadOnlySlice<#raw>));
        let owned = matches!(p.ty, Ty::Vec(_) | Ty::String);
        if is_async && (owned || m.blocking) {
            pre.push(quote!(let #n = unsafe { #borrow(#n, &__copy_scope) }.map(#own);));
            inner.push(quote!(let #n = #n?;));
            if !owned {
                inner.push(quote!(let #n = &*#n;));
            }
        } else if owned {
            inner.push(quote!(let #n = #own(unsafe { #borrow(#n, &__scope) }?);));
        } else {
            inner.push(quote!(let #n = unsafe { #borrow(#n, &__scope) }?;));
            inner.push(quote!(let #n = &*#n;));
        }
    }

    let this_param = m.has_self.then(|| quote!(__this: *const #void,));
    let call = match (ty, m.has_self) {
        (Some(ty), true) if m.arc_self => quote!(#ty::#name(__this, #(#args),*)),
        (Some(ty), true) => quote!(#ty::#name(&*__this, #(#args),*)),
        (Some(ty), false) => quote!(#ty::#name(#(#args),*)),
        (None, _) => quote!(#name(#(#args),*)),
    };
    let call = if m.kind == Kind::Async {
        quote!(#call.await)
    } else {
        call
    };

    // `r_ty` is the Rust success type; its `IntoFfi::Ffi` is what crosses the boundary.
    let ret_syn = &m.ret_syn;
    let (r_ty, result) = match m.kind {
        Kind::Ctor => {
            let into_handle =
                quote!(::std::sync::Arc::into_raw(::std::sync::Arc::new(v)) as *const #void);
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
    let this_borrow = (m.has_self && !is_async).then(|| {
        if m.arc_self {
            quote! {
                // SAFETY: .NET holds a SafeHandle reference (DangerousAddRef) for the
                // duration of this synchronous call, so the Arc allocation is alive. The
                // method gets its own strong count, which keeps the object alive for as
                // long as it (e.g. a returned stream) holds it, independent of the handle.
                let __this = unsafe {
                    ::std::sync::Arc::increment_strong_count(__this as *const #ty);
                    ::std::sync::Arc::from_raw(__this as *const #ty)
                };
            }
        } else {
            quote! {
                // SAFETY: .NET holds a SafeHandle reference (DangerousAddRef) for the
                // duration of this synchronous call, so the Arc allocation is alive.
                // `borrow_handle` ties the borrow to `__scope`, so nothing returned from
                // the call (e.g. a stream) can keep borrowing the object.
                let __this = unsafe { #core::memory::borrow_handle::<#ty>(&__scope, __this) };
            }
        }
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
    let alias = match ty {
        Some(ty) => format_ident!("__tfy_{}__{}", ty.unraw(), m.name.unraw()),
        None => format_ident!("__tfy_fn__{}", m.name.unraw()),
    };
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
        let this_clone = m.has_self.then(|| {
            quote! {
                // SAFETY: .NET holds a SafeHandle reference for the duration of this
                // synchronous shim, so the Arc is alive; taking our own strong count
                // here keeps the state alive until the Tokio task finishes even if
                // .NET disposes the handle right after this call returns.
                let __this = unsafe {
                    ::std::sync::Arc::increment_strong_count(__this as *const #ty);
                    ::std::sync::Arc::from_raw(__this as *const #ty)
                };
            }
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
                #(#early)*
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
                #(#early)*
                let __outcome = #core::panic::catch_sync::<#r_ty, _>(|| { #body });
                // SAFETY: `__out` points to caller stack storage for one outcome.
                unsafe { __out.write(__outcome) };
            }
        }
    };
    quote!(#shim #alias)
}
