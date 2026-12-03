use super::*;

pub(super) enum Preview {}

pub(super) fn supports(_: HostSurfaceKind) -> bool {
    false
}

pub(super) fn permission() -> PermissionStatus {
    PermissionStatus::Unavailable
}

pub(super) fn request_permission(complete: impl FnOnce(Result<PermissionStatus>) + Send + 'static) {
    complete(Err(ModuleError::Unavailable));
}

pub(super) fn list_devices(_: CallTicket, _: &mut ModuleCallCx<'_>) -> Result<()> {
    Err(ModuleError::Unavailable)
}

pub(super) fn start(_: StartPreview, _: Feed, _: PreviewId) -> Result<Preview> {
    Err(ModuleError::Unavailable)
}
