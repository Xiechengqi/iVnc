//! Marks when a person touches the desktop. The compositor can hold queued
//! events back behind a pending paste, so the mark is made on receipt.
use super::{InputEvent, InputEventData};
use std::{
    sync::{
        atomic::{AtomicU32, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

pub struct HumanInput {
    base: Instant,
    epoch: AtomicU64,
    last_yield_nanos: AtomicU64,
}

impl HumanInput {
    pub fn new(base: Instant) -> Self {
        Self {
            base,
            epoch: AtomicU64::new(0),
            last_yield_nanos: AtomicU64::new(0),
        }
    }

    /// Counts takeovers: input that must stop an agent at once.
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Time since plain motion or scrolling, which only makes an agent wait.
    pub fn last_yield_elapsed(&self, now: Instant) -> Option<Duration> {
        let stored = self.last_yield_nanos.load(Ordering::Acquire);
        if stored == 0 {
            return None;
        }
        let elapsed = self.nanos_since(now).saturating_sub(stored - 1);
        Some(Duration::from_nanos(elapsed))
    }

    fn record_takeover(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn record_yield(&self, at: Instant) {
        self.last_yield_nanos
            .fetch_max(self.nanos_since(at) + 1, Ordering::AcqRel);
    }

    fn nanos_since(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.base)
            .as_nanos()
            .min((u64::MAX - 1) as u128) as u64
    }
}

/// One browser session's input. Clones share its button mask.
#[derive(Clone)]
pub struct HumanInputSender {
    input: mpsc::UnboundedSender<InputEventData>,
    human: Arc<HumanInput>,
    button_mask: Arc<AtomicU32>,
}

impl HumanInputSender {
    pub fn new(input: mpsc::UnboundedSender<InputEventData>, human: Arc<HumanInput>) -> Self {
        Self {
            input,
            human,
            button_mask: Arc::new(AtomicU32::new(0)),
        }
    }

    pub fn send(
        &self,
        event: InputEventData,
    ) -> Result<(), mpsc::error::SendError<InputEventData>> {
        self.send_at(event, Instant::now())
    }

    /// The compositor forgets pressed buttons on a keyboard reset.
    pub fn reset_button_mask(&self) {
        self.button_mask.store(0, Ordering::Relaxed);
    }

    pub(crate) fn send_at(
        &self,
        mut event: InputEventData,
        now: Instant,
    ) -> Result<(), mpsc::error::SendError<InputEventData>> {
        // Mark before queueing: whoever receives the event must see its mark.
        let takeover = match event.event_type {
            InputEvent::MouseButton
            | InputEvent::TextInput
            | InputEvent::PasteStart
            | InputEvent::Paste
            | InputEvent::WindowFocus
            | InputEvent::WindowFocusStable
            | InputEvent::WindowClose => true,
            InputEvent::MouseMove => {
                let previous = self.button_mask.swap(event.button_mask, Ordering::Relaxed);
                previous != event.button_mask
            }
            InputEvent::MouseWheel => false,
            InputEvent::Keyboard => event.key_pressed,
            InputEvent::KeyboardRepeat { .. }
            | InputEvent::KeyboardReset
            | InputEvent::Clipboard
            | InputEvent::ClipboardBinary
            | InputEvent::Ping => false,
        };
        if takeover {
            self.human.record_takeover();
        } else if matches!(
            event.event_type,
            InputEvent::MouseMove | InputEvent::MouseWheel
        ) {
            self.human.record_yield(now);
        }
        event.human_takeover = takeover;
        self.input.send(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn harness() -> (
        HumanInputSender,
        mpsc::UnboundedReceiver<InputEventData>,
        Arc<HumanInput>,
        Instant,
    ) {
        let base = Instant::now();
        let human = Arc::new(HumanInput::new(base));
        let (tx, rx) = mpsc::unbounded_channel();
        (HumanInputSender::new(tx, human.clone()), rx, human, base)
    }

    fn event(event_type: InputEvent) -> InputEventData {
        InputEventData {
            event_type,
            ..Default::default()
        }
    }

    fn mouse_move(button_mask: u32) -> InputEventData {
        InputEventData {
            event_type: InputEvent::MouseMove,
            button_mask,
            ..Default::default()
        }
    }

    #[test]
    fn every_input_event_is_classified() {
        let keyboard_press = InputEventData {
            event_type: InputEvent::Keyboard,
            key_pressed: true,
            ..Default::default()
        };
        let cases = vec![
            (event(InputEvent::MouseButton), 1, false),
            (keyboard_press, 1, false),
            (event(InputEvent::TextInput), 1, false),
            (event(InputEvent::PasteStart), 1, false),
            (event(InputEvent::Paste), 1, false),
            (event(InputEvent::WindowFocus), 1, false),
            (event(InputEvent::WindowFocusStable), 1, false),
            (event(InputEvent::WindowClose), 1, false),
            (event(InputEvent::MouseMove), 0, true),
            (event(InputEvent::MouseWheel), 0, true),
            (event(InputEvent::Keyboard), 0, false),
            (
                event(InputEvent::KeyboardRepeat {
                    expires: Instant::now(),
                }),
                0,
                false,
            ),
            (event(InputEvent::KeyboardReset), 0, false),
            (event(InputEvent::Clipboard), 0, false),
            (event(InputEvent::ClipboardBinary), 0, false),
            (event(InputEvent::Ping), 0, false),
        ];

        for (event, expected_epoch, expect_yield) in cases {
            let (sender, mut rx, human, base) = harness();
            let event_type = event.event_type;
            let sent_at = base + Duration::from_nanos(10);
            sender.send_at(event, sent_at).unwrap();
            assert_eq!(human.epoch(), expected_epoch, "{event_type:?}");
            assert_eq!(rx.try_recv().unwrap().event_type, event_type);
            assert_eq!(human.epoch(), expected_epoch, "{event_type:?}");
            let observed_at = sent_at + Duration::from_nanos(7);
            let expected_elapsed = expect_yield.then_some(Duration::from_nanos(7));
            assert_eq!(
                human.last_yield_elapsed(observed_at),
                expected_elapsed,
                "{event_type:?}"
            );
        }
    }

    #[test]
    fn drag_mask_edges_take_over_and_drag_motion_yields() {
        let (sender, _rx, human, base) = harness();
        let press_at = base + Duration::from_nanos(10);
        sender.send_at(mouse_move(1), press_at).unwrap();
        assert_eq!(human.epoch(), 1);
        assert_eq!(human.last_yield_elapsed(press_at), None);

        let first_drag_at = base + Duration::from_nanos(20);
        sender.send_at(mouse_move(1), first_drag_at).unwrap();
        assert_eq!(human.epoch(), 1);
        assert_eq!(
            human.last_yield_elapsed(base + Duration::from_nanos(30)),
            Some(Duration::from_nanos(10))
        );

        let second_drag_at = base + Duration::from_nanos(40);
        sender.send_at(mouse_move(1), second_drag_at).unwrap();
        assert_eq!(human.epoch(), 1);

        sender
            .send_at(mouse_move(0), base + Duration::from_nanos(50))
            .unwrap();
        assert_eq!(human.epoch(), 2);
        assert_eq!(
            human.last_yield_elapsed(base + Duration::from_nanos(60)),
            Some(Duration::from_nanos(20))
        );
    }

    #[test]
    fn clones_share_button_mask_and_reset_after_kr_clears_it() {
        let (sender, _rx, human, base) = harness();
        let clone = sender.clone();
        sender
            .send_at(mouse_move(1), base + Duration::from_nanos(10))
            .unwrap();
        assert_eq!(human.epoch(), 1);
        clone
            .send_at(mouse_move(1), base + Duration::from_nanos(20))
            .unwrap();
        assert_eq!(human.epoch(), 1);

        clone.reset_button_mask();
        sender
            .send_at(mouse_move(0), base + Duration::from_nanos(30))
            .unwrap();
        assert_eq!(human.epoch(), 1);
        assert_eq!(
            human.last_yield_elapsed(base + Duration::from_nanos(40)),
            Some(Duration::from_nanos(10))
        );
    }

    #[test]
    fn sessions_have_independent_button_masks() {
        let base = Instant::now();
        let human = Arc::new(HumanInput::new(base));
        let (tx_a, _rx_a) = mpsc::unbounded_channel();
        let (tx_b, _rx_b) = mpsc::unbounded_channel();
        let a = HumanInputSender::new(tx_a, human.clone());
        let b = HumanInputSender::new(tx_b, human.clone());

        a.send_at(mouse_move(1), base + Duration::from_nanos(10))
            .unwrap();
        assert_eq!(human.epoch(), 1);
        b.send_at(mouse_move(0), base + Duration::from_nanos(20))
            .unwrap();
        assert_eq!(human.epoch(), 1);
        a.send_at(mouse_move(1), base + Duration::from_nanos(30))
            .unwrap();
        assert_eq!(human.epoch(), 1);
        assert_eq!(
            human.last_yield_elapsed(base + Duration::from_nanos(40)),
            Some(Duration::from_nanos(10))
        );
    }

    #[test]
    fn epoch_is_updated_before_the_receiver_observes_the_event() {
        let (sender, mut rx, human, base) = harness();
        sender
            .send_at(event(InputEvent::MouseButton), base)
            .unwrap();
        assert_eq!(rx.try_recv().unwrap().event_type, InputEvent::MouseButton);
        assert_eq!(human.epoch(), 1);
    }
}
