//! Compile-time WGSL translation for custom Octara materials and backdrop effects.

use octara_shader_compiler::{Artifact, Backend, Kind, compile_fused};
use proc_macro::TokenStream;
use proc_macro_crate::FoundCrate;
use proc_macro2::Span;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Ident, LitStr, Token, bracketed, parse_macro_input};

/// Compiles a WGSL fragment callable into an `octara::ShaderArtifact`.
///
/// A material receives a `MaterialInput` with `uv: vec2f` (normalized box coordinates),
/// `params: vec4f`, and `time: f32` (seconds). A backdrop receives a `BackdropInput`
/// with those fields and `pixel: vec2f` (texels relative to the cropped background
/// texture's origin), plus the background as a `texture_2d<f32>` of premultiplied
/// linear-light RGBA captured from the draws beneath the effect. Octara supplies the
/// input structure for the selected kind. Both callables return straight linear-light RGBA.
/// The frame clock is available when the shader is marked animated. Otherwise `time` is zero.
///
/// ```
/// use octara::ShaderArtifact;
/// use octara_shader_macros::octara_shader;
///
/// const TINT: ShaderArtifact = octara_shader!(material, r#"
///     fn material(input: MaterialInput) -> vec4f {
///         return vec4f(input.uv, input.params.x, 1.0);
///     }
/// "#);
///
/// const GLASS: ShaderArtifact = octara_shader!(backdrop, r#"
///     fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f {
///         let color = textureLoad(bg, vec2i(input.pixel), 0);
///         return vec4f(color.rgb / max(color.a, 0.00001), color.a);
///     }
/// "#);
/// ```
///
/// ```compile_fail
/// use octara_shader_macros::octara_shader;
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
/// The generated artifact is MSL on Apple platforms, SPIR-V on Linux and Android,
/// HLSL on Windows, and WGSL on the web.
#[proc_macro]
pub fn octara_shader(input: TokenStream) -> TokenStream {
    let Shader { kind, source, stages } = parse_macro_input!(input as Shader);
    let macros = crate_path("octara-shader-macros");
    let kind = Ident::new(kind.name(), Span::call_site());
    let shader = quote!(#kind, #source, [#stages]);

    // A proc macro runs on the host. Let the consuming crate's target remove the
    // inactive branches before their nested macros are expanded.
    quote!({
        #[cfg(all(not(target_family = "wasm"), target_vendor = "apple"))]
        let artifact = #macros::__octara_compile_shader!(metal, #shader);
        #[cfg(all(not(target_family = "wasm"), not(target_vendor = "apple"),
                  any(target_os = "linux", target_os = "android")))]
        let artifact = #macros::__octara_compile_shader!(spirv, #shader);
        #[cfg(all(not(target_family = "wasm"), not(target_vendor = "apple"), target_os = "windows"))]
        let artifact = #macros::__octara_compile_shader!(hlsl, #shader);
        #[cfg(target_family = "wasm")]
        let artifact = #macros::__octara_compile_shader!(wgsl, #shader);
        #[cfg(not(any(target_family = "wasm", target_vendor = "apple",
                      target_os = "linux", target_os = "android", target_os = "windows")))]
        let artifact = compile_error!("Octara shaders are unsupported on this target");
        artifact
    })
    .into()
}

#[doc(hidden)]
#[proc_macro]
pub fn __octara_compile_shader(input: TokenStream) -> TokenStream {
    let Compile { backend, shader: Shader { kind, source, stages } } = parse_macro_input!(input as Compile);
    let octara = crate_path("octara");
    let names: Vec<_> = stages.iter().map(Ident::to_string).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    match compile_fused(kind, backend, &source.value(), &names) {
        Ok(Artifact::Metal(source)) => quote!(#octara::ShaderArtifact::Metal(#source)),
        Ok(Artifact::SpirV(words)) => {
            let entry = match kind {
                Kind::Material => quote!(#octara::SpirVEntry::Material),
                Kind::Backdrop => quote!(#octara::SpirVEntry::Backdrop),
            };
            // SAFETY: compile validated the wrapper for this exact Octara entry before SPIR-V emission.
            quote!(#octara::ShaderArtifact::SpirV(unsafe { #octara::SpirVModule::new_unchecked(&[#(#words),*], #entry) }))
        }
        Ok(Artifact::Hlsl(source)) => quote!(#octara::ShaderArtifact::Hlsl(#source)),
        Ok(Artifact::Wgsl(source)) => quote!(#octara::ShaderArtifact::Wgsl(#source)),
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

struct Compile {
    backend: Backend,
    shader: Shader,
}

impl Parse for Compile {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let backend: Ident = input.parse()?;
        let backend = match backend.to_string().as_str() {
            "metal" => Backend::Metal,
            "spirv" => Backend::SpirV,
            "hlsl" => Backend::Hlsl,
            "wgsl" => Backend::Wgsl,
            _ => return Err(syn::Error::new(backend.span(), "unknown Octara shader backend")),
        };
        input.parse::<Token![,]>()?;
        Ok(Self { backend, shader: input.parse()? })
    }
}
