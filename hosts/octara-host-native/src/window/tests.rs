use super::*;
use octara_core::model::identity::TreeId;
use octara_core::model::theme::{Color, Theme};

#[test]
fn overlapping_scroll_and_hover_keep_presenting_at_the_display_cadence() {
    let size = [160, 120];
    let tree = TreeId::new([1, 2], 3);
    for hz in [60, 120, 144] {
        let mut presentation = Presentation::default();
        presentation.configure(size);
        let start = Instant::now();
        let interval = Duration::from_secs(1) / hz;
        let mut latest = 1;
        for tick in 0..hz {
            let sample = interval * tick;
            assert!(!presentation.presented_revision(latest));
            let stamp = presentation.stamp(tree, 1, latest, sample);
            // Both inputs publish while this tick's GPU work is still in flight.
            let scroll = latest + 1;
            latest = scroll + 1; // Hover
            assert!(presentation.accepts(stamp, tree, 1));
            presentation.did_present(stamp);
            assert!(presentation.presented_revision(stamp.native_rev));
            assert!(!presentation.presented_revision(latest));

            let between_ticks = start + sample + interval / 2;
            assert_eq!(acquisition_retry_deadline(&DrawableAcquisition::WaitingForClock, between_ticks, true, interval), None);
            assert_eq!(acquisition_retry_deadline(&DrawableAcquisition::Retry, between_ticks, true, interval), None);
        }
        let final_frame = presentation.stamp(tree, 1, latest, interval * hz);
        assert!(presentation.accepts(final_frame, tree, 1));
        assert_eq!(final_frame.frame, u64::from(hz) + 1);
    }
}

#[test]
fn drawable_retry_preserves_the_platform_cadence() {
    let now = Instant::now();
    let interval = Duration::from_secs(1) / 144;
    assert_eq!(acquisition_retry_deadline(&DrawableAcquisition::Retry, now, false, interval), Some(now + interval));
    assert_eq!(acquisition_retry_deadline(&DrawableAcquisition::WaitingForClock, now, false, interval), None);
    let delay = Duration::from_millis(16);
    assert_eq!(acquisition_retry_deadline(&DrawableAcquisition::RetryAfter(delay), now, true, interval), Some(now + delay));
}

#[test]
fn transparent_background_is_opt_in() {
    assert!(!transparent_background(&Theme::default()));
    for alpha in [0, 128] {
        let background = Color::from_rgba8(10, 20, 30, alpha);
        assert!(transparent_background(&Theme::default().color(ColorToken::Background, background)));
    }
}
