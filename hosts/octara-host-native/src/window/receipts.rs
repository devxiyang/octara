use super::HostWindow;
use octara_core::model::identity::FrameStamp;
use octara_render::presentation::FrameProgress;

impl HostWindow {
    pub(crate) fn record_presented(&mut self, progress: FrameProgress) {
        self.presented = Some(progress.clone());
        self.recent_presented[self.recent_cursor] = Some(progress);
        self.recent_cursor = (self.recent_cursor + 1) % self.recent_presented.len();
    }

    pub(crate) fn record_scanout(&self, stamp: FrameStamp, timestamp_ns: Option<u64>) {
        for progress in self.recent_presented.iter().flatten() {
            if progress.stamp() == stamp {
                progress.record_scanout(timestamp_ns);
                break;
            }
        }
    }

    pub(crate) fn last_scanout(&self) -> Option<octara_core::model::capture::FrameReceipt> {
        let len = self.recent_presented.len();
        for offset in 1..=len {
            let slot = (self.recent_cursor + len - offset) % len;
            if let Some(progress) = &self.recent_presented[slot]
                && progress.scanout_settled()
            {
                return Some(progress.receipt(None));
            }
        }
        None
    }
}
