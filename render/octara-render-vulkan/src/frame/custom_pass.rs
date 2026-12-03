use crate::{FrameCapabilities, VulkanError};
use ash::vk;
use octara_core::model::custom::CustomPass;
use octara_render::frame::{assets::FrameAssets, ops::CustomPassBinding};

/// Native data available during a Vulkan custom pass.
pub struct VulkanCustomPassContext<'a> {
    pub device: &'a ash::Device,
    pub command_buffer: vk::CommandBuffer,
    pub target: vk::Image,
    pub target_view: vk::ImageView,
    pub target_format: vk::Format,
    pub extent: vk::Extent2D,
    pub origin_px: vk::Offset2D,
    pub binding: &'a CustomPassBinding,
    pub workgroups: Option<[u32; 3]>,
}

type Encoder = dyn Fn(VulkanCustomPassContext<'_>) -> Result<(), String> + Send + Sync;

/// A scoped graphics or compute encoder registered on an authored CustomPass.
pub struct VulkanCustomPass(Box<Encoder>);

impl VulkanCustomPass {
    /// Registers a native encoder.
    ///
    /// # Safety
    ///
    /// The callback must record only compatible commands, preserve Octara's image
    /// layout, and keep any application resources alive through GPU completion.
    /// Graphics runs inside dynamic rendering. Compute runs outside rendering
    /// and sees its target in GENERAL layout.
    pub unsafe fn new(encode: impl Fn(VulkanCustomPassContext<'_>) -> Result<(), String> + Send + Sync + 'static) -> Self {
        Self(Box::new(encode))
    }
}

pub(super) struct Resolved<'a> {
    pub(super) binding: &'a CustomPassBinding,
    pub(super) workgroups: Option<[u32; 3]>,
    encoder: &'a VulkanCustomPass,
}

impl<'a> Resolved<'a> {
    pub(super) fn new(assets: &'a FrameAssets, id: u32, capabilities: FrameCapabilities) -> Result<Self, VulkanError> {
        let binding = assets.custom_pass(id).ok_or(VulkanError::Invalid("missing Vulkan CustomPass binding"))?;
        let pass = binding.program.downcast_ref::<CustomPass>().ok_or(VulkanError::Invalid("invalid Vulkan CustomPass program"))?;
        let encoder =
            pass.backend::<VulkanCustomPass>().ok_or_else(|| VulkanError::Extension("the custom pass has no Vulkan encoder".into()))?;
        let workgroups = pass.compute().map(|pass| pass.workgroups());
        if workgroups.is_some() && !capabilities.compute {
            return Err(VulkanError::Extension("the Vulkan graphics queue cannot run custom compute work".into()));
        }
        if workgroups.is_some_and(|groups| groups.into_iter().zip(capabilities.max_compute_workgroups).any(|(count, limit)| count > limit))
        {
            return Err(VulkanError::Extension("the custom dispatch exceeds Vulkan's workgroup count limit".into()));
        }
        Ok(Self { binding, workgroups, encoder })
    }

    pub(super) fn encode(&self, context: VulkanCustomPassContext<'_>) -> Result<(), VulkanError> {
        (self.encoder.0)(context).map_err(VulkanError::Extension)
    }
}
