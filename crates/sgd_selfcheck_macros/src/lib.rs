//! `#[view_test]`: replaces `#[gpui::test]` on a view test (`fn name(cx: &mut TestAppContext)`).
//!
//! - In `cargo test` it is `#[gpui::test]` exactly: the test runs under libtest on its own thread.
//! - With the `selfcheck` feature the function is also registered in `sgd_app::selfcheck`'s registry, so the binary's
//!   `--selfcheck --area <name>` runs the very same steps on GPUI's test platform, in a release build, without a window.
//!
//! The registry entry carries the function's module path (`sgd_app::views::changes::tests::name`), from which the
//! area is chosen (`selfcheck::registry::area_of`).

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{FnArg, ItemFn, Type, parse_macro_input};

#[proc_macro_attribute]
pub fn view_test(arguments: TokenStream, item: TokenStream) -> TokenStream {
    let arguments = TokenStream2::from(arguments);
    let function = parse_macro_input!(item as ItemFn);
    match expand(arguments, function) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

fn expand(arguments: TokenStream2, function: ItemFn) -> syn::Result<TokenStream2> {
    if function.sig.asyncness.is_some() {
        return Err(syn::Error::new_spanned(&function.sig, "a view test is not async"));
    }
    let takes_only_a_context = function.sig.inputs.len() == 1
        && matches!(
            function.sig.inputs.first(),
            Some(FnArg::Typed(argument))
                if matches!(&*argument.ty, Type::Reference(reference)
                    if matches!(&*reference.elem, Type::Path(path)
                        if path.path.segments.last().is_some_and(|segment| segment.ident == "TestAppContext")))
        );
    if !takes_only_a_context {
        return Err(syn::Error::new_spanned(&function.sig, "a view test takes one `&mut TestAppContext`"));
    }

    let name = function.sig.ident.clone();
    let body = format_ident!("__view_test_{}", name);
    let mut plain = function;
    plain.sig.ident = body.clone();
    // The doc comments and other attributes stay with the plain function.
    let gpui_arguments = if arguments.is_empty() { quote!() } else { quote!((#arguments)) };

    Ok(quote! {
        #[cfg(any(test, feature = "selfcheck"))]
        #plain

        #[cfg(test)]
        #[gpui::test #gpui_arguments]
        fn #name(cx: &mut gpui::TestAppContext) {
            #body(cx)
        }

        #[cfg(feature = "selfcheck")]
        ::inventory::submit! {
            crate::selfcheck::Check {
                name: concat!(module_path!(), "::", stringify!(#name)),
                run: #body,
            }
        }
    })
}
