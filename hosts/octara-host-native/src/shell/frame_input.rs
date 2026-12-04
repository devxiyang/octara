use octara::runtime::WindowId;
use octara_core::model::geometry::{Point, Vec2};
use octara_core::model::input::{
    GestureEvent, GesturePhase, InputTimestamps, InteractionEvent, Modifiers, PointerId, TimedPacket, WheelPhase, WheelStage,
};
use octara_core::model::telemetry::FrameInputWork;

#[derive(Default)]
pub(super) struct FrameInput {
    pub window: Option<WindowId>,
    pub packets: Vec<TimedPacket<InteractionEvent>>,
    pub cursor: Option<(Point, Modifiers)>,
    pub work: Option<FrameInputWork>,
}

impl FrameInput {
    #[cfg(test)]
    pub fn push(&mut self, event: InteractionEvent, can_coalesce_wheel: impl FnOnce(Point) -> bool) {
        self.push_packet(TimedPacket::at(event, None), true, can_coalesce_wheel);
    }

    pub fn push_packet(
        &mut self,
        packet: TimedPacket<InteractionEvent>,
        coalesce_pointer: bool,
        can_coalesce_wheel: impl FnOnce(Point) -> bool,
    ) {
        let event = packet.event;
        if let Some(work) = &mut self.work {
            work.raw_packets += 1;
            work.raw_pointer_moves += usize::from(matches!(event, InteractionEvent::PointerMove { .. }));
        }
        if coalesce_pointer
            && let InteractionEvent::PointerMove { id, .. } = event
            && let Some(index) = self
                .packets
                .iter()
                .enumerate()
                .rev()
                .take_while(|(_, packet)| !matches!(packet.event, InteractionEvent::Wheel { .. }))
                .find_map(|(index, packet)| match packet.event {
                    InteractionEvent::PointerMove { id: previous, .. } if previous == id => Some(index),
                    _ => None,
                })
        {
            self.packets.remove(index);
        }
        if let InteractionEvent::Gesture(next) = event {
            let prior = self
                .packets
                .iter()
                .enumerate()
                .rev()
                .take_while(|(_, packet)| !matches!(packet.event, InteractionEvent::Wheel { .. }))
                .find_map(|(index, packet)| match packet.event {
                    InteractionEvent::Gesture(previous) if std::mem::discriminant(&previous) == std::mem::discriminant(&next) => {
                        Some((index, previous))
                    }
                    _ => None,
                });
            if let Some((index, previous)) = prior
                && let Some(gesture) = combine_gesture(previous, next)
            {
                let previous = self.packets.remove(index);
                let timestamps = merge_timestamps(previous.timestamps, packet.timestamps);
                self.packets.push(TimedPacket { event: InteractionEvent::Gesture(gesture), timestamps });
                return;
            }
        }
        // A cursor crossing divides wheel input because it may change the scroll target.
        match (self.packets.last_mut(), event) {
            (
                Some(TimedPacket { event: InteractionEvent::Wheel { pos, delta, mods, phase }, timestamps }),
                InteractionEvent::Wheel { pos: next_pos, delta: next, mods: next_mods, phase: next_phase },
            ) if (*pos, *mods, *phase) == (next_pos, next_mods, next_phase)
                && same_wheel_direction(*delta, next)
                && can_coalesce_wheel(next_pos) =>
            {
                *delta = Vec2::new(delta.x + next.x, delta.y + next.y);
                *timestamps = merge_timestamps(*timestamps, packet.timestamps);
            }
            _ => {
                self.packets.push(packet);
            }
        }
    }

    pub fn take_work(&mut self) -> Option<FrameInputWork> {
        let mut work = self.work.take()?;
        work.dispatched_packets = self.packets.len();
        Some(work)
    }

    pub fn drain(&mut self) -> impl Iterator<Item = TimedPacket<InteractionEvent>> + '_ {
        self.packets.drain(..)
    }

    pub fn wheel_phase(&self) -> Option<WheelPhase> {
        self.packets.iter().rev().find_map(|packet| match packet.event {
            InteractionEvent::Wheel { phase, .. } => Some(phase),
            _ => None,
        })
    }
}

fn merge_timestamps(previous: Option<InputTimestamps>, latest: Option<InputTimestamps>) -> Option<InputTimestamps> {
    match (previous, latest) {
        (Some(previous), Some(latest)) => Some(InputTimestamps::new(previous.first.min(latest.first), previous.last.max(latest.last))),
        _ => previous.or(latest),
    }
}

fn same_wheel_direction(a: Vec2, b: Vec2) -> bool {
    let x = a.x * b.x;
    let y = a.y * b.y;
    x >= 0.0 && y >= 0.0 && (x > 0.0 || y > 0.0 || a == Vec2::default() || b == Vec2::default())
}

pub(super) fn continuous(event: InteractionEvent) -> bool {
    matches!(
        event,
        InteractionEvent::PointerMove { .. }
            | InteractionEvent::Wheel {
                phase: WheelPhase::Discrete | WheelPhase::Direct(WheelStage::Move) | WheelPhase::Momentum(WheelStage::Move),
                ..
            }
            | InteractionEvent::Gesture(
                GestureEvent::Pinch { phase: GesturePhase::Changed, .. } | GestureEvent::Rotate { phase: GesturePhase::Changed, .. }
            )
    )
}

fn combine_gesture(previous: GestureEvent, next: GestureEvent) -> Option<GestureEvent> {
    let changed = GesturePhase::Changed;
    match (previous, next) {
        (
            GestureEvent::Pinch { phase: GesturePhase::Changed, delta_scale: previous, modifiers: prior_mods, .. },
            GestureEvent::Pinch { phase: GesturePhase::Changed, scale, delta_scale, anchor, modifiers },
        ) if prior_mods == modifiers => {
            let delta_scale = previous * delta_scale;
            (delta_scale.is_finite() && delta_scale > 0.0).then_some(GestureEvent::Pinch {
                phase: changed,
                scale,
                delta_scale,
                anchor,
                modifiers,
            })
        }
        (
            GestureEvent::Rotate { phase: GesturePhase::Changed, delta_radians: previous, modifiers: prior_mods, .. },
            GestureEvent::Rotate { phase: GesturePhase::Changed, radians, delta_radians, anchor, modifiers },
        ) if prior_mods == modifiers => {
            let delta_radians = previous + delta_radians;
            delta_radians.is_finite().then_some(GestureEvent::Rotate { phase: changed, radians, delta_radians, anchor, modifiers })
        }
        _ => None,
    }
}

pub(super) fn cursor(pos: Point, mods: Modifiers) -> InteractionEvent {
    InteractionEvent::PointerMove { id: PointerId(0), pos, mods }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara::{Input, prelude::*};
    use octara_pipeline::NativeEngine;
    use std::time::Duration;

    fn events(input: &FrameInput) -> Vec<InteractionEvent> {
        input.packets.iter().map(|packet| packet.event).collect()
    }

    fn wheel(pos: Point, delta_y: f32) -> InteractionEvent {
        InteractionEvent::Wheel {
            pos,
            delta: Vec2::new(0.0, delta_y),
            mods: Modifiers::empty(),
            phase: WheelPhase::Direct(WheelStage::Move),
        }
    }

    #[test]
    fn combines_wheel_bursts_without_crossing_coordinates_or_reversals() {
        let a = Point::new(10.0, 10.0);
        let b = Point::new(10.0, 21.0);
        let mut input = FrameInput::default();
        input.push(cursor(a, Modifiers::empty()), |_| true);
        input.push(wheel(a, 3.0), |_| true);
        input.push(wheel(a, 7.0), |_| true);
        input.push(cursor(b, Modifiers::empty()), |_| true);
        input.push(wheel(b, 4.0), |_| true);
        input.push(wheel(b, -5.0), |_| true);
        assert_eq!(
            events(&input),
            [cursor(a, Modifiers::empty()), wheel(a, 10.0), cursor(b, Modifiers::empty()), wheel(b, 4.0), wheel(b, -5.0)]
        );
    }

    #[test]
    fn keeps_the_new_modifiers_when_the_cursor_does_not_move() {
        let at = Point::new(12.0, 8.0);
        let mut input = FrameInput::default();
        input.push_packet(TimedPacket::at(cursor(at, Modifiers::empty()), Some(Duration::from_millis(1))), true, |_| false);
        let latest = TimedPacket::at(cursor(at, Modifiers::SHIFT), Some(Duration::from_millis(6)));
        input.push_packet(latest, true, |_| false);
        assert_eq!(input.packets, [latest]);
    }

    #[test]
    fn retains_the_last_move_for_each_contact() {
        let move_to = |id, x| InteractionEvent::PointerMove { id: PointerId(id), pos: Point::new(x, 0.0), mods: Modifiers::empty() };
        let wheel = wheel(Point::new(0.0, 0.0), 1.0);
        let mut input = FrameInput { work: Some(FrameInputWork::default()), ..FrameInput::default() };
        for event in [move_to(1, 1.0), move_to(2, 2.0), move_to(1, 3.0), wheel, move_to(1, 4.0)] {
            input.push(event, |_| true);
        }
        assert_eq!(events(&input), [move_to(2, 2.0), move_to(1, 3.0), wheel, move_to(1, 4.0)]);
        assert_eq!(input.take_work(), Some(FrameInputWork { raw_packets: 5, dispatched_packets: 4, raw_pointer_moves: 4 }));
    }

    #[test]
    fn combines_interleaved_gesture_updates_with_compatible_modifiers() {
        let pinch = |scale, delta_scale, x, modifiers| {
            InteractionEvent::Gesture(GestureEvent::Pinch {
                phase: GesturePhase::Changed,
                scale,
                delta_scale,
                anchor: Point::new(x, 0.0),
                modifiers,
            })
        };
        let rotate = |radians, delta_radians| {
            InteractionEvent::Gesture(GestureEvent::Rotate {
                phase: GesturePhase::Changed,
                radians,
                delta_radians,
                anchor: Point::new(0.0, 0.0),
                modifiers: Modifiers::empty(),
            })
        };
        let mut input = FrameInput::default();
        let shift = pinch(6.0, 1.0, 2.0, Modifiers::SHIFT);
        for event in
            [pinch(2.0, 2.0, 0.0, Modifiers::empty()), rotate(0.5, 0.5), pinch(6.0, 3.0, 1.0, Modifiers::empty()), rotate(1.0, 0.5), shift]
        {
            input.push(event, |_| true);
        }
        assert_eq!(events(&input), [pinch(6.0, 6.0, 1.0, Modifiers::empty()), rotate(1.0, 1.0), shift]);
    }

    #[test]
    fn coalesced_wheel_and_gesture_packets_keep_the_source_span() {
        let at = Point::new(10.0, 20.0);
        let gesture = |scale, delta_scale| {
            InteractionEvent::Gesture(GestureEvent::Pinch {
                phase: GesturePhase::Changed,
                scale,
                delta_scale,
                anchor: at,
                modifiers: Modifiers::empty(),
            })
        };
        let mut input = FrameInput::default();
        for (ms, event) in [(2, wheel(at, 2.0)), (5, wheel(at, 3.0)), (7, gesture(2.0, 2.0)), (11, gesture(3.0, 1.5))] {
            input.push_packet(TimedPacket::at(event, Some(Duration::from_millis(ms))), false, |_| true);
        }
        assert_eq!(events(&input), [wheel(at, 5.0), gesture(3.0, 3.0)]);
        let spans: Vec<_> = input.packets.iter().map(|packet| packet.timestamps.unwrap()).collect();
        assert_eq!(
            spans,
            [(2, 5), (7, 11)].map(|(first, last)| InputTimestamps::new(Duration::from_millis(first), Duration::from_millis(last)))
        );
    }

    #[test]
    fn retains_every_touch_movement_sample() {
        let mut input = FrameInput::default();
        for ms in [10, 25, 40] {
            let event = InteractionEvent::PointerMove { id: PointerId(1), pos: Point::new(0.0, ms as f32), mods: Modifiers::empty() };
            input.push_packet(TimedPacket::at(event, Some(Duration::from_millis(ms))), false, |_| false);
        }
        let timestamps: Vec<_> = input.drain().map(|packet| packet.timestamps.unwrap().last).collect();
        assert_eq!(timestamps, [10, 25, 40].map(Duration::from_millis));
    }

    #[test]
    fn a_delayed_batch_orders_hold_deadlines_within_the_contact() {
        use octara_core::model::input::{Button, PointerKind};
        use std::cell::Cell;
        use std::rc::Rc;

        for (distance, up_at, expected) in [(20.0, 120, 0), (0.0, 600, 1)] {
            let holds = Rc::new(Cell::new(0));
            let observed = holds.clone();
            let mut app = App::new(|_, _| Box::new(NativeEngine::new(Default::default())));
            let id = app
                .open_window(WindowOptions::default(), move |_| {
                    hstack().width(100).height(100).on_gesture(move |_, gesture| {
                        if matches!(gesture, GestureEvent::LongPress { phase: GesturePhase::Started, .. }) {
                            observed.set(observed.get() + 1);
                        }
                        true
                    })
                })
                .unwrap();
            let start = Point::new(5.0, 5.0);
            let pos = Point::new(start.x + distance, start.y);
            let target = app.runtime().window(id).unwrap().hit_test(start).unwrap();
            let pointer = PointerId(1);
            let mods = Modifiers::empty();
            let inputs = [
                (
                    10,
                    InteractionEvent::PointerDown {
                        id: pointer,
                        kind: PointerKind::Touch,
                        target,
                        pos: start,
                        button: Button::Primary,
                        mods,
                    },
                ),
                (100, InteractionEvent::PointerMove { id: pointer, pos, mods }),
                (up_at, InteractionEvent::PointerUp { id: pointer, target: None, pos, mods }),
            ]
            .map(|(ms, event)| TimedPacket::at(Input::Interaction(event), Some(Duration::from_millis(ms))));
            app.runtime_mut().dispatch_timed_frame_inputs(id, inputs, Some(Duration::from_millis(750))).unwrap();
            assert_eq!(holds.get(), expected);
        }
    }

    #[test]
    fn keeps_wheel_and_gesture_edges_out_of_the_batch() {
        for phase in [WheelStage::Start, WheelStage::End, WheelStage::Cancel] {
            for phase in [WheelPhase::Direct(phase), WheelPhase::Momentum(phase)] {
                assert!(!continuous(InteractionEvent::Wheel {
                    pos: Point::new(0.0, 0.0),
                    delta: Vec2::default(),
                    phase,
                    mods: Modifiers::empty()
                }));
            }
        }
        for phase in [GesturePhase::Started, GesturePhase::Ended, GesturePhase::Cancelled] {
            assert!(!continuous(InteractionEvent::Gesture(GestureEvent::Pinch {
                phase,
                scale: 1.0,
                delta_scale: 1.0,
                anchor: Point::new(0.0, 0.0),
                modifiers: Modifiers::empty(),
            })));
        }
    }

    #[test]
    fn offers_drag_out_only_after_the_native_contact_crosses_slop() {
        use octara_core::model::input::{Button, DragItem, PointerKind};

        for offers_items in [false, true] {
            let mut app = App::new(|_, _| Box::new(NativeEngine::new(Default::default())));
            let id = app
                .open_window(WindowOptions::default(), move |_| {
                    hstack()
                        .width(100)
                        .height(100)
                        .on_drag_start(move |_| offers_items.then(|| vec![DragItem::Text("Drag payload".to_owned())]))
                })
                .unwrap();
            let pointer = PointerId(0);
            let pos = Point::new(10.0, 10.0);
            let target = app.runtime().window(id).unwrap().hit_test(pos).unwrap();
            let down = InteractionEvent::PointerDown {
                id: pointer,
                kind: PointerKind::Mouse,
                target,
                pos,
                button: Button::Primary,
                mods: Modifiers::empty(),
            };
            app.dispatch(id, Input::Interaction(down)).unwrap();
            let runtime = app.runtime().window(id).unwrap();
            let far = Point::new(50.0, 10.0);
            assert!(!runtime.will_start_drag_out(pointer, Point::new(11.0, 10.0)));
            assert!(runtime.will_start_drag_out(pointer, far));
            app.dispatch(id, Input::Interaction(cursor(far, Modifiers::empty()))).unwrap();
            assert_eq!(app.runtime().has_start_drag_out(id, pointer), offers_items);
            assert!(!app.runtime().window(id).unwrap().will_start_drag_out(pointer, Point::new(70.0, 10.0)));
        }
    }

    #[test]
    fn leaves_separate_wheel_samples_for_a_moving_scroll_target() {
        let mut input = FrameInput::default();
        let wheel = wheel(Point::new(30.0, 70.0), 20.0);
        input.push(wheel, |_| false);
        input.push(wheel, |_| false);
        assert_eq!(events(&input), [wheel, wheel]);
    }

    #[test]
    fn keeps_orthogonal_wheel_samples_separate() {
        let pos = Point::new(10.0, 10.0);
        let vertical = wheel(pos, 20.0);
        let horizontal = InteractionEvent::Wheel {
            pos,
            delta: Vec2::new(20.0, 0.0),
            mods: Modifiers::empty(),
            phase: WheelPhase::Direct(WheelStage::Move),
        };
        let mut input = FrameInput::default();
        input.push(vertical, |_| true);
        input.push(horizontal, |_| true);
        assert_eq!(events(&input), [vertical, horizontal]);
    }

    #[test]
    fn coalesces_bursts_for_a_virtual_list_at_the_display_cadence() {
        for hz in [60, 120, 144] {
            verify_wheel_dispatch_at(hz);
        }
    }

    fn verify_wheel_dispatch_at(hz: u64) {
        let mut app = App::new(|_, _| Box::new(NativeEngine::new(Default::default())));
        let rows = app.build(|b| b.list::<usize, ()>()).unwrap();
        app.update(|w| {
            for key in 0..80 {
                w.push_row(rows, key, ());
            }
        })
        .unwrap();
        let id = app
            .open_window(WindowOptions::default(), move |_| {
                vstack().test_id("port").width(120).height(70).scroll(octara::Axis::Vertical).maintain_scroll_anchor(true).child(
                    virtual_each(rows, VirtualOptions { estimated_row_height: 20.0, ..Default::default() }, |_, key, _| {
                        hstack().height(20).test_id(format!("row-{key}"))
                    }),
                )
            })
            .unwrap();
        app.runtime_mut().use_display_frames(id);
        app.runtime_mut().set_frame_interval(Duration::from_nanos(1_000_000_000 / hz));
        let pos = Point::new(30.0, 20.0);
        let start =
            InteractionEvent::Wheel { pos, delta: Vec2::default(), mods: Modifiers::empty(), phase: WheelPhase::Direct(WheelStage::Start) };
        app.dispatch(id, Input::Interaction(start)).unwrap();
        let mut input = FrameInput::default();
        let mut samples = 0;
        for frame in 1..=hz {
            let tick = Duration::from_nanos(frame * 1_000_000_000 / hz);
            app.runtime_mut().display_frame(id, tick);
            let runtime = app.runtime().window(id).unwrap();
            let before = samples;
            while Duration::from_millis(samples) < tick {
                input.push(wheel(pos, 0.5), |pos| runtime.can_coalesce_wheel(pos));
                samples += 1;
            }
            assert_eq!(events(&input), [wheel(pos, (samples - before) as f32 * 0.5)], "{hz} Hz frame {frame}");
            let events = input.drain().map(|packet| packet.map(Input::Interaction));
            let receipt = app.runtime_mut().dispatch_timed_frame_inputs(id, events, Some(tick)).unwrap();
            assert!(receipt.handled);
            let runtime = app.runtime().window(id).unwrap();
            let port = runtime.tree().test_ids("port")[0];
            assert_eq!(runtime.tree().scroll(port).unwrap().offset.y, samples as f32 * 0.5);
        }
        assert_eq!(samples, 1_000);
        let runtime = app.runtime().window(id).unwrap();
        assert_eq!(runtime.hit_test(Point::new(10.0, 1.0)).unwrap().hit.node(), Some(runtime.tree().test_ids("row-25")[0]));
    }
}
