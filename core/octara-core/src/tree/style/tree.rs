//! Style storage, invalidation, and subtree traversal.

use crate::model::style::{Direction, Inherited, LayoutStyle, State, Visual};
use crate::model::window::SystemPreferences;
use crate::tree::tables::{TableMask, ThemeScope};
use crate::tree::{DirtyBitmap, NodeFlags, NodeId, NodeKind, StyleInvalidation, Tree, TreeDelta};
use smallvec::SmallVec;

use super::compiled::{CachedStyle, CompiledContext, CompiledKey};
use super::{StyleIds, StyleResolver, sensitivity};

// Horizontal RTL scripts and primary-language defaults from CLDR 48 script metadata
// and language-only likelySubtags. No script inference from regions or extensions.
const RTL_SCRIPTS: &[&str] = &[
    "Adlm", "Arab", "Armi", "Avst", "Chrs", "Cprt", "Elym", "Gara", "Hatr", "Hebr", "Hung", "Khar", "Lydi", "Mand", "Mani", "Mend", "Merc",
    "Mero", "Narb", "Nbat", "Nkoo", "Orkh", "Ougr", "Palm", "Phli", "Phlp", "Phnx", "Prti", "Rohg", "Samr", "Sarb", "Sidt", "Sogd", "Sogo",
    "Syrc", "Thaa", "Yezi",
];
const RTL_LANGUAGES: &[&str] = &[
    "aao", "abh", "abv", "acm", "acq", "acw", "acx", "adf", "ae", "aeb", "aec", "aee", "aeq", "afb", "aib", "aii", "aij", "aiq", "amw",
    "apc", "apd", "ar", "arc", "arq", "ars", "ary", "arz", "ask", "atn", "auj", "auz", "avd", "avl", "ayh", "ayl", "ayn", "ayp", "azb",
    "bal", "bdz", "bej", "bft", "bgn", "bgp", "bhe", "bhm", "bhn", "bjf", "bjm", "bqi", "brh", "brk", "bsh", "bsk", "chg", "cja", "ckb",
    "clh", "czk", "dcc", "def", "deh", "dgl", "dmk", "dml", "dv", "ecy", "esh", "fa", "fay", "faz", "fia", "fub", "gbz", "ggg", "gha",
    "ghr", "gig", "gjk", "gju", "glh", "glk", "grr", "gwc", "gwf", "gwt", "gzi", "hac", "haz", "hbo", "he", "hkh", "hnd", "hno", "hoh",
    "hrt", "hrz", "hss", "huy", "isk", "itk", "iw", "jad", "jat", "jbe", "jbn", "jdg", "ji", "jnd", "jog", "jpa", "jpr", "jrb", "jye",
    "kbu", "kby", "kcy", "kfm", "khw", "klj", "kmz", "kqd", "ks", "ktl", "kvx", "kxp", "lad", "lah", "lhs", "lki", "lrc", "lrk", "lrl",
    "lsa", "lsd", "lss", "luv", "luz", "mby", "mde", "mey", "mfa", "mfi", "mhj", "mid", "mki", "mnj", "mve", "mvy", "myz", "mzb", "mzn",
    "nli", "nlm", "nqo", "ntz", "nyq", "oar", "obm", "odk", "oru", "ota", "otk", "oui", "pal", "pbt", "pgd", "phl", "phn", "phr", "phv",
    "plk", "prc", "prd", "prx", "ps", "psh", "psi", "pst", "qxq", "rdb", "rhg", "rmt", "sam", "sbn", "scl", "sd", "sdb", "sdf", "sdg",
    "sdh", "sds", "sgr", "sgy", "shd", "shm", "shu", "shv", "siy", "siz", "skr", "smp", "smy", "sog", "sqo", "sqt", "srh", "srz", "ssh",
    "sts", "swb", "syc", "syn", "syr", "tjo", "tks", "tmr", "tov", "tra", "trg", "trm", "trw", "ug", "ur", "ush", "uzs", "vaf", "vgr",
    "vmh", "wbk", "wlo", "wne", "wni", "wsv", "xco", "xhe", "xka", "xkc", "xkj", "xkp", "xld", "xly", "xmn", "xmr", "xna", "xpr", "xsa",
    "xsd", "xvi", "ydg", "yhd", "yi", "yih", "yud", "zba", "zdj", "zrp", "zum",
];

fn is_rtl_locale(tag: &str) -> bool {
    let is_alpha = |subtag: &str| subtag.bytes().all(|byte| byte.is_ascii_alphabetic());
    let mut subtags = tag.split(['-', '_']);
    let Some(language) = subtags.next().filter(|part| (2..=8).contains(&part.len()) && is_alpha(part)) else { return false };
    let mut next = subtags.next();
    if language.len() <= 3 {
        for _ in 0..3 {
            if !next.is_some_and(|part| part.len() == 3 && is_alpha(part)) {
                break;
            }
            next = subtags.next();
        }
    }
    if let Some(script) = next.filter(|part| part.len() == 4 && is_alpha(part)) {
        return RTL_SCRIPTS.iter().any(|known| known.eq_ignore_ascii_case(script));
    }
    RTL_LANGUAGES.iter().any(|known| known.eq_ignore_ascii_case(language))
}

impl Tree {
    /// Host preferences used for text shaping and glyph sampling.
    pub fn system_preferences(&self) -> &SystemPreferences {
        &self.system_preferences
    }

    /// Recompute the window's inherited text defaults from its host preferences.
    pub fn set_system_preferences(&mut self, preferences: &SystemPreferences) -> TreeDelta {
        let direction = if is_rtl_locale(&preferences.locale) { Direction::Rtl } else { Direction::Ltr };
        let text_scale = if preferences.text_scale.is_finite() && preferences.text_scale > 0.0 { preferences.text_scale } else { 1.0 };
        let typography_changed = (direction, text_scale) != (self.initial_inherited.direction, self.initial_inherited.text_scale);
        let preferences_changed =
            (self.reduced_motion, self.reduced_transparency) != (preferences.reduced_motion, preferences.reduced_transparency);
        let face_changed =
            self.system_preferences.locale != preferences.locale || self.system_preferences.bold_text != preferences.bold_text;
        let sampling_changed = self.system_preferences.font_hinting != preferences.font_hinting
            || self.system_preferences.font_contrast != preferences.font_contrast
            || self.system_preferences.high_contrast != preferences.high_contrast;
        let mut delta = TreeDelta::default();
        if face_changed {
            for (node, _) in self.nodes() {
                delta.layout_dirty.insert(node);
                delta.paint_dirty.insert(node);
                delta.semantics_dirty.insert(node);
            }
        } else if sampling_changed {
            delta.paint_dirty.insert(self.root);
        }
        let glass_opacity = crate::model::theme::normalize_glass_opacity(preferences.glass_opacity);
        let opacity_changed = self.system_preferences.glass_opacity != glass_opacity;
        if opacity_changed || self.reduced_transparency != preferences.reduced_transparency {
            delta.paint_dirty.extend(self.nodes().filter_map(|(node, _)| {
                let theme = self.theme_at(node);
                let material = self.visual(node).material.is_some_and(|material| material.has_backdrop(theme));
                let affected =
                    theme.glass_opacity().is_none() && opacity_changed || self.reduced_transparency != preferences.reduced_transparency;
                (affected && (material || self.authored_backdrop(node).is_some())).then_some(node)
            }));
        }
        if self.system_preferences != *preferences {
            self.system_preferences = SystemPreferences { glass_opacity, ..preferences.clone() };
        }
        if typography_changed {
            self.initial_inherited.direction = direction;
            self.initial_inherited.text_scale = text_scale;
            self.update_initial_style();
        }
        self.reduced_motion = preferences.reduced_motion;
        self.reduced_transparency = preferences.reduced_transparency;
        if typography_changed || preferences_changed {
            let conditions = if preferences_changed { sensitivity::PREFERENCES } else { 0 };
            let invalidation = StyleInvalidation { inherited_dirty: typography_changed, conditions, ..StyleInvalidation::default() };
            self.resolve_subtree(self.root, invalidation, &mut delta);
        }
        delta
    }

    pub(crate) fn update_initial_style(&mut self) {
        let (visual, text, _) = StyleResolver::initial_values(&self.theme, &self.initial_inherited, &mut Vec::new());
        self.initial_style = self.style_interner.replace(self.initial_style, LayoutStyle::default(), visual, text);
    }

    pub(crate) fn inherited_at(&self, mut node: Option<NodeId>) -> Inherited {
        while let Some(current) = node {
            if let Some(style) = self.style(current) {
                return style.inherited;
            }
            node = self.logical_parent(current);
        }
        self.initial_inherited
    }

    fn group_hovered(&self, mut node: Option<NodeId>, name: &str) -> bool {
        while let Some(current) = node {
            if self.style(current).and_then(|style| style.authored.group) == Some(name) {
                return self.nodes[current].state.contains(State::HOVER);
            }
            node = self.logical_parent(current);
        }
        false
    }

    pub(crate) fn local_style_bloom(&self, node: NodeId) -> u64 {
        use crate::model::theme::ColorToken;

        let mut mask = sensitivity::DEFAULT | self.style(node).map_or(0, |style| style.sensitivity);
        if self.nodes[node].present.intersects(TableMask::AUTHORED_THEMES | TableMask::THEME_SCOPES) {
            mask |= sensitivity::PATCH | sensitivity::SCHEME;
        }
        match self.nodes[node].kind {
            NodeKind::Text => {
                if self.text(node).is_some_and(|text| !text.runs.is_empty() || !text.attachments.is_empty()) {
                    mask |= sensitivity::PROJECTION;
                }
                mask |= sensitivity::token(ColorToken::Selection) | sensitivity::token(ColorToken::LabelTertiary);
            }
            NodeKind::Canvas | NodeKind::TextInput => mask |= sensitivity::PROJECTION,
            NodeKind::Native => mask |= sensitivity::token(ColorToken::Surface),
            _ => {}
        }
        if self.nodes[node].present.intersects(TableMask::PAINTS | TableMask::TEXT_REVEALS) {
            mask |= sensitivity::PROJECTION;
        }
        if self.overlay(node).is_some_and(|overlay| overlay.target.is_some_and(|(_, placement)| placement.fit)) {
            mask |= sensitivity::token(ColorToken::LabelTertiary);
        }
        mask
    }

    pub(crate) fn add_style_bloom(&mut self, node: NodeId, added: u64) {
        let mut pending: SmallVec<[NodeId; 4]> = smallvec::smallvec![node];
        while let Some(node) = pending.pop() {
            if self.nodes[node].style_bloom & added != added {
                self.nodes[node].style_bloom |= added;
                pending.extend(self.physical_parent(node));
                pending.extend(self.portal_owner(node));
            }
        }
    }

    pub(crate) fn subtree_style_bloom(&self, node: NodeId) -> u64 {
        self.children(node)
            .iter()
            .chain(self.logical_portals(node))
            .fold(self.local_style_bloom(node), |mask, child| mask | self.nodes[*child].style_bloom)
    }

    pub(crate) fn refresh_style_bloom(&mut self, node: NodeId) {
        let mut pending: SmallVec<[NodeId; 4]> = smallvec::smallvec![node];
        while let Some(node) = pending.pop() {
            let next = self.subtree_style_bloom(node);
            let prior = self.nodes[node].style_bloom;
            if prior == next {
                continue;
            }
            self.nodes[node].style_bloom = next;
            let parents = [self.physical_parent(node), self.portal_owner(node)].into_iter().flatten();
            if prior & !next == 0 {
                for parent in parents {
                    self.add_style_bloom(parent, next & !prior);
                }
            } else {
                pending.extend(parents);
            }
        }
    }

    pub(crate) fn resolve_dirty_styles(&mut self, dirty: DirtyBitmap, patches: DirtyBitmap, delta: &mut TreeDelta) {
        if !dirty.is_empty() {
            self.bump_style_group_revision();
        }
        let full = StyleInvalidation { force: true, ..StyleInvalidation::default() };
        if patches.is_empty() {
            for node in dirty.iter() {
                if self.node(node).is_some() && !self.has_style_dirty_parent(node, &dirty) {
                    self.resolve_subtree(node, full, delta);
                }
            }
            return;
        }
        for (_, node) in self.style_order(
            dirty
                .iter()
                .chain(patches.iter().filter(|node| !dirty.contains(node)))
                .filter(|&node| !self.has_style_dirty_parent(node, &dirty)),
        ) {
            if dirty.contains(&node) {
                self.resolve_subtree(node, full, delta);
            } else if self.theme_pending(node) {
                let invalidation = StyleInvalidation { theme: sensitivity::PATCH, ..StyleInvalidation::default() };
                self.walk_styles(node, invalidation, Some(&dirty), delta);
            }
        }
    }

    fn has_style_dirty_parent(&self, node: NodeId, dirty: &DirtyBitmap) -> bool {
        std::iter::successors(self.logical_parent(node), |&parent| self.logical_parent(parent)).any(|parent| dirty.contains(&parent))
    }

    fn style_order(&self, dirty: impl IntoIterator<Item = NodeId>) -> SmallVec<[(usize, NodeId); 8]> {
        let mut nodes: SmallVec<[(usize, NodeId); 8]> = dirty
            .into_iter()
            .filter(|&node| self.nodes.contains_key(node))
            .map(|node| (std::iter::successors(self.logical_parent(node), |&parent| self.logical_parent(parent)).count(), node))
            .collect();
        nodes.sort_unstable();
        nodes
    }

    pub(crate) fn resolve_focus_styles(&mut self, dirty: DirtyBitmap, delta: &mut TreeDelta) {
        let invalidation = StyleInvalidation { local_state: sensitivity::state(State::TREE_DERIVED), ..StyleInvalidation::default() };
        for (_, node) in self.style_order(dirty.iter()) {
            self.resolve_subtree(node, invalidation, delta);
        }
    }

    fn bump_style_group_revision(&mut self) {
        self.style_group_revision = self.style_group_revision.checked_add(1).expect("group style revision exhausted");
    }

    fn theme_pending(&self, node: NodeId) -> bool {
        self.theme_scope(node).map_or_else(|| self.has_authored_theme(node), |scope| scope.base_revision.is_none())
    }

    pub(crate) fn resolve_subtree(&mut self, node: NodeId, invalidation: StyleInvalidation, delta: &mut TreeDelta) {
        if invalidation.conditions & sensitivity::GROUP_MASK != 0 {
            self.bump_style_group_revision();
        }
        self.walk_styles(node, invalidation, None, delta);
    }

    /// Visit each child exactly once, from the node that determines its inherited values.
    fn next_style_child(&self, parent: NodeId, index: &mut usize) -> Option<NodeId> {
        let children = self.children(parent);
        while let Some(&child) = children.get(*index) {
            *index += 1;
            if !self.nodes[child].flags.contains(NodeFlags::HAS_OVERLAY_MOUNT) {
                return Some(child);
            }
        }
        let &portal = self.logical_portals(parent).get(*index - children.len())?;
        *index += 1;
        Some(portal)
    }

    fn walk_styles(&mut self, node: NodeId, mut invalidation: StyleInvalidation, deferred: Option<&DirtyBitmap>, delta: &mut TreeDelta) {
        // Carry inherited values through read-only branches. Resume siblings from
        // one frame per ancestor rather than copying a wide subtree into scratch.
        let mut path = SmallVec::<[(NodeId, usize, StyleInvalidation, Inherited); 8]>::new();
        let from = self.inherited_at(self.logical_parent(node));
        invalidation.inherited_theme = invalidation.theme != 0 && invalidation.theme & sensitivity::color(from.text) != 0;
        let mut next = Some((node, invalidation, from));
        while let Some((current, mut invalidation, from)) = next.take().or_else(|| {
            while let Some((parent, index, invalidation, from)) = path.last_mut() {
                if let Some(child) = self.next_style_child(*parent, index) {
                    return Some((child, *invalidation, *from));
                }
                path.pop();
            }
            None
        }) {
            let core = &self.nodes[current];
            if core.flags.contains(NodeFlags::EXITING) {
                continue;
            }
            let changed = invalidation.conditions | invalidation.theme | invalidation.local_state;
            if core.style_bloom & changed == 0 && !invalidation.force && !invalidation.inherited_dirty && !invalidation.inherited_theme {
                #[cfg(test)]
                {
                    self.style_prunes += 1;
                }
                continue;
            }
            if current != node && deferred.is_some_and(|dirty| dirty.contains(&current)) {
                continue;
            }
            #[cfg(test)]
            {
                self.style_visits += 1;
            }
            let parent = self.logical_parent(current);
            if (invalidation.force || invalidation.theme != 0)
                && core.present.intersects(TableMask::AUTHORED_THEMES | TableMask::THEME_SCOPES)
            {
                let authored_patch = self.theme_pending(current);
                invalidation.theme = self.update_theme_scope(current, parent);
                invalidation.inherited_theme = invalidation.theme != 0 && invalidation.theme & sensitivity::color(from.text) != 0;
                if authored_patch {
                    // The Web host sets color-scheme at the scope boundary, even if the palette stayed equal.
                    self.paint_changed(current, delta);
                }
            }
            let local = self.local_style_bloom(current);
            let previous_inherited = self.style(current).map(|style| style.inherited);
            let inherited = if invalidation.force
                || invalidation.inherited_dirty
                || invalidation.inherited_theme
                || local & (invalidation.theme | invalidation.conditions | invalidation.local_state) != 0
            {
                self.resolve_style(current, from, invalidation, delta);
                self.style(current).map_or(from, |style| style.inherited)
            } else {
                previous_inherited.unwrap_or(from)
            };
            invalidation.inherited_dirty = previous_inherited.map_or(invalidation.inherited_dirty, |old| old != inherited);
            invalidation.local_state = 0;
            let mut index = 0;
            if (invalidation.force || invalidation.inherited_dirty || invalidation.conditions | invalidation.theme != 0)
                && let Some(first) = self.next_style_child(current, &mut index)
            {
                invalidation.inherited_theme = invalidation.theme != 0 && invalidation.theme & sensitivity::color(inherited.text) != 0;
                if index < self.children(current).len() + self.logical_portals(current).len() {
                    path.push((current, index, invalidation, inherited));
                }
                next = Some((first, invalidation, inherited));
            }
        }
    }

    #[cfg(debug_assertions)]
    pub(crate) fn resolve_layout_probe(&mut self, node: NodeId, delta: &mut TreeDelta) {
        let from = self.inherited_at(self.logical_parent(node));
        self.resolve_style(node, from, StyleInvalidation::default(), delta);
    }

    fn resolve_style(&mut self, node: NodeId, from: Inherited, invalidation: StyleInvalidation, delta: &mut TreeDelta) {
        let Some(slot) = self.style(node) else {
            self.resolve_implicit_style(node, from, delta);
            if invalidation.force || invalidation.theme != 0 {
                self.paint_changed(node, delta);
            }
            if invalidation.theme & sensitivity::MONO_FONT != 0 && self.has_monospace_span(node) {
                self.layout_changed(node, delta);
            }
            return;
        };
        let old = self.style_ids(node);
        let prior_visual = *self.style_interner.visual(old.visual);
        let prior_display = self.style_interner.layout(old.layout).display;
        let parent = self.logical_parent(node);
        let theme_revision = self.theme_revision_at(node);
        let theme_changed = (invalidation.force || invalidation.theme != 0) && slot.theme_revision != theme_revision;
        let state = self.nodes[node].state;
        let touch = self.style_touch(node);
        let compiled_key =
            slot.authored.compiled.filter(|_| slot.authored.base.is_empty() && slot.authored.overrides.is_empty()).map(|preset| {
                CompiledKey::new(
                    preset,
                    CompiledContext {
                        theme_revision,
                        parent: parent.map_or(self.initial_style, |p| self.style_ids(p)),
                        state,
                        viewport: (self.breakpoint, self.responsive_breakpoint, touch),
                        appears_active: self.appears_active,
                        preferences: (self.reduced_motion, self.reduced_transparency),
                        group: (slot.sensitivity & sensitivity::GROUP_MASK != 0).then_some((parent, self.style_group_revision)),
                    },
                )
            });
        #[cfg(debug_assertions)]
        let compiled_key = compiled_key.filter(|_| self.layout_probes.get(node).is_none());
        let cached = compiled_key.and_then(|key| self.compiled_styles.get(key, from));
        let resolved = if let Some(cached) = cached {
            self.replace_style_ids(node, old, cached.ids);
            cached
        } else {
            let slot = &self.tables.styles[node];
            let resolved = StyleResolver::new(self.theme_at(node), self.breakpoint, self.responsive_breakpoint, touch)
                .window_active(self.appears_active)
                .preferences(self.reduced_motion, self.reduced_transparency)
                .resolve_authored(&from, &slot.authored, state, |name| self.group_hovered(parent, name));
            let layout = resolved.layout;
            #[cfg(debug_assertions)]
            let layout = self.layout_with_probe(node, layout);
            let ids = self.style_interner.replace(old, layout, resolved.visual, resolved.text);
            self.resolved_styles[node] = ids;
            let result = CachedStyle {
                ids,
                inherited: resolved.inherited,
                missing: SmallVec::from_vec(resolved.missing_tokens),
                scroll_policy: resolved.scroll_policy,
            };
            if let Some(key) = compiled_key {
                self.compiled_styles.insert(key, from, &result, &mut self.style_interner);
            }
            result
        };
        let visual = *self.style_interner.visual(resolved.ids.visual);
        let display = prior_display != self.style_interner.layout(resolved.ids.layout).display;
        let selection = prior_visual.user_select != visual.user_select;
        let slot = &mut self.tables.styles[node];
        slot.theme_revision = theme_revision;
        slot.inherited_from = from;
        slot.inherited = resolved.inherited;
        slot.scroll_policy = resolved.scroll_policy;
        let typography = old.text != resolved.ids.text;
        let layout = old.layout != resolved.ids.layout
            || typography
            || (theme_changed && (invalidation.force || invalidation.theme & sensitivity::MONO_FONT != 0) && self.has_monospace_span(node));
        let pointer_events = self.resolve_pointer_events(node, visual.pointer_events, delta);
        let paint = pointer_events
            || old.visual != resolved.ids.visual
            || typography
            || theme_changed
            || (invalidation.conditions & sensitivity::PREFERENCES != 0 && visual.material.is_some());
        self.report_missing_theme_tokens(node, resolved.missing, delta);
        if prior_visual != visual && delta.animations.contains_key(&node) {
            delta.animation_origins.entry(node).or_insert(prior_visual);
        }
        let pending_paint = delta.paint_dirty.contains(&node);
        self.style_outputs_changed(node, layout, paint, delta);
        if paint && !layout && !pending_paint && !theme_changed && !pointer_events && prior_visual != visual {
            if (Visual { background: visual.background, border: visual.border, ..prior_visual }) == visual {
                delta.paint_color.insert(node);
            } else if (Visual { opacity: visual.opacity, transform: visual.transform, translation: visual.translation, ..prior_visual })
                == visual
            {
                delta.spatial_only.insert(node);
            }
        }
        if display || selection {
            self.semantics_changed(node, delta);
        }
        self.sync_scroll_slot(node, delta);
    }

    pub(crate) fn resolve_implicit_style(&mut self, node: NodeId, from: Inherited, delta: &mut TreeDelta) {
        let old = self.style_ids(node);
        let layout = LayoutStyle::default();
        #[cfg(debug_assertions)]
        let layout = self.layout_with_probe(node, layout);
        let ids = if self.theme_revision_at(node) == self.root_theme_revision
            && from == self.initial_inherited
            && layout == LayoutStyle::default()
        {
            self.replace_style_ids(node, old, self.initial_style);
            self.initial_style
        } else {
            let mut missing = Vec::new();
            let (visual, text, _) = StyleResolver::initial_values(self.theme_at(node), &from, &mut missing);
            let ids = self.style_interner.replace(old, layout, visual, text);
            self.resolved_styles[node] = ids;
            ids
        };
        let typography = ids.text != old.text;
        let layout = ids.layout != old.layout
            || typography && matches!(self.nodes[node].kind, NodeKind::Text | NodeKind::TextInput | NodeKind::Link | NodeKind::Icon);
        let paint = self.resolve_pointer_events(node, None, delta) || ids.visual != old.visual || typography;
        self.style_outputs_changed(node, layout, paint, delta);
    }

    fn replace_style_ids(&mut self, node: NodeId, old: StyleIds, new: StyleIds) {
        if old != new {
            self.style_interner.retain(new);
            self.resolved_styles[node] = new;
            self.style_interner.release(old);
        }
    }

    fn style_outputs_changed(&mut self, node: NodeId, layout: bool, paint: bool, delta: &mut TreeDelta) {
        if layout || paint {
            let rev = &mut self.nodes[node].style_rev;
            *rev = rev.wrapping_add(1);
        }
        if layout {
            self.layout_changed(node, delta);
        }
        if paint {
            self.paint_changed(node, delta);
        }
    }

    fn has_monospace_span(&self, node: NodeId) -> bool {
        self.text(node).is_some_and(|text| text.runs.iter().any(|(_, span)| span.mono))
    }

    fn resolve_pointer_events(&mut self, node: NodeId, styled: Option<bool>, delta: &mut TreeDelta) -> bool {
        let core = &mut self.nodes[node];
        let excluded = styled.map_or(core.authored_pointer_events_none, |enabled| !enabled);
        if core.flags.contains(NodeFlags::POINTER_EVENTS_NONE) == excluded {
            return false;
        }
        core.flags.set(NodeFlags::POINTER_EVENTS_NONE, excluded);
        // Web descendants reset CSS's inherited pointer-events at this boundary.
        for &child in self.children(node) {
            delta.paint_color.remove(child);
            delta.spatial_only.remove(child);
            delta.paint_dirty.insert(child);
        }
        true
    }

    fn update_theme_scope(&mut self, node: NodeId, parent: Option<NodeId>) -> u64 {
        let Some(authored) = self.authored_theme(node) else {
            let Some(previous) = self.tables.theme_scopes.remove(node) else { return 0 };
            self.nodes[node].present.remove(TableMask::THEME_SCOPES);
            self.refresh_style_bloom(node);
            return sensitivity::theme(&previous.theme, parent.map_or(&self.theme, |parent| self.theme_at(parent)));
        };
        let inherited = self.theme_scope_at(parent);
        let base_revision = Some(0);
        if self.theme_scope(node).is_some_and(|scope| scope.base_revision == base_revision) {
            return 0;
        }
        let base = inherited.map_or(&self.theme, |scope| &scope.theme);
        let theme = authored.clone();
        let previous = self.theme_scope(node).map_or(base, |scope| &scope.theme);
        let changed = sensitivity::theme(previous, &theme);
        if changed == 0
            && let Some(scope) = self.tables.theme_scopes.get_mut(node)
        {
            scope.base_revision = base_revision;
            return 0;
        }
        let revision = self.next_theme_revision();
        self.nodes[node].present.insert(TableMask::THEME_SCOPES);
        self.tables.theme_scopes.insert(node, ThemeScope { base_revision, revision, theme });
        changed
    }

    fn report_missing_theme_tokens(&self, node: NodeId, missing: impl IntoIterator<Item = &'static str>, delta: &mut TreeDelta) {
        use crate::model::diagnostics::{Diagnostic, codes};
        for name in missing {
            let mut diagnostic = Diagnostic::new(&codes::MISSING_THEME_TOKEN, format!("Missing theme token {name}"));
            diagnostic.location = self.provenance(node).map(|source| source.origin.to_string());
            delta.diagnostics.push(diagnostic);
        }
    }
}

#[cfg(test)]
mod locale_tests {
    use super::*;

    #[test]
    fn explicit_locale_scripts_take_precedence_over_default_languages() {
        for tag in ["ar-EG", "he-IL", "fa-IR", "ur-PK", "ug-CN", "ckb-IQ", "ku-Arab", "pa-Arab", "az-Arab", "SD_aRaB_PK", "zh-yue-Hebr-HK"]
        {
            assert!(is_rtl_locale(tag), "{tag}");
        }
        for tag in [
            "",
            "x-Arab",
            "en-US",
            "zh-Hans",
            "ku-Latn",
            "pa-Guru",
            "az-Latn",
            "ar-Latn",
            "sr-Cyrl",
            "tzm-Tfng",
            "en-x-Arab",
            "en-US-u-nu-arab",
            "en-US-Arab",
        ] {
            assert!(!is_rtl_locale(tag), "{tag}");
        }
        for script in RTL_SCRIPTS {
            assert!(is_rtl_locale(&format!("und-{script}")), "{script}");
        }
        for language in RTL_LANGUAGES {
            assert!(is_rtl_locale(language), "{language}");
        }
    }
}
