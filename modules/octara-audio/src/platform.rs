use super::*;

pub(super) enum Session {}

pub(super) fn supports(_: HostSurfaceKind) -> bool {
    false
}

pub(super) fn list_devices(_: CallTicket, _: &mut ModuleCallCx<'_>) -> Result<()> {
    Err(ModuleError::Unavailable)
}

pub(super) fn start(_: Job, _: Feed, _: SessionId) -> Result<Session> {
    Err(ModuleError::Unavailable)
}
