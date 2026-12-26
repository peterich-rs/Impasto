use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::{
    Data, DeriveInput, Error, Expr, ExprLit, Fields, Lit, LitStr, Meta, Path, Result, Type,
    punctuated::Punctuated, token::Comma,
};

struct ErrorAttrs {
    scope: LitStr,
    fixed_code: Option<LitStr>,
    code_fn: Option<Path>,
    codes: Option<Vec<LitStr>>,
    fallback: Option<LitStr>,
}

fn parse_error_attrs(input: &DeriveInput) -> Result<ErrorAttrs> {
    let mut scope: Option<LitStr> = None;
    let mut fixed_code: Option<LitStr> = None;
    let mut code_fn: Option<Path> = None;
    let mut codes: Option<Vec<LitStr>> = None;
    let mut fallback: Option<LitStr> = None;

    for attr in &input.attrs {
        if !attr.path().is_ident("impasto") {
            continue;
        }
        let nested = attr.parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)?;
        for meta in nested {
            match meta {
                Meta::NameValue(nv) if nv.path.is_ident("scope") => {
                    scope = Some(lit_str(&nv.value)?);
                }
                Meta::NameValue(nv) if nv.path.is_ident("code") => {
                    fixed_code = Some(lit_str(&nv.value)?);
                }
                Meta::NameValue(nv) if nv.path.is_ident("fallback") => {
                    fallback = Some(lit_str(&nv.value)?);
                }
                Meta::NameValue(nv) if nv.path.is_ident("code_fn") => {
                    let s = lit_str(&nv.value)?;
                    code_fn = Some(s.parse::<Path>()?);
                }
                Meta::List(list) if list.path.is_ident("codes") => {
                    let items =
                        list.parse_args_with(Punctuated::<LitStr, Comma>::parse_terminated)?;
                    codes = Some(items.into_iter().collect());
                }
                other => {
                    return Err(Error::new_spanned(
                        other,
                        "unsupported #[impasto(...)] option for ImpastoError",
                    ));
                }
            }
        }
    }

    let scope = scope.ok_or_else(|| {
        Error::new_spanned(
            &input.ident,
            "#[derive(ImpastoError)] requires #[impasto(scope = \"...\")]",
        )
    })?;

    Ok(ErrorAttrs {
        scope,
        fixed_code,
        code_fn,
        codes,
        fallback,
    })
}

fn lit_str(expr: &Expr) -> Result<LitStr> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Str(s), ..
        }) => Ok(s.clone()),
        _ => Err(Error::new_spanned(expr, "expected a string literal")),
    }
}

fn is_str_ref(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Reference(reference)
            if matches!(&*reference.elem, Type::Path(path) if path.path.is_ident("str"))
    )
}

fn message_expr(access: Tokens, ty: &Type) -> Tokens {
    if is_str_ref(ty) {
        quote! { ::std::borrow::ToOwned::to_owned(#access) }
    } else {
        quote! { ::std::clone::Clone::clone(&#access) }
    }
}

fn to_kebab_case(ident: &str) -> String {
    let mut out = String::with_capacity(ident.len() + 4);
    for (idx, ch) in ident.chars().enumerate() {
        if ch.is_uppercase() {
            if idx > 0 {
                out.push('-');
            }
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn derive_error(input: DeriveInput) -> Result<Tokens> {
    let attrs = parse_error_attrs(&input)?;
    let ident = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let scope = &attrs.scope;

    let mut extra_impls: Vec<Tokens> = Vec::new();

    let (code_body, message_body) = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(fields) => {
                let code_field = fields
                    .named
                    .iter()
                    .find(|field| field.ident.as_ref().is_some_and(|name| name == "code"));
                let message_field = fields
                    .named
                    .iter()
                    .find(|field| field.ident.as_ref().is_some_and(|name| name == "message"))
                    .ok_or_else(|| {
                        Error::new_spanned(
                            ident,
                            "named-field ImpastoError struct requires a `message` field",
                        )
                    })?;

                let code_body = if let Some(code_fn) = &attrs.code_fn {
                    quote! { #code_fn(self) }
                } else if let Some(fixed) = &attrs.fixed_code {
                    quote! { #fixed }
                } else if code_field.is_some() {
                    quote! { self.code }
                } else {
                    return Err(Error::new_spanned(
                        ident,
                        "named-field ImpastoError struct requires a `code` field, `code = \"...\"`, or `code_fn = \"...\"`",
                    ));
                };
                let message_body = message_expr(quote! { self.message }, &message_field.ty);
                (code_body, message_body)
            }
            Fields::Unnamed(fields) => match fields.unnamed.len() {
                1 => {
                    let field = &fields.unnamed[0];
                    if let Some(codes) = &attrs.codes {
                        let fallback = attrs
                            .fallback
                            .as_ref()
                            .map_or_else(|| quote! { "platform" }, |lit| quote! { #lit });
                        let code_body = quote! {
                            self.0.map_code(&[#(#codes),*], #fallback)
                        };
                        let message_body = quote! { ::std::clone::Clone::clone(&self.0.message) };
                        (code_body, message_body)
                    } else if let Some(code_fn) = &attrs.code_fn {
                        let code_body = quote! { #code_fn(self) };
                        let message_body = message_expr(quote! { self.0 }, &field.ty);
                        (code_body, message_body)
                    } else if let Some(fixed) = &attrs.fixed_code {
                        let code_body = quote! { #fixed };
                        let message_body = message_expr(quote! { self.0 }, &field.ty);
                        (code_body, message_body)
                    } else {
                        return Err(Error::new_spanned(
                            ident,
                            "newtype ImpastoError struct requires `code = \"...\"`, `codes(...)`, or `code_fn = \"...\"`",
                        ));
                    }
                }
                2 => {
                    let msg_field = &fields.unnamed[1];
                    let code_body = if let Some(code_fn) = &attrs.code_fn {
                        quote! { #code_fn(self) }
                    } else if let Some(fixed) = &attrs.fixed_code {
                        quote! { #fixed }
                    } else {
                        quote! { self.0 }
                    };
                    let message_body = message_expr(quote! { self.1 }, &msg_field.ty);
                    (code_body, message_body)
                }
                _ => {
                    return Err(Error::new_spanned(
                        ident,
                        "tuple ImpastoError struct must have 1 or 2 fields",
                    ));
                }
            },
            Fields::Unit => {
                return Err(Error::new_spanned(
                    ident,
                    "unit structs cannot derive ImpastoError",
                ));
            }
        },
        Data::Enum(data) => {
            let mut code_arms = Vec::with_capacity(data.variants.len());
            let mut message_arms = Vec::with_capacity(data.variants.len());
            let mut use_per_variant_message = false;

            for variant in &data.variants {
                let mut variant_code: Option<LitStr> = None;
                let mut transparent = false;
                let mut variant_codes: Option<Vec<LitStr>> = None;
                let mut variant_fallback: Option<LitStr> = None;

                for attr in &variant.attrs {
                    if !attr.path().is_ident("impasto") {
                        continue;
                    }
                    let nested =
                        attr.parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)?;
                    for meta in nested {
                        match meta {
                            Meta::NameValue(nv) if nv.path.is_ident("code") => {
                                variant_code = Some(lit_str(&nv.value)?);
                            }
                            Meta::Path(path) if path.is_ident("transparent") => {
                                transparent = true;
                            }
                            Meta::List(list) if list.path.is_ident("codes") => {
                                let items = list.parse_args_with(
                                    Punctuated::<LitStr, Comma>::parse_terminated,
                                )?;
                                variant_codes = Some(items.into_iter().collect());
                            }
                            Meta::NameValue(nv) if nv.path.is_ident("fallback") => {
                                variant_fallback = Some(lit_str(&nv.value)?);
                            }
                            other => {
                                return Err(Error::new_spanned(
                                    other,
                                    "unsupported #[impasto(...)] option on ImpastoError variant",
                                ));
                            }
                        }
                    }
                }

                let v_ident = &variant.ident;

                if transparent {
                    use_per_variant_message = true;
                    let Fields::Unnamed(fields) = &variant.fields else {
                        return Err(Error::new_spanned(
                            variant,
                            "#[impasto(transparent)] requires a single-field tuple variant",
                        ));
                    };
                    if fields.unnamed.len() != 1 {
                        return Err(Error::new_spanned(
                            variant,
                            "#[impasto(transparent)] requires exactly one tuple field",
                        ));
                    }
                    let inner_ty = &fields.unnamed[0].ty;
                    let effective_codes = variant_codes.as_ref().or(attrs.codes.as_ref());
                    let effective_fallback = variant_fallback.as_ref().or(attrs.fallback.as_ref());

                    if let Some(codes) = effective_codes {
                        let fallback = effective_fallback
                            .map_or_else(|| quote! { "platform" }, |lit| quote! { #lit });
                        code_arms.push(quote! {
                            Self::#v_ident(inner) => inner.map_code(&[#(#codes),*], #fallback)
                        });
                        message_arms.push(quote! {
                            Self::#v_ident(inner) => ::std::clone::Clone::clone(&inner.message)
                        });
                    } else {
                        code_arms.push(quote! {
                            Self::#v_ident(inner) => ::impasto::ImpastoError::code(inner)
                        });
                        message_arms.push(quote! {
                            Self::#v_ident(inner) => ::impasto::ImpastoError::message(inner)
                        });
                    }

                    extra_impls.push(quote! {
                        impl #impl_generics ::std::convert::From<#inner_ty> for #ident #ty_generics #where_clause {
                            fn from(error: #inner_ty) -> Self {
                                Self::#v_ident(error)
                            }
                        }
                    });
                    continue;
                }

                if variant_code.is_none()
                    && let Fields::Unnamed(fields) = &variant.fields
                    && fields.unnamed.len() == 2
                {
                    use_per_variant_message = true;
                    let msg_field = &fields.unnamed[1];
                    let msg = if is_str_ref(&msg_field.ty) {
                        quote! { ::std::borrow::ToOwned::to_owned(*msg) }
                    } else {
                        quote! { ::std::clone::Clone::clone(msg) }
                    };
                    code_arms.push(quote! { Self::#v_ident(code, _) => *code });
                    message_arms.push(quote! { Self::#v_ident(_, msg) => #msg });
                    continue;
                }

                let code_lit = variant_code.unwrap_or_else(|| {
                    LitStr::new(
                        &to_kebab_case(&variant.ident.to_string()),
                        variant.ident.span(),
                    )
                });
                match &variant.fields {
                    Fields::Unit => {
                        code_arms.push(quote! { Self::#v_ident => #code_lit });
                        message_arms.push(quote! {
                            Self::#v_ident => ::std::string::ToString::to_string(self)
                        });
                    }
                    Fields::Unnamed(fields) => {
                        code_arms.push(quote! { Self::#v_ident(..) => #code_lit });
                        if fields.unnamed.len() == 1 {
                            let msg_field = &fields.unnamed[0];
                            let msg = if is_str_ref(&msg_field.ty) {
                                quote! { ::std::borrow::ToOwned::to_owned(*msg) }
                            } else {
                                quote! { ::std::clone::Clone::clone(msg) }
                            };
                            message_arms.push(quote! { Self::#v_ident(msg) => #msg });
                        } else {
                            message_arms.push(quote! {
                                Self::#v_ident(..) => ::std::string::ToString::to_string(self)
                            });
                        }
                    }
                    Fields::Named(fields) => {
                        code_arms.push(quote! { Self::#v_ident { .. } => #code_lit });
                        if let Some(msg_field) = fields.named.iter().find(|field| {
                            field.ident.as_ref().is_some_and(|name| name == "message")
                        }) {
                            let msg = if is_str_ref(&msg_field.ty) {
                                quote! { ::std::borrow::ToOwned::to_owned(*message) }
                            } else {
                                quote! { ::std::clone::Clone::clone(message) }
                            };
                            message_arms.push(quote! { Self::#v_ident { message, .. } => #msg });
                        } else {
                            message_arms.push(quote! {
                                Self::#v_ident { .. } => ::std::string::ToString::to_string(self)
                            });
                        }
                    }
                }
            }

            let code_body = quote! {
                match self {
                    #(#code_arms,)*
                }
            };
            let message_body = if use_per_variant_message {
                quote! {
                    match self {
                        #(#message_arms,)*
                    }
                }
            } else {
                quote! { ::std::string::ToString::to_string(self) }
            };
            (code_body, message_body)
        }
        Data::Union(_) => {
            return Err(Error::new_spanned(
                ident,
                "unions cannot derive ImpastoError",
            ));
        }
    };

    Ok(quote! {
        impl #impl_generics ::impasto::ImpastoError for #ident #ty_generics #where_clause {
            fn scope(&self) -> &'static str {
                #scope
            }

            fn code(&self) -> &'static str {
                #code_body
            }

            fn message(&self) -> ::std::string::String {
                #message_body
            }
        }

        #(#extra_impls)*
    })
}
