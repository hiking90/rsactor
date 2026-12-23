// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Derive macros for rsActor framework
//!
//! This crate provides derive macros for the rsActor framework, allowing users
//! to automatically implement common traits with sensible defaults.
//!
//! ## Actor Derive Macro
//!
//! The `#[derive(Actor)]` macro provides a convenient way to implement the Actor trait
//! for simple structs and enums that don't require complex initialization logic.
//!
//! ### Generated Implementation
//!
//! When you use `#[derive(Actor)]`, it generates:
//! - `Args` type set to `Self` (the struct or enum itself)
//! - `Error` type set to `std::convert::Infallible` (never fails)
//! - `on_start` method that simply returns the provided args
//!
//! ### Usage
//!
//! #### With Structs
//! ```rust
//! use rsactor::Actor;
//!
//! #[derive(Actor)]
//! struct MyActor {
//!     name: String,
//!     count: u32,
//! }
//! ```
//!
//! #### With Enums
//! ```rust
//! use rsactor::Actor;
//!
//! #[derive(Actor)]
//! enum StateActor {
//!     Idle,
//!     Processing(String),
//!     Completed(i32),
//! }
//! ```
//!
//! This is equivalent to manually writing:
//!
//! ```rust
//! # struct MyActor { name: String, count: u32 }
//! use rsactor::{Actor, ActorRef};
//! use std::convert::Infallible;
//! use std::future::{ready, Future};
//!
//! impl Actor for MyActor {
//!     type Args = Self;
//!     type Error = Infallible;
//!     type IdleEvent = ();
//!
//!     fn on_start(
//!         args: Self::Args,
//!         _actor_ref: &ActorRef<Self>,
//!     ) -> impl Future<Output = std::result::Result<Self, Self::Error>> + Send {
//!         ready(Ok(args))
//!     }
//! }
//! ```
//!
//! `on_start` returns a ready future instead of being an `async fn` because
//! its body has nothing to await; an `async fn` there would trigger
//! `clippy::unused_async_trait_impl` (pedantic) in the crate that derives.
//!
//! ### When to Use
//!
//! Use the derive macro when:
//! - Your actor doesn't need complex initialization
//! - You want to pass a fully constructed instance to `spawn()`
//! - You don't need custom error handling during initialization
//!
//! For complex initialization (async resource setup, validation, etc.),
//! implement the Actor trait manually.
//!
//! ## Message Handlers Attribute Macro
//!
//! The `#[message_handlers]` attribute macro combined with `#[handler]` method attributes
//! provides an automated way to generate Message trait implementations.
//!
//! ### Usage
//!
//! ```rust
//! use rsactor::{Actor, ActorRef, message_handlers};
//!
//! #[derive(Actor)]
//! struct MyActor {
//!     count: u32,
//! }
//!
//! struct Increment;
//! struct GetCount;
//!
//! #[message_handlers]
//! impl MyActor {
//!     #[handler]
//!     async fn handle_increment(&mut self, _msg: Increment, _: &ActorRef<Self>) -> u32 {
//!         self.count += 1;
//!         self.count
//!     }
//!
//!     #[handler]
//!     async fn handle_get_count(&mut self, _msg: GetCount, _: &ActorRef<Self>) -> u32 {
//!         self.count
//!     }
//!
//!     // Regular methods without #[handler] are left unchanged
//!     fn internal_method(&self) -> u32 {
//!         self.count * 2
//!     }
//! }
//! ```
//!
//! ### Benefits
//!
//! - Automatic generation of `Message<T>` trait implementations
//! - Selective processing: only methods with `#[handler]` attribute are processed
//! - Reduced boilerplate and potential for errors
//! - Type-safe message handling with compile-time checks
//!
//! ## Crate Path
//!
//! Both macros emit absolute `::rsactor::…` paths, which resolve only through
//! the extern prelude. The crate that uses the macros must therefore see
//! `rsactor` under that exact name:
//!
//! - A crate that reaches rsactor only through a facade crate's re-export
//!   (`use facade::rsactor;`) or a `use … as rsactor` alias fails to compile
//!   with E0433 (`rsactor` not found). Add `rsactor` to its own `[dependencies]`.
//! - A renamed dependency (`actors = { package = "rsactor", … }`) can instead
//!   declare `extern crate actors as rsactor;` at the crate root.
//!
//! The macros take no option to override this path.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::punctuated::Punctuated;
use syn::{
    parse_macro_input, Data, DeriveInput, FnArg, ImplItem, ImplItemFn, ItemImpl, PatType,
    ReceiverKind, ReturnType, Type,
};

/// Derive macro for automatically implementing the Actor trait.
///
/// This macro generates a default implementation of the Actor trait where:
/// - `Args` type is set to `Self`
/// - `Error` type is set to `std::convert::Infallible`
/// - `on_start` method returns the args as the actor instance
///
/// # Examples
///
/// ## Struct Actor
/// ```rust
/// use rsactor::Actor;
///
/// #[derive(Actor)]
/// struct MyActor {
///     name: String,
/// }
/// ```
///
/// ## Enum Actor
/// ```rust
/// use rsactor::Actor;
///
/// #[derive(Actor)]
/// enum StateActor {
///     Idle,
///     Processing(String),
///     Completed(i32),
/// }
/// ```
///
/// This generates an implementation equivalent to:
///
/// ```rust
/// # struct MyActor { name: String }
/// impl rsactor::Actor for MyActor {
///     type Args = Self;
///     type Error = std::convert::Infallible;
///     type IdleEvent = ();
///
///     fn on_start(
///         args: Self::Args,
///         _actor_ref: &rsactor::ActorRef<Self>,
///     ) -> impl std::future::Future<Output = std::result::Result<Self, Self::Error>> + Send {
///         std::future::ready(Ok(args))
///     }
/// }
/// ```
///
/// # Limitations
///
/// - Only works on structs and enums (not unions)
/// - Generates a very basic implementation - for complex initialization logic,
///   implement the Actor trait manually
/// - Leaves `MAILBOX_CAPACITY` at its `None` default, so a derived actor takes
///   the process-wide default capacity. To declare a capacity on the type,
///   implement `Actor` manually and set the constant there
/// - Copies no lint attributes to the generated impl, with one exception: a type
///   with `#[deprecated]` or `#[allow(deprecated)]` gets an impl with
///   `#[allow(deprecated)]`
/// - Emits `::rsactor::…` paths; see [Crate Path](crate#crate-path) for what
///   that requires of the using crate
#[proc_macro_derive(Actor)]
pub fn derive_actor(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);

    let expanded = match derive_actor_impl(input) {
        Ok(tokens) => tokens,
        Err(err) => err.to_compile_error(),
    };

    TokenStream::from(expanded)
}

fn derive_actor_impl(input: DeriveInput) -> syn::Result<TokenStream2> {
    let name = &input.ident;
    let generics = &input.generics;
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();

    // Check if it's a struct or enum
    match &input.data {
        Data::Struct(_) | Data::Enum(_) => {
            let allow_deprecated = allow_deprecated_if_asked(&input.attrs);

            // Generate the Actor implementation with proper generic support
            let expanded = quote! {
                #allow_deprecated
                impl #impl_generics ::rsactor::Actor for #name #ty_generics #where_clause {
                    type Args = Self;
                    type Error = ::core::convert::Infallible;
                    type IdleEvent = ();

                    // A ready future rather than an `async fn`: the body never
                    // awaits, and an `async fn` here trips
                    // `clippy::unused_async_trait_impl` at the user's
                    // `#[derive(Actor)]`, where it cannot be fixed.
                    //
                    // `Self` and `Infallible` rather than `Self::Args` and
                    // `Self::Error`, which are ambiguous on an enum that has
                    // a variant of that name.
                    fn on_start(
                        args: Self,
                        _actor_ref: &::rsactor::ActorRef<Self>,
                    ) -> impl ::core::future::Future<
                        Output = ::core::result::Result<Self, ::core::convert::Infallible>,
                    > + ::core::marker::Send {
                        ::core::future::ready(::core::result::Result::Ok(args))
                    }
                }
            };

            Ok(expanded)
        }
        _ => Err(syn::Error::new_spanned(
            name,
            "Actor derive macro can only be used on structs and enums",
        )),
    }
}

/// Attribute macro for automatically generating Message trait implementations
/// from method definitions.
///
/// This macro analyzes method signatures in an impl block and generates the corresponding
/// Message trait implementations for methods marked with `#[handler]` attribute, reducing
/// boilerplate code.
///
/// # Usage
///
/// ```rust
/// use rsactor::{Actor, ActorRef, message_handlers};
///
/// #[derive(Actor)]
/// struct MyActor {
///     count: u32,
/// }
///
/// struct Increment;
/// struct Decrement;
///
/// #[message_handlers]
/// impl MyActor {
///     #[handler]
///     async fn handle_increment(&mut self, _msg: Increment, _: &ActorRef<Self>) -> u32 {
///         self.count += 1;
///         self.count
///     }
///
///     #[handler]
///     async fn handle_decrement(&mut self, _msg: Decrement, _: &ActorRef<Self>) -> u32 {
///         self.count -= 1;
///         self.count
///     }
///
///     // Regular methods without #[handler] are left unchanged
///     fn get_internal_state(&self) -> u32 {
///         self.count
///     }
/// }
/// ```
///
/// This will automatically generate:
/// - The `Message<MessageType>` trait implementations for each handler method
/// - For a handler that returns a `Result`, an `on_tell_result` override that
///   logs the error; see [Error logging](#error-logging)
///
/// # Requirements
///
/// Each method marked with `#[handler]` carries that attribute once and must
/// follow this signature pattern:
/// - Must be an `async fn`
/// - First parameter: `&mut self`
/// - Second parameter: `msg: MessageType` (where MessageType is the message struct)
/// - Third parameter: `&ActorRef<Self>` or `&rsactor::ActorRef<Self>`
/// - Return type: the reply type for the message
/// - No type or const generic parameters on the method itself
/// - No `impl Trait` in the message or return type
/// - The error type of a logged `Result` implements `Display`
///
/// A `#[cfg(...)]` on a handler method is copied onto its generated
/// `Message` impl, so a feature-gated handler is removed together with its impl.
/// Predicates in the method's `where` clause are copied onto the impl as well,
/// except those that name one of the method's own lifetime parameters.
///
/// `#[message_handlers]` itself takes no arguments; options belong on
/// `#[handler(...)]`.
///
/// # Error logging
///
/// When a handler's return type is written as `Result<...>` (any path whose last
/// segment is `Result`), an `Err` it returns for a `tell` is logged at ERROR
/// level. This requires the error type to implement `Display`; otherwise the
/// `#[message_handlers]` line fails with E0277. A type in parentheses, or passed
/// on by a `macro_rules!` macro as `$ret:ty`, is recognized too. The macro goes
/// by the name alone: another type called `Result` fails with E0308 on that
/// line. Mark such a handler `#[handler(no_log)]`.
///
/// - `#[handler(result)]` does the same for a `Result` the macro cannot
///   recognize by name, such as a type alias (`MyResult`).
/// - `#[handler(no_log)]` turns the logging, and the `Display` requirement, off.
///
/// See `rsactor::Message::on_tell_result`.
///
/// # Clippy
///
/// A handler has to be an `async fn` even when it awaits nothing, which is
/// what `clippy::unused_async` (pedantic) reports. On a handler whose body
/// contains no `await`, the macro therefore adds
/// `#[cfg_attr(clippy, allow(clippy::unused_async))]`. Other methods in the
/// block are untouched, and a plain `rustc` build never sees the attribute.
///
/// - A crate with `#![forbid(clippy::unused_async)]` gets E0453 on such a
///   handler under clippy. That includes a handler clippy itself does not
///   report, such as one that awaits only inside a macro call
///   (`tokio::join!`).
/// - An `await` that appears only inside a nested `async` block or closure
///   counts as an `await` for the macro but not for clippy; that handler keeps
///   the warning.
/// - `clippy::unused_async_trait_impl` (pedantic, Rust 1.98+) also fires on
///   these inherent methods. That is a clippy false positive
///   ([rust-clippy#17772](https://github.com/rust-lang/rust-clippy/issues/17772))
///   and the macro does not suppress it: clippy before 1.98 does not know the
///   lint, so naming it would warn there. Until clippy is fixed, allow it in
///   the crate: `#![allow(clippy::unused_async_trait_impl)]`.
///
/// # Deprecated items
///
/// A generated impl names the message type and calls the method outside the
/// user's code, so rustc's `deprecated` lint checks it separately. The macro adds
/// `#[allow(deprecated)]` to the impl if the method or the impl block carries
/// `#[deprecated]` or `#[allow(deprecated)]`, also as part of a lint list. It
/// does not act on `#[expect(deprecated)]`, nor on either attribute inside a
/// method's `#[cfg_attr(...)]`. For any other handler it adds nothing, so a
/// crate can use `#![forbid(deprecated)]`.
///
/// # Crate Path
///
/// The generated impls use `::rsactor::…` paths; see
/// [Crate Path](crate#crate-path) for what that requires of the using crate.
#[proc_macro_attribute]
pub fn message_handlers(attr: TokenStream, item: TokenStream) -> TokenStream {
    if !attr.is_empty() {
        return syn::Error::new_spanned(
            TokenStream2::from(attr),
            "`#[message_handlers]` takes no arguments; put handler options on `#[handler(...)]`",
        )
        .to_compile_error()
        .into();
    }

    let input = parse_macro_input!(item as ItemImpl);

    let expanded = match message_impl(input) {
        Ok(tokens) => tokens,
        Err(err) => err.to_compile_error(),
    };

    TokenStream::from(expanded)
}

fn message_impl(mut input: ItemImpl) -> syn::Result<TokenStream2> {
    let actor_type = &input.self_ty;
    let generics = &input.generics;

    let message_impls = process_handler_methods(&input.items, &input.attrs, actor_type, generics)?;

    // Remove `#[handler]` attributes from the impl block for clean output
    clean_handler_attributes(&mut input.items);

    let result = quote! {
        #input
        #(#message_impls)*
    };

    Ok(result)
}

/// Options parsed from the `#[handler]` attribute.
#[derive(Default)]
struct HandlerOptions {
    /// `#[handler(result)]` — treat return type as Result and generate on_tell_result override.
    force_result: bool,
    /// `#[handler(no_log)]` — suppress automatic on_tell_result generation.
    no_log: bool,
}

fn parse_handler_options(attr: &syn::Attribute) -> syn::Result<HandlerOptions> {
    let mut options = HandlerOptions::default();

    match &attr.meta {
        // #[handler] — no arguments
        syn::Meta::Path(_) => {}

        // #[handler(...)] — parse arguments
        syn::Meta::List(_) => {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("result") {
                    options.force_result = true;
                    Ok(())
                } else if meta.path.is_ident("no_log") {
                    options.no_log = true;
                    Ok(())
                } else {
                    Err(meta.error("unknown handler option; expected `result` or `no_log`"))
                }
            })?;
        }

        _ => {
            return Err(syn::Error::new_spanned(
                attr,
                "expected `#[handler]`, `#[handler(result)]`, or `#[handler(no_log)]`",
            ));
        }
    }

    if options.force_result && options.no_log {
        return Err(syn::Error::new_spanned(
            attr,
            "`result` and `no_log` are mutually exclusive",
        ));
    }

    Ok(options)
}

/// Returns true if the type is syntactically `Result<...>`.
///
/// Detectable: `Result<T, E>`, `std::result::Result<T, E>`, `anyhow::Result<T>`
/// Not detectable: type aliases (e.g., `MyResult`) — use `#[handler(result)]` instead.
///
/// Note: only compares the last path segment's ident, so a user-defined type named
/// `Result` will produce a false positive. Use `#[handler(no_log)]` to suppress.
///
/// Looks through the groups that [`peel_groups`] removes.
fn is_result_type(ty: &syn::Type) -> bool {
    match peel_groups(ty) {
        syn::Type::Path(type_path) => type_path
            .path
            .segments
            .last()
            .map(|seg| seg.ident == "Result")
            .unwrap_or(false),
        _ => false,
    }
}

/// Removes parentheses around a type, and the invisible group that surrounds one
/// passed on by a `macro_rules!` macro as a `$name:ty` fragment.
fn peel_groups(ty: &syn::Type) -> &syn::Type {
    match ty {
        syn::Type::Group(group) => peel_groups(&group.elem),
        syn::Type::Paren(paren) => peel_groups(&paren.elem),
        _ => ty,
    }
}

fn process_handler_methods(
    items: &[ImplItem],
    block_attrs: &[syn::Attribute],
    actor_type: &Type,
    generics: &syn::Generics,
) -> syn::Result<Vec<TokenStream2>> {
    let mut message_impls = Vec::new();

    for item in items {
        if let ImplItem::Fn(method) = item {
            let mut handler_attrs = method
                .attrs
                .iter()
                .filter(|attr| attr.path().is_ident("handler"));

            if let Some(attr) = handler_attrs.next() {
                if let Some(duplicate) = handler_attrs.next() {
                    return Err(syn::Error::new_spanned(
                        duplicate,
                        "duplicate `#[handler]` attribute",
                    ));
                }
                let options = parse_handler_options(attr)?;
                let impl_tokens = generate_message_impl(method, actor_type, generics, &options)?;
                let allow_deprecated =
                    allow_deprecated_if_asked(block_attrs.iter().chain(&method.attrs));
                message_impls.push(quote! { #allow_deprecated #impl_tokens });
            }
        }
    }

    Ok(message_impls)
}

/// `#[allow(deprecated)]` for a generated impl, if one of the user's attributes
/// on the item it comes from is `#[deprecated]` or allows that lint.
///
/// The impl names the user's types and methods outside that item, so the lint
/// fires again there, out of reach of the user's own `allow`. An unconditional
/// `allow` would be a hard error (E0453) in a crate that forbids the lint; there
/// an item with one of these attributes does not compile without it either.
fn allow_deprecated_if_asked<'a>(
    attrs: impl IntoIterator<Item = &'a syn::Attribute>,
) -> Option<TokenStream2> {
    let asked = attrs.into_iter().any(|attr| {
        attr.path().is_ident("deprecated")
            || attr.path().is_ident("allow")
                && attr
                    .parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
                    .is_ok_and(|lints| lints.iter().any(|lint| lint.path().is_ident("deprecated")))
    });
    asked.then(|| quote! { #[allow(deprecated)] })
}

/// Strips `#[handler]` from every method and, on a handler whose body has no
/// `await`, allows `clippy::unused_async`.
///
/// A handler must be an `async fn`, so that lint cannot be acted on there. The
/// allow is limited in three ways so it changes nothing else:
/// - handlers only: other methods in the block keep the lint;
/// - bodies without an `await` token only: a body that awaits does not trigger
///   the lint, and an `allow` it does not need would still be a hard error
///   (E0453) in a crate that forbids the lint;
/// - `cfg_attr(clippy, …)`: a plain `rustc` build never sees the attribute.
///
/// The token test is coarser than the lint. An `await` that sits only inside a
/// nested `async` block or closure counts here but not for clippy, so such a
/// handler still gets the warning. Conversely, a body that awaits only inside a
/// macro call (`tokio::join!`) has no `await` token here, so it gets an `allow`
/// it does not need.
fn clean_handler_attributes(items: &mut [ImplItem]) {
    for item in items {
        if let ImplItem::Fn(method) = item {
            let attr_count = method.attrs.len();
            method.attrs.retain(|attr| !attr.path().is_ident("handler"));
            let is_handler = method.attrs.len() != attr_count;

            if is_handler
                && !tokens_contain_ident(quote::ToTokens::to_token_stream(&method.block), "await")
            {
                method.attrs.push(syn::parse_quote!(
                    #[cfg_attr(clippy, allow(clippy::unused_async))]
                ));
            }
        }
    }
}

fn generate_message_impl(
    method: &ImplItemFn,
    actor_type: &Type,
    generics: &syn::Generics,
    options: &HandlerOptions,
) -> syn::Result<TokenStream2> {
    // Parse method signature
    let inputs = &method.sig.inputs;

    // Validate that the method is async
    if method.sig.asyncness.is_none() {
        return Err(syn::Error::new_spanned(
            &method.sig,
            format!("Handler method '{}' must be async", method.sig.ident),
        ));
    }

    // The generated `impl Message<M>` only declares the impl block's generics,
    // so a method-level type or const parameter would be unbound there.
    // Lifetime parameters are left alone: one used only by the `&ActorRef`
    // parameter is inferred at the call and compiles.
    if let Some(param) = method
        .sig
        .generics
        .params
        .iter()
        .find(|param| !matches!(param, syn::GenericParam::Lifetime(_)))
    {
        return Err(syn::Error::new_spanned(
            param,
            format!(
                "Handler method '{}' cannot have type or const parameters: the generated `impl Message<_>` has no place to declare them",
                method.sig.ident
            ),
        ));
    }

    if inputs.len() != 3 {
        return Err(syn::Error::new_spanned(
            &method.sig,
            format!(
                "Message handler method '{}' must have exactly 3 parameters: &mut self, message, &ActorRef<Self>. Found {} parameters.",
                method.sig.ident,
                inputs.len()
            )
        ));
    }

    // Validate first parameter (&mut self)
    // Judge by the receiver's kind, not `receiver.mutability`: that flag is the
    // binding's `mut` (by-value `mut self`), not the reference's. Accept the
    // shorthand `&mut self` and the explicit `self: &mut Self`. `ReceiverKind`
    // is `#[non_exhaustive]`; any form added later (e.g. `&pin mut self`) is
    // rejected until it is handled here. Tested by `HandlerReceiverDoctests`
    // in rsactor's `src/lib.rs`.
    if !matches!(
        &inputs[0],
        FnArg::Receiver(receiver) if match &receiver.kind {
            ReceiverKind::Reference(_, _, mutability) => mutability.is_some(),
            ReceiverKind::Typed(_, ty) => {
                matches!(ty.as_ref(), Type::Reference(r) if r.mutability.is_some())
            }
            _ => false,
        }
    ) {
        return Err(syn::Error::new_spanned(
            &inputs[0],
            "First parameter must be '&mut self'",
        ));
    }

    // Extract message type from second parameter
    let message_type = match &inputs[1] {
        FnArg::Typed(PatType { ty, .. }) => ty,
        _ => {
            return Err(syn::Error::new_spanned(
                &inputs[1],
                "Second parameter must be a typed message parameter (e.g., 'msg: MessageType')",
            ))
        }
    };

    // Argument-position `impl Trait` is an anonymous type parameter, which the
    // method-generics check above cannot see. It would become
    // `impl Message<impl Trait>`.
    if tokens_contain_ident(quote::ToTokens::to_token_stream(message_type), "impl") {
        return Err(syn::Error::new_spanned(
            message_type,
            format!(
                "Handler method '{}' cannot take `impl Trait` as its message type: the generated `impl Message<_>` needs a concrete type",
                method.sig.ident
            ),
        ));
    }

    // Validate third parameter (&ActorRef<Self>)
    let third_param_valid = match &inputs[2] {
        FnArg::Typed(PatType { ty, .. }) => {
            match peel_groups(ty) {
                // A shared reference whose path ends in `ActorRef`; the
                // generated call passes `&ActorRef<Self>`, so `&mut` cannot
                // match.
                Type::Reference(type_ref) if type_ref.mutability.is_none() => {
                    if let Type::Path(type_path) = peel_groups(&type_ref.elem) {
                        type_path
                            .path
                            .segments
                            .last()
                            .is_some_and(|seg| seg.ident == "ActorRef")
                    } else {
                        false
                    }
                }
                _ => false,
            }
        }
        _ => false,
    };

    if !third_param_valid {
        return Err(syn::Error::new_spanned(
            &inputs[2],
            "Third parameter must be '&ActorRef<Self>' or '&rsactor::ActorRef<Self>'",
        ));
    }

    // Extract return type
    let return_type_ty = match &method.sig.output {
        ReturnType::Type(_, ty) => Some(ty.as_ref()),
        ReturnType::Default => None,
    };

    // `-> impl Trait` would become `type Reply = impl Trait;`.
    if let Some(ty) = return_type_ty {
        if tokens_contain_ident(quote::ToTokens::to_token_stream(ty), "impl") {
            return Err(syn::Error::new_spanned(
                ty,
                format!(
                    "Handler method '{}' cannot return `impl Trait`: the generated `type Reply` needs a concrete type",
                    method.sig.ident
                ),
            ));
        }
    }

    let return_type = match return_type_ty {
        Some(ty) => quote! { #ty },
        None => quote! { () },
    };

    // Determine whether to generate on_tell_result override
    let is_result = return_type_ty.map(is_result_type).unwrap_or(false);

    let should_generate_on_tell_result = if options.no_log {
        false
    } else if options.force_result {
        if return_type_ty.is_none() {
            return Err(syn::Error::new_spanned(
                &method.sig,
                "`#[handler(result)]` requires a return type, but this method returns `()`",
            ));
        }
        true
    } else {
        is_result
    };

    // Get method name
    let method_name = &method.sig.ident;

    // The generated impl calls the method, so the method's `where` predicates
    // must hold there too. A predicate naming a method lifetime parameter
    // cannot be written on the impl (the lifetime is undeclared there) and
    // stays on the method only.
    let method_lifetimes: Vec<String> = method
        .sig
        .generics
        .lifetimes()
        .map(|param| param.lifetime.ident.to_string())
        .collect();
    let carried_predicates: Vec<syn::WherePredicate> = method
        .sig
        .generics
        .where_clause
        .iter()
        .flat_map(|clause| clause.predicates.iter())
        .filter(|pred| {
            !tokens_contain_lifetime(quote::ToTokens::to_token_stream(*pred), &method_lifetimes)
        })
        .cloned()
        .collect();
    let mut generics = generics.clone();
    if !carried_predicates.is_empty() {
        generics
            .make_where_clause()
            .predicates
            .extend(carried_predicates);
    }

    let (impl_generics, _ty_generics, where_clause) = generics.split_for_impl();

    // Not `Self::Reply`, which is ambiguous on an enum actor that has a `Reply`
    // variant.
    let reply_type = quote! { <Self as ::rsactor::Message<#message_type>>::Reply };

    let on_tell_result_impl = if should_generate_on_tell_result {
        quote! {
            fn on_tell_result(result: &#reply_type, actor_ref: &::rsactor::ActorRef<Self>) {
                if let ::core::result::Result::Err(e) = result {
                    ::rsactor::__log_handler_error(
                        &actor_ref.identity(),
                        ::core::any::type_name::<#message_type>(),
                        e
                    );
                }
            }
        }
    } else {
        quote! {}
    };

    // An attribute macro sees the method's `#[cfg]` unevaluated, and the
    // compiler later strips only the method itself. Copy the cfg onto the
    // generated impl so it is removed together with the method it calls.
    let cfg_attrs = method
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("cfg"));

    // Generate the Message trait implementation
    let impl_tokens = quote! {
        #(#cfg_attrs)*
        impl #impl_generics ::rsactor::Message<#message_type> for #actor_type #where_clause {
            type Reply = #return_type;

            async fn handle(
                &mut self,
                msg: #message_type,
                actor_ref: &::rsactor::ActorRef<Self>,
            ) -> #reply_type {
                self.#method_name(msg, actor_ref).await
            }

            #on_tell_result_impl
        }
    };

    Ok(impl_tokens)
}

/// Whether `tokens` contains the identifier (or keyword) `ident` at any group depth.
fn tokens_contain_ident(tokens: TokenStream2, ident: &str) -> bool {
    tokens.into_iter().any(|tt| match tt {
        proc_macro2::TokenTree::Ident(i) => i == ident,
        proc_macro2::TokenTree::Group(g) => tokens_contain_ident(g.stream(), ident),
        _ => false,
    })
}

/// Whether `tokens` contains a lifetime `'name` for any `name` in `names`, at
/// any group depth. A lifetime is a `'` punct followed by an identifier.
fn tokens_contain_lifetime(tokens: TokenStream2, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    let mut after_apostrophe = false;
    for tt in tokens {
        match tt {
            proc_macro2::TokenTree::Punct(p) => {
                after_apostrophe = p.as_char() == '\'';
                continue;
            }
            proc_macro2::TokenTree::Ident(i) => {
                if after_apostrophe && names.iter().any(|name| i == name) {
                    return true;
                }
            }
            proc_macro2::TokenTree::Group(g) => {
                if tokens_contain_lifetime(g.stream(), names) {
                    return true;
                }
            }
            proc_macro2::TokenTree::Literal(_) => {}
        }
        after_apostrophe = false;
    }
    false
}

// TODO: Future enhancements that could be added:
//
// 1. Support for custom error types in derive macro:
//    #[derive(Actor)]
//    #[actor(error = "MyCustomError")]
//    struct MyActor { ... }
//
// 2. Support for custom Args types:
//    #[derive(Actor)]
//    #[actor(args = "MyArgsType")]
//    struct MyActor { ... }
//
// 3. Handler attribute with options:
//    #[handler(timeout = "5s")]
//    #[handler(priority = "high")]
//    async fn handle_message(&mut self, msg: Msg, _: &ActorRef<Self>) -> Reply
//
// 4. Automatic message struct generation:
//    #[message_handlers]
//    impl MyActor {
//        #[handler]
//        #[message(name = "Increment")]  // Generates struct Increment;
//        async fn handle_increment(&mut self, _: (), _: &ActorRef<Self>) -> u32
//    }
//
// 5. Validation attributes:
//    #[handler]
//    #[validate(non_empty, range(1..100))]
//    async fn handle_set_value(&mut self, msg: SetValue, _: &ActorRef<Self>) -> Result<(), Error>
