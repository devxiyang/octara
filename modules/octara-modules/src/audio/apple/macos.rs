use std::{ptr, ptr::NonNull};

use objc2_audio_toolbox::{AudioUnitSetProperty, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global};
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress, kAudioDevicePropertyDeviceUID,
    kAudioDevicePropertyStreams, kAudioHardwarePropertyDevices, kAudioObjectPropertyElementMain, kAudioObjectPropertyName,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
};
use objc2_core_foundation::{CFRetained, CFString};

use super::*;

pub(super) fn list() -> Result<Vec<AudioDevice>> {
    Ok(devices()?.into_iter().map(|(_, device)| device).collect())
}

pub(super) struct Route;

pub(super) fn configure(engine: &AVAudioEngine, kind: DeviceKind, device: Option<&str>) -> Result<Route> {
    let Some(device) = device else { return Ok(Route) };
    let (id, _) = devices()?
        .into_iter()
        .find(|(_, candidate)| candidate.id == device && candidate.kind == kind)
        .ok_or_else(|| ModuleError::InvalidArgs("unknown Core Audio device".into()))?;
    // SAFETY: The engine and its I/O node remain live through the setter. The
    // property takes the exact size of the selected Core Audio device identifier.
    let status = unsafe {
        let unit = match kind {
            DeviceKind::Input => engine.inputNode().audioUnit(),
            DeviceKind::Output => engine.outputNode().audioUnit(),
        };
        if unit.is_null() {
            return Err(ModuleError::Unavailable);
        }
        AudioUnitSetProperty(
            unit,
            kAudioOutputUnitProperty_CurrentDevice,
            kAudioUnitScope_Global,
            0,
            ptr::from_ref(&id).cast(),
            size_of::<AudioObjectID>() as u32,
        )
    };
    if status == 0 { Ok(Route) } else { Err(failure()) }
}

fn devices() -> Result<Vec<(AudioObjectID, AudioDevice)>> {
    let object = kAudioObjectSystemObject as AudioObjectID;
    let mut address = address(kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal);
    let mut bytes = property_size(object, &mut address).ok_or_else(failure)?;
    let mut devices = vec![0; bytes as usize / size_of::<AudioObjectID>()];
    if devices.is_empty() {
        return Ok(Vec::new());
    }
    bytes = (devices.len() * size_of::<AudioObjectID>()) as u32;
    // SAFETY: The devices property is an array of AudioObjectID and the vector
    // contains bytes bytes of initialized storage.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&mut address),
            0,
            ptr::null(),
            NonNull::from(&mut bytes),
            NonNull::new(devices.as_mut_ptr().cast()).expect("audio devices"),
        )
    };
    if status != 0 {
        return Err(failure());
    }
    devices.truncate(bytes as usize / size_of::<AudioObjectID>());
    let mut result = Vec::new();
    for id in devices {
        let Some(uid) = property_string(id, kAudioDevicePropertyDeviceUID) else { continue };
        let label = property_string(id, kAudioObjectPropertyName).unwrap_or_else(|| uid.clone());
        for (kind, scope) in [(DeviceKind::Input, kAudioObjectPropertyScopeInput), (DeviceKind::Output, kAudioObjectPropertyScopeOutput)] {
            if property_size(id, &mut self::address(kAudioDevicePropertyStreams, scope)).is_some_and(|size| size > 0) {
                result.push((id, AudioDevice { id: uid.clone(), label: label.clone(), kind }));
            }
        }
    }
    Ok(result)
}

fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress { mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain }
}

fn property_size(id: AudioObjectID, address: &mut AudioObjectPropertyAddress) -> Option<u32> {
    let mut bytes = 0;
    // SAFETY: The arguments point to a live address and the output size slot.
    let status = unsafe { AudioObjectGetPropertyDataSize(id, NonNull::from(address), 0, ptr::null(), NonNull::from(&mut bytes)) };
    (status == 0).then_some(bytes)
}

fn property_string(id: AudioObjectID, selector: u32) -> Option<String> {
    let mut address = address(selector, kAudioObjectPropertyScopeGlobal);
    let mut bytes = size_of::<*mut CFString>() as u32;
    let mut ptr: *mut CFString = ptr::null_mut();
    // SAFETY: Both callers pass a Core Audio property that transfers a CFString.
    // The output slot is exactly the size of its returned pointer.
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            NonNull::from(&mut address),
            0,
            ptr::null(),
            NonNull::from(&mut bytes),
            NonNull::from(&mut ptr).cast(),
        )
    };
    if status != 0 {
        return None;
    }
    // SAFETY: The property returns the pointer with ownership transferred.
    let value = unsafe { CFRetained::from_raw(NonNull::new(ptr)?) };
    Some(value.to_string())
}
