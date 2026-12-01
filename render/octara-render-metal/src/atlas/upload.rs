use super::Atlases;
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandEncoder, MTLDevice, MTLOrigin, MTLResourceOptions, MTLSize,
};
use octara_render::plan::atlas::AtlasUpload;

// Align staging rows and image starts to 64 bytes, including R8 masks.
const ALIGNMENT: usize = 64;

pub(super) fn encode(
    device: &ProtocolObject<dyn MTLDevice>,
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    atlas: &Atlases,
    uploads: &[AtlasUpload],
) -> Result<(), String> {
    let length = uploads.iter().try_fold(0_usize, |bytes, upload| {
        let pitch = (upload.row_bytes as usize).next_multiple_of(ALIGNMENT);
        bytes.checked_add(pitch * upload.size[1] as usize).ok_or("Metal atlas staging size overflow")
    })?;
    if length > device.maxBufferLength() {
        return Err(format!("Metal atlas staging buffer needs {length} bytes, exceeding the device limit"));
    }
    let buffer = device
        .newBufferWithLength_options(length, MTLResourceOptions::StorageModeShared | MTLResourceOptions::CPUCacheModeWriteCombined)
        .ok_or("Could not allocate Metal atlas staging buffer")?;
    let blit = command_buffer.blitCommandEncoder().ok_or("Could not encode Metal atlas blit")?;
    let base = buffer.contents().cast::<u8>().as_ptr();
    let mut start = 0;
    for upload in uploads {
        let [width, height] = upload.size.map(|axis| axis as usize);
        let row_bytes = upload.row_bytes as usize;
        let pitch = row_bytes.next_multiple_of(ALIGNMENT);
        for row in 0..height {
            let src = upload.offset + row * upload.stride as usize;
            let dst = start + row * pitch;
            // SAFETY: the planner validated the source span. This disjoint destination span
            // is inside the newly allocated shared buffer and the GPU has yet to read it.
            unsafe { base.add(dst).copy_from_nonoverlapping(upload.pixels.as_ptr().add(src), row_bytes) };
        }
        let [x, y] = upload.origin.map(|axis| axis as usize);
        // SAFETY: the reservation contains the destination at this mip, and the
        // aligned source image is entirely inside the staging buffer.
        unsafe {
            blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                &buffer,
                start,
                pitch,
                0,
                MTLSize { width, height, depth: 1 },
                atlas.texture(upload.array),
                usize::from(upload.layer),
                usize::from(upload.level),
                MTLOrigin { x, y, z: 0 },
            );
        }
        start += pitch * height;
    }
    blit.endEncoding();
    Ok(())
}
