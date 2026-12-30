use super::*;

#[track_caller]
fn assert_page_notice(text: &str, rounds: u64) {
    assert_eq!(text.matches(SCROLL_HINT).count(), 1, "{text}");
    assert!(text.contains(&format!(r#"You have scrolled this page up and down for {rounds} rounds, and one value still cannot be read here. More scrolling, zooming or clicking on this page will not show it. Your reply must start with note "what is missing" (for example note "price of X: not readable on this page"), then go on with the next part of the task without it, on another page. If nothing else is left, write done and say what is missing. A scroll in this reply will not run."#)), "{text}");
}

#[track_caller]
fn next_text(h: &mut Harness, turn: u64) -> String {
    let next = h.start_round(turn + 1, turn + 1);
    assert!(has_start_turn(&next, turn + 1));
    request_text(&next)
}

// Two rounds in each direction give exactly five changes in twelve rounds.
fn noted_scrolls(rounds: u64) -> Harness {
    let mut h = Harness::apps();
    h.start_task();
    already_read(&mut h);
    for turn in 1..=rounds {
        let scroll = alternating_scroll(turn.div_ceil(2));
        let text = scroll_round(&mut h, turn, &format!("note \"covered\"\n{scroll} 0.2"));
        if turn < 12 {
            assert!(!text.contains(SCROLL_HINT));
        } else {
            assert_page_notice(&text, turn);
        }
    }
    h
}

#[test]
fn covered_row_gets_one_notice_after_twelve_actual_scroll_rounds() {
    let mut h = Harness::apps();
    h.start_task();
    already_read(&mut h);
    for (turn, command) in [
        (1, "scroll 100 100 down 0.05"),
        (2, "scroll 100 100 up 0.2"),
        (
            3,
            "note \"battery row is covered, not read yet\"\nscroll 100 100 down 0.1",
        ),
        (4, "scroll 100 100 up 0.3"),
    ] {
        assert!(!scroll_round(&mut h, turn, command).contains(SCROLL_HINT));
    }
    assert_eq!(act_commands(&h.reply(5, "click 600 700\n")), [5]);
    h.result(5, ActionResult::Ok);
    h.tick(400);
    assert!(!next_text(&mut h, 5).contains(SCROLL_HINT));
    assert!(!scroll_round(&mut h, 6, SCROLL_DOWN).contains(SCROLL_HINT));
    assert!(!zoom_reply(&mut h, 7, "zoom 100 100 500 500\n").contains(SCROLL_HINT));
    assert!(!scroll_round(&mut h, 8, "move 700 800").contains(SCROLL_HINT));
    h.reply(9, "note \"still covered\"\n");
    assert!(!next_text(&mut h, 9).contains(SCROLL_HINT));
    for turn in 10..=14 {
        assert!(!scroll_round(&mut h, turn, alternating_scroll(turn)).contains(SCROLL_HINT));
    }
    let sixth = scroll_round(&mut h, 15, SCROLL_DOWN);
    assert!(sixth.contains(&format!("{SCROLL_HINT}6 rounds without noting anything.")));
    let text = scroll_round(&mut h, 16, SCROLL_UP);
    assert_page_notice(&text, 12);
    assert!(!text.contains(BACK_AND_FORTH_NOTES_NOTICE));
}

#[test]
fn page_notice_allows_zoom_notes_and_clicks_and_blocks_only_scrolls() {
    let mut h = noted_scrolls(12);
    let effects = h.reply(13, "zoom 20 20 100 100\n");
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::Fetch { zoom: Some(_), .. })));
    assert_page_notice(&next_text(&mut h, 13), 12);
    h.machine.settings.mode = TaskMode::Careful;
    let effects = h.reply(14, "note \"battery: not readable on this page\"\nscroll 50 50 up\nclick 300 400\nscroll 50 50 left\n");
    assert_eq!(act_commands(&effects), [13]);
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::Act {
            action: AgentAction::Click { .. },
            ..
        }
    )));
    h.change(15, h.now, false, 0.01);
    h.result(13, ActionResult::Ok);
    h.tick(400);
    let text = next_text(&mut h, 14);
    assert!(text.contains("battery: not readable on this page"));
    assert!(text.contains("click 300 400 -> ok"));
    assert_eq!(text.matches("not run, see the notice above").count(), 2);
    assert_page_notice(&text, 12);
    assert!(!scroll_round(&mut h, 15, "click 100 200").contains(SCROLL_HINT));
    assert!(!scroll_round(&mut h, 16, SCROLL_DOWN).contains(SCROLL_HINT));
}

#[test]
fn zoom_priority_keeps_the_same_request_and_does_not_clear_the_page_total() {
    let zoom_request = |clear_total| {
        let mut h = noted_scrolls(12);
        h.reply(13, "click 100 100\nclick 400 200\nlook\n");
        h.result(13, ActionResult::Ok);
        h.tick(120);
        h.result(14, ActionResult::Ok);
        h.tick(2500);
        let text = next_text(&mut h, 13);
        assert_page_notice(&text, 12);
        assert!(text.contains("only painted") && !text.contains("scroll the page now"));
        for turn in 14..=16 {
            assert_page_notice(&zoom_reply(&mut h, turn, "zoom 20 20 100 100\n"), 12);
        }
        // Compare the fourth zoom request with the same history and no page total.
        if clear_total {
            h.machine.scroll_pages.last_mut().unwrap().total = ScrollTotal::default();
        }
        let text = zoom_reply(&mut h, 17, "zoom 20 20 100 100\n");
        assert!(text.contains(ZOOM_HINT) && !text.contains(SCROLL_HINT));
        if !clear_total {
            h.reply(18, "note \"still missing\"\n");
            assert_page_notice(&next_text(&mut h, 18), 12);
        }
        text
    };
    assert_eq!(zoom_request(true), zoom_request(false));
}

#[test]
fn four_refused_replies_release_the_page_without_counting_their_scrolls() {
    let mut h = noted_scrolls(12);
    for turn in 13..=16 {
        let effects = h.reply(
            turn,
            "note \"missing\"\nscroll 400 400 up\nscroll 50 50 down\nlook\n",
        );
        assert!(act_commands(&effects).is_empty());
        let text = next_text(&mut h, turn);
        if turn < 16 {
            assert_page_notice(&text, 12);
        } else {
            assert!(!text.contains(SCROLL_HINT));
        }
    }
    assert_eq!(h.machine.next_command, 13);
    assert!(!scroll_round(&mut h, 17, SCROLL_DOWN).contains(SCROLL_HINT));
    assert!(!scroll_round(&mut h, 18, SCROLL_UP).contains(SCROLL_HINT));
}

#[test]
fn returning_allows_one_scroll_and_preserves_only_the_last_four_page_totals() {
    for (rounds, others) in [(8, 1), (12, 3), (12, 4)] {
        let mut h = noted_scrolls(rounds);
        let mut turn = rounds + 1;
        for i in 0..others {
            h.reply(turn, "look\n");
            let mut other = scene();
            other.focused_window_title = Some(format!("Other {i}"));
            turn += 1;
            let next = h.round_with_scene(turn, turn, other);
            assert!(has_start_turn(&next, turn));
            assert!(!request_text(&next).contains(SCROLL_HINT));
        }
        h.reply(turn, "look\n");
        turn += 1;
        let mut back = scene();
        back.focused_window_title = Some("(99+) Window".into());
        let next = h.round_with_scene(turn, turn, back);
        assert!(has_start_turn(&next, turn));
        assert!(!request_text(&next).contains(SCROLL_HINT));
        assert!(!zoom_reply(&mut h, turn, "zoom 20 20 100 100\n").contains(SCROLL_HINT));
        turn += 1;
        if rounds == 8 {
            for command in [SCROLL_DOWN, SCROLL_DOWN, SCROLL_UP] {
                assert!(!scroll_round(&mut h, turn, command).contains(SCROLL_HINT));
                turn += 1;
            }
        }
        let text = scroll_round(&mut h, turn, SCROLL_UP);
        if others == 4 {
            assert!(!text.contains(SCROLL_HINT));
        } else {
            assert_page_notice(&text, if rounds == 8 { 12 } else { 13 });
            assert!(act_commands(&h.reply(turn + 1, SCROLL_DOWN)).is_empty());
        }
    }
}

#[test]
fn only_a_large_menu_change_restarts_the_total_under_the_same_title() {
    for share in [0.01, 0.9] {
        let mut h = noted_scrolls(6);
        for menu in [7, 14, 21] {
            assert_eq!(act_commands(&h.reply(menu, "click 500 200\n")), [menu]);
            h.result(menu, ActionResult::Ok);
            h.change(menu + 1, h.now, false, share);
            // A later caret blink must not hide the menu navigation.
            h.now += Duration::from_millis(10);
            h.change(menu + 1, h.now, true, 0.001);
            h.tick(400);
            assert!(!next_text(&mut h, menu).contains(SCROLL_HINT));
            for turn in menu + 1..=menu + 6 {
                let text = scroll_round(
                    &mut h,
                    turn,
                    &format!("note \"row\"\n{}", alternating_scroll(turn)),
                );
                if share == 0.01 && turn == 13 {
                    assert_page_notice(&text, 12);
                } else {
                    assert!(!text.contains(SCROLL_HINT));
                }
            }
            if share == 0.01 {
                break;
            }
        }
    }
}

#[test]
fn the_next_picture_distinguishes_a_late_menu_change_from_leaving_the_page() {
    for leave in [false, true] {
        let mut h = noted_scrolls(12);
        assert_eq!(act_commands(&h.reply(13, "click 400 300\n")), [13]);
        if leave {
            // The title is still the old one during the first paint.
            h.change(14, h.now, false, 0.9);
        }
        h.result(13, ActionResult::Ok);
        h.tick(400);
        if leave {
            let mut other = scene();
            other.focused_window_title = Some("Other".into());
            let next = h.round_with_scene(14, 14, other);
            assert!(has_start_turn(&next, 14));
            assert!(!request_text(&next).contains(SCROLL_HINT));
            h.reply(14, "look\n");
            assert!(!next_text(&mut h, 14).contains(SCROLL_HINT));
            assert_page_notice(&scroll_round(&mut h, 15, SCROLL_DOWN), 13);
        } else {
            h.change(14, h.now, false, 0.9);
            assert!(!next_text(&mut h, 13).contains(SCROLL_HINT));
            assert!(!scroll_round(&mut h, 14, SCROLL_DOWN).contains(SCROLL_HINT));
        }
    }
}

#[test]
fn a_scroll_in_the_same_reply_cannot_supply_the_click_effect() {
    for click_first in [true, false] {
        let mut h = noted_scrolls(11);
        let reply = if click_first {
            "click 400 300\nscroll 50 50 up\n"
        } else {
            "scroll 50 50 up\nclick 400 300\n"
        };
        assert_eq!(act_commands(&h.reply(12, reply)), [12]);
        let mut effects = h.result(12, ActionResult::Ok);
        if click_first {
            effects.extend(h.tick(120));
        }
        assert_eq!(act_commands(&effects), [13]);
        h.change(13, h.now, false, 0.9);
        h.result(13, ActionResult::Ok);
        h.tick(400);
        assert_page_notice(&next_text(&mut h, 12), 12);
    }
}

#[test]
fn a_batch_counts_each_reversal_but_only_one_round_and_ignores_stale_scrolls() {
    let mut h = noted_scrolls(6);
    for turn in 7..=10 {
        assert!(!scroll_round(&mut h, turn, SCROLL_DOWN).contains(SCROLL_HINT));
    }
    h.reply(11, SCROLL_UP);
    h.result(11, ActionResult::Stale);
    h.tick(400);
    assert!(!next_text(&mut h, 11).contains(SCROLL_HINT));

    // Reversals three through five, all in the eleventh executed round.
    let batch = format!("{SCROLL_UP}\n{SCROLL_DOWN}\n{SCROLL_UP}\n");
    assert_eq!(act_commands(&h.reply(12, &batch)), [12]);
    assert_eq!(act_commands(&h.result(12, ActionResult::Ok)), [13]);
    assert_eq!(act_commands(&h.result(13, ActionResult::Ok)), [14]);
    h.change(13, h.now, false, 0.9);
    h.result(14, ActionResult::Ok);
    h.tick(400);
    assert!(!next_text(&mut h, 12).contains(SCROLL_HINT));
    assert_page_notice(&scroll_round(&mut h, 13, SCROLL_UP), 12);
}

#[test]
fn find_and_scroll_keys_preserve_the_total_but_navigation_restarts_it() {
    let mut h = noted_scrolls(11);
    for (turn, command) in [
        (12, "key ctrl+f"),
        (13, "note \"covered\"\ntype \"battery\""),
        (14, "key enter"),
        (15, "key escape"),
        (16, "key pagedown"),
        (17, "key up"),
    ] {
        assert!(!scroll_round(&mut h, turn, command).contains(SCROLL_HINT));
    }
    assert_page_notice(&scroll_round(&mut h, 18, SCROLL_DOWN), 12);

    for command in ["key enter", "drag 100 200 300 400"] {
        let mut h = noted_scrolls(11);
        assert!(!scroll_round(&mut h, 12, command).contains(SCROLL_HINT));
        assert!(!scroll_round(&mut h, 13, SCROLL_DOWN).contains(SCROLL_HINT));
    }
}

#[test]
fn reading_with_notes_needs_five_vertical_reversals_even_on_a_long_page() {
    let mut h = Harness::apps();
    h.start_task();
    already_read(&mut h);
    for turn in 1..=25 {
        let reply = format!("note \"row {turn}\"\n{SCROLL_DOWN}");
        assert!(!scroll_round(&mut h, turn, &reply).contains(SCROLL_HINT));
    }
    for (turn, command) in [
        (26, "scroll 50 50 right"),
        (27, "scroll 50 50 left"),
        (28, SCROLL_UP),
        (29, SCROLL_DOWN),
        (30, SCROLL_UP),
        (31, SCROLL_DOWN),
    ] {
        assert!(
            !scroll_round(&mut h, turn, &format!("note \"row\"\n{command}")).contains(SCROLL_HINT)
        );
    }
    assert_page_notice(&scroll_round(&mut h, 32, SCROLL_UP), 30);
}

#[test]
fn a_message_or_resume_clears_the_page_total() {
    for resume in [false, true] {
        let mut h = noted_scrolls(12);
        if resume {
            h.input(Input::Pause);
            h.input(Input::Resume);
        } else {
            h.input(Input::Say {
                text: "Check the price".into(),
            });
        }
        assert!(!next_text(&mut h, 13).contains(SCROLL_HINT));
        assert!(!scroll_round(&mut h, 14, SCROLL_DOWN).contains(SCROLL_HINT));
    }
}
