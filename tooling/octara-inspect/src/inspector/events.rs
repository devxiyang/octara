use std::collections::BTreeMap;

use octara::{App, model::identity::WindowId};
use octara_core::kernel::{DeltaRead, DeltaRing};

use super::{InspectHost, Inspector, app_error_code, codes};
use crate::protocol::{
    WindowRef,
    events::{EVENT_PROTOCOL, EventBatch, WindowChange},
};
use crate::{AgentCommand, AgentReceipt, AgentRequest};

const RETAINED_EVENTS: usize = 64;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Revision {
    observation: Option<u64>,
    presented: Option<u64>,
    #[cfg(debug_assertions)]
    hovered: Option<octara::TargetGuard>,
    #[cfg(debug_assertions)]
    cycle: Option<u64>,
}

#[derive(Default)]
pub(super) struct LiveEvents {
    ring: Option<DeltaRing<(WindowId, Revision)>>,
    windows: BTreeMap<WindowId, Revision>,
}

impl Inspector {
    /// Publish current window revisions on the owning thread. Hosts with a
    /// live bridge call this between client polls to retain intermediate changes.
    pub fn sample_live_events(&mut self, app: &App, host: &impl InspectHost) {
        self.state.events.sample(app, host);
    }
}

impl LiveEvents {
    pub(super) fn dispatch(&mut self, app: &mut App, host: &mut impl InspectHost, request: AgentRequest) -> AgentReceipt {
        let mut receipt = AgentReceipt::success(None);
        receipt.protocol = EVENT_PROTOCOL.into();
        if request.protocol != EVENT_PROTOCOL {
            receipt.fail(&codes::INSPECT_PROTOCOL, "expected the octara.inspect/1 event protocol", false);
            return receipt;
        }
        if request.window.is_some() {
            receipt.fail(&codes::INSPECT_REQUEST, "event stream requests cannot specify a window", false);
            return receipt;
        }
        if let Err(error) = host.synchronize(app) {
            receipt.fail(app_error_code(&error), error.to_string(), false);
            return receipt;
        }
        let AgentCommand::PollEvents { last_seen_seq } = request.command else { unreachable!("event stream command") };
        self.snapshot_cursor(app, host);
        receipt.events = Some(self.read(last_seen_seq));
        receipt
    }

    pub(super) fn snapshot_cursor(&mut self, app: &App, host: &impl InspectHost) -> u64 {
        self.start();
        self.sample(app, host);
        self.start()
    }

    pub(super) fn start(&mut self) -> u64 {
        self.ring.get_or_insert_with(|| DeltaRing::new(RETAINED_EVENTS)).current_seq()
    }

    pub(super) fn sample(&mut self, app: &App, host: &impl InspectHost) {
        let Some(ring) = &mut self.ring else { return };
        let runtime = app.runtime();
        self.windows.retain(|&id, _| {
            if runtime.window(id).is_none() {
                ring.push((id, Revision::default()));
                false
            } else {
                true
            }
        });
        for (&id, window) in runtime.windows() {
            let revision = Revision {
                observation: Some(window.observation_revision()),
                presented: host.presented_frame(id),
                #[cfg(debug_assertions)]
                hovered: window.devtools_hovered(),
                #[cfg(debug_assertions)]
                cycle: runtime.world().inspected_cycle(id).map(|cycle| cycle.sequence),
            };
            if self.windows.get(&id) != Some(&revision) {
                self.windows.insert(id, revision);
                ring.push((id, revision));
            }
        }
    }

    pub(super) fn read(&mut self, after: Option<u64>) -> EventBatch {
        let current_seq = self.start();
        let Some(after) = after else { return EventBatch::Reset { current_seq } };
        match self.ring.as_ref().expect("started event stream").read(after) {
            DeltaRead::Reset { current_seq } => EventBatch::Reset { current_seq },
            DeltaRead::Items(items) => EventBatch::Items {
                current_seq,
                items: items
                    .map(|(seq, &(id, revision))| WindowChange {
                        seq,
                        window: WindowRef::from(id),
                        observation: revision.observation,
                        presented: revision.presented,
                    })
                    .collect(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_reader_gets_reset_while_current_reader_gets_ordered_changes() {
        let mut events = LiveEvents::default();
        let id = WindowId::default();
        assert_eq!(events.read(None), EventBatch::Reset { current_seq: 0 });
        for observation in 1..=65 {
            events.ring.as_mut().unwrap().push((id, Revision { observation: Some(observation), ..Revision::default() }));
        }
        assert_eq!(events.read(Some(0)), EventBatch::Reset { current_seq: 65 });
        assert!(matches!(events.read(Some(63)), EventBatch::Items {current_seq: 65, items}
            if items.iter().map(|item| item.seq).eq([64, 65])));
        let snapshot_cursor = events.start();
        assert_eq!(events.read(Some(snapshot_cursor)), EventBatch::Items { current_seq: 65, items: Vec::new() });
    }
}
