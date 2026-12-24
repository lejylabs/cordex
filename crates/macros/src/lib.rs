//! Optional derive macros for `cordex` (`macros` feature).
//!
//! Provides [`CommandArgs`], [`CommandChoice`], [`Subcommands`] and
//! [`CustomId`] without forcing proc-macros
//! on users who prefer the macro-free builder API.

use proc_macro::TokenStream;
use quote::quote;
use syn::parse::Parse;
use syn::{
    Data, DeriveInput, Expr, Fields, GenericArgument, Lit, Meta, PathArguments, Type,
    parse_macro_input,
};

/// Derive `cordex_interactions::CommandChoice` for a unit enum.
///
/// Each variant becomes a Discord string choice. Override the display name or
/// wire value with `#[choice(name = "...", value = "...")]`.
#[proc_macro_derive(CommandChoice, attributes(choice))]
pub fn derive_command_choice(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_command_choice(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Derive `cordex_interactions::CommandArgs` for a struct with named fields.
///
/// Supported field types (and `Option<T>` variants): `String`, `Duration` (typed
/// as text such as `1h30m`), `i64`, `f64`, `bool`, `UserId`, `ChannelId`, `RoleId`, `AttachmentId`, `GenericId` (with
/// `#[arg(mentionable)]`), or any `CommandChoice` enum annotated with
/// `#[arg(choice)]`.
///
/// Supported `#[arg(...)]` attributes:
/// - `name = "..."`, `description = "..."` (or doc comments)
/// - `choice`, `mentionable`, `autocomplete`
/// - `min_value = <i64|f64>`, `max_value = <i64|f64>`
/// - `min_length = <u16>`, `max_length = <u16>`
/// - `channel_types = [GuildText, GuildVoice, ...]`
#[proc_macro_derive(CommandArgs, attributes(arg))]
pub fn derive_command_args(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_command_args(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Derive `cordex_interactions::Subcommands` for an enum.
///
/// Unit variants become subcommands without options; single-field tuple
/// variants `Variant(Args)` become subcommands whose options come from
/// `Args: CommandArgs`. Override names/descriptions with
/// `#[subcommand(name = "...", description = "...")]` or doc comments.
#[proc_macro_derive(Subcommands, attributes(subcommand))]
pub fn derive_subcommands(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_subcommands(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Derive `cordex_interactions::CustomId` for a struct with named fields (or
/// none), stored in the `custom_id` of a button, select menu or modal.
///
/// `#[custom_id(prefix = "...")]` is required: it routes the click, and
/// changing it breaks buttons on old messages. Every field type must
/// implement `CustomIdField`; adding, removing or reordering fields also
/// invalidates old messages.
#[proc_macro_derive(CustomId, attributes(custom_id))]
pub fn derive_custom_id(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_custom_id(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Whether the crate being compiled names `package` in its `Cargo.toml`.
fn manifest_names(package: &str) -> bool {
    std::env::var_os("CARGO_MANIFEST_DIR")
        .map(|dir| std::path::Path::new(&dir).join("Cargo.toml"))
        .and_then(|path| std::fs::read_to_string(path).ok())
        .is_some_and(|manifest| {
            manifest
                .lines()
                .map(|line| line.split('#').next().unwrap_or_default())
                .any(|line| line.contains(package))
        })
}

/// Path of `cordex-interactions`: direct when the crate depends on it,
/// otherwise through the `cordex` facade.
fn interactions_path() -> proc_macro2::TokenStream {
    if manifest_names("cordex-interactions") {
        quote!(::cordex_interactions)
    } else {
        quote!(::cordex::interactions)
    }
}

/// Like [`interactions_path`], for `cordex-model`.
fn model_path() -> proc_macro2::TokenStream {
    if manifest_names("cordex-model") {
        quote!(::cordex_model)
    } else {
        quote!(::cordex::model)
    }
}

fn expand_custom_id(input: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let ident = &input.ident;
    let fields = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(named) => named.named.iter().collect::<Vec<_>>(),
            Fields::Unit => Vec::new(),
            Fields::Unnamed(_) => {
                return Err(syn::Error::new_spanned(
                    ident,
                    "CustomId requires named fields",
                ));
            }
        },
        _ => {
            return Err(syn::Error::new_spanned(
                ident,
                "CustomId can only be derived for structs",
            ));
        }
    };

    let mut prefix: Option<syn::LitStr> = None;
    for attr in &input.attrs {
        if attr.path().is_ident("custom_id") {
            attr.parse_nested_meta(|meta| {
                if !meta.path.is_ident("prefix") {
                    return Err(meta.error("expected `prefix = \"...\"`"));
                }
                prefix = Some(meta.value()?.parse()?);
                Ok(())
            })?;
        }
    }
    let prefix = prefix.ok_or_else(|| {
        syn::Error::new_spanned(ident, "CustomId needs #[custom_id(prefix = \"...\")]")
    })?;
    if prefix.value().is_empty() || prefix.value().chars().count() > 100 {
        return Err(syn::Error::new_spanned(
            &prefix,
            "the prefix must be 1 to 100 characters",
        ));
    }

    let krate = interactions_path();
    let names: Vec<_> = fields.iter().filter_map(|f| f.ident.as_ref()).collect();
    let raw: Vec<_> = (0..names.len())
        .map(|i| quote::format_ident!("field_{i}"))
        .collect();
    Ok(quote! {
        impl #krate::CustomId for #ident {
            const PREFIX: &'static str = #prefix;

            fn to_fields(&self) -> ::std::vec::Vec<::std::string::String> {
                ::std::vec![#(#krate::CustomIdField::to_field(&self.#names)),*]
            }

            fn from_fields(fields: &[&str]) -> ::core::option::Option<Self> {
                let [#(#raw),*] = fields else {
                    return ::core::option::Option::None;
                };
                ::core::option::Option::Some(Self {
                    #(#names: #krate::CustomIdField::from_field(#raw)?),*
                })
            }
        }
    })
}

fn expand_command_choice(input: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let ident = &input.ident;
    let Data::Enum(data_enum) = &input.data else {
        return Err(syn::Error::new_spanned(
            ident,
            "CommandChoice can only be derived for enums",
        ));
    };

    let krate = interactions_path();
    let mut choice_exprs = Vec::with_capacity(data_enum.variants.len());
    let mut match_arms = Vec::with_capacity(data_enum.variants.len());

    for variant in &data_enum.variants {
        if !matches!(variant.fields, Fields::Unit) {
            return Err(syn::Error::new_spanned(
                variant,
                "CommandChoice variants must be unit variants",
            ));
        }
        let v_ident = &variant.ident;
        let mut display_name = v_ident.to_string();
        let mut wire_value = display_name.to_lowercase();

        for attr in &variant.attrs {
            if attr.path().is_ident("choice") {
                attr.parse_nested_meta(|meta| {
                    if meta.path.is_ident("name") {
                        let val: Lit = meta.value()?.parse()?;
                        if let Lit::Str(s) = val {
                            display_name = s.value();
                        }
                    } else if meta.path.is_ident("value") {
                        let val: Lit = meta.value()?.parse()?;
                        if let Lit::Str(s) = val {
                            wire_value = s.value();
                        }
                    }
                    Ok(())
                })?;
            }
        }

        choice_exprs.push(quote! {
            #krate::Choice::string(#display_name, #wire_value)
        });
        match_arms.push(quote! {
            #wire_value => ::core::option::Option::Some(Self::#v_ident)
        });
    }

    Ok(quote! {
        impl #krate::CommandChoice for #ident {
            fn choices() -> ::std::vec::Vec<#krate::Choice> {
                ::std::vec![#(#choice_exprs),*]
            }

            fn from_choice_value(value: &str) -> ::core::option::Option<Self> {
                match value {
                    #(#match_arms,)*
                    _ => ::core::option::Option::None,
                }
            }
        }
    })
}

#[allow(clippy::too_many_lines)]
fn expand_command_args(input: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let ident = &input.ident;
    let Data::Struct(data_struct) = &input.data else {
        return Err(syn::Error::new_spanned(
            ident,
            "CommandArgs can only be derived for structs",
        ));
    };
    let Fields::Named(named) = &data_struct.fields else {
        return Err(syn::Error::new_spanned(
            ident,
            "CommandArgs requires a struct with named fields",
        ));
    };

    let krate = interactions_path();
    let model = model_path();
    let mut option_exprs = Vec::with_capacity(named.named.len());
    let mut field_inits = Vec::with_capacity(named.named.len());

    for field in &named.named {
        let Some(f_ident) = &field.ident else {
            continue;
        };
        let mut opt_name = f_ident.to_string();
        let mut description = extract_doc_comment(&field.attrs).unwrap_or_else(|| opt_name.clone());
        let mut is_choice = false;
        let mut is_mentionable = false;
        let mut is_autocomplete = false;
        let mut min_int: Option<i64> = None;
        let mut max_int: Option<i64> = None;
        let mut min_num: Option<f64> = None;
        let mut max_num: Option<f64> = None;
        let mut min_len: Option<u16> = None;
        let mut max_len: Option<u16> = None;
        let mut channel_types: Vec<syn::Ident> = Vec::new();

        for attr in &field.attrs {
            if attr.path().is_ident("arg") {
                attr.parse_nested_meta(|meta| {
                    if meta.path.is_ident("name") {
                        let val: Lit = meta.value()?.parse()?;
                        if let Lit::Str(s) = val {
                            opt_name = s.value();
                        }
                    } else if meta.path.is_ident("description") {
                        let val: Lit = meta.value()?.parse()?;
                        if let Lit::Str(s) = val {
                            description = s.value();
                        }
                    } else if meta.path.is_ident("choice") {
                        is_choice = true;
                    } else if meta.path.is_ident("mentionable") {
                        is_mentionable = true;
                    } else if meta.path.is_ident("autocomplete") {
                        is_autocomplete = true;
                    } else if meta.path.is_ident("min_value") {
                        let input = meta.value()?;
                        let neg = input.peek(syn::Token![-]);
                        if neg {
                            let _: syn::Token![-] = input.parse()?;
                        }
                        let val: Lit = input.parse()?;
                        match val {
                            Lit::Int(i) => {
                                let v: i64 = i.base10_parse()?;
                                min_int = Some(if neg { -v } else { v });
                            }
                            Lit::Float(f) => {
                                let v: f64 = f.base10_parse()?;
                                min_num = Some(if neg { -v } else { v });
                            }
                            _ => return Err(meta.error("expected integer or float literal")),
                        }
                    } else if meta.path.is_ident("max_value") {
                        let input = meta.value()?;
                        let neg = input.peek(syn::Token![-]);
                        if neg {
                            let _: syn::Token![-] = input.parse()?;
                        }
                        let val: Lit = input.parse()?;
                        match val {
                            Lit::Int(i) => {
                                let v: i64 = i.base10_parse()?;
                                max_int = Some(if neg { -v } else { v });
                            }
                            Lit::Float(f) => {
                                let v: f64 = f.base10_parse()?;
                                max_num = Some(if neg { -v } else { v });
                            }
                            _ => return Err(meta.error("expected integer or float literal")),
                        }
                    } else if meta.path.is_ident("min_length") {
                        let val: Lit = meta.value()?.parse()?;
                        if let Lit::Int(i) = val {
                            min_len = Some(i.base10_parse()?);
                        } else {
                            return Err(meta.error("expected u16 literal"));
                        }
                    } else if meta.path.is_ident("max_length") {
                        let val: Lit = meta.value()?.parse()?;
                        if let Lit::Int(i) = val {
                            max_len = Some(i.base10_parse()?);
                        } else {
                            return Err(meta.error("expected u16 literal"));
                        }
                    } else if meta.path.is_ident("channel_types") {
                        let content;
                        let value = meta.value()?;
                        syn::bracketed!(content in value);
                        let idents = content.parse_terminated(syn::Ident::parse, syn::Token![,])?;
                        channel_types.extend(idents);
                    }
                    Ok(())
                })?;
            }
        }

        let (inner_ty, is_opt) = unwrap_option(&field.ty);
        let req_suffix = if is_opt {
            quote! {}
        } else {
            quote! { .required() }
        };
        let auto_suffix = if is_autocomplete {
            quote! { .autocomplete() }
        } else {
            quote! {}
        };
        let min_int_suffix = min_int.map(|v| quote! { .min_int(#v) });
        let max_int_suffix = max_int.map(|v| quote! { .max_int(#v) });
        let min_num_suffix = min_num.map(|v| quote! { .min_number(#v) });
        let max_num_suffix = max_num.map(|v| quote! { .max_number(#v) });
        let min_len_suffix = min_len.map(|v| quote! { .min_length(#v) });
        let max_len_suffix = max_len.map(|v| quote! { .max_length(#v) });
        let ct_suffix = if channel_types.is_empty() {
            quote! {}
        } else {
            quote! { .channel_types([#(#model::channel::ChannelType::#channel_types),*]) }
        };

        if is_choice {
            option_exprs.push(quote! {
                #krate::CommandOption::string(#opt_name, #description)
                    .choices(<#inner_ty as #krate::CommandChoice>::choices())
                    #req_suffix
            });
            if is_opt {
                field_inits.push(quote! {
                    #f_ident: match options.string_opt(#opt_name)? {
                        ::core::option::Option::Some(raw) => {
                            ::core::option::Option::Some(
                                <#inner_ty as #krate::CommandChoice>::from_choice_value(raw)
                                    .ok_or_else(|| #krate::InteractionError::InvalidCommand(
                                        ::std::format!("invalid choice `{raw}` for option `{}`", #opt_name).into()
                                    ))?
                            )
                        }
                        ::core::option::Option::None => ::core::option::Option::None,
                    }
                });
            } else {
                field_inits.push(quote! {
                    #f_ident: {
                        let raw = options.string(#opt_name)?;
                        <#inner_ty as #krate::CommandChoice>::from_choice_value(raw)
                            .ok_or_else(|| #krate::InteractionError::InvalidCommand(
                                ::std::format!("invalid choice `{raw}` for option `{}`", #opt_name).into()
                            ))?
                    }
                });
            }
            continue;
        }

        if is_mentionable {
            option_exprs.push(quote! {
                #krate::CommandOption::mentionable(#opt_name, #description) #req_suffix
            });
            let parse_expr = if is_opt {
                quote! {
                    options.mentionable_opt(#opt_name)?.map(|m| match m {
                        #krate::Mentionable::User(u) => u.user.id.cast(),
                        #krate::Mentionable::Role(r) => r.id.cast(),
                    })
                }
            } else {
                quote! {
                    match options.mentionable(#opt_name)? {
                        #krate::Mentionable::User(u) => u.user.id.cast(),
                        #krate::Mentionable::Role(r) => r.id.cast(),
                    }
                }
            };
            field_inits.push(quote! { #f_ident: #parse_expr });
            continue;
        }

        let type_name = last_segment_name(inner_ty).unwrap_or_default();
        let (opt_ctor, parse_expr) = match type_name.as_str() {
            "String" => (
                quote! { #krate::CommandOption::string(#opt_name, #description) #req_suffix #min_len_suffix #max_len_suffix #auto_suffix },
                if is_opt {
                    quote! { options.string_opt(#opt_name)?.map(::std::borrow::ToOwned::to_owned) }
                } else {
                    quote! { options.string(#opt_name)?.to_owned() }
                },
            ),
            "Duration" => (
                quote! { #krate::CommandOption::string(#opt_name, #description) #req_suffix #auto_suffix },
                if is_opt {
                    quote! { options.duration_opt(#opt_name)? }
                } else {
                    quote! { options.duration(#opt_name)? }
                },
            ),
            "i64" => (
                quote! { #krate::CommandOption::integer(#opt_name, #description) #req_suffix #min_int_suffix #max_int_suffix #auto_suffix },
                if is_opt {
                    quote! { options.integer_opt(#opt_name)? }
                } else {
                    quote! { options.integer(#opt_name)? }
                },
            ),
            "f64" => (
                quote! { #krate::CommandOption::number(#opt_name, #description) #req_suffix #min_num_suffix #max_num_suffix #auto_suffix },
                if is_opt {
                    quote! { options.number_opt(#opt_name)? }
                } else {
                    quote! { options.number(#opt_name)? }
                },
            ),
            "bool" => (
                quote! { #krate::CommandOption::boolean(#opt_name, #description) #req_suffix },
                if is_opt {
                    quote! { options.boolean_opt(#opt_name)? }
                } else {
                    quote! { options.boolean(#opt_name)? }
                },
            ),
            "UserId" => (
                quote! { #krate::CommandOption::user(#opt_name, #description) #req_suffix },
                if is_opt {
                    quote! { options.user_id_opt(#opt_name)? }
                } else {
                    quote! { options.user_id(#opt_name)? }
                },
            ),
            "ChannelId" => (
                quote! { #krate::CommandOption::channel(#opt_name, #description) #req_suffix #ct_suffix },
                if is_opt {
                    quote! { options.channel_id_opt(#opt_name)? }
                } else {
                    quote! { options.channel_id(#opt_name)? }
                },
            ),
            "RoleId" => (
                quote! { #krate::CommandOption::role(#opt_name, #description) #req_suffix },
                if is_opt {
                    quote! { options.role_id_opt(#opt_name)? }
                } else {
                    quote! { options.role_id(#opt_name)? }
                },
            ),
            "AttachmentId" => (
                quote! { #krate::CommandOption::attachment(#opt_name, #description) #req_suffix },
                if is_opt {
                    quote! { options.attachment_opt(#opt_name)?.map(|a| a.id) }
                } else {
                    quote! { options.attachment(#opt_name)?.id }
                },
            ),
            _ => {
                return Err(syn::Error::new_spanned(
                    inner_ty,
                    "unsupported CommandArgs field type (expected String, Duration, i64, f64, bool, UserId, ChannelId, RoleId, AttachmentId, #[arg(mentionable)], or #[arg(choice)])",
                ));
            }
        };

        option_exprs.push(opt_ctor);
        field_inits.push(quote! { #f_ident: #parse_expr });
    }

    Ok(quote! {
        impl #krate::CommandArgs for #ident {
            fn options() -> ::std::vec::Vec<#krate::CommandOption> {
                ::std::vec![#(#option_exprs),*]
            }

            fn from_options(
                options: &#krate::CommandOptions<'_>,
            ) -> ::core::result::Result<Self, #krate::InteractionError> {
                ::core::result::Result::Ok(Self {
                    #(#field_inits,)*
                })
            }
        }
    })
}

fn expand_subcommands(input: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let ident = &input.ident;
    let Data::Enum(data_enum) = &input.data else {
        return Err(syn::Error::new_spanned(
            ident,
            "Subcommands can only be derived for enums",
        ));
    };

    let krate = interactions_path();
    let mut sub_exprs = Vec::with_capacity(data_enum.variants.len());
    let mut match_arms = Vec::with_capacity(data_enum.variants.len());

    for variant in &data_enum.variants {
        let v_ident = &variant.ident;
        let mut sub_name = v_ident.to_string().to_lowercase();
        let mut description =
            extract_doc_comment(&variant.attrs).unwrap_or_else(|| sub_name.clone());

        for attr in &variant.attrs {
            if attr.path().is_ident("subcommand") {
                attr.parse_nested_meta(|meta| {
                    if meta.path.is_ident("name") {
                        let val: Lit = meta.value()?.parse()?;
                        if let Lit::Str(s) = val {
                            sub_name = s.value();
                        }
                    } else if meta.path.is_ident("description") {
                        let val: Lit = meta.value()?.parse()?;
                        if let Lit::Str(s) = val {
                            description = s.value();
                        }
                    }
                    Ok(())
                })?;
            }
        }

        match &variant.fields {
            Fields::Unit => {
                sub_exprs.push(quote! {
                    #krate::CommandOption::subcommand(#sub_name, #description)
                });
                match_arms.push(quote! {
                    #sub_name => ::core::result::Result::Ok(Self::#v_ident)
                });
            }
            Fields::Unnamed(unnamed) if unnamed.unnamed.len() == 1 => {
                let inner_ty = &unnamed.unnamed[0].ty;
                sub_exprs.push(quote! {
                    {
                        let mut sub = #krate::CommandOption::subcommand(#sub_name, #description);
                        for opt in <#inner_ty as #krate::CommandArgs>::options() {
                            sub = sub.option(opt);
                        }
                        sub
                    }
                });
                match_arms.push(quote! {
                    #sub_name => ::core::result::Result::Ok(Self::#v_ident(
                        <#inner_ty as #krate::CommandArgs>::from_options(options)?
                    ))
                });
            }
            _ => {
                return Err(syn::Error::new_spanned(
                    variant,
                    "Subcommands variants must be unit variants or single-field tuple variants `Variant(Args)`",
                ));
            }
        }
    }

    Ok(quote! {
        impl #krate::Subcommands for #ident {
            fn subcommands() -> ::std::vec::Vec<#krate::CommandOption> {
                ::std::vec![#(#sub_exprs),*]
            }

            fn from_options(
                options: &#krate::CommandOptions<'_>,
            ) -> ::core::result::Result<Self, #krate::InteractionError> {
                let path = options.subcommand();
                let name = path.last().copied().ok_or_else(|| {
                    #krate::InteractionError::InvalidCommand(
                        "missing subcommand".into(),
                    )
                })?;
                match name {
                    #(#match_arms,)*
                    other => ::core::result::Result::Err(
                        #krate::InteractionError::InvalidCommand(
                            ::std::format!("unknown subcommand `{other}`").into(),
                        ),
                    ),
                }
            }
        }
    })
}

fn unwrap_option(ty: &Type) -> (&Type, bool) {
    if let Type::Path(tp) = ty
        && let Some(seg) = tp.path.segments.last()
        && seg.ident == "Option"
        && let PathArguments::AngleBracketed(args) = &seg.arguments
        && let Some(GenericArgument::Type(inner)) = args.args.first()
    {
        return (inner, true);
    }
    (ty, false)
}

fn last_segment_name(ty: &Type) -> Option<String> {
    if let Type::Path(tp) = ty {
        tp.path.segments.last().map(|s| s.ident.to_string())
    } else {
        None
    }
}

fn extract_doc_comment(attrs: &[syn::Attribute]) -> Option<String> {
    for attr in attrs {
        if attr.path().is_ident("doc")
            && let Meta::NameValue(nv) = &attr.meta
            && let Expr::Lit(expr_lit) = &nv.value
            && let Lit::Str(s) = &expr_lit.lit
        {
            let trimmed = s.value().trim().to_owned();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}
