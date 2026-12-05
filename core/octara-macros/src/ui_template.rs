//! Partial evaluation of known Octara builder calls.

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::{
    Expr, ExprLit, ExprPath, Lit,
    spanned::Spanned,
    visit_mut::{self, VisitMut},
};

pub(super) struct Hoist;

impl VisitMut for Hoist {
    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        if let Expr::MethodCall(call) = expr {
            if call.method == "into_view"
                && call.args.is_empty()
                && call.turbofish.is_none()
                && let Some(template) = compile(&call.receiver)
            {
                *expr = template;
                return;
            }
            if call.method == "child" && call.args.len() == 1 && call.turbofish.is_none() && node(&call.receiver, &mut Vec::new()).is_some()
            {
                let child = &mut call.args[0];
                if let Some(template) = compile(child) {
                    *child = template;
                }
            }
        }
        visit_mut::visit_expr_mut(self, expr);
    }

    fn visit_item_mut(&mut self, _: &mut syn::Item) {}
}

fn compile(expr: &Expr) -> Option<Expr> {
    let mut patches = Vec::new();
    let root = node(expr, &mut patches)?;
    for patch in &mut patches {
        Hoist.visit_expr_mut(patch);
    }
    let patches = patches.iter().map(|patch| quote!(::octara::view::IntoView::into_view(#patch)));
    let seed = builder(expr)?;
    let caller = quote_spanned!(seed.span()=> ::core::panic::Location::caller());
    Some(syn::parse_quote! { (#root).view(#caller, ::std::boxed::Box::new([#(#patches),*])) })
}

fn builder(expr: &Expr) -> Option<&syn::ExprCall> {
    match expr {
        Expr::Call(call) if qualified(&call.func, &["el", "col", "row", "spacer", "text"]).is_some() => Some(call),
        Expr::MethodCall(call) => builder(&call.receiver),
        _ => None,
    }
}

// A procedural macro cannot resolve unqualified imports. Restrict the rewrite
// to explicit Octara paths so local builders retain their ordinary meaning.
fn qualified<'a>(expr: &'a Expr, names: &[&str]) -> Option<&'a syn::Ident> {
    let Expr::Path(ExprPath { qself: None, path, .. }) = expr else { return None };
    path.leading_colon?;
    let mut segments = path.segments.iter();
    if segments.next()?.ident != "octara" {
        return None;
    }
    let mut name = &segments.next()?.ident;
    if *name == "view" {
        name = &segments.next()?.ident;
    }
    (segments.next().is_none() && names.iter().any(|candidate| name == candidate)).then_some(name)
}

fn literal(expr: &Expr) -> Option<&syn::LitStr> {
    match expr {
        Expr::Lit(ExprLit { lit: Lit::Str(value), .. }) => Some(value),
        _ => None,
    }
}

fn retained_text(value: &syn::LitStr) -> TokenStream {
    some(quote!({
        static RETAINED: ::std::sync::OnceLock<::std::sync::Arc<str>> = ::std::sync::OnceLock::new();
        ::octara::view::TemplateText { value: #value, retained: &RETAINED }
    }))
}

fn some(value: impl quote::ToTokens) -> TokenStream {
    quote!(::core::option::Option::Some(#value))
}

fn none() -> TokenStream {
    quote!(::core::option::Option::None)
}

#[derive(Default)]
struct Styles {
    layout: Vec<TokenStream>,
    visual: Vec<TokenStream>,
    text: Vec<TokenStream>,
}

fn node(expr: &Expr, patches: &mut Vec<Expr>) -> Option<TokenStream> {
    let first_patch = patches.len();
    let seed = builder(expr)?;
    let tag = qualified(&seed.func, &["el", "row", "col", "spacer", "text"])?;
    let mut methods = Vec::new();
    let mut tail = expr;
    while let Expr::MethodCall(method) = tail {
        if method.turbofish.is_some() {
            return None;
        }
        methods.push(method);
        tail = &method.receiver;
    }
    let mut styles = Styles::default();
    let mut declarations = Vec::new();
    let mut children = Vec::new();
    let (mut id, mut test_id, mut label, mut role, mut text, mut preset) = (none(), none(), none(), none(), none(), None);
    match (tag.to_string().as_str(), seed.args.len()) {
        ("el", 0) => {}
        ("row", 0) => declarations.push((0, quote!(Direction(::octara::view::TemplateFlexDirection::Row)))),
        ("col", 0) => declarations.push((0, quote!(Direction(::octara::view::TemplateFlexDirection::Column)))),
        ("spacer", 0) => declarations.push((0, quote!(Grow(1.0)))),
        ("text", 1) => text = retained_text(literal(&seed.args[0])?),
        _ => return None,
    }
    let mut may_have_children = false;
    let mut has_role = false;
    for method in methods.into_iter().rev() {
        let name = method.method.to_string();
        let arg = match method.args.len() {
            0 => None,
            1 => method.args.first(),
            _ => return None,
        };
        match name.as_str() {
            "child" => {
                may_have_children = true;
                child(arg?, patches, &mut children);
            }
            "id" => id = retained_text(literal(arg?)?),
            "test_id" => test_id = retained_text(literal(arg?)?),
            "label" => label = retained_text(literal(arg?)?),
            "semantic_role" => {
                let Expr::Path(path) = arg? else { return None };
                let segments: Vec<_> = path.path.segments.iter().map(|segment| segment.ident.to_string()).collect();
                if path.qself.is_some()
                    || path.path.leading_colon.is_none()
                    || !matches!(segments.as_slice(), [root, kind, _] if root == "octara" && kind == "SemanticRole")
                {
                    return None;
                }
                role = some(path);
                has_role = true;
            }
            "compiled_style" => {
                let Expr::Reference(reference) = arg? else { return None };
                let Expr::Path(path) = &*reference.expr else { return None };
                // Nested statics cannot capture a method's Self or its generic parameters.
                let local_item = path.path.get_ident().is_some();
                let absolute_item =
                    path.path.leading_colon.is_some() || path.path.segments.first().is_some_and(|part| part.ident == "crate");
                if reference.mutability.is_some() || path.qself.is_some() || !(local_item || absolute_item) {
                    return None;
                }
                preset = Some(reference);
            }
            _ => declarations.extend(style(&name, arg)?),
        }
    }
    // The builder checks the original child count for the native checkbox flag.
    if may_have_children && (children.is_empty() || has_role && patches.len() != first_patch) {
        return None;
    }
    let mut base = Vec::new();
    for (category, declaration) in declarations {
        let declaration = quote!(::octara::view::StyleProp::#declaration);
        if preset.is_some() {
            base.push(declaration);
        } else {
            match category {
                0 => styles.layout.push(declaration),
                1 => styles.visual.push(declaration),
                _ => styles.text.push(declaration),
            }
        }
    }
    let Styles { layout, visual, text: typography } = styles;
    let (layout_len, visual_len, text_len) = (layout.len(), visual.len(), typography.len());
    let compiled = if let Some(preset) = preset {
        some(preset)
    } else if layout.is_empty() && visual.is_empty() && typography.is_empty() {
        none()
    } else {
        some(quote!({
            static LAYOUT: [::octara::view::StyleProp; #layout_len] = [#(#layout),*];
            static VISUAL: [::octara::view::StyleProp; #visual_len] = [#(#visual),*];
            static TEXT: [::octara::view::StyleProp; #text_len] = [#(#typography),*];
            static STYLE: ::octara::view::CompiledStyle = ::octara::view::CompiledStyle::new([0; 3], &LAYOUT, &VISUAL, &TEXT, &[]);
            &STYLE
        }))
    };
    let base_len = base.len();
    let children_len = children.len();
    let origin = quote_spanned!(seed.span()=> ::core::panic::Location::caller());
    Some(quote! {
        {
            static BASE: [::octara::view::StyleProp; #base_len] = [#(#base),*];
            static CHILDREN: [::octara::view::TemplateChild; #children_len] = [#(#children),*];
            static BLUEPRINT: ::octara::view::TemplateBlueprint = ::octara::view::TemplateBlueprint {
                origin: #origin, text: #text, compiled: #compiled, base: &BASE,
                id: #id, test_id: #test_id, role: #role, label: #label, children: &CHILDREN,
            };
            &BLUEPRINT
        }
    })
}

fn child(expr: &Expr, patches: &mut Vec<Expr>, children: &mut Vec<TokenStream>) {
    if let Expr::Tuple(tuple) = expr
        && tuple.elems.len() <= 12
    {
        let start = patches.len();
        let mut static_children = Vec::new();
        for expr in &tuple.elems {
            child(expr, patches, &mut static_children);
        }
        if patches.len() == start {
            children.extend(static_children);
            return;
        }
        // Preserve Rust's evaluation order before converting a mixed tuple.
        patches.truncate(start);
    }
    let start = patches.len();
    if let Some(blueprint) = node(expr, patches) {
        children.push(quote!(::octara::view::TemplateChild::Node(#blueprint)));
    } else {
        patches.truncate(start);
        patches.push(expr.clone());
        children.push(quote!(::octara::view::TemplateChild::Patch(#start)));
    }
}

fn style(name: &str, arg: Option<&Expr>) -> Option<Vec<(u8, TokenStream)>> {
    let numeric = |arg: &Expr| -> Option<TokenStream> {
        let Expr::Lit(lit) = arg else { return None };
        match &lit.lit {
            Lit::Int(value) if matches!(value.suffix(), "" | "i32") => Some(quote!({ let value: i32 = #value; value as f32 })),
            Lit::Float(value) if matches!(value.suffix(), "" | "f32" | "f64") => Some(quote!(#value as f32)),
            _ => None,
        }
    };
    let property = |category, name, value| {
        let name = syn::Ident::new(name, proc_macro2::Span::mixed_site());
        (category, quote!(#name(#value)))
    };
    let length = |name, value| property(0, name, quote!(::octara::view::Length::Px(#value)));
    Some(match name {
        "w" => vec![length("Width", numeric(arg?)?)],
        "h" => vec![length("Height", numeric(arg?)?)],
        "gap" => vec![length("Gap", numeric(arg?)?)],
        "p" => {
            let value = numeric(arg?)?;
            ["PaddingLeft", "PaddingRight", "PaddingTop", "PaddingBottom"].map(|name| length(name, value.clone())).into()
        }
        "opacity" => {
            let value = arg?;
            if !matches!(value, Expr::Lit(ExprLit { lit: Lit::Float(value), .. }) if matches!(value.suffix(), "" | "f32")) {
                return None;
            }
            vec![property(1, "Opacity", quote!(#value))]
        }
        "italic" | "underline" if matches!(arg?, Expr::Lit(ExprLit { lit: Lit::Bool(_), .. })) => {
            vec![property(2, if name == "italic" { "Italic" } else { "Underline" }, quote!(#arg))]
        }
        _ => return None,
    })
}
