//! Caching attribute macros, used through the `asnoryn` crate:
//!
//! ```ignore
//! use asnoryn::prelude::*;
//!
//! #[remember(key = "topic:{id}", ttl = 60)]
//! async fn find(id: u64) -> Result<Topic, AppError> { /* database */ }
//!
//! #[forget(key = "topic:{id}", key = "topics")]
//! async fn update(id: u64, input: UpdateTopic) -> Result<Topic, AppError> { /* database */ }
//! ```
//!
//! Both work on plain `async fn`s, on methods, and on `#[async_trait]` methods.
//! The generated code calls into `::asnoryn`, so depend on `asnoryn`, not on this crate.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{
    Error, Expr, ExprCall, ExprLit, GenericArgument, ItemFn, Lit, MetaNameValue, PathArguments,
    ReturnType, Stmt, Token, Type, TypeParamBound, parse_quote,
};

/// Caches the function's `Ok` value under `key`, like `Cache::remember`.
///
/// - `key`: a string with `{arg}` placeholders (`"topic:{id}"`), or any
///   expression producing a string (`format!("topic:{}", req.id)`).
/// - `ttl`: seconds (`60`) or a `Duration` expression; omit to keep the value
///   until it is deleted or evicted.
/// - `store`: a cache store to use instead of the `Cache` facade, e.g. `self.cache`.
///
/// The function must return `Result<T, E>` with `T: Serialize + DeserializeOwned`.
/// Errors are not cached, and a cache failure falls back to running the function.
#[proc_macro_attribute]
pub fn remember(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(attr, item, Kind::Remember)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Deletes `key` from the cache after the function returns `Ok`, like `Cache::forget`.
/// Repeat `key` to delete several keys; `store` works as in `#[remember]`.
/// A failed delete is logged, never returned.
#[proc_macro_attribute]
pub fn forget(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(attr, item, Kind::Forget)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Remember,
    Forget,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Remember => "remember",
            Self::Forget => "forget",
        }
    }
}

struct Args {
    keys: Vec<Expr>,
    ttl: Option<Expr>,
    store: Option<Expr>,
}

fn parse_args(attr: TokenStream, kind: Kind) -> syn::Result<Args> {
    let parsed = syn::parse::Parser::parse(
        Punctuated::<MetaNameValue, Token![,]>::parse_terminated,
        attr.clone(),
    )?;
    let mut args = Args {
        keys: Vec::new(),
        ttl: None,
        store: None,
    };

    for arg in parsed {
        let name = arg.path.get_ident().map(ToString::to_string).unwrap_or_default();
        match (name.as_str(), kind) {
            ("key", Kind::Forget) => args.keys.push(arg.value),
            ("key", Kind::Remember) if args.keys.is_empty() => args.keys.push(arg.value),
            ("ttl", Kind::Remember) if args.ttl.is_none() => args.ttl = Some(arg.value),
            ("store", _) if args.store.is_none() => args.store = Some(arg.value),
            _ => {
                let expected = match kind {
                    Kind::Remember => "`key`, `ttl` or `store`, each once",
                    Kind::Forget => "`key` (repeatable) or `store`",
                };
                return Err(Error::new_spanned(&arg.path, format!("expected {expected}")));
            }
        }
    }

    if args.keys.is_empty() {
        let message = format!("#[{}] needs a `key`, e.g. key = \"topic:{{id}}\"", kind.name());
        return Err(Error::new(proc_macro2::Span::call_site(), message));
    }
    Ok(args)
}

fn expand(attr: TokenStream, item: TokenStream, kind: Kind) -> syn::Result<TokenStream2> {
    let args = parse_args(attr, kind)?;
    let mut func: ItemFn = syn::parse(item)?;

    if func.sig.asyncness.is_some() {
        let ReturnType::Type(_, output) = &func.sig.output else {
            let message = format!("#[{}] needs a function returning Result<T, E>", kind.name());
            return Err(Error::new_spanned(&func.sig, message));
        };
        let block = &func.block;
        let body = wrap(kind, &args, output, quote!(async move #block));
        func.block = parse_quote!({ #body });
        return Ok(quote!(#func));
    }

    // `#[async_trait]` already turned the method into a plain fn returning
    // `Pin<Box<dyn Future<Output = R>>>` whose body ends in `Box::pin(future)`.
    let output = match &func.sig.output {
        ReturnType::Type(_, ty) => future_output(ty),
        ReturnType::Default => None,
    };
    let (Some(output), Some(pinned)) = (output, boxed_future(&mut func)) else {
        let message = format!("#[{}] needs an async fn", kind.name());
        return Err(Error::new(func.sig.fn_token.span(), message));
    };

    let future = quote!(#pinned);
    let body = wrap(kind, &args, &output, future);
    *pinned = parse_quote!(async move { #body });
    Ok(quote!(#func))
}

/// The body around `future`, which produces the function's `output`.
fn wrap(kind: Kind, args: &Args, output: &Type, future: TokenStream2) -> TokenStream2 {
    let typed = quote!(::asnoryn::__private::typed::<#output, _>(#future));
    let store = args.store.as_ref().map(|store| {
        quote!(let __asnoryn_store: &(dyn ::asnoryn::cache::CacheStore + 'static) = &*(#store);)
    });

    match kind {
        Kind::Remember => {
            let key = key_expr(&args.keys[0]);
            let ttl = ttl_expr(args.ttl.as_ref());
            let call = match store {
                Some(_) => quote!(__asnoryn_store.remember),
                None => quote!(::asnoryn::facades::Cache::remember),
            };
            quote! {
                #store
                let __asnoryn_key: ::std::string::String = #key;
                #call(&__asnoryn_key, #ttl, move || #typed).await
            }
        }
        Kind::Forget => {
            let keys = args.keys.iter().map(key_expr);
            let target = match store {
                Some(_) => quote!(::std::option::Option::Some(__asnoryn_store)),
                None => quote!(::std::option::Option::None),
            };
            quote! {
                let __asnoryn_keys: ::std::vec::Vec<::std::string::String> = ::std::vec![#(#keys),*];
                let __asnoryn_result: #output = #typed.await;
                if __asnoryn_result.is_ok() {
                    #store
                    for __asnoryn_key in &__asnoryn_keys {
                        ::asnoryn::__private::forget(#target, __asnoryn_key).await;
                    }
                }
                __asnoryn_result
            }
        }
    }
}

/// `"topic:{id}"` becomes `format!("topic:{id}")`; anything else is turned into a String.
fn key_expr(key: &Expr) -> TokenStream2 {
    match key {
        Expr::Lit(ExprLit { lit: Lit::Str(text), .. }) => quote!(::std::format!(#text)),
        other => quote!(::std::string::ToString::to_string(&(#other))),
    }
}

/// Seconds as an integer literal, or a `Duration` expression.
fn ttl_expr(ttl: Option<&Expr>) -> TokenStream2 {
    match ttl {
        None => quote!(::std::option::Option::None),
        Some(Expr::Lit(ExprLit { lit: Lit::Int(seconds), .. })) => {
            quote!(::std::option::Option::Some(::std::time::Duration::from_secs(#seconds)))
        }
        Some(duration) => quote!(::std::option::Option::Some(#duration)),
    }
}

/// `R` in a return type like `Pin<Box<dyn Future<Output = R> + Send + '_>>`.
fn future_output(ty: &Type) -> Option<Type> {
    match ty {
        Type::Path(path) => path.path.segments.iter().find_map(|segment| {
            let PathArguments::AngleBracketed(generics) = &segment.arguments else {
                return None;
            };
            generics.args.iter().find_map(|arg| match arg {
                GenericArgument::AssocType(assoc) if assoc.ident == "Output" => {
                    Some(assoc.ty.clone())
                }
                GenericArgument::Type(inner) => future_output(inner),
                _ => None,
            })
        }),
        Type::TraitObject(object) => object.bounds.iter().find_map(|bound| match bound {
            TypeParamBound::Trait(bound) => {
                let ty = Type::Path(syn::TypePath {
                    qself: None,
                    path: bound.path.clone(),
                });
                future_output(&ty)
            }
            _ => None,
        }),
        Type::Paren(inner) => future_output(&inner.elem),
        Type::Group(inner) => future_output(&inner.elem),
        _ => None,
    }
}

/// The argument of the trailing `Box::pin(..)` call in the function body.
fn boxed_future(func: &mut ItemFn) -> Option<&mut Expr> {
    let Some(Stmt::Expr(Expr::Call(ExprCall { func: callee, args, .. }), None)) =
        func.block.stmts.last_mut()
    else {
        return None;
    };
    let Expr::Path(path) = callee.as_ref() else {
        return None;
    };
    let is_pin = path.path.segments.last().is_some_and(|s| s.ident == "pin");
    if is_pin && args.len() == 1 {
        args.first_mut()
    } else {
        None
    }
}
