//! Transactional staging of shared scene assets.

use octara_core::model::paint::GlyphRun;
use octara_render::curves::CurveBuf;
use octara_render::pages::{GpuScene, SceneFontInstance, SceneTexture};

#[derive(Default)]
pub(super) struct PendingAssets {
    textures: Vec<SceneTexture>,
    fonts: Vec<SceneFontInstance>,
    pub(super) curves: CurveBuf,
}

impl PendingAssets {
    pub fn clear(&mut self) {
        self.textures.clear();
        self.fonts.clear();
        self.curves.curves.clear();
        self.curves.bands.clear();
        self.curves.indices.clear();
    }

    pub fn commit(&mut self, scene: &mut GpuScene) -> bool {
        let changed = !self.textures.is_empty() || !self.fonts.is_empty() || !self.curves.bands.is_empty();
        scene.textures.append(&mut self.textures);
        scene.fonts.append(&mut self.fonts);
        let curve_offset = scene.curves.curves.len() as u32;
        let index_offset = scene.curves.indices.len() as u32;
        scene.curves.bands.extend(self.curves.bands.drain(..).map(|mut band| {
            band.first_index += index_offset;
            band
        }));
        scene.curves.indices.extend(self.curves.indices.drain(..).map(|index| index + curve_offset));
        scene.curves.curves.append(&mut self.curves.curves);
        changed
    }

    pub(super) fn texture(&mut self, scene: &GpuScene, texture: SceneTexture) -> u32 {
        let index = scene.textures.iter().chain(&self.textures).position(|current| current == &texture);
        index.map_or_else(
            || {
                let index = scene.textures.len() + self.textures.len();
                self.textures.push(texture);
                index as u32
            },
            |index| index as u32,
        )
    }

    pub(super) fn font(&mut self, scene: &GpuScene, run: &GlyphRun) -> u32 {
        let index = scene.fonts.iter().chain(&self.fonts).position(|instance| {
            instance.face == run.font && instance.coords == run.coords && instance.embolden == run.embolden && instance.skew == run.skew
        });
        if let Some(index) = index {
            return index as u32;
        }
        let index = scene.fonts.len() + self.fonts.len();
        self.fonts.push(SceneFontInstance { face: run.font.clone(), coords: run.coords.clone(), embolden: run.embolden, skew: run.skew });
        index as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_core::model::{
        geometry::Point,
        identity::NodeId,
        paint::{FontFace, FontId},
        theme::Color,
    };

    #[test]
    fn scene_font_identity_includes_variation_and_synthesis() {
        let mut pending = PendingAssets::default();
        let mut scene = GpuScene::new();
        let mut run = GlyphRun {
            source: NodeId::new(0, 1).unwrap(),
            font: FontFace { id: FontId(42), data: b"font".as_slice().into(), index: 0 },
            size: 12.0,
            coords: vec![],
            embolden: false,
            skew: 0.0,
            color: Color::BLACK,
            colors: None,
            origin: Point::default(),
            glyphs: Default::default(),
        };
        assert_eq!(pending.font(&scene, &run), 0);
        assert_eq!(pending.font(&scene, &run), 0);
        run.coords = vec![0, 8192];
        assert_eq!(pending.font(&scene, &run), 1);
        run.embolden = true;
        assert_eq!(pending.font(&scene, &run), 2);
        run.skew = 12.0;
        assert_eq!(pending.font(&scene, &run), 3);
        assert!(pending.commit(&mut scene));
        assert_eq!(pending.font(&scene, &run), 3);
        assert_eq!(scene.fonts[3].coords, [0, 8192]);
        assert!(scene.fonts[3].embolden);
        assert_eq!(scene.fonts[3].skew, 12.0);
    }
}
