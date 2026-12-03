//! Bounded scratch attachment allocation for ordered Metal frame passes.

use crate::{
    MetalError,
    residency::Residency,
    target::{self, Device, Texture},
};
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_render::frame::{BACKDROP_READ_PARENT, BackdropStyle, DrawItem, DrawKind, FrameView, PassOp, assets::FrameAssets};

use super::custom;

const SCRATCH_LIMIT: usize = 256 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Rect(pub(super) [u32; 4]);

impl Rect {
    pub(super) fn viewport_area(view: &FrameView<'_>) -> Self {
        let [width, height] = crate::direct::viewport_extent(view).map(|pixels| pixels as u32);
        Self([0, 0, width, height])
    }

    pub(super) fn from_logical([left, top, right, bottom]: [f32; 4], scale: f32) -> Self {
        Self([(left * scale).floor() as u32, (top * scale).floor() as u32, (right * scale).ceil() as u32, (bottom * scale).ceil() as u32])
    }

    pub(super) fn intersect(self, other: Self) -> Self {
        let [x, y, right, bottom] = self.0;
        let [ox, oy, oright, obottom] = other.0;
        Self([x.max(ox), y.max(oy), right.min(oright), bottom.min(obottom)])
    }

    pub(super) fn halo(self, pixels: u32) -> Self {
        let [x, y, right, bottom] = self.0;
        Self([x.saturating_sub(pixels), y.saturating_sub(pixels), right.saturating_add(pixels), bottom.saturating_add(pixels)])
    }

    pub(super) fn empty(self) -> bool {
        self.0[0] >= self.0[2] || self.0[1] >= self.0[3]
    }

    pub(super) fn origin(self) -> [u32; 2] {
        [self.0[0], self.0[1]]
    }

    pub(super) fn size(self) -> [usize; 2] {
        [self.0[2].saturating_sub(self.0[0]) as usize, self.0[3].saturating_sub(self.0[1]) as usize]
    }

    pub(super) fn viewport(self) -> MTLViewport {
        let [width, height] = self.size();
        MTLViewport { originX: 0.0, originY: 0.0, width: width as f64, height: height as f64, znear: 0.0, zfar: 1.0 }
    }
}

#[derive(Default)]
pub(in crate::direct) struct Scratch {
    pub(super) root: Option<Texture>,
    pub(super) groups: Vec<[Option<Texture>; 3]>,
    pub(super) filter: [Option<Texture>; 2],
    pub(super) root_active: bool,
    pub(super) masks: Vec<Option<Texture>>,
    pub(super) depth: Option<Texture>,
    pub(super) canvas: Option<Texture>,
}

impl Scratch {
    pub(in crate::direct) fn prepare(
        &mut self,
        device: &Device,
        residency: &mut Residency,
        target: &ProtocolObject<dyn MTLTexture>,
        view: &FrameView<'_>,
        assets: &FrameAssets,
    ) -> Result<(), MetalError> {
        let format = target.pixelFormat();
        let root = Rect::viewport_area(view);
        let mut domains = vec![(root, format)];
        let mut group_sizes = Vec::<[[usize; 2]; 3]>::new();
        let mut filter_size = [0; 2];
        let mut canvas_size = [0; 2];
        let mut mask_sizes: Vec<[usize; 2]> = Vec::new();
        let mut needs_depth = false;
        let mut needs_readable_target = false;
        let scale = view.header.scale;
        for op in view.streams.pass_ops {
            let &(current, parent_format) = domains.last().expect("frame effect target");
            match op {
                PassOp::BeginGroup { rect, target_format, .. } => {
                    let bounds = Rect::from_logical(*rect, scale).intersect(current);
                    let [w, h] = bounds.size();
                    let group_format = group_format(*target_format, parent_format)?;
                    while group_sizes.len() < domains.len() {
                        group_sizes.push([[0; 2]; 3]);
                    }
                    if !bounds.empty() {
                        let dimensions = &mut group_sizes[domains.len() - 1][format_slot(group_format)];
                        *dimensions = [dimensions[0].max(w), dimensions[1].max(h)];
                    }
                    domains.push((bounds, group_format));
                }
                PassOp::EndGroup => {
                    domains.pop();
                }
                PassOp::CustomPass { pass_id } => {
                    let binding = assets.custom_pass(*pass_id).ok_or("Metal frame custom pass binding is missing")?;
                    let [w, h] = custom::extent(view, binding)?.map(|v| v as usize);
                    if w != 0 && h != 0 {
                        canvas_size = [canvas_size[0].max(w), canvas_size[1].max(h)];
                    }
                }
                PassOp::DrawSpan(span) if frame_draws(view, span).iter().any(is_cutout) => {
                    needs_depth = true;
                    for (depth, (group, _)) in domains.iter().enumerate().skip(1) {
                        while mask_sizes.len() < depth {
                            mask_sizes.push([0; 2]);
                        }
                        let [w, h] = group.size();
                        let old = &mut mask_sizes[depth - 1];
                        *old = [old[0].max(w), old[1].max(h)];
                    }
                }
                PassOp::BackdropBlur { rect, sigma_px, style, flags, .. } => {
                    if *sigma_px > 256.0 {
                        return Err("Metal backdrop sigma exceeds the supported filter width".into());
                    }
                    if !pointwise(*sigma_px, *style, *flags)
                        && let Some((region, source)) = blur_region(&domains, *rect, *sigma_px, *flags, scale)
                    {
                        let [w, h] = region.size();
                        filter_size = [filter_size[0].max(w), filter_size[1].max(h)];
                        needs_readable_target |= source == 0;
                    }
                }
                _ => {}
            }
        }
        self.root_active = needs_readable_target && target.isFramebufferOnly();
        let root_size = if self.root_active { root.size() } else { [0; 2] };
        let bytes = |[w, h]: [usize; 2]| w.saturating_mul(h).saturating_mul(8);
        let requested = group_sizes
            .iter()
            .flatten()
            .fold(bytes(root_size).saturating_add(bytes(filter_size).saturating_mul(2)), |sum, size| sum.saturating_add(bytes(*size)));
        let requested = mask_sizes.iter().fold(requested.saturating_add(bytes(canvas_size)), |sum, size| sum.saturating_add(bytes(*size)));
        if requested > SCRATCH_LIMIT {
            return Err("Metal frame effects exceed the scratch texture budget".into());
        }

        if root_size != [0; 2] {
            set_texture(device, residency, &mut self.root, root_size, format, true)?;
        }
        while self.groups.len() < group_sizes.len() {
            self.groups.push([None, None, None]);
        }
        for (index, sizes) in group_sizes.into_iter().enumerate() {
            for (slot, size) in sizes.into_iter().enumerate().filter(|(_, size)| *size != [0; 2]) {
                let format = match slot {
                    1 => MTLPixelFormat::RGBA8Unorm_sRGB,
                    2 => MTLPixelFormat::RGBA16Float,
                    _ => format,
                };
                set_texture(device, residency, &mut self.groups[index][slot], size, format, false)?;
            }
        }
        if filter_size != [0; 2] {
            for slot in &mut self.filter {
                set_texture(device, residency, slot, filter_size, MTLPixelFormat::RGBA16Float, false)?;
            }
        }
        if needs_depth && self.depth.as_ref().is_none_or(|depth| depth.width() != target.width() || depth.height() != target.height()) {
            let depth = target::texture(
                device,
                MTLPixelFormat::Depth32Float,
                target.width(),
                target.height(),
                MTLStorageMode::Memoryless,
                MTLTextureUsage::RenderTarget,
            )?;
            // Memoryless attachments are owned by the slot and have no residency allocation.
            self.depth = Some(depth);
        }
        while self.masks.len() < mask_sizes.len() {
            self.masks.push(None);
        }
        for (slot, size) in self.masks.iter_mut().zip(mask_sizes).filter(|(_, [w, h])| *w != 0 && *h != 0) {
            set_texture(device, residency, slot, size, MTLPixelFormat::R8Unorm, false)?;
        }
        if canvas_size != [0; 2]
            && self.canvas.as_ref().is_none_or(|canvas| canvas.width() < canvas_size[0] || canvas.height() < canvas_size[1])
        {
            let canvas = target::texture(
                device,
                MTLPixelFormat::RGBA16Float,
                canvas_size[0],
                canvas_size[1],
                MTLStorageMode::Private,
                MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
            )?;
            if let Some(old) = self.canvas.replace(canvas.clone()) {
                residency.remove(ProtocolObject::from_ref(&*old));
            }
            residency.add(ProtocolObject::from_ref(&*canvas));
        }
        residency.commit();
        Ok(())
    }

    pub(in crate::direct) fn release(&mut self, residency: &mut Residency) {
        self.depth = None;
        for texture in self
            .root
            .take()
            .into_iter()
            .chain(self.groups.drain(..).flatten().flatten())
            .chain(self.filter.iter_mut().filter_map(Option::take))
            .chain(self.masks.drain(..).flatten())
            .chain(self.canvas.take())
        {
            residency.remove(ProtocolObject::from_ref(&*texture));
        }
        residency.commit();
    }
}

fn set_texture(
    device: &Device,
    residency: &mut Residency,
    slot: &mut Option<Texture>,
    [w, h]: [usize; 2],
    format: MTLPixelFormat,
    exact: bool,
) -> Result<(), MetalError> {
    let reusable = slot.as_ref().is_some_and(|texture| {
        texture.pixelFormat() == format
            && if exact { texture.width() == w && texture.height() == h } else { texture.width() >= w && texture.height() >= h }
    });
    if !reusable {
        let texture =
            target::texture(device, format, w, h, MTLStorageMode::Private, MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead)?;
        if let Some(old) = slot.replace(texture.clone()) {
            residency.remove(ProtocolObject::from_ref(&*old));
        }
        residency.add(ProtocolObject::from_ref(&*texture));
    }
    Ok(())
}

pub(super) fn group_format(tag: u32, parent: MTLPixelFormat) -> Result<MTLPixelFormat, MetalError> {
    match tag {
        0 => Ok(parent),
        1 => Ok(MTLPixelFormat::RGBA8Unorm_sRGB),
        2 => Ok(MTLPixelFormat::RGBA16Float),
        _ => Err("unsupported Metal group target format".into()),
    }
}

pub(super) fn format_slot(format: MTLPixelFormat) -> usize {
    match format {
        MTLPixelFormat::RGBA8Unorm_sRGB => 1,
        MTLPixelFormat::RGBA16Float => 2,
        _ => 0,
    }
}

pub(super) fn blur_region(domains: &[(Rect, MTLPixelFormat)], rect: [f32; 4], sigma: f32, flags: u32, scale: f32) -> Option<(Rect, usize)> {
    let current = domains.len() - 1;
    let source = if flags & BACKDROP_READ_PARENT != 0 { current.saturating_sub(1) } else { current };
    let visible = Rect::from_logical(rect, scale).intersect(domains[current].0);
    let region = visible.halo((3.0 * sigma).ceil() as u32).intersect(domains[source].0);
    (!visible.empty() && !region.empty()).then_some((region, source))
}

pub(super) fn frame_draws<'a>(view: &FrameView<'a>, span: &std::ops::Range<u32>) -> &'a [DrawItem] {
    &view.streams.draws[span.start as usize..span.end as usize]
}

pub(super) fn is_cutout(draw: &DrawItem) -> bool {
    draw.kind() == Some(DrawKind::Cutout)
}

pub(super) fn pointwise(sigma: f32, style: BackdropStyle, flags: u32) -> bool {
    sigma <= 1e-4 && style.chromatic <= 0.0 && flags & BACKDROP_READ_PARENT == 0
}
