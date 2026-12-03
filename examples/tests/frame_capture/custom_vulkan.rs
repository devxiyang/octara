use super::{custom::render_custom, visual::check_pixel};
use ash::vk;
use octara_core::model::custom::{CustomComputePass, CustomPass, CustomPassMode};
use octara_inspect::driver::CaptureProvider;
use octara_render_vulkan::VulkanCustomPass;
use std::{fs, process::Command, sync::Mutex};

const SHADER: &str = r#"
#version 450
layout(local_size_x=4, local_size_y=4, local_size_z=1) in;
layout(set=0, binding=0, rgba16f) uniform writeonly image2D canvas;

void main() {
    ivec2 p = ivec2(gl_GlobalInvocationID.xy);
    if (any(greaterThanEqual(p, imageSize(canvas)))) { return; }
    imageStore(canvas, p, vec4(0, 1, 0, 1));
}
"#;

fn compile_shader() -> Vec<u32> {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("canvas.comp");
    let executable = temp.path().join("canvas.spv");
    fs::write(&source, SHADER).unwrap();
    let compiler = std::env::var_os("GLSLANG_VALIDATOR").unwrap_or_else(|| "glslangValidator".into());
    // Vulkan 1.2 SPIR-V keeps a literal workgroup size without requiring maintenance4.
    let output = Command::new(compiler).args(["-V", "--target-env", "vulkan1.2", "-o"]).arg(&executable).arg(&source).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    ash::util::read_spv(&mut fs::File::open(executable).unwrap()).unwrap()
}

struct Compute {
    device: ash::Device,
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
}

impl Compute {
    fn new(device: &ash::Device, code: &[u32]) -> Result<Self, String> {
        let mut compute = Self {
            device: device.clone(),
            set_layout: vk::DescriptorSetLayout::null(),
            pipeline_layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            pool: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
        };
        let fail = |error: vk::Result| error.to_string();
        let binding = vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::COMPUTE);

        // The descriptors and pipeline use this capture's live device and one rgba16f image binding.
        unsafe {
            compute.set_layout = device
                .create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&[binding]), None)
                .map_err(fail)?;
            compute.pipeline_layout = device
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[compute.set_layout]), None)
                .map_err(fail)?;
            let shader = device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(code), None).map_err(fail)?;
            let stage = vk::PipelineShaderStageCreateInfo::default().module(shader).stage(vk::ShaderStageFlags::COMPUTE).name(c"main");
            let pipeline = device.create_compute_pipelines(
                vk::PipelineCache::null(),
                &[vk::ComputePipelineCreateInfo::default().stage(stage).layout(compute.pipeline_layout)],
                None,
            );
            device.destroy_shader_module(shader, None);
            compute.pipeline = match pipeline {
                Ok(pipelines) => pipelines[0],
                Err((pipelines, error)) => {
                    for pipeline in pipelines {
                        device.destroy_pipeline(pipeline, None);
                    }
                    return Err(fail(error));
                }
            };

            let size = vk::DescriptorPoolSize::default().ty(vk::DescriptorType::STORAGE_IMAGE).descriptor_count(1);
            compute.pool = device
                .create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&[size]), None)
                .map_err(fail)?;
            compute.set = device
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default().descriptor_pool(compute.pool).set_layouts(&[compute.set_layout]),
                )
                .map_err(fail)?[0];
        }
        Ok(compute)
    }

    fn write(&self, command: vk::CommandBuffer, view: vk::ImageView, groups: [u32; 3]) {
        let image = [vk::DescriptorImageInfo::default().image_view(view).image_layout(vk::ImageLayout::GENERAL)];
        let write = vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
            .image_info(&image);
        // The scoped compute callback has put the storage image in GENERAL outside dynamic rendering.
        // This frame uses one dispatch and retains the descriptor set through capture completion.
        unsafe {
            self.device.update_descriptor_sets(&[write], &[]);
            self.device.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            self.device.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::COMPUTE, self.pipeline_layout, 0, &[self.set], &[]);
            let [x, y, z] = groups;
            self.device.cmd_dispatch(command, x, y, z);
        }
    }
}

impl Drop for Compute {
    fn drop(&mut self) {
        // These resources are either unsubmitted or retired by synchronous readback.
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline_layout(self.pipeline_layout, None);
            self.device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

pub(super) fn compute_and_graphics(provider: &mut CaptureProvider) {
    let executable = compile_shader();
    let compute = Mutex::new(None);
    // Each callback records the operation for its matching scope and leaves the layout unchanged.
    let backend = unsafe {
        VulkanCustomPass::new(move |ctx| {
            assert_eq!([ctx.extent.width, ctx.extent.height], [22, 19]);
            assert_eq!(ctx.binding.input.params, [0.0, 1.0, 0.0, 1.0]);
            assert_eq!(ctx.target_format, vk::Format::R16G16B16A16_SFLOAT);
            if let Some(groups) = ctx.workgroups {
                let pass = Compute::new(ctx.device, &executable)?;
                pass.write(ctx.command_buffer, ctx.target_view, groups);
                *compute.lock().unwrap() = Some(pass);
            } else {
                let yellow = vk::ClearAttachment::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .color_attachment(0)
                    .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: [1.0, 1.0, 0.0, 1.0] } });
                let left_half = vk::ClearRect::default()
                    .rect(vk::Rect2D::default().extent(vk::Extent2D { width: 11, height: ctx.extent.height }))
                    .layer_count(1);
                ctx.device.cmd_clear_attachments(ctx.command_buffer, &[yellow], &[left_half]);
            }
            Ok(())
        })
    };
    let pass = CustomPass::new(CustomPassMode::Volatile).with_compute(CustomComputePass::new([6, 5, 1]).unwrap()).with_backend(backend);
    let picture = render_custom(provider, pass).unwrap();
    check_pixel(&picture, 4, 10, [255, 0, 0, 255], 0);
    check_pixel(&picture, 12, 10, [255, 255, 0, 255], 0);
    check_pixel(&picture, 28, 10, [0, 255, 0, 255], 0);
    check_pixel(&picture, 21, 10, [0, 0, 255, 255], 0);
}
