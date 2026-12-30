use super::*;

const SCROLL_REFUSAL: &str = "not run, see the notice above";

fn firm_scroll_run() -> Harness {
    let mut h = five_scrolls();
    for turn in 6..=9 {
        let text = scroll_round(&mut h, turn, alternating_scroll(turn));
        assert!(text.contains(&format!(
            "{SCROLL_HINT}{turn} rounds without noting anything."
        )));
    }
    let text = scroll_round(&mut h, 10, SCROLL_UP);
    assert_eq!(text.matches(SCROLL_HINT).count(), 1);
    assert!(text.contains(r#"You have scrolled this page up and down for 10 rounds. What you look for is not on this page. Your reply must start with note "what is missing" (for example note "price of X: not on this page"), then go on with the next part of the task without it, on another page. If nothing else is left, write done and say what is missing. A scroll in this reply will not run."#));
    h
}

#[track_caller]
fn refused_scroll_round(h: &mut Harness, turn: u64, reply: &str) -> String {
    let before = h.machine.next_command;
    let effects = h.reply(turn, reply);
    assert!(act_commands(&effects).is_empty());
    assert_eq!(h.machine.next_command, before);
    let step = h.machine.steps.last().unwrap();
    assert_eq!(step.kind, "scroll");
    assert_eq!(step.result, StepResult::Rejected(SCROLL_REFUSAL.into()));
    let next = h.start_round(turn + 1, turn + 1);
    assert!(has_start_turn(&next, turn + 1));
    request_text(&next)
}

#[test]
fn firm_scroll_notice_keeps_notes_and_counts_a_whole_batch_once() {
    let mut h = firm_scroll_run();
    let text = refused_scroll_round(
        &mut h,
        11,
        "note \"price of X: not on this page\"\nscroll 400 400 up 0.3\nscroll 10 20 right 3\nlook\n",
    );
    assert!(text.contains("Remembered notes:\n- price of X: not on this page"));
    assert!(text.contains("Results:\n- scroll 400 400 up 0.3 -> not run, see the notice above\n- scroll 10 20 right 3 -> not run, see the notice above"));
    assert!(text.contains(&format!("{SCROLL_HINT}11 rounds. What you look for")));
    assert_eq!(h.machine.repetition.scrolling.changes, 9);
    assert_eq!(h.machine.repetition.scrolling.blocked_replies, 1);
    assert_eq!(h.machine.steps.len(), 12);
    assert!(!text.contains("parts of the page in between"));
}

#[test]
fn firm_scroll_notice_releases_after_four_replies_even_with_waits_and_zooms() {
    let mut h = firm_scroll_run();
    let alternating = h.machine.repetition.alternating;
    for (turn, reply) in [
        (11, "scroll 400 400 up 0.3\n"),
        (12, "note \"no price\"\nscroll 400 400 down 0.2\nlook\n"),
        (13, "scroll 400 400 left\nzoom 20 20 100 100\n"),
        (14, "wait 100\nscroll 400 400 right\nlook\n"),
    ] {
        let mut effects = h.reply(turn, reply);
        if turn == 14 {
            effects.extend(h.tick(100));
        }
        assert!(act_commands(&effects).is_empty());
        if turn == 13 {
            assert!(effects
                .iter()
                .any(|e| matches!(e, Effect::Fetch { zoom: Some(_), .. })));
        }
        let next = h.start_round(turn + 1, turn + 1);
        assert!(has_start_turn(&next, turn + 1));
        let text = request_text(&next);
        assert_eq!(text.matches(SCROLL_REFUSAL).count(), (turn - 10) as usize);
        assert!(!text.contains("No change was visible"));
        assert!(!text.contains("changed nothing"));
        assert!(!text.contains(REPEATED_NOTICE));
        assert!(!text.contains(NO_COMMAND_NOTICE));
        assert_eq!(h.machine.repetition.ineffective, 0);
        assert_eq!(h.machine.repetition.alternating, alternating);
        if turn < 14 {
            assert!(text.contains(&format!("{SCROLL_HINT}{turn} rounds. What you look for")));
        } else {
            assert!(!text.contains(SCROLL_HINT));
        }
    }
    assert_eq!(h.machine.repetition.scrolling.rounds, 0);
    assert_eq!(h.machine.repetition.scrolling.changes, 0);
    assert!(!scroll_round(&mut h, 15, "scroll 400 400 up 0.3").contains(SCROLL_HINT));
    assert_eq!(h.machine.repetition.scrolling.rounds, 1);
}

#[test]
fn firm_scroll_release_requires_consecutive_replies_with_a_scroll() {
    let mut h = firm_scroll_run();
    for turn in 11..=13 {
        refused_scroll_round(&mut h, turn, "scroll 100 100 up\n");
    }
    h.reply(14, "note \"no capacity here\"\n");
    let text = request_text(&h.start_round(15, 15));
    assert!(text.contains("Remembered notes:\n- no capacity here"));
    assert!(text.contains(&format!("{SCROLL_HINT}13 rounds.")));
    let text = refused_scroll_round(&mut h, 15, "scroll 100 100 up\n");
    assert!(text.contains(&format!("{SCROLL_HINT}14 rounds.")));
    assert_eq!(h.machine.repetition.scrolling.blocked_replies, 1);
}

#[test]
fn firm_scroll_refusal_applies_after_a_click_even_if_the_page_changes() {
    for leave in [false, true] {
        let mut h = firm_scroll_run();
        let effects = h.reply(
            11,
            "note \"no price\"\nclick 120 230\nscroll 400 400 up 0.3\n",
        );
        assert_eq!(act_commands(&effects), [11]);
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::Act {
                action: AgentAction::Click { .. },
                ..
            }
        )));
        let mut next = scene();
        if leave {
            next.focused_window_title = Some("Other".into());
        }
        h.change_with_scene(12, h.now, if leave { 0.9 } else { 0.01 }, next.clone());
        assert!(act_commands(&h.result(11, ActionResult::Ok)).is_empty());
        assert!(act_commands(&h.tick(400)).is_empty());
        let text = request_text(&h.round_with_scene(12, 12, next));
        assert!(text.contains("Remembered notes:\n- no price"));
        assert!(text.contains(
            "click 120 230 -> ok\n- scroll 400 400 up 0.3 -> not run, see the notice above"
        ));
        assert!(!text.contains(SCROLL_HINT));
        assert_eq!(h.machine.next_command, 12);
    }
}

#[test]
fn firm_scroll_refusal_leaves_the_next_input_slot_free_and_other_inputs_reset() {
    for command in ["click 120 230", "key ctrl+l", "type \"price\""] {
        let mut h = firm_scroll_run();
        h.machine.settings.mode = TaskMode::Careful;
        let text = scroll_round(&mut h, 11, &format!("scroll 400 400 up 0.3\n{command}"));
        assert!(text.contains("scroll 400 400 up 0.3 -> not run, see the notice above"));
        assert!(!text.contains("command limit"));
        assert!(!text.contains(SCROLL_HINT));
        assert_eq!(h.machine.repetition.scrolling.rounds, 0);
        assert_eq!(h.machine.steps.last().unwrap().result, StepResult::Ok);
    }
}

#[test]
fn firm_scroll_notice_defers_to_find_results_and_only_blocks_when_sent() {
    let mut h = firm_scroll_run();
    for (turn, command) in [
        (11, "key ctrl+f"),
        (12, "type \"capacity\""),
        (13, "key enter"),
        (14, "key esc"),
    ] {
        assert!(!scroll_round(&mut h, turn, command).contains(SCROLL_HINT));
    }
    let text = scroll_round(&mut h, 15, SCROLL_DOWN);
    assert!(text.contains(&format!("{SCROLL_HINT}15 rounds.")));
    assert!(text.contains("A scroll in this reply will not run."));
    refused_scroll_round(&mut h, 16, "scroll 400 400 down 0.15\n");
}

#[test]
fn interrupted_firm_scroll_replies_do_not_count_twice_or_release_early() {
    let mut h = firm_scroll_run();
    for turn in 11..=13 {
        refused_scroll_round(&mut h, turn, "scroll 400 400 up 0.3\n");
    }
    assert!(act_commands(&h.text(14, "scroll 400 400 up 0.3\n")).is_empty());
    interrupt_reply(&mut h, 14);
    let retry = request_text(&h.start_round(15, 15));
    assert_eq!(retry.matches(SCROLL_HINT).count(), 1);
    assert!(retry.contains(&format!("{SCROLL_HINT}13 rounds.")));
    let text = refused_scroll_round(&mut h, 15, "scroll 400 400 up 0.3\n");
    assert!(!text.contains(SCROLL_HINT));
    assert!(!scroll_round(&mut h, 16, SCROLL_UP).contains(SCROLL_HINT));
}

fn look_at_page(h: &mut Harness, turn: u64, scene: SceneState) -> String {
    h.text(turn, "look\n");
    let next = h.round_with_scene(turn + 1, turn + 1, scene);
    assert!(has_start_turn(&next, turn + 1));
    request_text(&next)
}

#[test]
fn returning_to_a_firm_scroll_page_keeps_the_changes_and_starts_at_six() {
    let mut h = firm_scroll_run();
    refused_scroll_round(&mut h, 11, "scroll 400 400 up 0.3\n");
    // The click ends the run before the new title appears.
    assert!(!scroll_round(&mut h, 12, "click 300 400").contains(SCROLL_HINT));
    let mut other = scene();
    other.focused_window_title = Some("Other".into());
    assert!(!look_at_page(&mut h, 13, other).contains(SCROLL_HINT));
    let mut unread = scene();
    unread.focused_window_title = Some("(99+) Window".into());
    let text = look_at_page(&mut h, 14, unread);
    assert!(text.contains(&format!("{SCROLL_HINT}6 rounds without noting anything.")));
    assert_eq!(h.machine.repetition.scrolling.changes, 9);
    assert_eq!(h.machine.repetition.scrolling.blocked_replies, 0);
    for turn in 15..=18 {
        let text = scroll_round(&mut h, turn, SCROLL_DOWN);
        assert!(text.contains(&format!("{SCROLL_HINT}{} rounds", turn - 8)));
        assert_eq!(
            text.contains("A scroll in this reply will not run."),
            turn == 18
        );
    }
    refused_scroll_round(&mut h, 19, "scroll 400 400 down 1\n");
}

#[test]
fn firm_scroll_memory_tracks_the_last_four_distinct_pages_including_ordinary_ones() {
    for others in [3, 4] {
        let mut h = firm_scroll_run();
        for i in 0..others {
            let mut other = scene();
            other.focused_window_title = Some(format!("Other {i}"));
            assert!(!look_at_page(&mut h, 11 + i, other).contains(SCROLL_HINT));
        }
        let text = look_at_page(&mut h, 11 + others, scene());
        assert_eq!(text.contains(SCROLL_HINT), others == 3);
    }

    let mut h = five_scrolls();
    for turn in 6..=9 {
        scroll_round(&mut h, turn, alternating_scroll(turn));
    }
    let mut other = scene();
    other.focused_window_title = Some("Other".into());
    look_at_page(&mut h, 10, other);
    assert!(!look_at_page(&mut h, 11, scene()).contains(SCROLL_HINT));
}

#[test]
fn firm_scroll_memory_distinguishes_windows_and_applications_even_on_retry() {
    let mut h = firm_scroll_run();
    interrupt_reply(&mut h, 11);
    let mut other = scene();
    other.focused_window_key = Some(uuid::Uuid::from_u128(11));
    let retry = h.round_with_scene(12, 12, other);
    assert!(has_start_turn(&retry, 12));
    assert!(!request_text(&retry).contains(SCROLL_HINT));
    let back = scroll_round(&mut h, 12, "scroll 400 400 down 0.3");
    assert!(back.contains(&format!("{SCROLL_HINT}6 rounds")));

    let mut h = firm_scroll_run();
    connect_switch(&mut h, 11, "switch Editor\n", "Editor");
    assert!(!request_text(&h.start_round(12, 1)).contains(SCROLL_HINT));
    connect_switch(&mut h, 12, "switch Mail\n", "Mail");
    let back = request_text(&h.start_round(13, 1));
    assert!(back.contains(&format!("{SCROLL_HINT}6 rounds")));
}

#[test]
fn firm_scroll_memory_is_not_saved_and_is_forgotten_on_a_message_or_resume() {
    for resume in [false, true] {
        let mut h = firm_scroll_run();
        let saved = serde_json::to_value(h.machine.record(h.now)).unwrap();
        let continuation = &saved["continuation"];
        assert!(continuation["repetition"].get("scrolling").is_none());
        assert!(continuation.get("scroll_pages").is_none());
        if resume {
            h.input(Input::Pause);
            h.input(Input::Resume);
        } else {
            h.input(Input::Say {
                text: "Read the prices".into(),
            });
        }
        assert!(!request_text(&h.start_round(12, 12)).contains(SCROLL_HINT));
        let mut other = scene();
        other.focused_window_title = Some("Other".into());
        look_at_page(&mut h, 12, other);
        assert!(!look_at_page(&mut h, 13, scene()).contains(SCROLL_HINT));
        assert!(!scroll_round(&mut h, 14, SCROLL_UP).contains(SCROLL_HINT));
    }
}

#[test]
fn firm_scroll_notice_yields_to_zoom_and_does_not_block_that_reply() {
    let mut h = firm_scroll_run();
    for turn in 11..=14 {
        let text = zoom_reply(&mut h, turn, "zoom 20 20 100 100\n");
        assert_eq!(text.contains(SCROLL_HINT), turn < 14);
        assert_eq!(text.contains(ZOOM_HINT), turn == 14);
    }
    let text = scroll_round(&mut h, 15, "scroll 200 300 up 1");
    assert!(text.contains(&format!("{SCROLL_HINT}11 rounds.")));
}

#[test]
fn firm_scroll_refusal_does_not_hide_done_and_cleanup_refuses_more_scrolls() {
    let mut h = firm_scroll_run();
    let mut more_windows = scene();
    more_windows.window_count = 2;
    let text = look_at_page(&mut h, 11, more_windows.clone());
    assert!(text.contains(&format!("{SCROLL_HINT}10 rounds.")));
    let effects = h.reply(12, "scroll 400 400 up 0.3\ndone \"No price here\"\n");
    assert!(act_commands(&effects).is_empty());
    let text = request_text(&h.round_with_scene(13, 13, more_windows));
    assert!(text.contains(SCROLL_REFUSAL));
    assert!(!text.contains(SCROLL_HINT));
    assert!(h.machine.done_check.cleaning_up());
    assert_eq!(
        h.machine.done_check.shown_answer().unwrap(),
        "No price here"
    );
    assert!(act_commands(&h.reply(13, SCROLL_UP)).is_empty());
    let text = request_text(&h.start_round(14, 14));
    assert!(text.contains("not run: the answer is saved"));
    assert!(!text.contains(SCROLL_HINT));
}
