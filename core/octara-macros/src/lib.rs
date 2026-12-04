//! Octara component provenance and reactive stores.

#[cfg(feature = "shader")]
mod shader;
mod store;
mod ui;
mod ui_template;

use proc_macro::TokenStream;
use syn::{DeriveInput, ItemFn, parse_macro_input};

/// Marks an ordinary Rust view function so mounted nodes carry its component provenance.
///
/// A component that allocates state takes an explicit `&mut BuildCx<'_>` argument. Pure
/// components need no context. The function keeps its return type and runs synchronously.
///
/// Literal builder subtrees written with absolute Octara paths, such as
/// `::octara::view::vstack().child(::octara::view::text("Title")).into_view()`, can
/// mount from a constant blueprint. Dynamic children mount into ordered patch slots.
#[proc_macro_attribute]
pub fn ui(attr: TokenStream, item: TokenStream) -> TokenStream {
    let function = parse_macro_input!(item as ItemFn);
    ui::expand(function, !attr.is_empty()).unwrap_or_else(syn::Error::into_compile_error).into()
}

/// Generates a reactive accessor for every named field of a struct.
///
/// Create a store with `cx.store(value)`, then use `store.field()` with `r.with`,
/// `w.set`, or `w.mutate`. Each accessor has the field's name and visibility.
/// Annotate a field with `#[store(nested)]` to expose the accessors of another
/// derived store. Leaf fields need `PartialEq` for precise replacement.
#[proc_macro_derive(Store, attributes(store))]
pub fn store(item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as DeriveInput);
    store::expand(&input).unwrap_or_else(syn::Error::into_compile_error).into()
}

/// Compiles a WebGPU fragment callable into an `octara::ShaderArtifact`.
#[cfg(feature = "shader")]
#[proc_macro]
pub fn octara_shader(input: TokenStream) -> TokenStream {
    shader::octara_shader(input)
}

#[cfg(feature = "shader")]
#[doc(hidden)]
#[proc_macro]
pub fn __octara_compile_shader(input: TokenStream) -> TokenStream {
    shader::__octara_compile_shader(input)
}
