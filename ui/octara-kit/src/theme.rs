pub(crate) mod builder;
pub mod feedback;
pub mod locale;
pub mod parts;

/// Applies an external theme pack to a Kit component subtree.
pub fn theme_pack<C>(root: octara::El<C>, pack: &impl octara::ThemePack, scheme: octara::ColorScheme) -> octara::El<C> {
    let theme = pack.theme(scheme);
    root.theme(move |inherited| *inherited = theme.clone())
}
