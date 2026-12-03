//! Optional tactile feedback for Kit controls.

use octara::prelude::{HapticToken, WriteCx};

/// Delivers a token to the installed haptics module when a control opts in.
pub fn emit_haptic(write: &mut WriteCx<'_>, token: HapticToken) {
    write.notify_module(token);
}
