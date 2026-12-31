use super::*;

fn guide_scene() -> SceneState {
    SceneState {
        focused_window_title: Some(GUIDE.into()),
        ..scene()
    }
}

fn guide_picture(frame: u64) -> Picture {
    Picture {
        scene: guide_scene(),
        ..picture(frame)
    }
}

#[test]
fn open_then_readall_waits_for_the_new_window_and_keeps_links_without_an_extra_turn() {
    let mut h = Harness::apps();
    h.start_task_with_apps(Some(Ok(RunningApps {
        window: AppWindow::WebApp {
            chrome: true,
            other_site: "start Browser".into(),
        },
        current_running: true,
        ..Default::default()
    })));
    assert_eq!(act_commands(&h.text(1, "open \"example.org\"\nrea")), [1]);
    let key = uuid::Uuid::from_u128(11);
    let mut page = guide_picture(2);
    page.scene.focused_window_key = Some(key);
    page.scene.window_count = 2;
    h.change_with_scene(2, h.now, 0.9, page.scene.clone());
    assert!(act_commands(&h.result(1, ActionResult::Opened(key))).is_empty());
    h.reply(1, "dall\nclick 1 2 \"old picture\"\n");
    h.tick(400);
    let read = h.round_with_picture(2, page.clone(), None);
    assert!(!has_start_turn(&read, 2));
    assert_eq!(act_commands(&read), [2]);
    assert!(read.iter().any(|e| matches!(e, Effect::Act {
        focus: Some(k), frame: 2, action: AgentAction::ReadAll { part: 1, automatic: None }, ..
    } if *k == key)));
    let html = br#"<a href="https://museum.example/visit">Tickets</a>"#;
    let copy = PageText::from_offers(&format!("{PRIVATE} Tickets"), html, 1);
    assert_eq!(fetches(&h.result(2, ActionResult::Page(copy))), [2]);
    page.frame = 3;
    let next = h.round_with_picture(2, page, None);
    assert!(has_start_turn(&next, 2));
    assert!(page_prompt(&next).unwrap().contains("[Tickets](link 1)"));
    assert!(!request_text(&next).contains(AUTO_NOTICE));
    assert_eq!(h.machine.steps_in_quota, 1);
    assert_eq!(h.machine.next_command, 3);
    check_private(&h);
}

#[test]
fn open_then_readall_does_not_copy_a_different_window() {
    let mut h = browser_task("Read", browser_picture(1, NEW_TAB));
    h.reply(1, "open \"example.org\"\nreadall 2\n");
    h.result(1, ActionResult::Opened(uuid::Uuid::from_u128(10)));
    let mut other = guide_picture(2);
    other.scene.focused_window_key = Some(uuid::Uuid::from_u128(12));
    h.change_with_scene(2, h.now, 0.9, other.scene.clone());
    h.tick(400);
    let effects = h.round_with_picture(2, other.clone(), None);
    assert!(act_commands(&effects).is_empty());
    assert_eq!(h.machine.steps.last().unwrap().text, "readall 2");
    let next = h.round_with_picture(2, other, None);
    assert!(request_text(&next).contains(NO_TEXT));
}

fn guide_scroll(h: &mut Harness, turn: u64, command: &str) -> String {
    let next = act_and_fetch(h, turn, command, guide_picture(turn + 1));
    assert!(has_start_turn(&next, turn + 1));
    request_text(&next)
}

#[test]
fn offer_once_after_two_rounds_even_with_notes_and_on_return() {
    let mut h = browser_task("Read", guide_picture(1));
    for turn in 1..=4 {
        let text = guide_scroll(&mut h, turn, &format!("note \"row {turn}\"\n{SCROLL_DOWN}"));
        assert_eq!(text.matches(READALL_NOTICE).count(), usize::from(turn == 2));
    }
    let pending = act_and_fetch(
        &mut h,
        5,
        &format!("note \"row 5\"\n{SCROLL_DOWN}"),
        guide_picture(6),
    );
    assert_auto_read(&pending, 6);
    let next = h.result(6, ActionResult::Page(None));
    assert!(has_start_turn(&next, 6) && !request_text(&next).contains(READALL_NOTICE));
    // A map or feed can change completely without a change of window or title.
    for (turn, command) in [
        (6, "drag 100 100 200 200"),
        (7, SCROLL_UP),
        (8, SCROLL_DOWN),
    ] {
        assert!(!guide_scroll(&mut h, turn, command).contains(READALL_NOTICE));
    }
    let mut other = scene();
    other.focused_window_title = Some("Other".into());
    h.text(9, "look\n");
    assert!(!request_text(&h.round_with_scene(10, 10, other.clone())).contains(READALL_NOTICE));
    for turn in 10..=11 {
        let mut next = picture(turn + 1);
        next.scene = other.clone();
        let text = request_text(&act_and_fetch(&mut h, turn, SCROLL_DOWN, next));
        assert_eq!(text.contains(READALL_NOTICE), turn == 11);
    }
    h.text(12, "look\n");
    let mut back = scene();
    back.focused_window_title = Some(format!("(99+) {GUIDE}"));
    assert!(!request_text(&h.round_with_scene(13, 13, back)).contains(READALL_NOTICE));
    for turn in 13..=14 {
        assert!(!guide_scroll(&mut h, turn, SCROLL_DOWN).contains(READALL_NOTICE));
    }
}

#[test]
fn search_and_scroll_count_once_per_reply() {
    let mut h = Harness::apps();
    h.start_task();
    h.reply(1, "scroll 100 100 down\nkey ctrl+f\nlook\n");
    assert_eq!(act_commands(&h.result(1, ActionResult::Ok)), [2]);
    h.result(2, ActionResult::Ok);
    h.tick(400);
    assert!(!request_text(&h.start_round(2, 2)).contains(READALL_NOTICE));
    let text = scroll_round(&mut h, 2, "note \"looking for a price\"\ntype \"fare\"");
    assert_eq!(text.matches(READALL_NOTICE).count(), 1);
    assert!(!scroll_round(&mut h, 3, "key enter").contains(READALL_NOTICE));

    let mut h = Harness::apps();
    h.start_task();
    assert!(!scroll_round(&mut h, 1, "key ctrl+f").contains(READALL_NOTICE));
    assert!(scroll_round(&mut h, 2, "type \"battery\"").contains(READALL_NOTICE));
}

#[test]
fn a_read_attempt_even_when_refused_keeps_the_original_firm_limit() {
    for result in ["read", "empty", "password"] {
        let mut h = Harness::apps();
        h.start_task();
        if result == "password" {
            h.machine.latest_text_focus = TextFocus::Password;
        }
        let effects = h.text(1, "readall 3\n");
        if result == "password" {
            assert!(act_commands(&effects).is_empty());
        } else {
            assert_eq!(act_commands(&effects), [1]);
            let page = PageText::from_copy(if result == "empty" { "" } else { "content" }, 3);
            h.result(1, ActionResult::Page(page));
        }
        let next = h.start_round(2, 2);
        assert_eq!(request_text(&next).contains(NO_TEXT), result != "read");
        for turn in 2..=11 {
            let text = scroll_round(&mut h, turn, alternating_scroll(turn));
            assert!(!text.contains(READALL_NOTICE));
            assert_eq!(
                text.contains("What you look for is not on this page"),
                turn == 11
            );
        }
        assert!(act_commands(&h.reply(12, "scroll 100 100 up\n")).is_empty());
    }
}

#[test]
fn no_offer_without_a_readable_focused_window() {
    for blocked in [
        SceneState {
            can_read_page: false,
            ..scene()
        },
        SceneState {
            text_focus: TextFocus::Password,
            ..scene()
        },
        SceneState {
            focused_window_key: None,
            ..scene()
        },
        SceneState {
            blank: true,
            ..scene()
        },
        SceneState {
            focused_window_title: Some("map.png (640x480) - Chromium".into()),
            ..scene()
        },
    ] {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Read it".into(),
        });
        h.round_with_scene(1, 1, blocked.clone());
        for turn in 1..=3 {
            let mut next = picture(turn + 1);
            next.scene = blocked.clone();
            let effects = act_and_fetch(&mut h, turn, SCROLL_DOWN, next);
            assert!(has_start_turn(&effects, turn + 1));
            assert!(!request_text(&effects).contains(READALL_NOTICE));
        }
    }
}

#[test]
fn picture_and_login_advice_delay_the_offer() {
    let mut h = painted_page();
    for turn in 2..=3 {
        h.reply(turn, "scroll 100 100 down\nlook\n");
        h.result(turn + 1, ActionResult::Ok);
        h.tick(400);
        let text = request_text(&h.start_round(turn + 1, turn));
        assert!(text.contains(LOGIN_CHECK_PREFIX) && text.contains("only painted"));
        assert!(!text.contains(READALL_NOTICE));
    }
    assert!(scroll_round(&mut h, 4, SCROLL_DOWN).contains(READALL_NOTICE));
}

#[test]
fn same_screen_advice_takes_priority_until_the_picture_changes() {
    let mut h = Harness::apps();
    h.start_task();
    for (turn, command) in [
        (1, "key enter"),
        (2, "key enter"),
        (3, SCROLL_UP),
        (4, SCROLL_DOWN),
    ] {
        let text = scroll_round(&mut h, turn, command);
        assert_eq!(text.contains("The screen is exactly the same"), turn >= 2);
        assert!(!text.contains(READALL_NOTICE));
    }
    let mut next = picture(6);
    next.jpeg = Arc::from([4, 5, 6]);
    let text = request_text(&act_and_fetch(&mut h, 5, SCROLL_DOWN, next));
    assert!(text.contains(READALL_NOTICE));
}

#[test]
fn loading_and_zoom_warnings_leave_the_offer_pending() {
    for loading in [false, true] {
        let mut h = Harness::apps();
        h.start_task();
        let mut blocked = scene();
        blocked.can_read_page = false;
        for turn in 1..=2 {
            let mut next = picture(turn + 1);
            next.scene = blocked.clone();
            let text = request_text(&act_and_fetch(&mut h, turn, SCROLL_DOWN, next));
            assert!(!text.contains(READALL_NOTICE));
        }
        if loading {
            h.reply(3, "wait 3000\nlook\n");
            h.ended(3, 10, 2);
            assert_eq!(fetches(&h.loading_for(20)), [4]);
            let text = request_text(&h.start_round(4, h.machine.latest_frame));
            assert!(text.contains("The page has been loading"));
            assert!(!text.contains(READALL_NOTICE));
            let next = picture(h.machine.latest_frame + 1);
            assert!(
                request_text(&act_and_fetch(&mut h, 4, SCROLL_DOWN, next)).contains(READALL_NOTICE)
            );
        } else {
            for turn in 3..=5 {
                h.reply(turn, "zoom 20 20 100 100\n");
                h.round_with_scene(turn + 1, turn + 1, blocked.clone());
            }
            let text = zoom_reply(&mut h, 6, "zoom 20 20 100 100\n");
            assert!(text.contains(ZOOM_HINT) && !text.contains(READALL_NOTICE));
            assert!(scroll_round(&mut h, 7, SCROLL_UP).contains(READALL_NOTICE));
        }
    }
}

#[test]
fn deferred_offer_replaces_either_firm_warning_and_allows_one_more_scroll() {
    for (limit, claim) in [
        (FIRM_SCROLL_ROUNDS, "What you look for is not on this page"),
        (PAGE_SCROLL_ROUNDS, "one value still cannot be read here"),
    ] {
        let mut h = Harness::apps();
        h.start_task();
        let limit = limit as u64;
        for turn in 1..=limit {
            let mut next = picture(turn + 1);
            // The focus becomes safe just as the warning would take effect.
            next.scene.can_read_page = turn == limit;
            // Reverse every two rounds to stay clear of the separate A/B loop limit.
            let scroll = alternating_scroll(turn.div_ceil(2));
            let command = if limit == PAGE_SCROLL_ROUNDS as u64 {
                format!("note \"row\"\n{scroll}")
            } else {
                scroll.into()
            };
            let effects = act_and_fetch(&mut h, turn, &command, next);
            let text = request_text(&effects);
            assert_eq!(text.contains(READALL_NOTICE), turn == limit);
            assert!(!text.contains(claim));
            assert!(!text.contains("A scroll in this reply will not run."));
        }
        let text = scroll_round(&mut h, limit + 1, SCROLL_DOWN);
        assert!(!text.contains(READALL_NOTICE));
        assert!(text.contains(claim));
        assert!(text.contains("A scroll in this reply will not run."));
        assert!(act_commands(&h.reply(limit + 2, "scroll 100 100 up\n")).is_empty());
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected("not run, see the notice above".into())
        );
    }
}

const AUTO_NOTICE: &str = "You kept going through this page, so its text is below. If the value is not in it, it is in a picture or on another page: stop scrolling here.";
const FIRST_PART: &str = "You kept going through this page, so the first part of its text is below. If the value is not in it, reply readall 2.";
const ZOOM_OFFER: &str = "Zooming does not show text that is cut off or too small. readall shows this page's whole text at once. Reply readall now, unless you need a button or a picture.";
const PRIVATE: &str = "private-copy-token";

fn page_prompt(effects: &[Effect]) -> Option<String> {
    use crate::agent::engine::Part;
    let mut pages = request(effects)
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|part| match part {
            Part::Page(page) => Some(page.prompt()),
            _ => None,
        });
    let only = pages.next();
    assert!(pages.next().is_none());
    only
}

fn check_private(h: &Harness) {
    for data in [
        serde_json::to_string(&h.machine.record(h.now)).unwrap(),
        serde_json::to_string(&h.machine.view(h.now)).unwrap(),
    ] {
        assert!(!data.contains(PRIVATE));
        assert!(!data.contains("The page text has"));
        assert!(!data.contains("The page text does not contain"));
        assert!(!data.contains("This part of the page text"));
        assert!(!data.contains("You kept going through this page"));
    }
}

fn assert_auto_read(effects: &[Effect], id: u64) -> &AutomaticRead {
    assert_eq!(act_commands(effects), [id]);
    assert!(!effects
        .iter()
        .any(|e| matches!(e, Effect::StartTurn { .. })));
    effects
        .iter()
        .find_map(|e| match e {
            Effect::Act {
                action:
                    AgentAction::ReadAll {
                        part: 1,
                        automatic: Some(read),
                    },
                focus: Some(_),
                ..
            } => Some(read),
            _ => None,
        })
        .expect("automatic first part in a focused window")
}

fn after_four_scrolls() -> Harness {
    let mut h = browser_task("Read", guide_picture(1));
    for turn in 1..=4 {
        let text = guide_scroll(&mut h, turn, SCROLL_DOWN);
        assert_eq!(text.contains(READALL_NOTICE), turn == 2);
    }
    h
}

fn pending_auto_read() -> Harness {
    let mut h = after_four_scrolls();
    assert_auto_read(&act_and_fetch(&mut h, 5, SCROLL_DOWN, guide_picture(6)), 6);
    assert_eq!(h.machine.next_turn, 6);
    h
}

fn drawing_scene(title: &str) -> SceneState {
    SceneState {
        focused_window_title: Some(format!("{title} - Google Chrome")),
        ..scene()
    }
}

fn drawing_picture(frame: u64, title: &str) -> Picture {
    Picture {
        scene: drawing_scene(title),
        ..picture(frame)
    }
}

fn zoom_once(h: &mut Harness, turn: u64, frame: u64, scene: SceneState) -> Vec<Effect> {
    h.reply(turn, "zoom 20 20 100 100\n");
    h.round_with_scene(turn + 1, frame, scene)
}

fn zoom_now(h: &mut Harness, frame: u64, scene: SceneState) -> Vec<Effect> {
    let turn = h.machine.next_turn - 1;
    h.reply(turn, "zoom 20 20 100 100\n");
    let logical = h.machine.next_round - 1;
    let effects = h.round_with_scene(logical, frame, scene);
    assert!(has_start_turn(&effects, turn + 1));
    effects
}

#[test]
fn zoom_offer_and_automatic_read_continue_without_a_drag() {
    let mut h = browser_task("Read", drawing_picture(1, "Drawing"));
    for turn in 1..=6 {
        let command = h.machine.next_command;
        let next = zoom_once(&mut h, turn, turn + 1, drawing_scene("Drawing"));
        if turn == 6 {
            assert_auto_read(&next, command);
        } else {
            assert!(has_start_turn(&next, turn + 1));
            assert_eq!(request_text(&next).contains(ZOOM_OFFER), turn == 3);
        }
    }
}

#[test]
fn unknown_window_keys_conservatively_keep_drag_suppression() {
    for unknown_drag in [true, false] {
        let mut initial = drawing_picture(1, "Drawing");
        if unknown_drag {
            initial.scene.focused_window_key = None;
        }
        let mut h = browser_task("Arrange the drawing", initial);
        let mut next = drawing_picture(2, "Drawing");
        if !unknown_drag {
            next.scene.focused_window_key = None;
        }
        act_and_fetch(&mut h, 1, "drag 100 100 200 200", next);
        let mut zoom_scene = drawing_scene("Drawing");
        if !unknown_drag {
            zoom_scene.focused_window_key = None;
        }
        for turn in 2..=4 {
            let next = zoom_once(&mut h, turn, turn + 1, zoom_scene.clone());
            assert!(has_start_turn(&next, turn + 1));
            assert!(!request_text(&next).contains(ZOOM_OFFER));
        }
    }
}

#[test]
fn explicit_readall_remains_allowed_after_a_drag() {
    let mut h = browser_task("Arrange the drawing", drawing_picture(1, "Drawing"));
    act_and_fetch(
        &mut h,
        1,
        "drag 100 100 200 200",
        drawing_picture(2, "Drawing"),
    );
    assert!(h.reply(2, "readall\n").iter().any(|e| matches!(
        e,
        Effect::Act {
            action: AgentAction::ReadAll {
                automatic: None,
                ..
            },
            ..
        }
    )));
}

#[test]
fn a_drag_blocks_zoom_offer_and_automatic_read_after_a_user_message() {
    let mut h = browser_task("Arrange the drawing", drawing_picture(1, "Unsaved drawing"));
    let first = act_and_fetch(
        &mut h,
        1,
        "drag 100 100 200 200",
        drawing_picture(2, "Saved drawing"),
    );
    assert!(has_start_turn(&first, 2));
    for turn in 2..=7 {
        let next = zoom_once(&mut h, turn, turn + 1, drawing_scene("Saved drawing"));
        assert!(has_start_turn(&next, turn + 1), "zoom turn {turn}");
        assert!(act_commands(&next).is_empty());
        assert!(!request_text(&next).contains(ZOOM_OFFER));
    }
    let mut ordinary_offers = 0;
    for turn in 8..=12 {
        let next = act_and_fetch(
            &mut h,
            turn,
            SCROLL_DOWN,
            drawing_picture(turn + 1, "Saved drawing"),
        );
        assert!(has_start_turn(&next, turn + 1), "scroll turn {turn}");
        let text = request_text(&next);
        assert!(!text.contains(ZOOM_OFFER));
        ordinary_offers += usize::from(text.contains(READALL_NOTICE));
    }
    assert_eq!(ordinary_offers, 1);

    h.input(Input::Say {
        text: "make it red".into(),
    });
    let logical = h.machine.next_round - 1;
    let first = h.round_with_scene(logical, 100, drawing_scene("Saved drawing"));
    assert!(has_start_turn(&first, h.machine.next_turn - 1));
    for zoom in 1..=6 {
        let next = zoom_now(&mut h, 100 + zoom, drawing_scene("Saved drawing"));
        assert!(act_commands(&next).is_empty(), "zoom {zoom}");
        assert!(!request_text(&next).contains(ZOOM_OFFER), "zoom {zoom}");
    }
}

#[test]
fn drag_suppression_survives_pause_resume_and_takeover() {
    for takeover in [false, true] {
        let mut h = browser_task("Arrange the drawing", drawing_picture(1, "Drawing"));
        act_and_fetch(
            &mut h,
            1,
            "drag 100 100 200 200",
            drawing_picture(2, "Drawing"),
        );
        if takeover {
            h.input(Input::Port(AgentPortEvent::Preempted {
                lease: LEASE,
                command: None,
                escape: false,
            }));
            assert_eq!(h.machine.reason, Some(PauseReason::Takeover));
        } else {
            h.input(Input::Pause);
        }
        h.input(Input::Resume);
        let logical = h.machine.next_round - 1;
        let first = h.round_with_scene(logical, 50, drawing_scene("Drawing"));
        assert!(has_start_turn(&first, h.machine.next_turn - 1));
        for zoom in 1..=3 {
            let next = zoom_now(&mut h, 50 + zoom, drawing_scene("Drawing"));
            assert!(
                !request_text(&next).contains(ZOOM_OFFER),
                "takeover {takeover}, zoom {zoom}"
            );
        }
    }
}

#[test]
fn dragged_windows_carry_into_a_follow_up_machine() {
    let mut h = browser_task("Arrange the drawing", drawing_picture(1, "Drawing"));
    act_and_fetch(
        &mut h,
        1,
        "drag 100 100 200 200",
        drawing_picture(2, "Drawing"),
    );
    let end = h.input(Input::Stop);
    let record = saved(&end).unwrap();
    assert!(!serde_json::to_string(record)
        .unwrap()
        .contains("dragged_windows"));
    let mut carried = DraggedWindows::default();
    carried.merge(&record.dragged_windows);
    assert!(carried.contains("", scene().focused_window_key));

    let mut follow = Harness::new(TaskSettings::default());
    follow.machine.follow_up(7, None, BTreeMap::new(), carried);
    follow.input(Input::Start {
        text: "make it red".into(),
    });
    follow.round_with_picture(1, drawing_picture(1, "Drawing"), None);
    for turn in 1..=3 {
        let next = zoom_once(&mut follow, turn, turn + 1, drawing_scene("Drawing"));
        assert!(!request_text(&next).contains(ZOOM_OFFER));
    }
}

#[test]
fn dragged_windows_are_bounded_per_app_by_marking_the_whole_app() {
    let mut dragged = DraggedWindows::default();
    for key in 0..DRAGGED_WINDOWS_PER_APP {
        dragged.insert("mail", Some(uuid::Uuid::from_u128(key as u128)));
    }
    let extra = uuid::Uuid::from_u128(DRAGGED_WINDOWS_PER_APP as u128);
    assert!(!dragged.contains("mail", Some(extra)));
    dragged.insert("mail", Some(extra));
    assert!(dragged.contains("mail", Some(uuid::Uuid::from_u128(999))));
    assert!(dragged.contains("mail", None));
    assert!(!dragged.contains("other", Some(uuid::Uuid::from_u128(999))));

    let mut first = DraggedWindows::default();
    let mut second = DraggedWindows::default();
    for key in 0..17 {
        first.insert("mail", Some(uuid::Uuid::from_u128(key)));
        second.insert("mail", Some(uuid::Uuid::from_u128(key + 17)));
    }
    first.merge(&second);
    assert!(first.contains("mail", Some(uuid::Uuid::from_u128(999))));
}

#[test]
fn file_managers_and_document_editors_only_get_the_ordinary_scroll_offer() {
    for (app, title) in [
        ("Files", "Downloads — Files"),
        ("Writer", "Report.odt - LibreOffice Writer"),
    ] {
        let mut h = apps_in(app);
        let mut page = picture(1);
        page.scene.focused_window_title = Some(title.into());
        h.input(Input::Start {
            text: "Read".into(),
        });
        h.round_with_picture(1, page.clone(), None);
        for turn in 1..=3 {
            h.reply(turn, "zoom 20 20 100 100\n");
            let next = h.round_with_picture(turn + 1, page.clone(), None);
            assert!(!request_text(&next).contains(ZOOM_OFFER), "{title}");
        }
        for turn in 4..=8 {
            page.frame = turn + 1;
            let next = act_and_fetch(&mut h, turn, SCROLL_DOWN, page.clone());
            assert!(
                has_start_turn(&next, turn + 1) && act_commands(&next).is_empty(),
                "{title}"
            );
            let text = request_text(&next);
            assert!(!text.contains(ZOOM_OFFER), "{title}");
            assert_eq!(text.contains(READALL_NOTICE), turn == 5, "{title}");
        }
        assert!(h.machine.read_attempts.is_empty());
        assert!(h.text(9, "readall\n").iter().any(|e| matches!(
            e,
            Effect::Act {
                action: AgentAction::ReadAll {
                    automatic: None,
                    ..
                },
                ..
            }
        )));
    }
}

#[test]
fn one_window_needs_a_browser_title_or_a_known_web_app_or_browser_for_zoom_offer_and_auto_read() {
    let web_app = |chrome| AppWindow::WebApp {
        chrome,
        other_site: "start Browser".into(),
    };
    for (title, window) in [
        ("Results - Google Chrome", AppWindow::Other),
        ("Results", web_app(true)),
        ("Results", web_app(false)),
        ("Results", AppWindow::Browser),
    ] {
        let mut h = Harness::apps();
        let page = SceneState {
            focused_window_title: Some(title.into()),
            ..scene()
        };
        h.input(Input::Start {
            text: "Read".into(),
        });
        h.round_with_scene_apps(
            1,
            1,
            page.clone(),
            Some(Ok(RunningApps {
                window,
                current_running: true,
                ..Default::default()
            })),
        );
        for turn in 1..=6 {
            h.reply(turn, "zoom 20 20 100 100\n");
            let next = h.round_with_scene(turn + 1, 1, page.clone());
            if turn == 6 {
                assert_auto_read(&next, 1);
            } else {
                assert_eq!(request_text(&next).contains(ZOOM_OFFER), turn == 3);
            }
        }
    }
}

#[test]
fn bilibili_clipped_title_is_read_after_repeated_inspections_and_clicks_use_the_new_picture() {
    let results = |frame, ink| {
        let mut p = chrome_page(frame, false, ink);
        p.scene.focused_window_title = Some("哔哩哔哩搜索 - Google Chrome".into());
        p
    };
    let mut h = Harness::apps();
    h.start_task();
    let card = results(2, 20);
    let opened = act_and_fetch(&mut h, 1, "click 500 500", card.clone());
    assert!(!request_text(&opened).contains(ZOOM_OFFER));
    for turn in 2..=7 {
        if turn == 3 {
            h.reply(turn, "move 100 100\nwait 100\nlook\n");
            h.result(2, ActionResult::Ok);
            h.tick(100);
            h.tick(400);
        } else {
            h.reply(turn, "zoom 20 20 100 100\n");
        }
        let next = h.round_with_picture(turn + 1, card.clone(), None);
        if turn == 7 {
            assert_auto_read(&next, 3);
        } else {
            let text = request_text(&next);
            assert_eq!(text.matches(ZOOM_OFFER).count(), usize::from(turn == 4));
            assert!(!text.contains(READALL_NOTICE) && !text.contains(ZOOM_HINT));
        }
    }
    // The pending request for turn 8 must never go to the model. Neither
    // late text from turn 7 nor a click during the refetch may reach the seat.
    let click = "click 100 100\n";
    assert!(act_commands(&h.text(7, click)).is_empty());
    assert!(act_commands(&h.text(8, click)).is_empty());
    let full_title = format!("搜索卡片中被截断的完整视频标题 {PRIVATE}");
    let copy = format!("{full_title}\n{}", "视频介绍".repeat(50));
    let read = h.result(3, ActionResult::Page(PageText::from_copy(&copy, 1)));
    assert_eq!(fetches(&read), [8]);
    assert!(!has_start_turn(&read, 8));
    assert!(act_commands(&h.text(8, click)).is_empty());
    let top = results(3, 110);
    let fresh = h.round_with_picture(8, top.clone(), None);
    assert!(has_start_turn(&fresh, 8));
    assert_eq!(request_images(&fresh), [top.jpeg.as_ref()]);
    let text = request_text(&fresh);
    assert_eq!(text.matches(AUTO_NOTICE).count(), 1);
    assert!(!text.contains(FIRST_PART));
    assert!(text.contains("You have zoomed into this same screen for 4 rounds"));
    let prompt = page_prompt(&fresh).unwrap();
    assert!(prompt.contains("Reading moved the page to the top") && prompt.contains(&full_title));
    check_private(&h);
    assert!(act_commands(&h.text(7, click)).is_empty());
    let sent = h.text(8, click);
    assert_eq!(act_commands(&sent), [4]);
    assert!(sent.iter().any(|e| matches!(
        e,
        Effect::Act {
            action: AgentAction::Click { .. },
            frame: 3,
            ..
        }
    )));
}

#[test]
fn only_repeated_inspections_count_and_they_share_the_scroll_and_search_thresholds() {
    let mut h = browser_task("Read", guide_picture(1));
    for (turn, reply) in [
        (1, "note \"ticket\"\nlook\n"),
        (2, "zoom 1 2 3\nlook\n"),
        (3, "look\n"),
    ] {
        h.reply(turn, reply);
        assert!(
            !request_text(&h.round_with_scene(turn + 1, 1, guide_scene())).contains(ZOOM_OFFER)
        );
    }
    assert!(!guide_scroll(&mut h, 4, SCROLL_DOWN).contains(ZOOM_OFFER));
    h.reply(5, "wait 100\nlook\n");
    h.tick(100);
    let text = request_text(&h.round_with_scene(6, 5, guide_scene()));
    assert!(text.contains(ZOOM_OFFER) && !text.contains(READALL_NOTICE));
    guide_scroll(&mut h, 6, "key ctrl+f");
    guide_scroll(&mut h, 7, "key escape");
    h.reply(8, "look\n");
    assert_auto_read(&h.round_with_scene(9, 8, guide_scene()), 4);
}

#[test]
fn waits_on_a_loaded_page_still_lead_to_a_read_after_the_idle_reminder() {
    let mut h = browser_task("Read", guide_picture(1));
    for turn in 1..=6 {
        h.reply(turn, "wait 3000\nlook\n");
        h.tick(3000);
        let next = h.round_with_scene(turn + 1, 1, guide_scene());
        if turn == 6 {
            assert_auto_read(&next, 1);
        } else {
            let text = request_text(&next);
            assert_eq!(text.contains(ZOOM_OFFER), turn == 3);
            assert_eq!(text.contains("Waiting longer will not help"), turn >= 4);
        }
    }
}

#[test]
fn inspections_of_images_blank_and_loading_pages_do_not_count_even_after_loading_finishes() {
    for (title, loading, ink) in [
        ("map.png (640x480) - Chromium", false, 20),
        ("New Tab - Google Chrome", false, 20),
        ("about:blank — Mozilla Firefox", false, 20),
        ("Results - Google Chrome", false, 255),
        ("Results - Google Chrome", true, 20),
    ] {
        let mut page = chrome_page(1, loading, ink);
        page.scene.focused_window_title = Some(title.into());
        let mut h = browser_task("Read", page.clone());
        for turn in 1..=3 {
            h.reply(turn, "look\n");
            let next = h.round_with_picture(turn + 1, page.clone(), None);
            assert!(!request_text(&next).contains(ZOOM_OFFER), "{title}");
        }
        h.reply(4, "look\n");
        let mut ready = chrome_page(2, false, 20);
        ready.scene.focused_window_title = Some("Results - Google Chrome".into());
        let next = h.round_with_picture(5, ready, None);
        assert!(!request_text(&next).contains(ZOOM_OFFER), "{title}");
        assert_eq!(h.machine.scroll_pages.last().unwrap().total.inspections, 0);
    }
}

#[test]
fn ignored_offer_reads_once_before_turn_six_and_keeps_the_same_numbered_part_for_three_rounds() {
    let mut h = pending_auto_read();
    let html = br#"<a href="https://museum.example/visit">Tickets</a>"#;
    let copy = format!("{PRIVATE} Tickets {}", "表".repeat(24_000));
    let page = PageText::from_offers(&copy, html, 1);
    let effects = h.result(6, ActionResult::Page(page));
    assert_eq!(fetches(&effects), [6]);
    assert_eq!(h.machine.next_turn, 6);
    assert_eq!(h.machine.steps.last().unwrap().kind, "readall");
    check_private(&h);
    let first = h.round_with_scene(6, 7, guide_scene());
    assert!(has_start_turn(&first, 6));
    assert_eq!(request_text(&first).matches(FIRST_PART).count(), 1);
    assert!(!request_text(&first).contains(AUTO_NOTICE));
    let prompt = page_prompt(&first).unwrap();
    assert!(prompt.contains("save needed values with note"));
    assert!(prompt.contains("[Tickets](link 1)") && prompt.contains("readall 2 continues"));
    assert!(prompt.contains(PRIVATE) && !prompt.contains("museum.example"));
    assert!(prompt.split_once('\n').unwrap().1.chars().count() <= 24_000);

    let second = act_and_fetch(&mut h, 6, SCROLL_DOWN, guide_picture(8));
    assert!(!request_text(&second).contains(FIRST_PART));
    assert_eq!(page_prompt(&second).unwrap(), prompt);
    check_private(&h);
    h.reply(7, "note \"row\"\nzoom 20 20 100 100\n");
    let third = h.round_with_scene(8, 9, guide_scene());
    assert_eq!(page_prompt(&third).unwrap(), prompt);
    check_private(&h);
    h.text(8, "look\n");
    assert!(page_prompt(&h.round_with_scene(9, 10, guide_scene())).is_none());
    for turn in 9..=14 {
        let next = act_and_fetch(&mut h, turn, SCROLL_DOWN, guide_picture(turn + 2));
        assert!(!request_text(&next).contains(READALL_NOTICE));
        assert!(page_prompt(&next).is_none());
    }
    assert_eq!(
        h.machine
            .steps
            .iter()
            .filter(|s| s.kind == "readall")
            .count(),
        1
    );
    check_private(&h);
}

#[test]
fn automatic_failure_sends_the_pending_request_immediately_and_is_not_retried() {
    for send_failed in [false, true] {
        let mut h = pending_auto_read();
        let next = if send_failed {
            h.input(Input::ActSend {
                epoch: 1,
                turn: 6,
                command: 6,
                result: Err("failed".into()),
            })
        } else {
            h.result(6, ActionResult::Page(None))
        };
        assert!(has_start_turn(&next, 6));
        assert!(fetches(&next).is_empty() && page_prompt(&next).is_none());
        let text = request_text(&next);
        assert!(!text.contains(AUTO_NOTICE) && !text.contains(NO_TEXT));
        for turn in 6..=10 {
            assert!(!guide_scroll(&mut h, turn, SCROLL_DOWN).contains(READALL_NOTICE));
        }
        assert_eq!(
            h.machine
                .steps
                .iter()
                .filter(|s| s.kind == "readall")
                .count(),
            1
        );
    }
}

#[test]
fn takeover_and_lease_loss_discard_an_automatic_read_and_its_late_result() {
    for takeover in [false, true] {
        let mut h = pending_auto_read();
        let history = serde_json::to_value(&h.machine.context.history).unwrap();
        let effects = h.input(Input::Port(if takeover {
            AgentPortEvent::Preempted {
                lease: LEASE,
                command: Some(6),
                escape: false,
            }
        } else {
            AgentPortEvent::LeaseEnded {
                lease: LEASE,
                reason: LeaseEndReason::Expired,
            }
        }));
        assert!(!has_start_turn(&effects, 6) && !has_cancel(&effects, 6));
        assert_eq!(h.machine.reason, takeover.then_some(PauseReason::Takeover));
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Interrupted
        );
        assert_eq!(
            serde_json::to_value(&h.machine.context.history).unwrap(),
            history
        );
        assert!(h
            .result(6, ActionResult::Page(PageText::from_copy(PRIVATE, 1)))
            .is_empty());
        if takeover {
            h.input(Input::Resume);
        }
        let next = h.round_with_scene(7, 7, guide_scene());
        assert!(has_start_turn(&next, 6));
        assert!(page_prompt(&next).is_none() && !request_text(&next).contains(AUTO_NOTICE));
        check_private(&h);
    }
}

#[test]
fn automatic_read_waits_for_a_safe_picture_and_a_closed_find_field() {
    for scene in [
        SceneState {
            text_focus: TextFocus::Password,
            ..guide_scene()
        },
        SceneState {
            text_focus: TextFocus::Text,
            ..guide_scene()
        },
        SceneState {
            window_count: 2,
            ..guide_scene()
        },
        SceneState {
            can_read_page: false,
            ..guide_scene()
        },
        SceneState {
            blank: true,
            ..guide_scene()
        },
    ] {
        let mut h = after_four_scrolls();
        let next = act_and_fetch(
            &mut h,
            5,
            SCROLL_DOWN,
            Picture {
                scene,
                ..picture(6)
            },
        );
        assert!(act_commands(&next).is_empty() && has_start_turn(&next, 6));
        assert_auto_read(&act_and_fetch(&mut h, 6, SCROLL_DOWN, guide_picture(7)), 7);
    }
    let mut h = after_four_scrolls();
    guide_scroll(&mut h, 5, "key ctrl+f");
    guide_scroll(&mut h, 6, "type \"tickets\"");
    let next = act_and_fetch(&mut h, 7, "key escape", guide_picture(8));
    assert!(!assert_auto_read(&next, 8).close_find);
}

fn find_words(h: &mut Harness, turn: u64, words: &str, mut next: Picture) -> Vec<Effect> {
    let id = h.machine.next_command;
    h.reply(
        turn,
        &format!("key ctrl+f\ntype \"{words}\"\nkey enter\nlook\n"),
    );
    h.result(id, ActionResult::Ok);
    assert_eq!(act_commands(&h.tick(120)), [id + 1]);
    assert_eq!(act_commands(&h.result(id + 1, ActionResult::Ok)), [id + 2]);
    next.frame = turn + 1;
    next.jpeg = Arc::from([turn as u8]); // Jump to the match on the same page.
    h.change_with_scene(next.frame, h.now, 0.9, next.scene.clone());
    h.result(id + 2, ActionResult::Ok);
    h.tick(400);
    h.round_with_picture(turn + 1, next, None)
}

fn find_and_scroll(window: AppWindow, mut page: Picture) -> Harness {
    let mut before = page.clone();
    before.scene.text_focus = TextFocus::None;
    let mut h = browser_task("Read", before);
    h.machine.app_window = window;
    assert!(!request_text(&find_words(&mut h, 1, "赤字率", page.clone())).contains(READALL_NOTICE));
    for turn in 2..=4 {
        page.frame = turn + 1;
        let effects = act_and_fetch(&mut h, turn, alternating_scroll(turn), page.clone());
        assert_eq!(request_text(&effects).contains(READALL_NOTICE), turn == 2);
    }
    h
}

#[test]
fn report_find_and_scroll_only_close_a_known_browser_find_box() {
    use TextFocus::{Password, Text, Unknown};
    let web = |chrome| AppWindow::WebApp {
        chrome,
        other_site: String::new(),
    };
    for (title, window, focus, windows, allowed) in [
        (GUIDE, AppWindow::Other, Text, 1, true),
        ("Report", AppWindow::Browser, TextFocus::None, 1, true),
        ("Report", web(true), Text, 1, true),
        ("Report", web(false), Text, 1, false),
        ("Report", AppWindow::Other, Text, 1, false),
        (GUIDE, AppWindow::Browser, Password, 1, false),
        (GUIDE, AppWindow::Browser, Unknown, 1, false),
        (GUIDE, AppWindow::Browser, Text, 2, false),
    ] {
        let mut page = picture(1);
        page.scene.focused_window_title = Some(title.into());
        page.scene.text_focus = Text;
        page.scene.window_count = windows;
        let mut h = find_and_scroll(window, page.clone());
        page.frame = 6;
        page.scene.text_focus = focus;
        let next = act_and_fetch(&mut h, 5, SCROLL_UP, page.clone());
        if !allowed {
            assert!(has_start_turn(&next, 6) && act_commands(&next).is_empty());
            assert!(h.machine.read_attempts.is_empty());
            continue;
        }
        let read = assert_auto_read(&next, 8);
        assert!(read.close_find);
        assert_eq!(read.window, ClickWindow::from(&page.scene));
        if title == GUIDE {
            h.change_with_scene(7, h.now, 0.9, guide_scene());
            let read = h.result(8, ActionResult::Page(PageText::from_copy(PRIVATE, 1)));
            assert_eq!(fetches(&read), [6]);
            let top = h.round_with_scene(6, 7, guide_scene());
            assert!(has_start_turn(&top, 6) && page_prompt(&top).unwrap().contains(PRIVATE));
            continue;
        }
        // A field that keeps focus fails the whole read. Resume exactly once.
        let original = h.result(8, ActionResult::Page(None));
        assert_eq!(
            original
                .iter()
                .filter(|e| matches!(e, Effect::StartTurn { turn: 6, .. }))
                .count(),
            1
        );
        assert!(fetches(&original).is_empty() && page_prompt(&original).is_none());
        assert!(h.result(8, ActionResult::Page(None)).is_empty());
        page.frame += 1;
        let next = act_and_fetch(&mut h, 6, SCROLL_DOWN, page);
        assert!(has_start_turn(&next, 7) && act_commands(&next).is_empty());
        assert_eq!(h.machine.read_attempts.len(), 1);
    }
}

#[test]
fn newer_typing_or_a_window_change_invalidates_the_find_box() {
    for change in ["click", "type", "window", "move"] {
        let mut page = guide_picture(1);
        page.scene.text_focus = TextFocus::Text;
        let mut h = find_and_scroll(AppWindow::Browser, page.clone());
        let commands: &[&str] = match change {
            "click" => &["click 300 400", "type \"page input\"", SCROLL_UP],
            "type" => &["type \"page input\"", SCROLL_UP],
            "move" => &["move 300 400", SCROLL_UP],
            _ => {
                let mut dialog = page.scene.clone();
                dialog.window_count += 1;
                h.change_with_scene(6, h.now, 0.01, dialog);
                h.change_with_scene(6, h.now, 0.01, page.scene.clone());
                &[SCROLL_UP]
            }
        };
        for (turn, command) in (5..).zip(commands) {
            page.frame = turn + 1;
            let next = act_and_fetch(&mut h, turn, command, page.clone());
            assert!(has_start_turn(&next, turn + 1) && act_commands(&next).is_empty());
        }
        assert!(h.machine.read_attempts.is_empty());
    }
}

#[test]
fn only_repeating_the_same_query_after_the_offer_counts_double() {
    for query in ["赤字率", "增长率"] {
        let mut h = browser_task("Read", guide_picture(1));
        find_words(&mut h, 1, "赤字率", guide_picture(2));
        assert!(guide_scroll(&mut h, 2, SCROLL_DOWN).contains(READALL_NOTICE));
        guide_scroll(&mut h, 3, SCROLL_UP);
        h.reply(4, &format!("key ctrl+f\ntype \"{query}\"\nlook\n"));
        h.result(6, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [7]);
        h.result(7, ActionResult::Ok);
        h.tick(400);
        let next = h.round_with_scene(5, 5, guide_scene());
        if query == "赤字率" {
            assert!(assert_auto_read(&next, 8).close_find);
        } else {
            assert!(has_start_turn(&next, 5) && act_commands(&next).is_empty());
            assert_auto_read(&act_and_fetch(&mut h, 5, SCROLL_DOWN, guide_picture(6)), 9);
        }
    }
}

#[test]
fn automatic_read_with_a_browser_beside_the_original_web_app_requires_a_known_stable_window() {
    for (title, key, windows, dialog, allowed) in [
        ("Results - Google Chrome", 11, 2, false, true),
        ("Article", 10, 2, false, true),
        ("Article", 11, 2, false, false),
        ("Results - Chromium", 11, 1, false, false),
        ("Results — Mozilla Firefox", 11, 3, false, false),
        ("Results - Google Chrome", 11, 2, true, false),
    ] {
        let mut h = apps_in("Wiki");
        h.start_task_with_apps(Some(Ok(RunningApps {
            window: AppWindow::WebApp {
                chrome: true,
                other_site: "start Browser".into(),
            },
            current_running: true,
            ..Default::default()
        })));
        let mut second = picture(2);
        second.scene.window_count = 2;
        second.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
        second.scene.focused_window_title = Some(NEW_TAB.into());
        act_and_fetch(&mut h, 1, "key ctrl+t", second);
        let mut page = picture(3);
        page.scene.window_count = 2;
        page.scene.focused_window_key = Some(uuid::Uuid::from_u128(key));
        page.scene.focused_window_title = Some(title.into());
        act_and_fetch(&mut h, 2, "key enter", page.clone());
        for turn in 3..=6 {
            page.frame = turn + 1;
            let next = act_and_fetch(&mut h, turn, SCROLL_DOWN, page.clone());
            assert_eq!(request_text(&next).contains(READALL_NOTICE), turn == 4);
        }
        page.frame = 8;
        page.scene.window_count = windows;
        if dialog {
            h.machine.done_check.dialog = Some(cleanup::CloseDialog::Open((&page.scene).into()));
        }
        let next = act_and_fetch(&mut h, 7, SCROLL_DOWN, page);
        if allowed {
            assert_auto_read(&next, 8);
        } else {
            assert!(
                has_start_turn(&next, 8) && act_commands(&next).is_empty(),
                "{title}"
            );
        }
    }
}

#[test]
fn confirmed_cleanup_suppresses_due_offers_automatic_reads_and_retained_page_text() {
    for count in [2, 5] {
        let mut h = browser_task("Read", guide_picture(1));
        for turn in 1..count {
            guide_scroll(&mut h, turn, SCROLL_DOWN);
        }
        h.reply(count, &format!("{SCROLL_DOWN}\nlook\n"));
        h.result(count, ActionResult::Ok);
        h.tick(400);
        // Cleanup starts with work already due on the next picture.
        h.machine.done_check.given(h.machine.next_command);
        h.machine.done_check.confirmed = true;
        let next = h.round_with_scene(count + 1, count + 1, guide_scene());
        assert!(has_start_turn(&next, count + 1) && act_commands(&next).is_empty());
        assert!(!request_text(&next).contains(READALL_NOTICE));
    }
    for confirmed in [false, true] {
        let mut h = read_page();
        h.text(2, "look\n");
        h.machine.done_check.given(h.machine.next_command);
        h.machine.done_check.confirmed = confirmed;
        let next = h.start_round(3, 3);
        assert_eq!(page_prompt(&next).is_some(), !confirmed);
    }
}

#[test]
fn count_three_more_rounds_from_the_actual_offer_including_search_but_not_look() {
    let mut h = browser_task("Read", guide_picture(1));
    for turn in 1..=4 {
        let mut next = guide_picture(turn + 1);
        next.scene.can_read_page = turn == 4;
        let effects = act_and_fetch(&mut h, turn, SCROLL_DOWN, next);
        assert_eq!(request_text(&effects).contains(READALL_NOTICE), turn == 4);
    }
    guide_scroll(&mut h, 5, "key ctrl+f");
    guide_scroll(&mut h, 6, "key escape");
    h.text(7, "look\n");
    assert!(has_start_turn(&h.round_with_scene(8, 8, guide_scene()), 8));
    assert_auto_read(&act_and_fetch(&mut h, 8, SCROLL_DOWN, guide_picture(9)), 8);
}

fn read_page() -> Harness {
    let mut h = Harness::apps();
    h.start_task();
    h.text(1, "readall\n");
    let text = format!("{PRIVATE}\nOpening\tHOURS, opening \n hours.");
    h.result(1, ActionResult::Page(PageText::from_copy(&text, 1)));
    assert!(page_prompt(&h.start_round(2, 2)).unwrap().contains(PRIVATE));
    h
}

#[test]
fn copy_drops_on_other_actions_and_even_short_lived_window_or_title_changes() {
    for command in [
        "click 100 100",
        "type \"hours\"",
        "key ctrl+l",
        "move 10 10",
    ] {
        let mut h = read_page();
        let next = act_and_fetch(&mut h, 2, command, picture(3));
        assert!(page_prompt(&next).is_none());
        assert!(!request_text(&next).contains("The page text"));
    }
    for changed in [
        SceneState {
            focused_window_title: Some("(1) Window".into()),
            ..scene()
        },
        SceneState {
            focused_window_key: Some(uuid::Uuid::from_u128(99)),
            ..scene()
        },
    ] {
        let mut h = read_page();
        h.text(2, "look\n");
        h.change_with_scene(3, h.now, 0.01, changed);
        assert!(page_prompt(&h.start_round(3, 4)).is_none());
        check_private(&h);
    }
}

#[test]
fn search_in_one_batch_reports_matches_once_and_a_last_round_search_reports_absence() {
    let mut h = read_page();
    for (turn, id, query, expected) in [
        (
            2,
            2,
            "OPENING  hours",
            r#"The page text has 2 places with "OPENING hours""#,
        ),
        (4, 4, "ticket", r#"The page text does not contain "ticket""#),
    ] {
        h.reply(turn, &format!("key ctrl+f\ntype \"{query}\"\nlook\n"));
        h.result(id, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [id + 1]);
        h.result(id + 1, ActionResult::Ok);
        h.tick(400);
        let next = h.start_round(turn + 1, turn + 1);
        assert!(request_text(&next).contains(expected));
        assert_eq!(page_prompt(&next).is_some(), turn == 2);
        check_private(&h);
        h.text(turn + 1, "look\n");
        let later = h.start_round(turn + 2, turn + 2);
        assert!(!request_text(&later).contains("The page text"));
    }
}

#[test]
fn careful_find_can_span_replies_and_ordinary_typing_after_escape_does_not_search() {
    let mut h = read_page();
    h.machine.settings.mode = TaskMode::Careful;
    let next = act_and_fetch(&mut h, 2, "key ctrl+f", picture(3));
    assert!(page_prompt(&next).is_some() && !request_text(&next).contains("The page text"));
    let next = act_and_fetch(&mut h, 3, "type \"hours\"", picture(4));
    assert!(request_text(&next).contains(r#"The page text has 2 places with "hours""#));
    assert!(page_prompt(&next).is_some());
    check_private(&h);
    let mut h = read_page();
    h.reply(2, "key ctrl+f\nkey escape\nlook\n");
    h.result(2, ActionResult::Ok);
    h.tick(120);
    h.result(3, ActionResult::Ok);
    h.tick(400);
    assert!(page_prompt(&h.start_round(3, 3)).is_some());
    let next = act_and_fetch(&mut h, 3, "type \"hours\"", picture(4));
    assert!(page_prompt(&next).is_none() && !request_text(&next).contains("The page text"));
}

#[test]
fn a_stale_picture_or_a_changed_title_during_a_copy_cannot_receive_private_text() {
    let mut h = read_page();
    h.text(2, "look\n");
    h.change(4, h.now, false, 0.01);
    let stale = h.round_with_picture(3, browser_picture(3, "Other"), None);
    assert!(page_prompt(&stale).is_none());
    h.text(3, "look\n");
    assert!(page_prompt(&h.start_round(4, 5)).is_none());

    let mut h = pending_auto_read();
    h.change_with_scene(
        7,
        h.now,
        0.9,
        SceneState {
            focused_window_title: Some("Other".into()),
            ..scene()
        },
    );
    h.change_with_scene(8, h.now, 0.9, guide_scene());
    let next = h.result(6, ActionResult::Page(PageText::from_copy(PRIVATE, 1)));
    assert!(page_prompt(&next).is_none() && !request_text(&next).contains(AUTO_NOTICE));
    check_private(&h);
}

#[test]
fn failed_find_or_type_never_produces_a_search_notice() {
    for failed in [2, 3] {
        let mut h = read_page();
        h.reply(2, "key ctrl+f\ntype \"hours\"\nlook\n");
        if failed == 3 {
            h.result(2, ActionResult::Ok);
            h.tick(120);
        }
        h.result(failed, ActionResult::Stale);
        h.tick(400);
        let next = h.start_round(3, 3);
        assert!(has_start_turn(&next, 3));
        assert!(!request_text(&next).contains("The page text"));
    }
}

#[test]
fn an_attempt_is_remembered_even_after_its_scroll_counters_are_evicted() {
    let mut h = pending_auto_read();
    h.result(6, ActionResult::Page(None));
    let mut turn = 6;
    for i in 0..MAX_SCROLL_PAGES {
        h.text(turn, "look\n");
        turn += 1;
        let other = SceneState {
            focused_window_title: Some(format!("Other {i}")),
            ..scene()
        };
        assert!(has_start_turn(&h.round_with_scene(turn, turn, other), turn));
    }
    h.text(turn, "look\n");
    turn += 1;
    assert!(has_start_turn(
        &h.round_with_scene(turn, turn, guide_scene()),
        turn
    ));
    for n in turn..turn + 6 {
        assert!(!guide_scroll(&mut h, n, SCROLL_DOWN).contains(READALL_NOTICE));
    }
    assert_eq!(
        h.machine
            .steps
            .iter()
            .filter(|s| s.kind == "readall")
            .count(),
        1
    );
}
