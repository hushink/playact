use std::collections::HashSet;

use proc_macro2::TokenStream;
use quote::quote;
use syn::meta::ParseNestedMeta;
use syn::{Data, DeriveInput, Fields, Ident, LitStr};

use crate::playact_path;

pub(crate) fn expand(input: DeriveInput) -> syn::Result<TokenStream> {
    let path = playact_path();
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "BlackboardState can only be derived for structs with named fields",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "BlackboardState requires a struct with named fields",
        ));
    };
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            &input.generics,
            "BlackboardState does not support generic parameters",
        ));
    }

    let mut prefix: Option<LitStr> = None;
    for attr in &input.attrs {
        if attr.path().is_ident("blackboard") {
            attr.parse_nested_meta(|meta| parse_struct_attr(&mut prefix, meta))?;
        }
    }

    let struct_ident = &input.ident;
    let struct_name = input.ident.to_string();
    let struct_lit = LitStr::new(&struct_name, input.ident.span());
    let mut seen_consts = HashSet::new();
    let mut seen_keys = HashSet::new();
    let mut consts = Vec::new();
    let mut const_idents = Vec::new();
    let mut field_idents = Vec::new();
    let mut field_types = Vec::new();

    for field in &fields.named {
        let Some(ident) = field.ident.as_ref() else {
            continue;
        };
        let mut rename: Option<LitStr> = None;
        for attr in &field.attrs {
            if attr.path().is_ident("blackboard") {
                attr.parse_nested_meta(|meta| parse_field_attr(&mut rename, meta))?;
            }
        }
        let field_name = ident.to_string();
        let plain_name = field_name.strip_prefix("r#").unwrap_or(&field_name);
        let suffix = match rename {
            Some(rename) => rename.value(),
            None => plain_name.to_string(),
        };
        if suffix.trim().is_empty() {
            return Err(syn::Error::new_spanned(
                ident,
                "BlackboardState key name cannot be empty",
            ));
        }
        let const_name = to_const_name(plain_name);
        if !seen_consts.insert(const_name.clone()) {
            return Err(syn::Error::new_spanned(
                ident,
                format!("duplicate BlackboardState key constant `{const_name}`"),
            ));
        }
        let full_key = match &prefix {
            Some(prefix) => format!("{}.{}", prefix.value(), suffix),
            None => format!("{{module_path}}::{struct_name}.{suffix}"),
        };
        if !seen_keys.insert(full_key) {
            return Err(syn::Error::new_spanned(
                ident,
                format!("duplicate BlackboardState key for field `{ident}`"),
            ));
        }
        let const_ident = Ident::new(&const_name, ident.span());
        let ty = &field.ty;
        let suffix_lit = LitStr::new(&suffix, ident.span());
        let key_expr = match &prefix {
            Some(prefix) => {
                let full = format!("{}.{}", prefix.value(), suffix);
                let full_lit = LitStr::new(&full, ident.span());
                quote!(#path::Key::new(#full_lit))
            }
            None => quote!(#path::Key::new(concat!(
                module_path!(),
                "::",
                #struct_lit,
                ".",
                #suffix_lit
            ))),
        };
        consts.push(quote! {
            #[doc = concat!("Typed blackboard key for `", stringify!(#ident), "`.")]
            pub const #const_ident: #path::Key<#ty> = #key_expr;
        });
        const_idents.push(const_ident);
        field_idents.push(ident.clone());
        field_types.push(ty.clone());
    }

    let where_clause = if field_types.is_empty() {
        quote!()
    } else {
        let bounds = field_types
            .iter()
            .map(|ty| quote!(#ty: ::core::clone::Clone));
        quote!(where #(#bounds),*)
    };
    Ok(quote! {
        impl #struct_ident {
            #(#consts)*

            /// Writes all fields to the blackboard, overwriting existing values.
            pub fn write_to(&self, board: &mut #path::Blackboard) #where_clause {
                #(
                    board.set(
                        &Self::#const_idents,
                        ::core::clone::Clone::clone(&self.#field_idents),
                    );
                )*
            }

            /// Reads all fields from the blackboard, returning `None` if any key
            /// is missing.
            pub fn read_from(board: &#path::Blackboard) -> ::core::option::Option<Self> #where_clause {
                ::core::option::Option::Some(Self {
                    #(
                        #field_idents: ::core::clone::Clone::clone(
                            board.get(&Self::#const_idents)?,
                        ),
                    )*
                })
            }
        }
    })
}

fn parse_struct_attr(prefix: &mut Option<LitStr>, meta: ParseNestedMeta<'_>) -> syn::Result<()> {
    if meta.path.is_ident("prefix") {
        if prefix.is_some() {
            return Err(meta.error("duplicate `prefix` option"));
        }
        let value: LitStr = meta.value()?.parse()?;
        if value.value().trim().is_empty() {
            return Err(meta.error("prefix cannot be empty"));
        }
        *prefix = Some(value);
        Ok(())
    } else {
        Err(meta.error("unknown #[blackboard(...)] option; expected `prefix`"))
    }
}

fn parse_field_attr(rename: &mut Option<LitStr>, meta: ParseNestedMeta<'_>) -> syn::Result<()> {
    if meta.path.is_ident("rename") {
        if rename.is_some() {
            return Err(meta.error("duplicate `rename` option"));
        }
        let value: LitStr = meta.value()?.parse()?;
        if value.value().trim().is_empty() {
            return Err(meta.error("rename cannot be empty"));
        }
        *rename = Some(value);
        Ok(())
    } else {
        Err(meta.error("unknown #[blackboard(...)] field option; expected `rename`"))
    }
}

fn to_const_name(name: &str) -> String {
    let mut out = String::new();
    for (index, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() && index > 0 && !out.ends_with('_') {
            out.push('_');
        }
        out.push(ch.to_ascii_uppercase());
    }
    out
}
