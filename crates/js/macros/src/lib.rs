//! `#[derive(Trace)]` для типов, живущих в куче cppgc (ADR 001, ADR 014).
//!
//! Обходит все поля, кроме помеченных `#[no_trace]`; такое поле обязано быть
//! `Send` (GC-ссылки не `Send`), иначе ошибка компиляции. Тип с `Drop` —
//! тоже ошибка: деструктор при подметании мог бы вынести GC-ссылку из объекта.
//! Порождает `unsafe impl Trace`: это и есть безопасный путь к трейту, ручная
//! реализация в крейтах с `forbid(unsafe_code)` невозможна.
#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, parse_macro_input};

#[proc_macro_derive(Trace, attributes(no_trace))]
pub fn derive_trace(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    let body = match &input.data {
        Data::Struct(s) => trace_fields(&s.fields, quote!(self.)),
        Data::Enum(e) => {
            let arms = e.variants.iter().map(|v| {
                let vname = &v.ident;
                match &v.fields {
                    Fields::Named(f) => {
                        let binds: Vec<_> = f
                            .named
                            .iter()
                            .map(|f| {
                                let id = f.ident.as_ref().expect("named field");
                                if skip(f) { quote!(#id: _) } else { quote!(#id) }
                            })
                            .collect();
                        let calls = f.named.iter().filter(|f| !skip(f)).map(|f| {
                            let id = f.ident.as_ref().expect("named field");
                            quote!(::untra_js::Trace::trace(#id, visitor);)
                        });
                        quote!(Self::#vname { #(#binds),* } => { #(#calls)* })
                    }
                    Fields::Unnamed(f) => {
                        let binds: Vec<_> = (0..f.unnamed.len())
                            .map(|i| {
                                syn::Ident::new(&format!("f{i}"), proc_macro2::Span::call_site())
                            })
                            .collect();
                        let calls = f
                            .unnamed
                            .iter()
                            .zip(&binds)
                            .filter(|(f, _)| !skip(f))
                            .map(|(_, b)| quote!(::untra_js::Trace::trace(#b, visitor);));
                        let pats = f
                            .unnamed
                            .iter()
                            .zip(&binds)
                            .map(|(f, b)| if skip(f) { quote!(_) } else { quote!(#b) });
                        quote!(Self::#vname ( #(#pats),* ) => { #(#calls)* })
                    }
                    Fields::Unit => quote!(Self::#vname => {}),
                }
            });
            quote!(match self { #(#arms)* })
        }
        Data::Union(_) => {
            return syn::Error::new_spanned(name, "Trace нельзя вывести для union")
                .to_compile_error()
                .into();
        }
    };

    let asserts: Vec<_> = no_trace_types(&input.data)
        .into_iter()
        .map(|t| quote!(::untra_js::__private::assert_no_gc::<#t>();))
        .collect();
    let name_str = name.to_string();
    let cname = syn::LitCStr::new(
        &std::ffi::CString::new(name_str.clone()).expect("имя без NUL"),
        proc_macro2::Span::call_site(),
    );
    quote! {
        // SAFETY: `trace` посещает каждое поле, кроме `#[no_trace]`, а такие
        // поля `Send` (проверено `assert_no_gc`) и GC-ссылок не содержат.
        unsafe impl #impl_generics ::untra_js::Trace for #name #ty_generics #where_clause {
            const NAME: &'static str = #name_str;
            const CNAME: &'static ::core::ffi::CStr = #cname;
            #[allow(unused_variables)]
            fn trace(&self, visitor: &mut ::untra_js::Visitor<'_>) {
                #(#asserts)*
                #body
            }
        }
        // Тип с `Drop` не может быть GC-объектом: конфликт реализаций ниже.
        const _: () = {
            trait UntraTraceMustNotImplDrop {}
            #[allow(drop_bounds)]
            impl<T: ::core::ops::Drop + ?::core::marker::Sized> UntraTraceMustNotImplDrop for T {}
            impl #impl_generics UntraTraceMustNotImplDrop for #name #ty_generics #where_clause {}
        };
    }
    .into()
}

fn no_trace_types(data: &Data) -> Vec<syn::Type> {
    let fields: Vec<&syn::Field> = match data {
        Data::Struct(s) => s.fields.iter().collect(),
        Data::Enum(e) => e.variants.iter().flat_map(|v| v.fields.iter()).collect(),
        Data::Union(_) => Vec::new(),
    };
    fields.into_iter().filter(|f| skip(f)).map(|f| f.ty.clone()).collect()
}

fn skip(f: &syn::Field) -> bool {
    f.attrs.iter().any(|a| a.path().is_ident("no_trace"))
}

fn trace_fields(fields: &Fields, prefix: proc_macro2::TokenStream) -> proc_macro2::TokenStream {
    let calls: Vec<_> = match fields {
        Fields::Named(f) => f
            .named
            .iter()
            .filter(|f| !skip(f))
            .map(|f| {
                let id = f.ident.as_ref().expect("named field");
                quote!(::untra_js::Trace::trace(&#prefix #id, visitor);)
            })
            .collect(),
        Fields::Unnamed(f) => f
            .unnamed
            .iter()
            .enumerate()
            .filter(|(_, f)| !skip(f))
            .map(|(i, _)| {
                let idx = syn::Index::from(i);
                quote!(::untra_js::Trace::trace(&#prefix #idx, visitor);)
            })
            .collect(),
        Fields::Unit => Vec::new(),
    };
    quote!(#(#calls)*)
}
