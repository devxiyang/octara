//! Low-frequency, scope-owned environment dependencies.

use crate::model::theme::{Color, ColorScheme, ColorToken, Density, Theme};
use crate::model::window::SystemPreferences;
use crate::runtime::{BuildCx, ReactiveWorld, ReadCx, ReadSignal, Signal, WriteCx};
use serde::{Deserialize, Serialize};
use std::any::{TypeId, type_name};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

pub type Locale = Arc<str>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputMode {
    #[default]
    Pointer,
    Touch,
}

pub use crate::model::geometry::SizeClass;
use crate::model::geometry::{DisplayFold, WindowViewport};

impl SizeClass {
    pub(crate) fn for_width(width: f32, theme: &Theme) -> Self {
        if width < theme.metrics.size_class_width.unwrap_or(600.0) { Self::Compact } else { Self::Regular }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Contrast {
    #[default]
    Standard,
    Increased,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LegibilityWeight {
    #[default]
    Regular,
    Bold,
}

/// A type defines the identity of a custom environment value, independent of its value type.
pub trait EnvKey: Sized + 'static {
    type Value: Clone + 'static;

    /// A safe fallback for consumers without a provider.
    fn default_value() -> Option<Self::Value> {
        None
    }
}

struct Custom<K: EnvKey>(K::Value);

#[derive(Clone, Default)]
struct CustomKeys(Vec<(TypeId, &'static str)>);

impl<K: EnvKey> Clone for Custom<K> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

pub(crate) fn custom_source<K: EnvKey>(
    world: &ReactiveWorld,
    scope: crate::runtime::ScopeId,
) -> Option<(crate::runtime::ScopeId, K::Value)> {
    world.context_with_owner::<Custom<K>>(scope).map(|(owner, value)| (owner, value.0))
}

pub struct MediaResolverKey;
impl EnvKey for MediaResolverKey {
    type Value = Arc<dyn crate::runtime::media::MediaResolver>;
}

pub struct VideoAdapterKey;
impl EnvKey for VideoAdapterKey {
    type Value = crate::runtime::media::VideoAdapter;
}

pub struct EditorBackendKey;
impl EnvKey for EditorBackendKey {
    type Value = Arc<dyn crate::tree::editor::EditorBackend>;
}

macro_rules! environment {
    ($($field:ident: $ty:ty = $default:expr),+ $(,)?) => {
        /// Independently tracked UI preferences inherited from the authoring scope.
        #[derive(Clone, Copy)]
        pub struct Env {
            $(pub $field: ReadSignal<$ty>,)+
            glass_source: Option<ReadSignal<crate::runtime::ScopeId>>,
        }

        impl Env {
            fn sources(self, world: &mut ReactiveWorld, scope: crate::runtime::ScopeId) -> Vec<EnvSource> {
                let glass_source = self.glass_source.map(|source| world.read().get(source));
                let mut by_scope = BTreeMap::<&str, Vec<String>>::new();
                $(
                    let owner = world.owner(self.$field.id()).0;
                    let owner = if stringify!($field) == "glass_opacity" { glass_source.unwrap_or(owner) } else { owner };
                    if let Some(path) = world.scope_path(owner) {
                        by_scope.entry(path).or_default().push(stringify!($field).to_owned());
                    }
                )+
                let mut seen = HashSet::new();
                for (owner, keys) in world.context_chain::<CustomKeys>(scope) {
                    if let Some(path) = world.scope_path(owner) {
                        for &(key, name) in &keys.0 {
                            if seen.insert(key) {
                                by_scope.entry(path).or_default().push(name.to_owned());
                            }
                        }
                    }
                }
                by_scope.into_iter().map(|(path, fields)| EnvSource { scope: path.to_owned(), fields }).collect()
            }
        }

        #[derive(Clone, Copy)]
        pub(crate) struct EnvSignals {
            $(pub(crate) $field: Signal<$ty>,)+
        }

        impl EnvSignals {
            fn new(build: &mut BuildCx<'_>) -> Self {
                Self { $($field: build.signal($default),)+ }
            }

            fn read_only(self) -> Env {
                Env { $($field: self.$field.read_only(),)+ glass_source: None }
            }
        }
    };
}

/// Fields supplied by the same authored scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvSource {
    pub scope: String,
    pub fields: Vec<String>,
}

/// The environment values a descendant is allowed to specialize.
#[derive(Clone, Debug, Default)]
pub struct EnvOverrides {
    pub color_scheme: Option<ColorScheme>,
    pub theme: Option<Theme>,
    pub density: Option<Density>,
    pub tint: Option<Color>,
    pub glass_opacity: Option<f32>,
    pub size_class: Option<SizeClass>,
    pub is_enabled: Option<bool>,
}

impl EnvOverrides {
    #[doc(hidden)]
    pub fn changes_theme(&self) -> bool {
        self.theme.is_some() || self.color_scheme.is_some() || self.density.is_some() || self.tint.is_some() || self.glass_opacity.is_some()
    }
}

impl crate::runtime::AppRuntime {
    pub fn env_sources(
        &mut self,
        window: crate::model::identity::WindowId,
        node: crate::model::identity::NodeId,
    ) -> Option<Vec<EnvSource>> {
        let scope = self.window(window)?.environment_scope(node)?;
        let env: Env = self.world.context(scope)?;
        Some(env.sources(&mut self.world, scope))
    }
}

environment! {
    color_scheme: ColorScheme = ColorScheme::Light,
    theme: Theme = Theme::system(crate::model::theme::ColorScheme::Light),
    density: Density = Density::Default,
    tint: Color = Theme::system(crate::model::theme::ColorScheme::Light).get(ColorToken::Accent),
    size_class: SizeClass = SizeClass::Regular,
    vertical_size_class: SizeClass = SizeClass::Regular,
    display_fold: Option<DisplayFold> = None,
    is_enabled: bool = true,
    appears_active: bool = true,
    input_mode: InputMode = InputMode::Pointer,
    contrast: Contrast = Contrast::Standard,
    legibility_weight: LegibilityWeight = LegibilityWeight::Regular,
    reduce_motion: bool = false,
    reduce_transparency: bool = false,
    glass_opacity: f32 = 0.0,
    text_scale: f32 = 1.0,
    locale: Locale = Arc::from("en-US"),
}

impl EnvSignals {
    pub(crate) fn install_root(build: &mut BuildCx<'_>) -> Self {
        let signals = Self::new(build);
        build.install_environment(signals.read_only());
        build.world.provide(build.scope, signals);
        signals
    }

    pub(crate) fn install_window(self, build: &mut BuildCx<'_>, theme: &Theme, viewport: &WindowViewport, touch: bool) -> Self {
        let signals = Self {
            color_scheme: build.signal(theme.scheme),
            theme: build.signal(theme.clone()),
            density: build.signal(theme.density()),
            tint: build.signal(theme.get(ColorToken::Accent)),
            size_class: build.signal(horizontal_class(viewport, theme)),
            vertical_size_class: build.signal(vertical_class(viewport)),
            display_fold: build.signal(viewport.fold),
            appears_active: build.signal(true),
            input_mode: build.signal(if touch { InputMode::Touch } else { InputMode::Pointer }),
            ..self
        };
        let mut env = signals.read_only();
        env = build.derive_glass_opacity(env, None);
        build.install_environment(env);
        signals
    }

    pub(crate) fn update_viewport(self, write: &mut WriteCx<'_>, viewport: &WindowViewport, theme: &Theme) {
        write.set_if_changed(self.size_class, horizontal_class(viewport, theme));
        write.set_if_changed(self.vertical_size_class, vertical_class(viewport));
        write.set_if_changed(self.display_fold, viewport.fold);
    }

    pub(crate) fn update_theme(self, write: &mut WriteCx<'_>, theme: &Theme) {
        write.set_if_changed(self.color_scheme, theme.scheme);
        write.set_if_changed(self.density, theme.density());
        write.set_if_changed(self.tint, theme.get(ColorToken::Accent));
        write.set_if_changed(self.theme, theme.clone());
    }

    pub(crate) fn update_preferences(self, write: &mut WriteCx<'_>, preferences: &SystemPreferences) {
        if write.get(self.color_scheme) != preferences.color_scheme {
            let theme = match preferences.color_scheme {
                ColorScheme::Light => Theme::system(crate::model::theme::ColorScheme::Light),
                ColorScheme::Dark => Theme::system(crate::model::theme::ColorScheme::Dark),
            };
            self.update_theme(write, &theme);
        }
        write.set_if_changed(self.contrast, if preferences.high_contrast { Contrast::Increased } else { Contrast::Standard });
        write
            .set_if_changed(self.legibility_weight, if preferences.bold_text { LegibilityWeight::Bold } else { LegibilityWeight::Regular });
        write.set_if_changed(self.reduce_motion, preferences.reduced_motion);
        write.set_if_changed(self.reduce_transparency, preferences.reduced_transparency);
        write.set_if_changed(self.glass_opacity, preferences.glass_opacity);
        write.set_if_changed(self.text_scale, preferences.text_scale);
        write.set_if_changed(self.locale, preferences.locale.clone());
    }
}

fn horizontal_class(viewport: &WindowViewport, theme: &Theme) -> SizeClass {
    viewport.horizontal_size_class.unwrap_or_else(|| SizeClass::for_width(viewport.size.width, theme))
}

fn vertical_class(viewport: &WindowViewport) -> SizeClass {
    viewport.vertical_size_class.unwrap_or(if viewport.size.height < 500.0 { SizeClass::Compact } else { SizeClass::Regular })
}

#[derive(Clone, Copy)]
pub(crate) struct InputModePreview(pub(crate) ReadSignal<InputMode>);

impl BuildCx<'_> {
    /// Returns the environment of this authoring scope.
    pub fn env(&self) -> Env {
        self.world.context(self.scope).expect("the application did not install its environment")
    }

    /// Previews pointer or touch styling within the current view scope.
    pub fn preview_input_mode(&mut self, mode: ReadSignal<InputMode>) {
        self.install_environment(Env { input_mode: mode, ..self.env() });
        self.world.provide(self.scope, InputModePreview(mode));
        if let Some(authoring) = self.authoring.as_mut() {
            authoring.has_input_mode_previews = true;
        }
    }

    pub(crate) fn install_environment(&mut self, env: Env) {
        self.world.provide(self.scope, env);
    }

    /// Specializes the current child scope while keeping host values inherited.
    pub(crate) fn override_env(&mut self, values: EnvOverrides) -> Env {
        let mut env = self.env();
        if let Some(size) = values.size_class {
            env.size_class = self.signal(size).read_only();
        }
        if values.is_enabled == Some(false) {
            env.is_enabled = self.signal(false).read_only();
        }
        if values.changes_theme() {
            let changes_glass_opacity = values.theme.is_some() || values.glass_opacity.is_some();
            let parent = env.theme;
            env.theme = self.memo(move |read| {
                let mut theme = values.theme.clone().unwrap_or_else(|| read.get(parent));
                if let Some(scheme) = values.color_scheme {
                    theme.set_color_scheme(scheme);
                }
                if let Some(density) = values.density {
                    theme = theme.with_density(density);
                }
                if let Some(tint) = values.tint {
                    theme = theme.color(ColorToken::Accent, tint);
                }
                if let Some(opacity) = values.glass_opacity {
                    theme.set_glass_opacity(opacity);
                }
                theme
            });
            env = self.publish_derived_theme(env);
            if changes_glass_opacity {
                env = self.derive_glass_opacity(env, None);
            }
        }
        self.install_environment(env);
        env
    }

    #[doc(hidden)]
    pub(crate) fn derive_theme(&mut self, mut configure: impl FnMut(&mut ReadCx<'_>, &mut Theme) + 'static) -> Env {
        let mut env = self.env();
        let parent = env.theme;
        let inherited_source = env.glass_source;
        env.theme = self.memo(move |read| {
            let mut theme = read.get(parent);
            configure(read, &mut theme);
            theme
        });
        let mut env = self.publish_derived_theme(env);
        env = self.derive_glass_opacity(env, Some((parent, inherited_source)));
        self.install_environment(env);
        env
    }

    fn derive_glass_opacity(
        &mut self,
        mut env: Env,
        inherited: Option<(ReadSignal<Theme>, Option<ReadSignal<crate::runtime::ScopeId>>)>,
    ) -> Env {
        let root = self.world.root_scope();
        let owner = self.scope;
        let baseline = self.world.context::<EnvSignals>(root).expect("application environment").glass_opacity;
        let theme = env.theme;
        env.glass_opacity = self.memo(move |read| read.with(theme, Theme::glass_opacity).unwrap_or_else(|| read.get(baseline)));
        env.glass_source = Some(self.memo(move |read| {
            let local = read.with(theme, Theme::glass_opacity);
            if local.is_none() {
                root
            } else if let Some((parent, Some(source))) = inherited
                && read.with(parent, Theme::glass_opacity_revision) == read.with(theme, Theme::glass_opacity_revision)
            {
                read.get(source)
            } else {
                owner
            }
        }));
        env
    }

    fn publish_derived_theme(&mut self, mut env: Env) -> Env {
        let theme = env.theme;
        env.color_scheme = self.memo(move |read| read.with(theme, |theme| theme.scheme));
        env.density = self.memo(move |read| read.with(theme, Theme::density));
        env.tint = self.memo(move |read| read.with(theme, |theme| theme.get(ColorToken::Accent)));
        env
    }

    #[doc(hidden)]
    pub(crate) fn inherit_disabled(&mut self, mut condition: impl FnMut(&mut ReadCx<'_>) -> bool + 'static) -> Env {
        let mut env = self.env();
        let ancestor = env.is_enabled;
        env.is_enabled = self.memo(move |read| read.get(ancestor) && !condition(read));
        self.install_environment(env);
        env
    }

    /// Installs a custom key in this scope. Descendants receive a read-only value.
    pub fn provide_env<K: EnvKey>(&mut self, value: K::Value) {
        self.world.provide(self.scope, Custom::<K>(value));
        let mut keys = self
            .world
            .context_with_owner::<CustomKeys>(self.scope)
            .filter(|(owner, _)| *owner == self.scope)
            .map_or_else(CustomKeys::default, |(_, keys)| keys);
        let id = TypeId::of::<K>();
        if !keys.0.iter().any(|&(key, _)| key == id) {
            keys.0.push((id, type_name::<K>()));
            self.world.provide(self.scope, keys);
        }
    }

    /// Reads the nearest custom environment value or its safe default.
    pub fn env_key<K: EnvKey>(&self) -> Option<K::Value> {
        custom_source::<K>(self.world, self.scope).map(|(_, value)| value).or_else(K::default_value)
    }
}

impl crate::runtime::ReadCx<'_> {
    /// Reads a scoped environment key from a tracked computation.
    /// An unscoped read uses the root environment.
    pub fn env_key<K: EnvKey>(&self) -> Option<K::Value> {
        let scope = self.observer().map_or_else(|| self.world.root_scope(), |id| self.world.owner(id).0);
        custom_source::<K>(self.world, scope).map(|(_, value)| value).or_else(K::default_value)
    }
}
