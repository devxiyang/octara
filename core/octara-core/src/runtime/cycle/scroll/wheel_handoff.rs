use super::{Duration, NodeId, ScrollActivity, ScrollState, SessionMode, WindowRuntime, resting};

impl WindowRuntime {
    pub(in crate::runtime::cycle) fn stop_touch_coast(&mut self) {
        if self.scroll_engine.session.as_ref().is_some_and(|session| {
            matches!(session.mode, SessionMode::Momentum | SessionMode::AwaitingMomentum(_) | SessionMode::MomentumImpact)
        }) && let Some(session) = self.scroll_engine.session.take()
            && let Some(state) = self
                .scroll_state(session.target)
                .filter(|state| matches!(state.activity, ScrollActivity::Momentum | ScrollActivity::DirectDrag))
        {
            self.write_scroll(session.target, resting(state.offset), None);
        }
        let nodes: Vec<_> = self.scroll_engine.tracks.keys().copied().collect();
        for node in nodes {
            if let Some(state) = self.scroll_state(node).filter(|state| state.activity == ScrollActivity::Momentum) {
                self.write_scroll(node, resting(state.offset), None);
            }
        }
    }

    pub(super) fn await_wheel_momentum(&mut self, node: NodeId, now: Duration) {
        if let Some(session) = self.scroll_engine.session.as_mut() {
            session.mode = SessionMode::AwaitingMomentum(Some(now.saturating_add(Duration::from_millis(50))));
            if let Some(state) = self.scroll_state(node).filter(|state| state.activity == ScrollActivity::Idle) {
                self.write_scroll(node, ScrollState { activity: ScrollActivity::DirectDrag, ..state }, None);
            }
        }
    }

    pub(super) fn settle_wheel_handoff(&mut self, now: Duration) -> bool {
        let Some(session) = self.scroll_engine.session.as_mut() else { return false };
        if !matches!(session.mode, SessionMode::AwaitingMomentum(Some(deadline)) if deadline <= now) {
            return false;
        }
        session.mode = SessionMode::AwaitingMomentum(None);
        let target = session.target;
        let Some(state) = self.scroll_state(target).filter(|state| state.activity == ScrollActivity::DirectDrag) else { return false };
        self.write_scroll(target, resting(state.offset), None);
        true
    }
}
