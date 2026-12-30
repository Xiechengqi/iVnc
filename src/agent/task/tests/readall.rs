use super::*;

#[test]
fn offer_once_after_two_rounds_even_with_notes_and_on_return() {
    let mut h = Harness::apps();
    h.start_task();
    for turn in 1..=4 {
        let text = scroll_round(&mut h, turn, &format!("note \"row {turn}\"\n{SCROLL_DOWN}"));
        assert_eq!(text.matches(READALL_NOTICE).count(), usize::from(turn == 2));
    }
    let pending = act_and_fetch(
        &mut h,
        5,
        &format!("note \"row 5\"\n{SCROLL_DOWN}"),
        picture(6),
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

const AUTO_NOTICE: &str = "You kept going through this page, so its text is below. If the value is not in it, it is not on this page.";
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
        assert!(!data.contains(AUTO_NOTICE));
    }
}

fn assert_auto_read(effects: &[Effect], id: u64) {
    assert_eq!(act_commands(effects), [id]);
    assert!(!effects
        .iter()
        .any(|e| matches!(e, Effect::StartTurn { .. })));
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::Act {
            action: AgentAction::ReadAll {
                part: 1,
                automatic: Some(_)
            },
            focus: Some(_),
            ..
        }
    )));
}

fn after_four_scrolls() -> Harness {
    let mut h = Harness::apps();
    h.start_task();
    for turn in 1..=4 {
        let text = scroll_round(&mut h, turn, SCROLL_DOWN);
        assert_eq!(text.contains(READALL_NOTICE), turn == 2);
    }
    h
}

fn pending_auto_read() -> Harness {
    let mut h = after_four_scrolls();
    assert_auto_read(&act_and_fetch(&mut h, 5, SCROLL_DOWN, picture(6)), 6);
    assert_eq!(h.machine.next_turn, 6);
    h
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
    let first = h.start_round(6, 7);
    assert!(has_start_turn(&first, 6));
    assert_eq!(request_text(&first).matches(AUTO_NOTICE).count(), 1);
    let prompt = page_prompt(&first).unwrap();
    assert!(prompt.contains("save needed values with note"));
    assert!(prompt.contains("[Tickets](link 1)") && prompt.contains("readall 2 continues"));
    assert!(prompt.contains(PRIVATE) && !prompt.contains("museum.example"));
    assert!(prompt.split_once('\n').unwrap().1.chars().count() <= 24_000);

    let second = act_and_fetch(&mut h, 6, SCROLL_DOWN, picture(8));
    assert!(!request_text(&second).contains(AUTO_NOTICE));
    assert_eq!(page_prompt(&second).unwrap(), prompt);
    check_private(&h);
    h.reply(7, "note \"row\"\nzoom 20 20 100 100\n");
    let third = h.start_round(8, 9);
    assert_eq!(page_prompt(&third).unwrap(), prompt);
    check_private(&h);
    h.text(8, "look\n");
    assert!(page_prompt(&h.start_round(9, 10)).is_none());
    for turn in 9..=14 {
        let next = act_and_fetch(&mut h, turn, SCROLL_DOWN, picture(turn + 2));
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
            assert!(!scroll_round(&mut h, turn, SCROLL_DOWN).contains(READALL_NOTICE));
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
        let next = h.start_round(7, 7);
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
            ..scene()
        },
        SceneState {
            text_focus: TextFocus::Text,
            ..scene()
        },
        SceneState {
            window_count: 2,
            ..scene()
        },
        SceneState {
            can_read_page: false,
            ..scene()
        },
        SceneState {
            blank: true,
            ..scene()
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
        assert_auto_read(&act_and_fetch(&mut h, 6, SCROLL_DOWN, picture(7)), 7);
    }
    let mut h = after_four_scrolls();
    scroll_round(&mut h, 5, "key ctrl+f");
    scroll_round(&mut h, 6, "type \"tickets\"");
    assert_auto_read(&act_and_fetch(&mut h, 7, "key escape", picture(8)), 8);
}

#[test]
fn count_three_more_rounds_from_the_actual_offer_including_search_but_not_look() {
    let mut h = Harness::apps();
    h.start_task();
    for turn in 1..=4 {
        let mut next = picture(turn + 1);
        next.scene.can_read_page = turn == 4;
        let effects = act_and_fetch(&mut h, turn, SCROLL_DOWN, next);
        assert_eq!(request_text(&effects).contains(READALL_NOTICE), turn == 4);
    }
    scroll_round(&mut h, 5, "key ctrl+f");
    scroll_round(&mut h, 6, "key escape");
    h.text(7, "look\n");
    assert!(has_start_turn(&h.start_round(8, 8), 8));
    assert_auto_read(&act_and_fetch(&mut h, 8, SCROLL_DOWN, picture(9)), 8);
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
    h.change(8, h.now, false, 0.9);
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
    assert!(has_start_turn(&h.start_round(turn, turn), turn));
    for n in turn..turn + 6 {
        assert!(!scroll_round(&mut h, n, SCROLL_DOWN).contains(READALL_NOTICE));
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
