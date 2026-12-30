use super::*;

#[test]
fn offer_once_after_two_rounds_even_with_notes_and_on_return() {
    let mut h = Harness::apps();
    h.start_task();
    for turn in 1..=5 {
        let text = scroll_round(&mut h, turn, &format!("note \"row {turn}\"\n{SCROLL_DOWN}"));
        assert_eq!(text.matches(READALL_NOTICE).count(), usize::from(turn == 2));
    }
    // A map or feed can change completely without a change of window or title.
    for (turn, command) in [
        (6, "drag 100 100 200 200"),
        (7, SCROLL_UP),
        (8, SCROLL_DOWN),
    ] {
        assert!(!scroll_round(&mut h, turn, command).contains(READALL_NOTICE));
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
    back.focused_window_title = Some("(99+) Window".into());
    assert!(!request_text(&h.round_with_scene(13, 13, back)).contains(READALL_NOTICE));
    for turn in 13..=14 {
        assert!(!scroll_round(&mut h, turn, SCROLL_DOWN).contains(READALL_NOTICE));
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
