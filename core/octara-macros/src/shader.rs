//! Compile-time validation of custom WebGPU materials and backdrop effects.

use octara_shader_compiler::{Kind, compile_fused};
use proc_macro::TokenStream;
use proc_macro_crate::FoundCrate;
use proc_macro2::Span;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Ident, LitStr, Token, bracketed, parse_macro_input};

/// Compiles a WebGPU fragment callable into an `octara::ShaderArtifact`.
///
/// A material receives a `MaterialInput` with `uv: vec2f` (normalized box coordinates),
/// `params: vec4f`, and `time: f32` (seconds). A backdrop receives a `BackdropInput`
/// with those fields and `pixel: vec2f` (texels relative to the cropped background
/// texture's origin), plus the background as a `texture_2d<f32>` of premultiplied
/// linear-light RGBA captured from the draws beneath the effect. Octara supplies the
/// input structure for the selected kind. Both callables return straight linear-light RGBA.
/// The frame clock is available when the shader is marked animated. Otherwise `time` is zero.
///
/// ```compile_fail
/// use octara_macros::octara_shader;
/// let shader = octara_shader!(material, "fn material(input: vec4f) -> vec4f { return input; }");
/// ```
///
/// The WGSL module may contain helpers and constants. Octara provides resource bindings
/// and entry points. Names beginning with `octara_` are reserved for the renderer.
/// An optional list after the WGSL source, such as `[tint, grain, rim]`, runs those
/// functions in order in the same fragment. Each takes the original input and a
/// straight linear-light `vec4f` from the preceding stage, and returns a `vec4f`.
/// Coverage and blending apply once after the final stage. Perform neighborhood
/// sampling in the initial backdrop callable.
/// Native applications use a scoped `CustomPass` encoder.
pub(crate) fn octara_shader(input: TokenStream) -> TokenStream {
    let Shader { kind, source, stages } = parse_macro_input!(input as Shader);
    let macros = crate_path("octara-macros");
    let kind = Ident::new(kind.name(), Span::call_site());
    quote!({
        #[cfg(target_family = "wasm")]
        let artifact = #macros::__octara_compile_shader!(#kind, #source, [#stages]);
        #[cfg(not(target_family = "wasm"))]
        let artifact = compile_error!("Use CustomPass with a scoped Metal or Vulkan encoder for native GPU effects");
        artifact
    })
    .into()
}

pub(crate) fn __octara_compile_shader(input: TokenStream) -> TokenStream {
    let Shader { kind, source, stages } = parse_macro_input!(input as Shader);
    let octara = crate_path("octara");
    let names: Vec<_> = stages.iter().map(Ident::to_string).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    match compile_fused(kind, &source.value(), &names) {
        Ok(source) => quote!(#octara::ShaderArtifact::Wgsl(#source)),
        Err(error) => syn::Error::new(source.span(), error).into_compile_error(),
    }
    .into()
}

fn crate_path(package: &str) -> proc_macro2::TokenStream {
    let name = match proc_macro_crate::crate_name(package) {
        Ok(FoundCrate::Name(name)) => name,
        _ => package.replace('-', "_"),
    };
    let ident = Ident::new(&name, Span::call_site());
    quote!(::#ident)
}

struct Shader {
    kind: Kind,
    source: LitStr,
    stages: Punctuated<Ident, Token![,]>,
}

impl Parse for Shader {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let selector: Ident = input.parse()?;
        let kind = match selector.to_string().as_str() {
            "material" => Kind::Material,
            "backdrop" => Kind::Backdrop,
            _ => return Err(syn::Error::new(selector.span(), "expected `material` or `backdrop`")),
        };
        input.parse::<Token![,]>()?;
        let source = input.parse()?;
        let mut stages = Punctuated::new();
        if input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            if input.peek(syn::token::Bracket) {
                let stage_list;
                bracketed!(stage_list in input);
                stages = stage_list.parse_terminated(Ident::parse, Token![,])?;
                if input.peek(Token![,]) {
                    input.parse::<Token![,]>()?;
                }
            }
        }
        Ok(Self { kind, source, stages })
    }
}
