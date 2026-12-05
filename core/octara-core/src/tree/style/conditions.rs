//! Precedence for viewport, theme, host appearance, and interaction styles.

use super::{Breakpoint, ColorScheme, ResponsiveBreakpoint, State, StyleCondition, StyleResolver};

impl StyleResolver<'_> {
    pub(super) fn apply_conditions(&self, state: State, mut apply_when: impl FnMut(StyleCondition)) {
        for breakpoint in Breakpoint::ALL.into_iter().filter(|breakpoint| *breakpoint <= self.breakpoint) {
            apply_when(StyleCondition::Screen(breakpoint));
        }
        if let Some(max) = self.responsive_breakpoint {
            for breakpoint in ResponsiveBreakpoint::ALL.into_iter().take_while(|breakpoint| *breakpoint <= max) {
                apply_when(StyleCondition::Responsive(breakpoint));
            }
        }
        apply_when(if self.touch { StyleCondition::Touch } else { StyleCondition::Pointer });
        apply_when(match self.theme.scheme {
            ColorScheme::Light => StyleCondition::Light,
            ColorScheme::Dark => StyleCondition::Dark,
        });
        if let Some(cell) = self.theme.terminal_cell_size() {
            apply_when(StyleCondition::Terminal);
            if cell.height > 1.0 {
                apply_when(StyleCondition::TerminalLogicalPixels);
            }
        }
        for flag in state.iter() {
            apply_when(StyleCondition::State(flag));
        }
        if self.inactive_window {
            apply_when(StyleCondition::InactiveWindow);
            for flag in state.iter() {
                apply_when(StyleCondition::InactiveState(flag));
            }
        }
        if self.reduced_motion {
            apply_when(StyleCondition::ReducedMotion);
        }
        if self.reduced_transparency {
            apply_when(StyleCondition::ReducedTransparency);
        }
    }
}
