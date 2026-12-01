//! Capability-gated mesh pipelines for hollow scene geometry.

use super::{Device, FormatStates, Library, Pipeline, SHARED_SOURCE, compile_library, format_slot};
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;

#[derive(Default)]
pub(crate) struct HollowPipelines([FormatStates; 3]);

impl HollowPipelines {
    pub(super) fn new(device: &Device, core: &Library) -> Self {
        if cfg!(target_abi = "sim") || !device.supportsFamily(MTLGPUFamily::Apple7) || std::env::var_os("OCTARA_DISABLE_MESH").is_some() {
            return Self::default();
        }
        let source = include_str!("../shaders/hollow.metal");
        let Ok(library) = compile_library(device, &format!("{SHARED_SOURCE}\n{source}")) else { return Self::default() };
        let Some(mesh) = library.newFunctionWithName(&NSString::from_str("hollow_mesh")) else { return Self::default() };
        let mut pipelines = Self::default();
        for (kind, color, depth) in super::core_variants() {
            let Some(kind_slot) = mesh_slot(kind) else { continue };
            let format_slot = format_slot(color, depth).expect("built-in Metal mesh pipeline formats");
            let fragment = kind.functions().1;
            let Some(function) = core.newFunctionWithName(&NSString::from_str(fragment)) else { continue };
            let desc = MTLMeshRenderPipelineDescriptor::new();
            // Both functions have a matching stage interface and are retained by the descriptor.
            unsafe {
                desc.setMeshFunction(Some(&mesh));
                desc.setFragmentFunction(Some(&function));
            }
            desc.setMaxTotalThreadsPerMeshThreadgroup(4);
            desc.setDepthAttachmentPixelFormat(depth);
            let attachment = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
            attachment.setPixelFormat(color);
            attachment.setBlendingEnabled(true);
            attachment.setSourceRGBBlendFactor(MTLBlendFactor::One);
            attachment.setSourceAlphaBlendFactor(MTLBlendFactor::One);
            attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            if let Ok(state) =
                device.newRenderPipelineStateWithMeshDescriptor_options_reflection_error(&desc, MTLPipelineOption::None, None)
            {
                pipelines.0[kind_slot][format_slot] = Some(state);
            }
        }
        pipelines
    }

    pub(crate) fn enabled(&self) -> bool {
        self.0.iter().flatten().any(Option::is_some)
    }

    pub(crate) fn state(
        &self,
        kind: Pipeline,
        color: MTLPixelFormat,
        depth: MTLPixelFormat,
    ) -> Option<&ProtocolObject<dyn MTLRenderPipelineState>> {
        self.0[mesh_slot(kind)?][format_slot(color, depth)?].as_deref()
    }
}

fn mesh_slot(kind: Pipeline) -> Option<usize> {
    match kind {
        Pipeline::Quad => Some(0),
        Pipeline::Shadow => Some(1),
        Pipeline::Image => Some(2),
        _ => None,
    }
}
