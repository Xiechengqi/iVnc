//! Only repeat a browser key that actually reached the focused seat.
use super::{keysym::keysym_to_keycode, InputEvent, InputEventData};
use smithay::{
    input::keyboard::Keycode,
    reexports::wayland_server::{backend::GlobalId, DisplayHandle},
    utils::Serial,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use uuid::Uuid;

const MAX_AGE: Duration = Duration::from_millis(100);
const MIN_INTERVAL: Duration = Duration::from_millis(10);

/// Smithay publishes v9. The only addition in v10 is wl_keyboard.key_state.repeated.
/// Reuse the same handler before any clients bind. The replacement lives until
/// display teardown, so Smithay never needs to remove the old global by ID.
pub fn advertise_seat_v10<D: 'static>(dh: &DisplayHandle, global: GlobalId) -> GlobalId {
    let backend = dh.backend_handle();
    let info = backend.global_info(global.clone()).unwrap();
    if info.version >= 10 {
        return global;
    }
    let handler = backend.get_global_handler::<D>(global.clone()).unwrap();
    dh.remove_global::<D>(global);
    backend.create_global(info.interface, 10, handler)
}

/// The client's monotonic clock and ours have unrelated origins. Anchor them
/// at channel open so even the first repeat can expire during a stall.
pub struct RepeatClock {
    pub source: Uuid,
    client_ms: u64,
    received: Instant,
    late: Option<(Instant, Duration)>,
    next: Instant,
}

fn milliseconds(value: &str) -> Option<u64> {
    let ms = value.parse().ok()?;
    (ms <= 9_007_199_254_740_991).then_some(ms)
}

impl RepeatClock {
    pub fn new(timestamp: &str, now: Instant) -> Option<Self> {
        Some(Self {
            source: Uuid::new_v4(),
            client_ms: milliseconds(timestamp)?,
            received: now,
            late: None,
            next: now,
        })
    }

    pub fn event(&mut self, payload: &str, now: Instant) -> Option<InputEventData> {
        let (key, timestamp) = payload.split_once(',')?;
        let keysym = key.parse().ok()?;
        let ms = milliseconds(timestamp)?;
        let elapsed = Duration::from_millis(ms.checked_sub(self.client_ms)?);
        let mut age = now
            .saturating_duration_since(self.received)
            .saturating_sub(elapsed);
        if age >= MAX_AGE {
            // After sleep or a route change the old minimum may be unreachable.
            // Re-anchor only once delay is stable, never on a draining backlog.
            let (since, delay) = *self.late.get_or_insert((now, age));
            let span = now.duration_since(since);
            if age.abs_diff(delay) >= MAX_AGE || span > Duration::from_secs(1) {
                self.late = Some((now, age));
                return None;
            }
            if span < Duration::from_millis(500) {
                return None;
            }
            age = Duration::ZERO;
        }
        self.late = None;
        if age.is_zero() {
            // A faster delivery lowers the estimated baseline delay.
            self.client_ms = ms;
            self.received = now;
        }
        // Bound bursts even if the initial clock sample was delayed too.
        if self.next > now + MAX_AGE - MIN_INTERVAL {
            return None;
        }
        self.next = self.next.max(now) + MIN_INTERVAL;
        Some(InputEventData {
            event_type: InputEvent::KeyboardRepeat {
                expires: now + (MAX_AGE - age),
            },
            keysym,
            key_source: Some(self.source),
            ..Default::default()
        })
    }
}

#[derive(Default)]
pub struct KeyRepeats {
    held: HashMap<Keycode, (Uuid, u32, Serial)>,
    // Old pages only send down/up. Repeat their last repeatable key locally
    // without enabling a Wayland timer for other viewers or injected shortcuts.
    legacy: Option<(Keycode, Serial, Instant)>,
}

impl KeyRepeats {
    pub fn update(
        &mut self,
        event: &InputEventData,
        code: Keycode,
        focus: Option<Serial>,
        keymap: &xkbcommon::xkb::Keymap,
        now: Instant,
    ) {
        self.held.remove(&code);
        if self.legacy.is_some_and(|(held, ..)| held == code) {
            self.legacy = None;
        }
        let Some(focus) = focus else { return };
        if !event.key_pressed
            || matches!(event.keysym, 0xffe1..=0xffee | 0xff7f | 0xff14)
            || !keymap.key_repeats(code)
        {
            return;
        }
        if let Some(source) = event.key_source {
            self.held.insert(code, (source, event.keysym, focus));
        } else {
            self.legacy = Some((code, focus, now + Duration::from_millis(200)));
        }
    }

    pub fn browser(
        &self,
        event: &InputEventData,
        focus: Option<Serial>,
        now: Instant,
    ) -> Option<Keycode> {
        let InputEvent::KeyboardRepeat { expires } = event.event_type else {
            return None;
        };
        let code = Keycode::from(keysym_to_keycode(event.keysym)?);
        let expected = (event.key_source?, event.keysym, focus?);
        (now < expires && self.held.get(&code) == Some(&expected)).then_some(code)
    }

    pub fn legacy(&mut self, focus: Option<Serial>, now: Instant) -> Option<Keycode> {
        let (code, entered, due) = self.legacy?;
        if focus != Some(entered) {
            self.legacy = None;
            return None;
        }
        if now < due {
            return None;
        }
        let interval = Duration::from_millis(40);
        let next = if now - due >= interval { now } else { due };
        self.legacy = Some((code, entered, next + interval));
        Some(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xkbcommon::xkb;

    #[test]
    fn publishes_one_seat_with_the_smithay_handler_and_repeated_key_state() {
        use crate::compositor::Compositor;
        use smithay::{input::SeatState, reexports::wayland_server::Display};
        let display = Display::<Compositor>::new().unwrap();
        let dh = display.handle();
        let backend = dh.backend_handle();
        let seat = SeatState::<Compositor>::new().new_wl_seat(&dh, "test");
        let original = seat.global().unwrap();
        let handler = backend
            .get_global_handler::<Compositor>(original.clone())
            .unwrap();
        let published = advertise_seat_v10::<Compositor>(&dh, original.clone());
        if original != published {
            assert!(backend.global_info(original).is_err());
        }
        let info = backend.global_info(published.clone()).unwrap();
        assert_eq!(info.interface.name, "wl_seat");
        assert!(info.version >= 10);
        let active = backend.get_global_handler::<Compositor>(published).unwrap();
        assert!(std::sync::Arc::ptr_eq(&handler, &active));
    }

    fn map() -> xkb::Keymap {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_names(
            &context,
            "evdev",
            "pc105",
            "us",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .unwrap()
    }

    fn key(keysym: u32, pressed: bool, source: Option<Uuid>) -> InputEventData {
        InputEventData {
            event_type: InputEvent::Keyboard,
            keysym,
            key_pressed: pressed,
            key_source: source,
            ..Default::default()
        }
    }

    fn code(keysym: u32) -> Keycode {
        Keycode::from(keysym_to_keycode(keysym).unwrap())
    }

    #[test]
    fn tap_never_arms_a_timer_and_a_hold_follows_the_browser() {
        let start = Instant::now();
        let map = map();
        let mut clock = RepeatClock::new("20000", start).unwrap();
        let owner = Some(clock.source);
        let focus = Some(1.into());
        let mut keys = KeyRepeats::default();
        keys.update(&key(97, true, owner), code(97), focus, &map, start);
        let late = start + Duration::from_secs(5);
        assert_eq!(keys.legacy(focus, late), None);
        keys.update(&key(97, false, owner), code(97), focus, &map, late);
        let repeat = clock.event("97,25000", late).unwrap();
        assert_eq!(keys.browser(&repeat, focus, late), None);
        keys.update(&key(97, true, owner), code(97), focus, &map, late);
        for ms in (400..3000).step_by(40) {
            let now = late + Duration::from_millis(ms);
            let event = clock.event(&format!("97,{}", 25000 + ms), now).unwrap();
            assert_eq!(keys.browser(&event, focus, now), Some(code(97)));
            assert_eq!(keys.legacy(focus, now), None);
        }
    }

    #[test]
    fn repeats_must_match_the_connection_symbol_and_original_focus() {
        let now = Instant::now();
        let map = map();
        let focus = Some(1.into());
        let mut keys = KeyRepeats::default();
        let mut a = RepeatClock::new("0", now).unwrap();
        let mut b = RepeatClock::new("0", now).unwrap();
        for (sym, source) in [(97, a.source), (98, b.source)] {
            keys.update(&key(sym, true, Some(source)), code(sym), focus, &map, now);
        }
        let event = a.event("97,0", now).unwrap();
        assert_eq!(keys.browser(&event, focus, now), Some(code(97)));
        assert_eq!(keys.browser(&event, None, now), None);
        assert_eq!(keys.browser(&event, Some(2.into()), now), None);
        for payload in ["98,0", "65,0", "0,0"] {
            assert_eq!(
                keys.browser(&a.event(payload, now).unwrap(), focus, now),
                None
            );
        }
        keys.update(&key(97, false, Some(a.source)), code(97), focus, &map, now);
        assert_eq!(keys.browser(&event, focus, now), None);
        let other = b.event("98,0", now).unwrap();
        assert_eq!(keys.browser(&other, focus, now), Some(code(98)));
        keys = KeyRepeats::default(); // kr or disconnect
        assert_eq!(keys.browser(&other, focus, now), None);
    }

    #[test]
    fn modifiers_locks_and_non_repeating_xkb_keys_are_never_repeated() {
        let now = Instant::now();
        let map = map();
        let focus = Some(1.into());
        let mut keys = KeyRepeats::default();
        for sym in [
            0xffe1, 0xffe2, 0xffe3, 0xffe4, 0xffe5, 0xffe9, 0xffea, 0xffeb, 0xffec, 0xff7f, 0xff14,
        ] {
            keys.update(&key(sym, true, None), code(sym), focus, &map, now);
            assert!(keys.legacy.is_none());
            keys.update(
                &key(sym, true, Some(Uuid::nil())),
                code(sym),
                focus,
                &map,
                now,
            );
            assert!(keys.held.is_empty());
        }
        for sym in [97, 0xff08, 0xff51, 0xff52, 0xff53, 0xff54, 0xff56] {
            keys.update(
                &key(sym, true, Some(Uuid::nil())),
                code(sym),
                focus,
                &map,
                now,
            );
            assert!(keys.held.contains_key(&code(sym)));
        }
        let custom = xkb::Keymap::new_from_string(
            &xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            r#"xkb_keymap {
                xkb_keycodes { include "evdev" };
                xkb_types { include "complete" };
                xkb_compatibility { include "complete" };
                xkb_symbols { include "pc+us" key <AC01> { repeat=no }; };
            };"#
            .into(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .unwrap();
        keys.update(
            &key(97, true, Some(Uuid::nil())),
            code(97),
            focus,
            &custom,
            now,
        );
        assert!(!keys.held.contains_key(&code(97)));
    }

    #[test]
    fn legacy_repeats_do_not_enable_timers_for_a_modern_viewer() {
        let now = Instant::now();
        let map = map();
        let focus = Some(1.into());
        let mut keys = KeyRepeats::default();
        let at = |ms| now + Duration::from_millis(ms);
        keys.update(&key(97, true, None), code(97), focus, &map, now);
        keys.update(
            &key(98, true, Some(Uuid::nil())),
            code(98),
            focus,
            &map,
            now,
        );
        assert_eq!(keys.legacy(focus, at(199)), None);
        assert_eq!(keys.legacy(focus, at(200)), Some(code(97)));
        assert_eq!(keys.legacy(focus, at(239)), None);
        assert_eq!(keys.legacy(focus, at(240)), Some(code(97)));
        assert_eq!(keys.legacy(focus, at(5000)), Some(code(97)));
        assert_eq!(keys.legacy(focus, at(5000)), None);
        keys.update(&key(97, false, None), code(97), focus, &map, at(5010));
        assert_eq!(keys.legacy(focus, at(5100)), None);
        keys.update(&key(97, true, None), code(97), focus, &map, at(5200));
        assert_eq!(keys.legacy(Some(2.into()), at(5400)), None);
    }

    #[test]
    fn first_repeat_after_five_second_stall_expires_then_normal_rate_resumes() {
        let start = Instant::now();
        let mut clock = RepeatClock::new("1000", start).unwrap();
        let recovered = start + Duration::from_secs(5);
        let delivered: Vec<_> = (1400..6000)
            .step_by(40)
            .filter(|ms| clock.event(&format!("97,{ms}"), recovered).is_some())
            .collect();
        assert_eq!(delivered, [5920, 5960]);
        for ms in (0..1000).step_by(40) {
            assert!(clock
                .event(
                    &format!("97,{}", 6000 + ms),
                    recovered + Duration::from_millis(ms)
                )
                .is_some());
        }
    }

    #[test]
    fn only_a_sustained_change_in_base_delay_resets_the_clock() {
        let start = Instant::now();
        let mut clock = RepeatClock::new("0", start).unwrap();
        // A whole second spent draining five seconds of queued input.
        for i in 0..125 {
            let now = start + Duration::from_millis(5000 + i * 8);
            assert!(clock.event(&format!("97,{}", i * 40), now).is_none());
        }
        // The new route adds 200 ms permanently.
        for ms in (5800..6800).step_by(40) {
            let now = start + Duration::from_millis(ms + 200);
            assert_eq!(clock.event(&format!("97,{ms}"), now).is_some(), ms >= 6320);
        }
    }

    #[test]
    fn best_delay_accounts_for_compositor_queue_and_limits_coalesced_repeats() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut clock = RepeatClock::new("0", start).unwrap();
        clock.event("97,500", at(300)).unwrap(); // opening sample was 200 ms slower
        assert!(clock.event("97,540", at(440)).is_none());
        let event = clock.event("97,580", at(450)).unwrap();
        let focus = Some(1.into());
        let mut keys = KeyRepeats::default();
        keys.update(
            &key(97, true, Some(clock.source)),
            code(97),
            focus,
            &map(),
            start,
        );
        assert!(keys.browser(&event, focus, at(479)).is_some());
        assert!(keys.browser(&event, focus, at(480)).is_none());
        let mut clock = RepeatClock::new("0", start).unwrap();
        assert_eq!(
            (1..=125)
                .filter(|i| clock.event(&format!("97,{}", i * 40), start).is_some())
                .count(),
            10
        );
    }

    #[test]
    fn invalid_repeat_timestamps_cannot_create_key_edges() {
        let now = Instant::now();
        assert!(RepeatClock::new("1.25", now).is_none());
        let mut clock = RepeatClock::new("40", now).unwrap();
        for payload in [
            "97",
            "97,",
            ",40",
            "a,40",
            "97,39",
            "97,-2",
            "97,40,1",
            "97,NaN",
            "97,9007199254740992",
            "4294967296,40",
        ] {
            assert!(clock.event(payload, now).is_none(), "{payload}");
        }
        let event = clock.event("97,41", now).unwrap();
        assert!(matches!(
            event.event_type,
            InputEvent::KeyboardRepeat { .. }
        ));
        assert!(!event.key_pressed);
    }
}
