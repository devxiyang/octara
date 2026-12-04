use std::hash::{Hash, Hasher};
use std::mem::discriminant;

use crate::model::motion::{Animation, TranslationTrack};
use crate::model::style::{GridPos, LayoutLength, LayoutStyle, Ring, Shadows, Transform3D, TransformOrigin, Visual};
use crate::model::text::TextStyle;
use crate::model::theme::{BoxShadow, Color, Gradient};
use rustc_hash::FxHasher;

pub(super) trait Fingerprint {
    fn fingerprint(&self) -> u64;
}

impl Fingerprint for LayoutStyle {
    fn fingerprint(&self) -> u64 {
        let Self {
            display,
            divider,
            position,
            contain,
            size,
            min_size,
            max_size,
            aspect_ratio,
            padding,
            inset,
            border,
            gap,
            align_items,
            align_self,
            justify_content,
            flex_direction,
            flex_wrap,
            flex_grow,
            flex_shrink,
            flex_basis,
            overflow_x,
            overflow_y,
            grid_columns,
            grid_rows,
            grid_column,
            grid_row,
        } = *self;
        let mut hash = FxHasher::default();
        discriminant(&display).hash(&mut hash);
        divider.hash(&mut hash);
        discriminant(&position).hash(&mut hash);
        contain.hash(&mut hash);
        for size in [size, min_size, max_size] {
            [size.width.map(length_key), size.height.map(length_key)].hash(&mut hash);
        }
        aspect_ratio.map(float_bits).hash(&mut hash);
        for edges in [padding, border] {
            [edges.top, edges.right, edges.bottom, edges.left].map(length_key).hash(&mut hash);
        }
        [inset.top, inset.right, inset.bottom, inset.left].map(|edge| edge.map(length_key)).hash(&mut hash);
        [gap.width, gap.height].map(length_key).hash(&mut hash);
        discriminant(&align_items).hash(&mut hash);
        align_self.as_ref().map(discriminant).hash(&mut hash);
        discriminant(&justify_content).hash(&mut hash);
        discriminant(&flex_direction).hash(&mut hash);
        discriminant(&flex_wrap).hash(&mut hash);
        [flex_grow, flex_shrink].map(float_bits).hash(&mut hash);
        flex_basis.map(length_key).hash(&mut hash);
        discriminant(&overflow_x).hash(&mut hash);
        discriminant(&overflow_y).hash(&mut hash);
        [grid_columns, grid_rows].hash(&mut hash);
        [grid_column.start, grid_column.end, grid_row.start, grid_row.end].map(grid_key).hash(&mut hash);
        hash.finish()
    }
}

impl Fingerprint for Visual {
    fn fingerprint(&self) -> u64 {
        let Self {
            background,
            material,
            scroll_edges,
            text,
            border,
            ring,
            radius,
            z_index,
            opacity,
            transform,
            pressed_ancestor_scale,
            translation,
            shadow,
            pointer_events,
            scrollbar,
            user_select,
            cursor,
            gradient,
            animation,
            layout_animation,
            transition,
            periodic_motion,
            matched_geometry,
        } = *self;
        let mut hash = FxHasher::default();
        background.map(color_key).hash(&mut hash);
        material.hash(&mut hash);
        scroll_edges.hash(&mut hash);
        color_key(text).hash(&mut hash);
        color_key(border).hash(&mut hash);
        ring.map(|Ring { width, offset, color }| (float_bits(width), float_bits(offset), color_key(color))).hash(&mut hash);
        radius.map(float_bits).hash(&mut hash);
        z_index.hash(&mut hash);
        float_bits(opacity).hash(&mut hash);
        pressed_ancestor_scale.map(|scale| scale.map(float_bits)).hash(&mut hash);
        transform
            .map(|Transform3D { perspective, translation, rotation, scale, origin: TransformOrigin { x, y, z } }| {
                (
                    perspective.map(float_bits),
                    [translation, rotation, scale].map(|vector| vector.map(float_bits)),
                    [x, y].map(length_key),
                    float_bits(z),
                )
            })
            .hash(&mut hash);
        translation
            .map(|TranslationTrack { direction, distance }| {
                let target = distance.target();
                // The track's private segment is still compared by equality in the pool.
                ([direction.x, direction.y].map(float_bits), if target == 0.0 { 0 } else { target.to_bits() })
            })
            .hash(&mut hash);
        discriminant(&shadow).hash(&mut hash);
        match shadow {
            Shadows::None => {}
            Shadows::Token(token) => token.hash(&mut hash),
            Shadows::Custom(shadows) => {
                shadows
                    .map(|shadow| {
                        shadow.map(|BoxShadow { color, offset: (x, y), blur_radius, spread_radius }| {
                            (color_key(color), [x, y, blur_radius, spread_radius].map(float_bits))
                        })
                    })
                    .hash(&mut hash);
            }
        }
        pointer_events.hash(&mut hash);
        discriminant(&scrollbar).hash(&mut hash);
        user_select.as_ref().map(discriminant).hash(&mut hash);
        cursor.as_ref().map(discriminant).hash(&mut hash);
        gradient
            .map(|Gradient { angle, from: (start, from), to: (end, to), space }| {
                ([angle, from, to].map(float_bits), [start, end].map(color_key), space)
            })
            .hash(&mut hash);
        [animation, layout_animation].map(curve_key).hash(&mut hash);
        // The complete values are compared on a collision.
        transition
            .map(|transition| [transition.insert, transition.remove].map(|phase| (curve_key(phase.animation), float_bits(phase.scale))))
            .hash(&mut hash);
        matched_geometry.hash(&mut hash);
        periodic_motion.as_ref().map(discriminant).hash(&mut hash);
        hash.finish()
    }
}

impl Fingerprint for TextStyle {
    fn fingerprint(&self) -> u64 {
        let Self {
            direction,
            text_scale,
            font_size,
            family,
            line_height,
            weight,
            italic,
            underline,
            strike,
            letter_spacing,
            tabular_nums,
            wrap,
            align,
            max_lines,
        } = *self;
        let mut hash = FxHasher::default();
        direction.hash(&mut hash);
        [text_scale, font_size, line_height, letter_spacing].map(float_bits).hash(&mut hash);
        family.hash(&mut hash);
        (weight, italic, underline, strike, tabular_nums, max_lines).hash(&mut hash);
        discriminant(&wrap).hash(&mut hash);
        discriminant(&align).hash(&mut hash);
        hash.finish()
    }
}

fn float_bits(value: f32) -> u32 {
    if value == 0.0 { 0 } else { value.to_bits() }
}

fn color_key(value: Color) -> [u32; 4] {
    value.components.map(float_bits)
}

fn length_key(value: LayoutLength) -> (u8, u32, u32) {
    match value {
        LayoutLength::Px(px) => (0, float_bits(px), 0),
        LayoutLength::Pct(fraction) => (1, float_bits(fraction), 0),
        LayoutLength::Calc { pct, px } => (2, float_bits(pct), float_bits(px)),
    }
}

fn grid_key(value: GridPos) -> (u8, u16) {
    match value {
        GridPos::Auto => (0, 0),
        GridPos::Line(line) => (1, line as u16),
        GridPos::Span(span) => (2, span),
    }
}

fn curve_key(value: Animation) -> (u8, u32, u32) {
    match value {
        Animation::None => (0, 0, 0),
        Animation::EaseInOut(duration) => (1, float_bits(duration), 0),
        Animation::EaseOut(duration) => (3, float_bits(duration), 0),
        Animation::Linear(duration) => (4, float_bits(duration), 0),
        Animation::Spring(spring) => (2, float_bits(spring.duration), float_bits(spring.bounce)),
    }
}
