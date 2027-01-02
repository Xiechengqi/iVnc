use super::*;
use crate::compositor::{
    observer::NormalizedRect,
    sharp::{SharpPicture, SharpRequest},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

const REGISTRY: u32 = 26;
const MANAGER: u32 = 27;
const PAGE_SCALE: u32 = 28;
const DIALOG_SCALE: u32 = 29;
const TOP: NormalizedRect = NormalizedRect {
    x1: 0,
    y1: 0,
    x2: 300,
    y2: 200,
};

struct Desk {
    e: Editor,
    backend: HeadlessBackend,
    start: Instant,
    next_id: u32,
}

impl Desk {
    /// A page that fills the desktop and a small dialog over its middle.
    fn new(scale: f64) -> Self {
        let (mut e, backend) = Editor::desktop(false, scale);
        e.toplevel(PAGE, 0, SCREEN, false);
        e.toplevel(DIALOG, PAGE, (100, 100), true);
        e.request(1, 1, &[REGISTRY]);
        e.dispatch();
        let globals = e.messages();
        let (_, _, args) = globals
            .iter()
            .find(|(id, op, args)| {
                *id == REGISTRY
                    && *op == 0
                    && wl_string(&args[1..]) == "wp_fractional_scale_manager_v1"
            })
            .unwrap();
        let mut bind = args.clone();
        bind.push(MANAGER);
        e.request(REGISTRY, 0, &bind);
        for (surface, id) in [(PAGE, PAGE_SCALE), (DIALOG, DIALOG_SCALE)] {
            e.request(MANAGER, 1, &[id, surface]);
        }
        e.dispatch();
        let mut desk = Self {
            e,
            backend,
            start: Instant::now(),
            next_id: DIALOG_SCALE + 1,
        };
        let base = (scale * 120.0) as u32;
        assert_eq!(desk.scales(), [(PAGE, base), (DIALOG, base)]);
        desk
    }

    fn at(&self, ms: u64) -> Instant {
        self.start + Duration::from_millis(ms)
    }

    fn scales(&mut self) -> Vec<(u32, u32)> {
        self.e
            .messages()
            .into_iter()
            .filter_map(|(id, op, args)| match id {
                _ if op != 0 => None,
                PAGE_SCALE => Some((PAGE, args[0])),
                DIALOG_SCALE => Some((DIALOG, args[0])),
                _ => None,
            })
            .collect()
    }

    fn ask(&mut self, frame: u64, ms: u64) -> oneshot::Receiver<Arc<SharpPicture>> {
        let (reply, receiver) = oneshot::channel();
        let request = SharpRequest {
            frame,
            region: TOP,
            reply,
        };
        let now = self.at(ms);
        self.e.state.start_sharp(request, now);
        receiver
    }

    fn poll(&mut self, ms: u64) -> bool {
        let now = self.at(ms);
        self.e.state.poll_sharp(&mut self.backend, now)
    }

    fn paint(&mut self, density: u32, color: u8) {
        self.e.request(PAGE, 8, &[density]); // set_buffer_scale
        let size = (SCREEN.0 * density, SCREEN.1 * density);
        self.e.paint(PAGE, self.next_id, size, color);
        self.next_id += 2;
    }
}

#[test]
fn one_window_is_sharp_for_one_picture_and_normal_again() {
    let mut d = Desk::new(1.0);
    let mut picture = d.ask(7, 0);
    // Only the page is told.
    assert_eq!(d.scales(), [(PAGE, 240)]);
    d.poll(50);
    assert!(d.e.state.sharp_active() && picture.try_recv().is_err());
    d.paint(2, 90);
    d.poll(100);
    // Images may follow the text.
    d.poll(200);
    d.paint(2, 120);
    d.poll(230);
    d.poll(370);
    assert!(picture.try_recv().is_err());
    assert!(d.scales().is_empty());
    d.poll(390);
    let sharp = picture.try_recv().unwrap();
    assert_eq!((sharp.width, sharp.height), SCREEN);
    assert_eq!(sharp.pixels.len(), (SCREEN.0 * SCREEN.1 * 16) as usize);
    assert_eq!(sharp.pixels[..3], [120; 3]);
    assert_eq!(d.scales(), [(PAGE, 120)]);

    // Another picture from the same frame needs no second raise, a picture
    // from another frame can't have this one.
    assert!(Arc::ptr_eq(&d.ask(7, 400).try_recv().unwrap(), &sharp));
    assert!(d.ask(8, 400).try_recv().is_err());
    assert!(d.scales().is_empty());

    // Input and observer wait for the normal picture, not for the restore.
    d.poll(420);
    assert!(d.e.state.sharp_active());
    d.e.state.needs_redraw = false;
    d.paint(1, 90);
    d.poll(430);
    assert!(!d.e.state.sharp_active() && d.e.state.needs_redraw);

    assert!(d.ask(7, 2300).try_recv().is_ok());
    drop(sharp);
    let weak = Arc::downgrade(&d.ask(7, 2310).try_recv().unwrap());
    d.poll(2400);
    assert!(
        weak.upgrade().is_none(),
        "the large picture stays in memory"
    );
}

#[test]
fn a_moving_page_is_taken_in_time() {
    let mut d = Desk::new(1.5);
    let mut picture = d.ask(7, 0);
    assert_eq!(d.scales(), [(PAGE, 360)]);
    for ms in (50..600).step_by(50) {
        d.paint(3, ms as u8);
        d.poll(ms);
        assert!(picture.try_recv().is_err());
    }
    d.poll(600);
    assert!(picture.try_recv().is_ok());
}

#[test]
fn a_silent_window_and_a_stopped_request_get_their_scale_back() {
    // No answer to the higher scale.
    let mut d = Desk::new(1.0);
    let mut picture = d.ask(7, 0);
    d.poll(390);
    assert_eq!(d.scales(), [(PAGE, 240)]);
    d.poll(400);
    assert_eq!(
        picture.try_recv().err(),
        Some(oneshot::error::TryRecvError::Closed)
    );
    assert_eq!(d.scales(), [(PAGE, 120)]);
    // A late answer is still not news.
    d.poll(900);
    assert!(d.e.state.sharp_active());
    d.poll(1000);
    assert!(!d.e.state.sharp_active());

    // The task has stopped waiting.
    let mut d = Desk::new(1.0);
    drop(d.ask(7, 0));
    d.poll(10);
    assert_eq!(d.scales(), [(PAGE, 240), (PAGE, 120)]);

    // A takeover, a lost lease or another desktop size.
    let mut d = Desk::new(1.0);
    let mut picture = d.ask(7, 0);
    d.paint(2, 90);
    d.poll(10);
    d.e.state.cancel_sharp();
    assert!(picture.try_recv().is_err());
    assert_eq!(d.scales(), [(PAGE, 240), (PAGE, 120)]);
    d.poll(900);
    assert!(d.e.state.sharp_active());
    d.paint(1, 90);
    d.poll(910);
    assert!(!d.e.state.sharp_active());

    // The window closes.
    let mut d = Desk::new(1.0);
    let mut picture = d.ask(7, 0);
    d.e.destroy_toplevel(PAGE);
    d.poll(10);
    d.poll(20);
    assert!(picture.try_recv().is_err());
    assert!(!d.e.state.sharp_active());
}

#[test]
fn menus_held_buttons_and_dense_desktops_are_left_alone() {
    for scale in [1.75, 2.0, 2.75] {
        let mut d = Desk::new(scale);
        assert!(d.ask(7, 0).try_recv().is_err());
        assert!(d.scales().is_empty() && !d.e.state.sharp_active());
    }

    let mut d = Desk::new(1.0);
    let mut cursor = PointerPosition::new(SCREEN.0, SCREEN.1);
    d.e.motion(&mut cursor, 20, 20, false);
    let serial = d.e.button(true);
    d.ask(7, 0);
    assert!(!d.e.state.sharp_active());
    d.e.button(false);
    d.e.messages();

    let popup = d.next_id + 1;
    d.e.popup(popup, PAGE, [10, 10, 20, 20], (100, 80), serial);
    d.e.paint(popup, popup + 3, (100, 80), 230);
    d.ask(7, 0);
    assert!(!d.e.state.sharp_active());
    d.e.destroy_popup(popup);
    d.e.state.popups.cleanup();
    d.e.state.finish_popup_grab();
    d.ask(7, 0);
    assert!(d.e.state.sharp_active());
}

#[test]
fn the_observer_sees_nothing_until_the_normal_picture_is_back() {
    let config = crate::config::Config::default();
    let shared = crate::web::SharedState::new(
        config.clone(),
        crate::config::ui::UiConfig::from_env(&config),
        tokio::sync::mpsc::unbounded_channel().0,
        Arc::new(crate::runtime_settings::RuntimeSettings::new(&config)),
        None,
        None,
    );
    let _guard = shared.observer.observe();
    let mut d = Desk::new(1.0);
    let push = |d: &mut Desk| {
        let pixels = d.backend.render_frame(&mut d.e.state).unwrap();
        crate::push_observer_frame(
            &shared,
            &d.e.state,
            pixels,
            SCREEN.0,
            SCREEN.1,
            1.0,
            Instant::now(),
        );
        std::thread::sleep(Duration::from_millis(60));
        shared.observer.subscribe().borrow().frame
    };
    d.paint(1, 90);
    assert_eq!(push(&mut d), 1);
    let _picture = d.ask(1, 0);
    d.paint(2, 200);
    assert_eq!(push(&mut d), 1);
    assert!(!d.poll(600));
    assert_eq!(push(&mut d), 1);
    d.paint(1, 90);
    assert!(d.poll(700) && !d.poll(701));
    assert_eq!(push(&mut d), 1);
    d.paint(1, 200);
    assert_eq!(push(&mut d), 2);
}
