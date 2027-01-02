//! Parses `#[dotnet_export]` items into a small, purely syntactic model.
//!
//! The macro cannot see other items, so a plain path type it does not know (`Point`)
//! is taken to be a `#[dotnet_export]` record or enum (`Ty::Named`); the generated shim
//! then requires `FfiValue` / `FfiField` of it, which only those exports implement.

use proc_macro2::Span;
use quote::ToTokens;
use syn::ext::IdentExt;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{
    parse_quote_spanned, Attribute, Error, Expr, ExprLit, ExprUnary, Fields, FnArg,
    GenericArgument, Ident, ImplItem, ImplItemFn, ItemEnum, ItemFn, ItemImpl, ItemStruct, Lit,
    LitStr, Meta, Pat, PathArguments, PathSegment, ReceiverKind, Result, ReturnType, Safety,
    Signature, Token, Type, TypeGroup, TypeParamBound, TypeParen, TypeReference, UnOp, Visibility,
};

const PRIMITIVES: &[&str] = &[
    "u8", "i8", "u16", "i16", "u32", "i32", "u64", "i64", "usize", "isize", "f32", "f64",
];

/// Integer representations a C# enum can have (C# enums cannot be `nint` / `nuint`).
const ENUM_REPRS: &[&str] = &["u8", "i8", "u16", "i16", "u32", "i32", "u64", "i64"];

/// `#[dotnet_export(..)]` arguments.
#[derive(Default)]
pub struct ExportArgs {
    /// Native library .NET loads for the item (structs, records, enums, functions).
    pub library: Option<LitStr>,
    /// C# namespace of the generated type (structs, records, enums, functions).
    pub namespace: Option<LitStr>,
    /// C# static class holding a free function.
    pub class: Option<LitStr>,
    /// `data`: a struct copied to and from a C# record instead of an object.
    pub data: Option<Span>,
    /// `mutable` (opaque structs): the object lives behind a lock, so methods may take `&mut self`.
    pub mutable: Option<Span>,
}

/// Slice / `Vec` element: a primitive or a `#[dotnet_export]` record.
#[derive(Clone)]
pub enum Elem {
    Prim(String),
    Named(String, Box<Type>),
}

impl Elem {
    pub fn schema(&self) -> String {
        match self {
            Elem::Prim(p) | Elem::Named(p, _) => p.clone(),
        }
    }
}

#[derive(Clone)]
pub enum Ty {
    Prim(String),
    Bool,
    Unit,
    /// `&str` (borrowed from .NET-pinned UTF-8)
    Str,
    String,
    /// `&[T]` (borrowed from .NET-pinned memory)
    Slice(Elem),
    /// `Vec<T>`; as a return type also `Vec<Arc<T>>` of an exported object (`Elem::Named` of
    /// the object's name and `Arc<T>`).
    Vec(Elem),
    /// `Vec<String>`
    VecString,
    /// `&[&str]` (borrowed from .NET-owned UTF-8 for the call)
    StrSlice,
    /// `Callback<A>`: a .NET delegate. `args` is empty for `Callback<()>`, else the
    /// argument(s) (`A`, or the elements of a 2- or 3-tuple `A`); `arg` is `A` as written.
    /// `Func<A, R>` is the same with `ret`: `R` parsed (`Ty::Unit` for `()`) and as written;
    /// `AsyncFunc<A, R>` also sets `awaited`.
    Callback {
        args: Vec<Ty>,
        arg: Box<Type>,
        ret: Option<(Box<Ty>, Box<Type>)>,
        awaited: bool,
    },
    Handle,
    /// `&T` / `Arc<T>` of a `#[dotnet_export]` opaque struct (a parameter). `ty` is `T`
    /// (`Self` resolved to the struct); `arc`: the callee takes its own strong reference.
    Object {
        name: String,
        ty: Box<Type>,
        arc: bool,
    },
    /// `Vec<Arc<T>>` (`owned`) / `&[Arc<T>]` of a `#[dotnet_export]` opaque struct (a
    /// parameter); `ty` is `T`. The shim takes a strong reference to each before the call.
    Objects {
        name: String,
        ty: Box<Type>,
        owned: bool,
    },
    /// A `#[dotnet_export]` record or enum, passed by value; as a return type also an opaque
    /// struct (`T` or `Arc<T>`), which the macro cannot tell apart (the C# generator can).
    Named(String, Box<Type>),
    /// `Option<T>` of a primitive, bool, `String`, `Vec<T>` or named type; as a parameter
    /// also of `&str` / `&[T]` (`Ty::Str` / `Ty::Slice`), of an object (`Option<&T>` /
    /// `Option<Arc<T>>`, `Ty::Object`), of `Vec<Arc<T>>` (`Ty::Objects`) or of a callback
    /// (`Ty::Callback`).
    Option(Box<Ty>),
}

impl Ty {
    /// Type name used in the JSON schema.
    pub fn schema(&self) -> String {
        match self {
            Ty::Prim(p) => p.clone(),
            Ty::Bool => "bool".into(),
            Ty::Unit => "unit".into(),
            Ty::Str => "str".into(),
            Ty::String => "string".into(),
            Ty::Slice(e) => format!("slice<{}>", e.schema()),
            Ty::Vec(e) => format!("vec<{}>", e.schema()),
            Ty::VecString => "vec<string>".into(),
            Ty::StrSlice => "slice<str>".into(),
            Ty::Callback {
                args, ret, awaited, ..
            } => {
                let args = match args.is_empty() {
                    true => "unit".to_owned(),
                    false => args.iter().map(Ty::schema).collect::<Vec<_>>().join(","),
                };
                match (ret, awaited) {
                    (None, _) => format!("callback<{args}>"),
                    (Some((r, _)), false) => format!("func<{args}->{}>", r.schema()),
                    (Some((r, _)), true) => format!("asyncfunc<{args}->{}>", r.schema()),
                }
            }
            Ty::Handle => "self".into(),
            Ty::Object { name, .. } => format!("ref<{name}>"),
            Ty::Objects { name, owned, .. } => {
                format!("{}<ref<{name}>>", if *owned { "vec" } else { "slice" })
            }
            Ty::Named(n, _) => n.clone(),
            Ty::Option(t) => format!("option<{}>", t.schema()),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Ctor,
    Sync,
    Async,
    Stream,
}

pub struct Param {
    pub name: Ident,
    pub ty: Ty,
}

pub struct Method {
    pub name: Ident,
    pub kind: Kind,
    pub has_self: bool,
    /// `self: Arc<Self>`: the method receives its own strong reference.
    pub arc_self: bool,
    /// `&mut self` (its span): needs a `#[dotnet_export(mutable)]` struct.
    pub mut_self: Option<Span>,
    pub params: Vec<Param>,
    pub ret: Ty,
    /// The success type as written (inner `T` of `RustResult<T>` / stream item).
    pub ret_syn: Type,
    /// Whether the method (or stream item) is a `Result`.
    pub fallible: bool,
    /// `#[taskferry(blocking)]`: run the async body on Tokio's blocking pool.
    pub blocking: bool,
    pub doc: String,
}

pub struct StructExport {
    pub name: Ident,
    pub doc: String,
}

pub struct Field {
    pub name: Ident,
    pub ty: Elem,
    pub span: Span,
    pub doc: String,
}

/// `#[repr(C)]` plain-data struct passed by value.
pub struct RecordExport {
    pub name: Ident,
    pub fields: Vec<Field>,
    pub doc: String,
}

pub struct DataField {
    pub name: Ident,
    pub ty: Type,
    /// The field's type in the manifest, e.g. `option<vec<string>>`.
    pub schema: String,
    pub doc: String,
}

// What bindings are generated from. Starts with the kind, because the same fields cross by value in a
// record and through a buffer in a data struct.

impl RecordExport {
    /// `record|`, then `name:type` of every field.
    pub fn schema(&self) -> String {
        fields_schema(
            "record",
            self.fields.iter().map(|f| (&f.name, f.ty.schema())),
        )
    }
}

impl DataExport {
    /// `data|`, then `name:type` of every field.
    pub fn schema(&self) -> String {
        fields_schema(
            "data",
            self.fields.iter().map(|f| (&f.name, f.schema.clone())),
        )
    }
}

impl EnumExport {
    /// `enum|`, the integer type, then `name=value` of every variant.
    pub fn schema(&self) -> String {
        self.variants
            .iter()
            .fold(format!("enum|{}", self.repr), |schema, v| {
                format!("{schema},{}={}", v.name.unraw(), v.value)
            })
    }
}

fn fields_schema<'a>(kind: &str, fields: impl Iterator<Item = (&'a Ident, String)>) -> String {
    let fields: Vec<String> = fields
        .map(|(name, ty)| format!("{}:{ty}", name.unraw()))
        .collect();
    format!("{kind}|{}", fields.join(","))
}

/// `#[dotnet_export(data)]` struct, copied by value.
pub struct DataExport {
    pub name: Ident,
    pub fields: Vec<DataField>,
    pub doc: String,
}

pub struct Variant {
    pub name: Ident,
    pub value: i128,
    pub doc: String,
}

/// Fieldless enum with an explicit integer `#[repr]`.
pub struct EnumExport {
    pub name: Ident,
    pub repr: Ident,
    pub variants: Vec<Variant>,
    pub doc: String,
}

pub struct ImplExport {
    /// The struct's name (last path segment): symbols and the manifest use it.
    pub name: Ident,
    /// The struct as the impl block names it (`Engine`, `engine::Engine`, `super::Engine`);
    /// the shims, generated next to the block, name it the same way.
    pub self_ty: Type,
    pub methods: Vec<Method>,
}

// ---------------------------------------------------------------- helper attributes

/// `#[taskferry(..)]` options on a method or function.
#[derive(Default)]
pub struct Helpers {
    pub skip: bool,
    pub blocking: Option<Span>,
}

pub fn helpers(attrs: &[Attribute]) -> Result<Helpers> {
    let mut h = Helpers::default();
    for attr in attrs.iter().filter(|a| a.path().is_ident("taskferry")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("skip") {
                h.skip = true;
            } else if meta.path.is_ident("blocking") {
                h.blocking = Some(meta.path.span());
            } else {
                return Err(
                    meta.error("unknown #[taskferry(..)] option; expected `skip` or `blocking`")
                );
            }
            Ok(())
        })?;
    }
    Ok(h)
}

/// Removes `#[taskferry(..)]` helper attributes, which rustc itself does not know.
pub fn strip_helpers(attrs: &mut Vec<Attribute>) {
    attrs.retain(|a| !a.path().is_ident("taskferry"));
}

fn no_helpers(attrs: &[Attribute], what: &str) -> Result<()> {
    match attrs.iter().find(|a| a.path().is_ident("taskferry")) {
        Some(a) => Err(Error::new_spanned(
            a,
            format!("#[taskferry(..)] does not apply to {what}"),
        )),
        None => Ok(()),
    }
}

/// Whether `meta` is `cfg(..)`, or a `cfg_attr(..)` that can expand to one.
fn is_cfg(meta: &Meta) -> bool {
    meta.path().is_ident("cfg")
        || meta.path().is_ident("cfg_attr")
            && meta
                .require_list()
                .and_then(|l| l.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated))
                .is_ok_and(|attrs| attrs.iter().skip(1).any(is_cfg))
}

/// The macro sees `#[cfg]` inside an item before rustc applies it, so the shim and the
/// manifest would name a method / field / variant / parameter that may not be compiled.
fn no_cfg(attrs: &[Attribute], what: &str) -> Result<()> {
    match attrs.iter().find(|a| is_cfg(&a.meta)) {
        Some(a) => Err(Error::new_spanned(
            a,
            format!("`#[cfg]` is not supported on {what} of an exported item; put it on a separate `#[dotnet_export]` item or impl block"),
        )),
        None => Ok(()),
    }
}

// ---------------------------------------------------------------- items

/// `#[repr(..)]` items, flattened (`#[repr(C, align(8))]` -> `C`, `align`).
fn reprs(attrs: &[Attribute]) -> Result<Vec<(String, Span)>> {
    let mut out = Vec::new();
    for attr in attrs.iter().filter(|a| a.path().is_ident("repr")) {
        for meta in attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)? {
            let name = meta
                .path()
                .get_ident()
                .map(ToString::to_string)
                .unwrap_or_default();
            out.push((name, meta.span()));
        }
    }
    Ok(out)
}

/// `#[repr(C)]` structs are records (plain data by value); all others are opaque handles.
pub fn is_record(item: &ItemStruct) -> Result<bool> {
    let reprs = reprs(&item.attrs)?;
    if !reprs.iter().any(|(r, _)| r == "C") {
        return Ok(false);
    }
    if let Some((_, span)) = reprs.iter().find(|(r, _)| r != "C") {
        return Err(Error::new(
            *span,
            "#[dotnet_export] records must be plain #[repr(C)] (no packed / align): the C# mirror uses natural C layout",
        ));
    }
    Ok(true)
}

pub fn parse_struct(item: &ItemStruct) -> Result<StructExport> {
    no_helpers(&item.attrs, "structs")?;
    if !item.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &item.generics,
            "#[dotnet_export] structs cannot be generic",
        ));
    }
    Ok(StructExport {
        name: item.ident.clone(),
        doc: doc(&item.attrs),
    })
}

pub fn parse_record(item: &ItemStruct) -> Result<RecordExport> {
    no_helpers(&item.attrs, "structs")?;
    if !item.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &item.generics,
            "#[dotnet_export] records cannot be generic",
        ));
    }
    let Fields::Named(named) = &item.fields else {
        return Err(Error::new_spanned(
            &item.ident,
            "#[dotnet_export] #[repr(C)] records need named fields (`struct Point { x: f64, y: f64 }`)",
        ));
    };
    let mut fields = Vec::new();
    for f in &named.named {
        no_cfg(&f.attrs, "a field")?;
        let ty = &f.ty;
        let elem = elem_ty(ty).ok_or_else(|| {
            Error::new_spanned(ty, "record fields must be integer / float primitives, bool or #[dotnet_export] records / enums")
        })?;
        fields.push(Field {
            name: f.ident.clone().expect("named field"),
            ty: elem,
            span: ty.span(),
            doc: doc(&f.attrs),
        });
    }
    if fields.is_empty() {
        return Err(Error::new_spanned(
            &item.ident,
            "#[dotnet_export] records need at least one field",
        ));
    }
    Ok(RecordExport {
        name: item.ident.clone(),
        fields,
        doc: doc(&item.attrs),
    })
}

pub fn parse_data(item: &ItemStruct) -> Result<DataExport> {
    no_helpers(&item.attrs, "structs")?;
    if !item.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &item.generics,
            "#[dotnet_export(data)] structs cannot be generic",
        ));
    }
    if let Some((_, span)) = reprs(&item.attrs)?.first() {
        return Err(Error::new(
            *span,
            "#[dotnet_export(data)] structs are copied field by field: remove #[repr(..)], or remove `data` to pass a #[repr(C)] record as is",
        ));
    }
    let Fields::Named(named) = &item.fields else {
        return Err(Error::new_spanned(
            &item.ident,
            "#[dotnet_export(data)] structs need named fields",
        ));
    };
    let fields = named
        .named
        .iter()
        .map(|f| {
            no_helpers(&f.attrs, "fields")?;
            no_cfg(&f.attrs, "a field")?;
            Ok(DataField {
                name: f.ident.clone().expect("named field"),
                ty: f.ty.clone(),
                schema: data_schema(&f.ty)?,
                doc: doc(&f.attrs),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if fields.is_empty() {
        return Err(Error::new_spanned(
            &item.ident,
            "#[dotnet_export(data)] structs need at least one field",
        ));
    }
    Ok(DataExport {
        name: item.ident.clone(),
        fields,
        doc: doc(&item.attrs),
    })
}

/// Manifest type of a data field. Whether a named type is data is checked by `FfiData`.
fn data_schema(ty: &Type) -> Result<String> {
    let unsupported = || {
        Error::new_spanned(
            ty,
            "unsupported field type (expected a primitive, bool, String, a #[dotnet_export(data)] struct, a #[dotnet_export] record / enum, or Option / Vec / HashMap / BTreeMap of those)",
        )
    };
    if let Some(p) = prim(ty) {
        return Ok(p);
    }
    let seg = last_segment(ty).ok_or_else(unsupported)?;
    let args: Vec<&Type> = match &seg.arguments {
        PathArguments::AngleBracketed(a) => a
            .args
            .iter()
            .filter_map(|a| match a {
                GenericArgument::Type(t) => Some(t),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    match (seg.ident.to_string().as_str(), args.as_slice()) {
        ("bool", []) => Ok("bool".into()),
        ("String", []) => Ok("string".into()),
        ("Option", [t]) => match data_schema(t)? {
            inner if inner.starts_with("option<") => Err(Error::new_spanned(
                ty,
                "`Option<Option<T>>` has no C# type: `null` cannot tell the two apart",
            )),
            inner => Ok(format!("option<{inner}>")),
        },
        ("Vec", [t]) => Ok(format!("vec<{}>", data_schema(t)?)),
        ("HashMap" | "BTreeMap", [k, v, ..]) => {
            let key = data_schema(k)?;
            if key.contains('<') {
                return Err(Error::new_spanned(
                    k,
                    "map keys must be String, a primitive, or a #[dotnet_export] type",
                ));
            }
            Ok(format!("map<{key},{}>", data_schema(v)?))
        }
        _ => named(ty).ok_or_else(unsupported),
    }
}

pub fn parse_enum(item: &ItemEnum) -> Result<EnumExport> {
    no_helpers(&item.attrs, "enums")?;
    if !item.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &item.generics,
            "#[dotnet_export] enums cannot be generic",
        ));
    }
    let reprs = reprs(&item.attrs)?;
    let repr = match &reprs[..] {
        [(r, span)] if ENUM_REPRS.contains(&r.as_str()) => Ident::new(r, *span),
        _ => {
            return Err(Error::new_spanned(
                &item.ident,
                "#[dotnet_export] enums need an explicit integer representation such as #[repr(i32)] or #[repr(u8)] (one of u8, i8, u16, i16, u32, i32, u64, i64): it fixes the C# enum's underlying type",
            ))
        }
    };
    let mut variants = Vec::new();
    let mut next: i128 = 0;
    for v in &item.variants {
        no_cfg(&v.attrs, "a variant")?;
        if !matches!(v.fields, Fields::Unit) {
            return Err(Error::new_spanned(
                v,
                "#[dotnet_export] enums must be fieldless (C-like)",
            ));
        }
        let value = match &v.discriminant {
            None => next,
            Some((_, expr)) => int_literal(expr).ok_or_else(|| {
                Error::new_spanned(expr, "enum discriminants must be integer literals (the value is copied into the C# enum)")
            })?,
        };
        next = value + 1;
        variants.push(Variant {
            name: v.ident.clone(),
            value,
            doc: doc(&v.attrs),
        });
    }
    if variants.is_empty() {
        return Err(Error::new_spanned(
            &item.ident,
            "#[dotnet_export] enums need at least one variant",
        ));
    }
    Ok(EnumExport {
        name: item.ident.clone(),
        repr,
        variants,
        doc: doc(&item.attrs),
    })
}

fn int_literal(expr: &Expr) -> Option<i128> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Int(i), ..
        }) => i.base10_parse().ok(),
        Expr::Unary(ExprUnary {
            op: UnOp::Neg(_),
            expr,
            ..
        }) => int_literal(expr).map(|v| -v),
        Expr::Group(g) => int_literal(&g.expr),
        Expr::Paren(p) => int_literal(&p.expr),
        _ => None,
    }
}

/// The helper attributes of a method that is exported: `pub` without `#[taskferry(skip)]`.
/// `None` for the other methods of the impl block.
pub fn exported(f: &ImplItemFn) -> Result<Option<Helpers>> {
    let h = helpers(&f.attrs)?;
    Ok((matches!(f.vis, Visibility::Public(_)) && !h.skip).then_some(h))
}

pub fn parse_impl(item: &ItemImpl) -> Result<ImplExport> {
    if item.trait_.is_some() || !item.generics.params.is_empty() {
        return Err(Error::new_spanned(
            item,
            "#[dotnet_export] needs a non-generic inherent impl",
        ));
    }
    let self_ty = strip(&item.self_ty);
    let name = match last_segment(self_ty) {
        Some(seg) if seg.arguments.is_none() => &seg.ident,
        _ => return Err(Error::new_spanned(&item.self_ty, "unsupported impl target")),
    };
    let this = SelfTy { name, ty: self_ty };
    let mut methods = Vec::new();
    for it in &item.items {
        if let ImplItem::Fn(f) = it {
            if let Some(h) = exported(f)? {
                no_cfg(&f.attrs, "a method")?;
                methods.push(parse_sig(&f.sig, &f.attrs, h, Some(this))?);
            }
        }
    }
    Ok(ImplExport {
        name: name.clone(),
        self_ty: self_ty.clone(),
        methods,
    })
}

/// A module-level `#[dotnet_export] fn`, bound as a static C# method.
pub fn parse_fn(item: &ItemFn) -> Result<Method> {
    let h = helpers(&item.attrs)?;
    if h.skip {
        return Err(Error::new_spanned(
            &item.sig.ident,
            "`#[taskferry(skip)]` on a free function: remove #[dotnet_export] instead",
        ));
    }
    parse_sig(&item.sig, &item.attrs, h, None)
}

/// The struct of an impl block: its name, and the type as the block names it (a path).
#[derive(Clone, Copy)]
struct SelfTy<'a> {
    name: &'a Ident,
    ty: &'a Type,
}

/// `this`: the impl's struct (None for a free function).
fn parse_sig(
    sig: &Signature,
    attrs: &[Attribute],
    h: Helpers,
    this: Option<SelfTy>,
) -> Result<Method> {
    if let Safety::Unsafe(unsafety) = &sig.safety {
        return Err(Error::new_spanned(
            unsafety,
            "exported functions cannot be `unsafe`: .NET would call them as ordinary safe methods; export a safe function that upholds the contract",
        ));
    }
    let self_name = this.map(|t| t.name);
    if !sig.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &sig.generics,
            "exported methods cannot be generic (including lifetime parameters: borrowed parameters must use elided lifetimes)",
        ));
    }

    let mut has_self = false;
    let mut arc_self = false;
    let mut mut_self = None;
    let mut params = Vec::new();
    for arg in &sig.inputs {
        match arg {
            FnArg::Receiver(r) => {
                no_cfg(&r.attrs, "a parameter")?;
                if self_name.is_none() {
                    return Err(Error::new_spanned(r, "free functions cannot take `self`"));
                }
                match &r.kind {
                    ReceiverKind::Typed(_, ty) if is_arc_self(ty, self_name) => arc_self = true,
                    ReceiverKind::Reference(_, lifetime, mutability) => {
                        if mutability.is_some() {
                            mut_self = Some(r.span());
                        }
                        if let Some(lt) = lifetime {
                            return Err(Error::new_spanned(
                                lt,
                                "`self` must be borrowed with an elided lifetime (`&self`): .NET may release the object right after the call",
                            ));
                        }
                    }
                    _ => {
                        return Err(Error::new_spanned(
                            r,
                            "exported methods must take `&self`, `&mut self` (on a `#[dotnet_export(mutable)]` struct) or `self: Arc<Self>`",
                        ));
                    }
                }
                has_self = true;
            }
            FnArg::Typed(p) => {
                no_cfg(&p.attrs, "a parameter")?;
                let Pat::Ident(id) = &*p.pat else {
                    return Err(Error::new_spanned(
                        &p.pat,
                        "parameters must be plain identifiers",
                    ));
                };
                if id.ident.to_string().starts_with("__") {
                    return Err(Error::new_spanned(
                        &id.ident,
                        "parameter names starting with `__` are reserved for the generated shim",
                    ));
                }
                params.push(Param {
                    name: id.ident.clone(),
                    ty: param_ty(&p.ty, this)?,
                });
            }
        }
    }

    let output = match &sig.output {
        ReturnType::Default => None,
        ReturnType::Type(_, t) => Some(&**t),
    };
    if let Some(t) = output.filter(|t| last_segment(t).is_some_and(|s| s.ident == "Blocking")) {
        return Err(Error::new_spanned(
            t,
            "`-> Blocking<..>` was replaced by the `#[taskferry(blocking)]` attribute: put it on the `async fn` and return the inner type",
        ));
    }
    let (mut kind, out) = match output {
        None => (Kind::Sync, None),
        Some(t) => match stream_item(t) {
            Some(item) => (Kind::Stream, Some(item)),
            None => (Kind::Sync, Some(t)),
        },
    };
    let (fallible, inner) = match out.map(|t| (result_inner(t), t)) {
        None => (false, None),
        Some((Some(inner), _)) => (true, Some(inner)),
        Some((None, t)) => (false, Some(t)),
    };
    // Without a `$t:ty` group or parentheses around it: the shim names this type.
    let inner = inner.map(|t| match this {
        Some(this) => subst_self(strip(t), this.ty),
        None => strip(t).clone(),
    });
    let inner = inner.as_ref();
    let ret = match inner {
        None => Ty::Unit,
        Some(t) => ret_ty(t, self_name)?,
    };
    let ret_syn = inner.cloned().unwrap_or_else(|| syn::parse_quote!(()));

    if sig.asyncness.is_some() {
        if kind == Kind::Stream {
            return Err(Error::new_spanned(
                sig,
                "stream methods must not be `async fn`",
            ));
        }
        kind = Kind::Async;
    }
    if let Some(span) = h.blocking {
        if kind != Kind::Async {
            return Err(Error::new(
                span,
                "`#[taskferry(blocking)]` only applies to `async fn` methods",
            ));
        }
    }
    let mut ret = ret;
    if let (Ty::Handle, Some(SelfTy { name, ty })) = (&ret, this) {
        if !has_self && kind == Kind::Sync {
            kind = Kind::Ctor;
        } else {
            // Async constructors and methods returning a new object of their own type:
            // an ordinary object return.
            ret = Ty::Named(name.unraw().to_string(), Box::new(ty.clone()));
        }
    }
    if kind == Kind::Stream {
        if !fallible {
            return Err(Error::new_spanned(
                &sig.output,
                "stream items must be `RustResult<T>`",
            ));
        }
        if params.iter().any(|p| {
            let ty = match &p.ty {
                Ty::Option(t) => t,
                t => t,
            };
            matches!(
                ty,
                Ty::Slice(_)
                    | Ty::Str
                    | Ty::StrSlice
                    | Ty::Object { arc: false, .. }
                    | Ty::Objects { owned: false, .. }
            )
        }) {
            return Err(Error::new_spanned(
                &sig.inputs,
                "stream methods outlive the call: take `String` / `Vec<T>` / `Vec<String>` / `Arc<T>` / `Vec<Arc<T>>` instead of borrowed parameters",
            ));
        }
    }

    Ok(Method {
        name: sig.ident.clone(),
        kind,
        has_self,
        arc_self,
        mut_self,
        params,
        ret,
        ret_syn,
        fallible,
        blocking: h.blocking.is_some(),
        doc: doc(attrs),
    })
}

/// `Arc<Self>` / `Arc<Struct>` (any path ending in `Arc`).
fn is_arc_self(ty: &Type, self_name: Option<&Ident>) -> bool {
    last_segment(ty)
        .filter(|s| s.ident == "Arc")
        .and_then(first_type_arg)
        .is_some_and(|t| is_self(t, self_name))
}

fn is_self(ty: &Type, self_name: Option<&Ident>) -> bool {
    last_segment(ty).is_some_and(|s| s.ident == "Self" || self_name.is_some_and(|n| s.ident == *n))
}

/// `ty` without the wrappers that mean nothing: the invisible group around a `macro_rules!`
/// `$t:ty` fragment, and parentheses.
fn strip(ty: &Type) -> &Type {
    match ty {
        Type::Group(g) => strip(&g.elem),
        Type::Paren(p) => strip(&p.elem),
        _ => ty,
    }
}

fn last_segment(ty: &Type) -> Option<&PathSegment> {
    match strip(ty) {
        Type::Path(p) if p.qself.is_none() => p.path.segments.last(),
        _ => None,
    }
}

fn first_type_arg(seg: &PathSegment) -> Option<&Type> {
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return None;
    };
    args.args.iter().find_map(|a| match a {
        GenericArgument::Type(t) => Some(t),
        _ => None,
    })
}

fn prim(ty: &Type) -> Option<String> {
    let seg = last_segment(ty)?;
    let name = seg.ident.to_string();
    (seg.arguments.is_none() && PRIMITIVES.contains(&name.as_str())).then_some(name)
}

/// Names that are never user records / enums.
const NOT_NAMED: &[&str] = &[
    "bool",
    "str",
    "String",
    "Vec",
    "Option",
    "Self",
    "Box",
    "Arc",
    "Rc",
    "Result",
    "RustResult",
];

/// `Callback<..>` / `Func<..>` / `AsyncFunc<..>`: the callback types only with generic
/// arguments, so a user `#[dotnet_export]` record or enum may be named like them.
fn callback_segment(ty: &Type) -> Option<&PathSegment> {
    last_segment(ty).filter(|s| {
        (s.ident == "Callback" || s.ident == "Func" || s.ident == "AsyncFunc")
            && matches!(s.arguments, PathArguments::AngleBracketed(_))
    })
}

/// A plain path type without generic arguments that may be a `#[dotnet_export]` record / enum.
fn named(ty: &Type) -> Option<String> {
    let seg = last_segment(ty)?;
    let name = seg.ident.to_string();
    (seg.arguments.is_none()
        && !NOT_NAMED.contains(&name.as_str())
        && !PRIMITIVES.contains(&name.as_str()))
    .then(|| syn::ext::IdentExt::unraw(&seg.ident).to_string())
}

/// Slice / `Vec` / record-field element. `bool` crosses as one byte; .NET values other than
/// 0 / 1 are rejected by `FfiField`.
fn elem_ty(ty: &Type) -> Option<Elem> {
    if let Some(p) = prim(ty) {
        return Some(Elem::Prim(p));
    }
    if last_segment(ty).is_some_and(|s| s.ident == "bool" && s.arguments.is_none()) {
        return Some(Elem::Prim("bool".into()));
    }
    named(ty).map(|n| Elem::Named(n, Box::new(ty.clone())))
}

/// Types valid both as owned parameters and as return values.
fn owned_ty(ty: &Type) -> Result<Option<Ty>> {
    if let Some(p) = prim(ty) {
        return Ok(Some(Ty::Prim(p)));
    }
    if let Some(e) = object_vec(ty) {
        return Ok(Some(Ty::Vec(e)));
    }
    let Some(seg) = last_segment(ty) else {
        return Ok(None);
    };
    let arg = first_type_arg(seg);
    Ok(match (seg.ident.to_string().as_str(), arg) {
        ("bool", None) => Some(Ty::Bool),
        ("String", None) => Some(Ty::String),
        // `Arc<T>` of an exported object (a return value; parameters are handled by `param_ty`).
        ("Arc", Some(t)) => named(t).map(|n| Ty::Named(n, Box::new(ty.clone()))),
        ("Vec", Some(e)) if last_segment(e).is_some_and(|s| s.ident == "String") => {
            Some(Ty::VecString)
        }
        ("Vec", Some(e)) => {
            match elem_ty(e) {
                Some(e) => Some(Ty::Vec(e)),
                None => return Err(Error::new_spanned(
                    e,
                    "`Vec` elements must be integer / float primitives, bool or #[dotnet_export] records",
                )),
            }
        }
        ("Option", Some(inner)) => {
            if let Type::Reference(_) = strip(inner) {
                return Err(Error::new_spanned(
                    inner,
                    "`Option` of a borrowed type is only supported as a parameter; use `Option<String>` / `Option<Vec<T>>`",
                ));
            }
            match owned_ty(inner)? {
                Some(t @ (Ty::Prim(_) | Ty::Bool | Ty::String | Ty::Vec(_) | Ty::Named(..))) => Some(Ty::Option(Box::new(t))),
                _ => {
                    return Err(Error::new_spanned(
                        inner,
                        "unsupported `Option` payload (expected a primitive, bool, String, Vec<T> or a #[dotnet_export] record / enum)",
                    ))
                }
            }
        }
        _ => named(ty).map(|n| Ty::Named(n, Box::new(ty.clone()))),
    })
}

fn param_ty(ty: &Type, this: Option<SelfTy>) -> Result<Ty> {
    let ty = strip(ty);
    let self_name = this.map(|t| t.name);
    // A named lifetime (`&'static [u8]`) would let safe code keep .NET-pinned
    // memory after the call unpins it.
    if let Type::Reference(r) = ty {
        if let Some(lt) = &r.lifetime {
            return Err(Error::new_spanned(
                lt,
                "borrowed parameters must use an elided lifetime (`&[T]` / `&str`): .NET only pins the memory for the call; take `Vec<T>` / `String` to keep the data",
            ));
        }
    }
    if is_self(ty, self_name) {
        return Err(Error::new_spanned(
            ty,
            "exported objects are passed by reference: take `&Self` or `Arc<Self>`",
        ));
    }
    if let Some(obj) = object_param(ty, this)? {
        return Ok(obj);
    }
    let option_arg = last_segment(ty)
        .filter(|s| s.ident == "Option")
        .and_then(first_type_arg)
        .map(strip);
    if let Some(inner) = option_arg {
        // `Option<&T>` / `Option<Arc<T>>`: a nullable object argument.
        if let Some(obj) = object_param(inner, this)? {
            if let Type::Reference(TypeReference {
                lifetime: Some(lt), ..
            }) = inner
            {
                return Err(Error::new_spanned(
                    lt,
                    "borrowed parameters must use an elided lifetime (`Option<&T>`): .NET only keeps the object alive for the call; take `Option<Arc<T>>` to keep it",
                ));
            }
            return Ok(Ty::Option(Box::new(obj)));
        }
        // `Option<&str>` / `Option<&[T]>`: checked (lifetime included) like `&str` / `&[T]`.
        if let Type::Reference(_) = inner {
            return match param_ty(inner, this)? {
                t @ (Ty::Str | Ty::Slice(_)) => Ok(Ty::Option(Box::new(t))),
                _ => Err(Error::new_spanned(
                    inner,
                    "unsupported borrowed `Option` payload (expected `&str`, `&[T]` of a primitive, bool or #[dotnet_export] record / enum, or `&T` of a #[dotnet_export] struct; an optional list of objects is `Option<Vec<Arc<T>>>`)",
                )),
            };
        }
        // `Option<Vec<Arc<T>>>`: a nullable object array.
        if let Some(objs @ Ty::Objects { owned: true, .. }) = object_elems(inner, this)? {
            return Ok(Ty::Option(Box::new(objs)));
        }
        // `Option<Callback<A>>` / `Option<Func<A, R>>` / `Option<AsyncFunc<A, R>>`: a nullable delegate.
        if let Some(seg) = callback_segment(inner) {
            return Ok(Ty::Option(Box::new(callback_ty(inner, seg)?)));
        }
    }
    if let Some(objs) = object_elems(ty, this)? {
        return Ok(objs);
    }
    if let Type::Reference(r) = ty {
        if callback_segment(&r.elem).is_some() {
            return Err(Error::new_spanned(
                ty,
                "take callbacks by value (`Callback<A>` / `Func<A, R>` / `AsyncFunc<A, R>`): it is a cheap, cloneable handle that Rust may keep",
            ));
        }
    }
    if let Some(seg) = callback_segment(ty) {
        return callback_ty(ty, seg);
    }
    let parsed = match ty {
        Type::Reference(r) if r.mutability.is_none() => match strip(&r.elem) {
            Type::Slice(s) => match strip(&s.elem) {
                Type::Reference(inner)
                    if inner.mutability.is_none()
                        && last_segment(&inner.elem).is_some_and(|s| s.ident == "str") =>
                {
                    if let Some(lt) = &inner.lifetime {
                        return Err(Error::new_spanned(
                            lt,
                            "borrowed parameters must use an elided lifetime (`&[&str]`): .NET only keeps the strings for the call; take `Vec<String>` to keep them",
                        ));
                    }
                    Some(Ty::StrSlice)
                }
                elem => elem_ty(elem).map(Ty::Slice),
            },
            elem => last_segment(elem)
                .filter(|s| s.ident == "str")
                .map(|_| Ty::Str),
        },
        _ => owned_ty(ty)?,
    };
    parsed.ok_or_else(|| {
        Error::new(
            ty.span(),
            "unsupported parameter type (expected a primitive, bool, &[T], &str, &[&str], String, Vec<T>, Vec<String>, Option<T>, Callback<A>, a #[dotnet_export] record / enum, or &T / Arc<T> / Option<&T> / Option<Arc<T>> / &[Arc<T>] / Vec<Arc<T>> / Option<Vec<Arc<T>>> of a #[dotnet_export] struct)",
        )
    })
}

/// `&T` / `Arc<T>` where `T` is `Self` or a plain path type: an exported object argument
/// (`FfiObject`, checked by the generated shim).
fn object_param(ty: &Type, this: Option<SelfTy>) -> Result<Option<Ty>> {
    let (inner, arc) = match strip(ty) {
        Type::Reference(r) if r.mutability.is_none() => (&*r.elem, false),
        _ => match last_segment(ty).filter(|s| s.ident == "Arc") {
            Some(seg) => match first_type_arg(seg) {
                Some(t) => (t, true),
                None => return Ok(None),
            },
            None => return Ok(None),
        },
    };
    let Some(seg) = last_segment(inner).filter(|s| s.arguments.is_none()) else {
        return Ok(None);
    };
    if seg.ident == "Self" {
        let Some(this) = this else {
            return Err(Error::new_spanned(ty, "free functions cannot take `Self`"));
        };
        return Ok(Some(Ty::Object {
            name: this.name.unraw().to_string(),
            ty: Box::new(this.ty.clone()),
            arc,
        }));
    }
    Ok(named(inner).map(|name| Ty::Object {
        name,
        ty: Box::new(inner.clone()),
        arc,
    }))
}

/// `Vec<Arc<T>>` / `&[Arc<T>]` where `T` is `Self` or a plain path type: an exported object
/// array argument (`FfiObject`, checked by the generated shim). `&[&T]` is rejected: the shim
/// must take its own references (async calls keep them), so it takes `Arc<T>` elements.
fn object_elems(ty: &Type, this: Option<SelfTy>) -> Result<Option<Ty>> {
    let (elem, owned) = match strip(ty) {
        Type::Reference(r) if r.mutability.is_none() => match strip(&r.elem) {
            Type::Slice(s) => (&*s.elem, false),
            _ => return Ok(None),
        },
        _ => match last_segment(ty)
            .filter(|s| s.ident == "Vec")
            .and_then(first_type_arg)
        {
            Some(e) => (e, true),
            None => return Ok(None),
        },
    };
    match object_param(elem, this)? {
        Some(Ty::Object {
            name,
            ty,
            arc: true,
        }) => Ok(Some(Ty::Objects { name, ty, owned })),
        Some(_) => Err(Error::new_spanned(
            elem,
            "slices / `Vec`s of borrowed objects are not supported; take `&[Arc<T>]` / `Vec<Arc<T>>` of a #[dotnet_export] struct (or `&[T]` of a record)",
        )),
        None => Ok(None),
    }
}

/// `Vec<Arc<T>>` where `T` is a plain path type: exported objects (a return type; `FfiObject`
/// is checked by `IntoFfi`).
fn object_vec(ty: &Type) -> Option<Elem> {
    let arc = last_segment(ty)
        .filter(|s| s.ident == "Vec")
        .and_then(first_type_arg)?;
    let inner = last_segment(arc)
        .filter(|s| s.ident == "Arc")
        .and_then(first_type_arg)?;
    named(inner).map(|n| Elem::Named(n, Box::new(arc.clone())))
}

/// `ty` with every `Self` (also inside generic arguments) replaced by the struct as the impl
/// block names it, so the type can be named outside the impl block (in the generated shim).
fn subst_self(ty: &Type, name: &Type) -> Type {
    let mut ty = ty.clone();
    fn walk(ty: &mut Type, name: &Type) {
        match ty {
            Type::Path(p) if p.qself.is_none() => {
                if p.path.is_ident("Self") {
                    *ty = name.clone();
                    return;
                }
                for seg in &mut p.path.segments {
                    if let PathArguments::AngleBracketed(args) = &mut seg.arguments {
                        for arg in &mut args.args {
                            if let GenericArgument::Type(t) = arg {
                                walk(t, name);
                            }
                        }
                    }
                }
            }
            Type::Group(g) => walk(&mut g.elem, name),
            Type::Paren(p) => walk(&mut p.elem, name),
            _ => {}
        }
    }
    walk(&mut ty, name);
    ty
}

const CALLBACK_ARGS: &str = "callback arguments must be (), a primitive, bool, String, a #[dotnet_export] record / enum, or a tuple of 2 or 3 of those";

/// `Callback<A>` / `Func<A, R>` / `AsyncFunc<A, R>`: `A` is `()`, one argument, or a 2- / 3-tuple
/// of arguments.
fn callback_ty(ty: &Type, seg: &PathSegment) -> Result<Ty> {
    let awaited = seg.ident == "AsyncFunc";
    let is_func = awaited || seg.ident == "Func";
    let type_args: Vec<&Type> = match &seg.arguments {
        PathArguments::AngleBracketed(a) => a
            .args
            .iter()
            .filter_map(|a| match a {
                GenericArgument::Type(t) => Some(t),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let (arg, ret) = match (is_func, type_args.as_slice()) {
        (false, [arg]) => (*arg, None),
        (true, [arg, ret]) => (
            *arg,
            Some((Box::new(func_ret(ret)?), Box::new((*ret).clone()))),
        ),
        (false, _) => return Err(Error::new_spanned(ty, "expected `Callback<A>`")),
        (true, _) => {
            let name = &seg.ident;
            return Err(Error::new_spanned(
                ty,
                format!("expected `{name}<A, R>` (`{name}<(), R>` for no arguments)"),
            ));
        }
    };
    let args = match strip(arg) {
        Type::Tuple(t) if t.elems.is_empty() => Vec::new(),
        Type::Tuple(t) if (2..=3).contains(&t.elems.len()) => {
            t.elems.iter().map(callback_arg).collect::<Result<_>>()?
        }
        Type::Tuple(t) => {
            return Err(Error::new_spanned(
                t,
                "callbacks take at most 3 arguments (`Callback<A>` for one; a record for more)",
            ))
        }
        other => vec![callback_arg(other)?],
    };
    Ok(Ty::Callback {
        args,
        arg: Box::new(arg.clone()),
        ret,
        awaited,
    })
}

const FUNC_RET: &str = "callback return values must be (), a primitive, bool, String, a #[dotnet_export] record / enum, an Option of one of those, Vec<T> / Option<Vec<T>> (T a primitive, bool or #[dotnet_export] record / enum), or Vec<String>";

/// `R` of `Func<A, R>`. `owned_ty` already rejects the `Option` payloads no `Func` returns either
/// (borrowed types, `Option<Option<..>>`, `Option<Vec<String>>`) with its own message.
fn func_ret(ty: &Type) -> Result<Ty> {
    if matches!(strip(ty), Type::Tuple(t) if t.elems.is_empty()) {
        return Ok(Ty::Unit);
    }
    match owned_ty(ty)? {
        Some(
            t @ (Ty::Prim(_)
            | Ty::Bool
            | Ty::String
            | Ty::Named(..)
            | Ty::Vec(_)
            | Ty::VecString
            | Ty::Option(_)),
        ) => Ok(t),
        _ => Err(Error::new_spanned(ty, FUNC_RET)),
    }
}

fn callback_arg(ty: &Type) -> Result<Ty> {
    if let Type::Reference(_) = strip(ty) {
        return Err(Error::new_spanned(
            ty,
            "callback arguments are owned types (`String`, not `&str`); `Callback::<String>::call_str` passes a `&str` without allocating",
        ));
    }
    match owned_ty(ty) {
        Ok(Some(t @ (Ty::Prim(_) | Ty::Bool | Ty::String | Ty::Named(..)))) => Ok(t),
        _ => Err(Error::new_spanned(ty, CALLBACK_ARGS)),
    }
}

fn ret_ty(ty: &Type, self_name: Option<&Ident>) -> Result<Ty> {
    if matches!(strip(ty), Type::Tuple(t) if t.elems.is_empty()) {
        return Ok(Ty::Unit);
    }
    if last_segment(ty)
        .is_some_and(|s| s.ident == "Self" || self_name.is_some_and(|n| s.ident == *n))
    {
        if self_name.is_none() {
            return Err(Error::new_spanned(
                ty,
                "free functions cannot return `Self`",
            ));
        }
        return Ok(Ty::Handle);
    }
    owned_ty(ty)?.ok_or_else(|| {
        // `Pin<Box<dyn Stream<..>>>`, `BoxStream<..>`: only `impl Stream` is recognised.
        let hint = match ty.to_token_stream().to_string().contains("Stream") {
            true => "; to export a stream, return `impl Stream<Item = RustResult<T>>`",
            false => "",
        };
        Error::new(
            ty.span(),
            format!("unsupported return type (expected a primitive, bool, (), String, Vec<T>, Vec<String>, Option<T>, Self, a #[dotnet_export] record / enum, or a #[dotnet_export] struct `T` / `Arc<T>` / `Vec<Arc<T>>`){hint}"),
        )
    })
}

/// `RustResult<T>` / `Result<T, E>` -> `T`
fn result_inner(ty: &Type) -> Option<&Type> {
    let seg = last_segment(ty)?;
    (seg.ident == "RustResult" || seg.ident == "Result")
        .then(|| first_type_arg(seg))
        .flatten()
}

/// `impl Stream<Item = I> + ...` -> `I`
fn stream_item(ty: &Type) -> Option<&Type> {
    let Type::ImplTrait(it) = strip(ty) else {
        return None;
    };
    it.bounds.iter().find_map(|bound| {
        let TypeParamBound::Trait(t) = bound else {
            return None;
        };
        let seg = t.path.segments.last()?;
        if seg.ident != "Stream" {
            return None;
        }
        let PathArguments::AngleBracketed(args) = &seg.arguments else {
            return None;
        };
        args.args.iter().find_map(|a| match a {
            GenericArgument::AssocType(at) if at.ident == "Item" => Some(&at.ty),
            _ => None,
        })
    })
}

/// Adds `+ 'static` to the `impl Stream<..>` a `&self` / `&mut self` method returns. The shim
/// boxes the stream as `'static`, but on edition 2024 an `impl Trait` return type captures the
/// lifetime of `&self`, and only its bounds can say that the stream does not borrow from it. A
/// stream that does is then an error on the user's own method.
///
/// Not `use<>`: that is an error next to a bound that mentions a lifetime, and the macro cannot
/// see whether a trait has an elided lifetime parameter.
pub fn make_stream_static(sig: &mut Signature) {
    let borrows_self = matches!(
        sig.inputs.first(),
        Some(FnArg::Receiver(r)) if match &r.kind {
            ReceiverKind::Reference(..) => true,
            ReceiverKind::Typed(_, ty) => matches!(**ty, Type::Reference(_)),
            _ => false,
        }
    );
    let ReturnType::Type(_, ty) = &mut sig.output else {
        return;
    };
    if !borrows_self || stream_item(ty).is_none() {
        return;
    }
    // Points compiler errors at the return type instead of the attribute.
    let span = ty.span();
    let mut ty = &mut **ty;
    while let Type::Group(TypeGroup { elem, .. }) | Type::Paren(TypeParen { elem, .. }) = ty {
        ty = elem;
    }
    let Type::ImplTrait(it) = ty else {
        return;
    };
    // A lifetime or `use<..>` bound the user wrote is left alone.
    if it
        .bounds
        .iter()
        .all(|b| matches!(b, TypeParamBound::Trait(_)))
    {
        it.bounds.push(parse_quote_spanned!(span=> 'static));
    }
}

fn doc(attrs: &[Attribute]) -> String {
    attrs
        .iter()
        .filter(|a| a.path().is_ident("doc"))
        .filter_map(|a| match &a.meta {
            Meta::NameValue(nv) => match &nv.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }) => Some(s.value().trim().to_string()),
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_stream_static_only_where_needed() {
        let plain = "-> impl Stream<Item = RustResult<u32>>";
        // (parameters, return type, whether `+ 'static` is added)
        let cases = [
            // No lifetime to capture without a borrowed receiver.
            ("self: Arc<Self>", plain, false),
            ("n: u32", plain, false),
            ("self: &Self", plain, true),
            ("&self", plain, true),
            ("&mut self", plain, true),
            (
                "&self",
                "-> impl Stream<Item = RustResult<u32>> + Send",
                true,
            ),
            (
                "&self",
                "-> impl futures::Stream<Item = RustResult<u32>> + Unpin + Send + Sync",
                true,
            ),
            // Traits with a lifetime parameter, elided or not.
            (
                "&self",
                "-> impl Stream<Item = RustResult<u32>> + Tagged",
                true,
            ),
            // The user already wrote a lifetime or `use<..>` bound.
            (
                "&self",
                "-> impl Stream<Item = RustResult<u32>> + Send + 'static",
                false,
            ),
            (
                "&self",
                "-> impl Stream<Item = RustResult<u32>> + '_",
                false,
            ),
            (
                "&self",
                "-> impl Stream<Item = RustResult<u32>> + use<>",
                false,
            ),
            (
                "&self",
                "-> impl Stream<Item = RustResult<u32>> + Tagged<'_>",
                true,
            ),
            ("&self", "-> RustResult<u32>", false),
            ("&self", "", false),
        ];
        for (params, output, pinned) in cases {
            let sig = |out: &str| -> Signature {
                syn::parse_str(&format!("fn f({params}) {out}")).expect(out)
            };
            let mut actual = sig(output);
            make_stream_static(&mut actual);
            let expected = if pinned {
                sig(&format!("{output} + 'static"))
            } else {
                sig(output)
            };
            assert_eq!(
                actual.to_token_stream().to_string(),
                expected.to_token_stream().to_string(),
                "({params}) {output}"
            );
        }
    }
}
