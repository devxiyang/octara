//! Painter-order checkpoints for effects that read an already rendered backdrop.

mod large;

use crate::{
    GpuContext, MetalError,
    cull::CullState,
    extensions::WindowExtensions,
    glyphs::GlyphRead,
    media::display_function,
    residency::Residency,
    scene::write,
    target::{self, Buffer, Command, Device, Encoder, Library},
    window::FrameParameters,
};
use bytemuck::{Pod, Zeroable};
pub(crate) use large::Kawase;
use large::LargeBlur;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{NSArray, NSString};
use objc2_metal::*;
use octara_render::{abi::*, pages::GpuScene};
use std::ptr::NonNull;

const TILE: usize = 32;
const TILE_BYTES: usize = TILE * TILE * 2 * size_of::<[u16; 4]>();
const TILE_LIMIT: f32 = 12.0;
const MAX_CHECKPOINTS: usize = (u32::MAX >> 11) as usize;
type Pipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;

pub(crate) struct EffectPipelines {
    pub(crate) backdrop: Pipeline,
    pub(crate) ordered_cutout: Pipeline,
    large: Pipeline,
    tile: Pipeline,
    copy: Pipeline,
}

impl EffectPipelines {
    pub(crate) fn new(
        device: &Device,
        library: &Library,
        archive: &ProtocolObject<dyn MTLBinaryArchive>,
        format: MTLPixelFormat,
    ) -> Result<Self, MetalError> {
        let plain = |name| {
            library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| MetalError::from(format!("Missing Metal shader {name}")))
        };
        let draw = |vertex, fragment_name, specialized, indirect, depth| {
            let descriptor = MTLRenderPipelineDescriptor::new();
            let vertex = if specialized { display_function(library, vertex, format)? } else { plain(vertex)? };
            let fragment = plain(fragment_name)?;
            descriptor.setVertexFunction(Some(&vertex));
            descriptor.setFragmentFunction(Some(&fragment));
            descriptor.setSupportIndirectCommandBuffers(indirect);
            if depth {
                descriptor.setDepthAttachmentPixelFormat(MTLPixelFormat::Depth16Unorm);
            }
            unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) }.setPixelFormat(format);
            archive
                .addRenderPipelineFunctionsWithDescriptor_error(&descriptor)
                .map_err(|error| format!("Archiving Metal effect {fragment_name} for {format:?}: {error}"))?;
            descriptor.setBinaryArchives(Some(&NSArray::from_slice(&[archive])));
            device
                .newRenderPipelineStateWithDescriptor_error(&descriptor)
                .map_err(|error| MetalError::from(format!("Creating Metal effect {fragment_name} for {format:?}: {error}")))
        };

        let backdrop = draw("octara_backdrop_inline_vertex", "octara_backdrop_inline_fragment", true, true, true)?;
        let ordered_cutout = draw("octara_ordered_cutout_vertex", "octara_cutout_fragment", false, true, true)?;
        let large = draw("octara_backdrop_large_vertex", "octara_backdrop_large_fragment", true, false, true)?;
        let copy = draw("octara_backdrop_copy_vertex", "octara_backdrop_copy_fragment", false, false, false)?;
        let tile = MTLTileRenderPipelineDescriptor::new();
        let function = display_function(library, "octara_backdrop_tile", format)?;
        // The named function is a kernel compiled for a render-pass imageblock.
        unsafe { tile.setTileFunction(&function) };
        tile.setThreadgroupSizeMatchesTileSize(true);
        tile.setMaxTotalThreadsPerThreadgroup(TILE * TILE);
        unsafe { tile.colorAttachments().objectAtIndexedSubscript(0) }.setPixelFormat(format);
        archive
            .addTileRenderPipelineFunctionsWithDescriptor_error(&tile)
            .map_err(|error| format!("Archiving Metal tile effect for {format:?}: {error}"))?;
        tile.setBinaryArchives(Some(&NSArray::from_slice(&[archive])));
        let tile = device
            .newRenderPipelineStateWithTileDescriptor_options_reflection_error(&tile, MTLPipelineOption::empty(), None)
            .map_err(|error| format!("Creating Metal tile effect for {format:?}: {error}"))?;
        Ok(Self { backdrop, ordered_cutout, large, tile, copy })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct CheckpointConfig {
    count: u32,
    painter_order: u32,
}

#[derive(Clone, Copy)]
enum Operation {
    Backdrop(f32),
    Extension { pipeline_id: u32, flags: u32 },
}

#[derive(Clone, Copy)]
struct Checkpoint {
    position: u32,
    reference: u32,
    operation: Operation,
}

pub(crate) struct Effects {
    input_revision: Option<(u64, u64, u64)>,
    entries: Vec<Checkpoint>,
    table: Option<Buffer>,
    parameters: Option<Buffer>,
    parameter_snapshot: Vec<BackdropParameters>,
    highest_parameter: usize,
    highest_extension_parameter: u64,
    max_radius: f32,
    pressure: bool,
    visible: bool,
    blur: LargeBlur,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            input_revision: None,
            entries: Vec::new(),
            table: None,
            parameters: None,
            parameter_snapshot: Vec::new(),
            highest_parameter: 0,
            highest_extension_parameter: 0,
            max_radius: 0.0,
            pressure: false,
            visible: true,
            blur: LargeBlur::default(),
        }
    }
}

impl Effects {
    pub(crate) fn update(&mut self, context: &GpuContext, residency: &mut Residency, scene: &GpuScene) -> Result<(), MetalError> {
        let device = context.device();
        let revision = (scene.id(), scene.page_geometry_revision(), scene.order_revision());
        if self.input_revision != Some(revision) {
            self.update_checkpoints(context, residency, scene)?;
            self.input_revision = Some(revision);
        }

        if self.highest_parameter > scene.backdrop_parameters.len() {
            return Err("A Metal backdrop references missing parameters".into());
        }
        if self.highest_extension_parameter > scene.extension_parameters.len() as u64 {
            return Err("A Metal GPU extension references missing parameters".into());
        }
        if self.parameter_snapshot != scene.backdrop_parameters {
            if !scene.backdrop_parameters.is_empty() {
                let parameters = reserve(device, residency, &mut self.parameters, size_of_val(scene.backdrop_parameters.as_slice()))?;
                write(parameters, 0, &scene.backdrop_parameters);
            }
            self.parameter_snapshot.clone_from(&scene.backdrop_parameters);
        }
        Ok(())
    }

    fn update_checkpoints(&mut self, context: &GpuContext, residency: &mut Residency, scene: &GpuScene) -> Result<(), MetalError> {
        self.entries.clear();
        self.max_radius = 0.0;
        self.highest_parameter = 0;
        self.highest_extension_parameter = 0;
        for (order, page_id) in scene.page_order().iter().enumerate() {
            let page = scene.page_descs()[page_id.index() as usize];
            let primitives = page.primitive_count();
            let segment = scene.segment(page.segment_index()).expect("active effect page");
            let first_header = page.page_in_segment as usize * PRIMS_PER_PAGE;
            let first_payload = page.payload_page_slot as usize * PRIMS_PER_PAGE;
            for (lane, header) in segment.headers()[first_header..first_header + primitives].iter().enumerate() {
                let Some(kind @ (PrimKind::BackdropEffect | PrimKind::CustomMaterialOrMesh)) = header.kind() else {
                    continue;
                };
                let slot = header.payload_slot as usize;
                if slot >= primitives {
                    return Err("A Metal effect references a payload outside its page".into());
                }
                let words = segment.payloads()[first_payload + slot].words;
                if kind == PrimKind::CustomMaterialOrMesh {
                    context.extensions.validate_instance(words[4], words[5])?;
                    let slot = u64::from(words[6]) | (u64::from(words[7]) << 32);
                    self.highest_extension_parameter = self.highest_extension_parameter.max(slot);
                }
                let operation = match kind {
                    PrimKind::BackdropEffect => {
                        self.highest_parameter = self.highest_parameter.max(words[7] as usize);
                        let radius = unpack_half2(words[5])[0];
                        if !radius.is_finite() || radius <= 0.0 {
                            continue;
                        }
                        self.max_radius = self.max_radius.max(radius);
                        Operation::Backdrop(radius)
                    }
                    _ if words[5] & (EXTENSION_MESH | EXTENSION_TILE) != 0 => {
                        Operation::Extension { pipeline_id: words[4], flags: words[5] }
                    }
                    _ => continue,
                };
                let position = (order * PRIMS_PER_PAGE + lane) as u32;
                let reference = page_id.index() * PRIMS_PER_PAGE as u32 + lane as u32;
                self.entries.push(Checkpoint { position, reference, operation });
            }
        }
        if self.entries.len() > MAX_CHECKPOINTS {
            return Err("The Metal scene exceeds the checkpoint index range".into());
        }
        if !self.entries.is_empty() {
            let table = reserve(context.device(), residency, &mut self.table, self.entries.len() * size_of::<[u32; 2]>())?;
            for (index, entry) in self.entries.iter().enumerate() {
                write(table, index, &[[entry.position, entry.reference]]);
            }
        }
        Ok(())
    }

    pub(crate) fn configuration(&self) -> CheckpointConfig {
        let painter_order = self.max_radius > 0.0
            || self
                .entries
                .iter()
                .any(|entry| matches!(entry.operation, Operation::Extension { flags, .. } if flags & EXTENSION_TILE != 0));
        CheckpointConfig { count: self.entries.len() as u32, painter_order: u32::from(painter_order) }
    }

    pub(crate) fn checkpoint_buffer(&self) -> Option<&Buffer> {
        self.table.as_ref()
    }

    pub(crate) fn checkpoint_count(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn parameters_address(&self) -> u64 {
        self.parameters.as_ref().map_or(0, |buffer| buffer.gpuAddress())
    }

    pub(crate) fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    pub(crate) fn set_pressure(&mut self, pressure: bool) {
        self.pressure = pressure;
    }

    pub(crate) fn trim_retired(&mut self, residency: &mut Residency) {
        if !self.visible || self.pressure {
            self.blur.make_volatile(residency);
        }
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.blur.bytes()
    }

    pub(crate) fn heap_state(&self) -> Option<MTLPurgeableState> {
        self.blur.state()
    }

    pub(crate) fn prepare(
        &mut self,
        device: &Device,
        residency: &mut Residency,
        target: &ProtocolObject<dyn MTLTexture>,
        scale: f32,
    ) -> Result<(), MetalError> {
        if self.max_radius * scale > TILE_LIMIT {
            self.blur.prepare(device, residency, target)?;
        }
        Ok(())
    }

    pub(crate) fn render(&mut self, frame: EffectFrame<'_>) -> Result<u32, MetalError> {
        let scale = frame.parameters.scale_factor;
        let uses_heap = self.max_radius * scale > TILE_LIMIT;
        let tile = self.entries.iter().any(|checkpoint| match checkpoint.operation {
            Operation::Backdrop(radius) => radius * scale <= TILE_LIMIT,
            Operation::Extension { flags, .. } => flags & EXTENSION_TILE != 0,
        });
        let scratch = uses_heap.then(|| self.blur.target().clone());
        let target = scratch.as_deref().unwrap_or(frame.target);
        let format = target.pixelFormat();
        let pipelines =
            &frame.context.pipelines.iter().find(|(key, _)| *key == format).ok_or("Unsupported Metal backdrop target format")?.1.effects;
        let push = SceneRootPush { scene_root_ptr: frame.root.gpuAddress() };
        let mut pass = begin(&frame, target, MTLLoadAction::Clear, push, tile)?;
        let mut sampled = None::<target::Texture>;
        frame.cull.execute_opaque(&pass, frame.context);
        frame.cull.execute_alpha(&pass, frame.context, (!self.entries.is_empty()).then_some(0));
        for (index, checkpoint) in self.entries.iter().enumerate() {
            match checkpoint.operation {
                Operation::Backdrop(radius) if radius * scale <= TILE_LIMIT => {
                    dispatch_tile(&pass, pipelines, &push, &checkpoint.reference);
                }
                Operation::Backdrop(radius) => {
                    finish_glyphs(&frame, &pass);
                    self.blur.end_prefix(&pass, sampled.take(), tile);
                    let filtered = self.blur.filter(frame.command, &frame.context.kawase, radius * scale)?;
                    pass = begin(&frame, target, MTLLoadAction::Load, push, tile)?;
                    pass.waitForFence_beforeStages(self.blur.fence(), MTLRenderStages::Fragment | MTLRenderStages::Tile);
                    pass.setRenderPipelineState(&pipelines.large);
                    unsafe {
                        pass.setVertexBytes_length_atIndex(NonNull::from_ref(&checkpoint.reference).cast(), size_of::<u32>(), 2);
                        pass.setFragmentTexture_atIndex(Some(&filtered), 0);
                        pass.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 54);
                    }
                    sampled = Some(filtered);
                }
                Operation::Extension { pipeline_id, flags } => {
                    frame.extensions.render_checkpoint(
                        frame.context,
                        &pass,
                        frame.root,
                        format,
                        (checkpoint.reference, pipeline_id, flags),
                    )?;
                }
            }
            frame.cull.execute_alpha(&pass, frame.context, Some(index + 1));
        }
        finish_glyphs(&frame, &pass);
        if let Some(scratch) = scratch {
            self.blur.end_prefix(&pass, sampled, tile);
            let descriptor = target::pass_descriptor(frame.target, None, MTLLoadAction::DontCare, [0.0; 4]);
            frame.extensions.color_profile_pass(&descriptor);
            let copy = target::begin_configured_pass(frame.command, &descriptor)?;
            copy.waitForFence_beforeStages(self.blur.fence(), MTLRenderStages::Fragment);
            copy.setRenderPipelineState(&pipelines.copy);
            unsafe {
                copy.setFragmentTexture_atIndex(Some(&scratch), 0);
                copy.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
            }
            copy.endEncoding();
        } else {
            pass.endEncoding();
        }

        Ok(2 + self.entries.len() as u32)
    }
}

pub(crate) struct EffectFrame<'a> {
    pub(crate) command: &'a Command,
    pub(crate) target: &'a ProtocolObject<dyn MTLTexture>,
    pub(crate) depth: &'a ProtocolObject<dyn MTLTexture>,
    pub(crate) context: &'a GpuContext,
    pub(crate) root: &'a Buffer,
    pub(crate) texture_table: &'a Buffer,
    pub(crate) cull: &'a CullState,
    pub(crate) extensions: &'a WindowExtensions,
    pub(crate) glyphs: Option<&'a GlyphRead>,
    pub(crate) parameters: FrameParameters,
}

fn reserve<'a>(device: &Device, residency: &mut Residency, slot: &'a mut Option<Buffer>, bytes: usize) -> Result<&'a Buffer, MetalError> {
    if slot.as_ref().is_none_or(|buffer| buffer.length() < bytes) {
        let buffer = target::shared_buffer(device, bytes.next_power_of_two())?;
        if let Some(previous) = slot.replace(buffer) {
            residency.remove(ProtocolObject::from_ref(&*previous));
        }
        residency.add(ProtocolObject::from_ref(&**slot.as_ref().expect("new effect buffer")));
    }
    Ok(slot.as_ref().expect("effect buffer"))
}

fn begin(
    frame: &EffectFrame<'_>,
    target: &ProtocolObject<dyn MTLTexture>,
    load: MTLLoadAction,
    push: SceneRootPush,
    tile: bool,
) -> Result<Encoder, MetalError> {
    let descriptor = target::pass_descriptor(target, Some(frame.depth), load, frame.parameters.clear_color);
    if tile {
        descriptor.setTileWidth(TILE);
        descriptor.setTileHeight(TILE);
        descriptor.setThreadgroupMemoryLength(TILE_BYTES);
    }
    frame.extensions.color_profile_pass(&descriptor);
    let pass = target::begin_configured_pass(frame.command, &descriptor)?;
    frame.cull.wait_for_commands(&pass, tile);
    pass.setDepthStencilState(Some(&frame.context.alpha_depth));
    unsafe {
        pass.setVertexBytes_length_atIndex(NonNull::from_ref(&push).cast(), size_of::<SceneRootPush>(), 0);
        pass.setFragmentBuffer_offset_atIndex(Some(frame.texture_table), 0, 1);
    }
    if let Some(glyphs) = frame.glyphs {
        frame.context.glyphs.bind(&pass, glyphs);
    }
    Ok(pass)
}

fn dispatch_tile(pass: &Encoder, pipelines: &EffectPipelines, push: &SceneRootPush, reference: &u32) {
    pass.setRenderPipelineState(&pipelines.tile);
    unsafe {
        pass.setTileBytes_length_atIndex(NonNull::from_ref(push).cast(), size_of::<SceneRootPush>(), 0);
        pass.setTileBytes_length_atIndex(NonNull::from_ref(reference).cast(), size_of::<u32>(), 1);
        pass.setThreadgroupMemoryLength_offset_atIndex(TILE_BYTES, 0, 0);
    }
    pass.dispatchThreadsPerTile(MTLSize { width: TILE, height: TILE, depth: 1 });
}

fn finish_glyphs(frame: &EffectFrame<'_>, pass: &Encoder) {
    if frame.glyphs.is_some() {
        frame.context.glyphs.finish(pass);
    }
}
