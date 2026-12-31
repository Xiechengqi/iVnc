use super::*;

const RELOAD: &str = "click 210 120 \"Reload\"";
const SAME: &str = "The screen is exactly the same as before your last ";
const FIRM: &str = "The same screen is back after ";
const REFUSED: &str = "not run: this already brought back the same screen";

fn page(frame: u64) -> Picture {
    screen(frame, false, 0, 0, 0)
}

// An actual reaction, too small for the two large changes in ScreenReturns.
// The settled picture, not this event, tells us whether it lasted.
#[track_caller]
fn blink(h: &mut Harness, turn: u64, line: &str, next: Picture) -> String {
    let id = h.machine.next_command;
    assert_eq!(
        act_commands(&h.reply(turn, &format!("{line}\nlook\n"))),
        [id]
    );
    h.change_with_scene(next.frame, h.now, 0.02, next.scene.clone());
    h.result(id, ActionResult::Ok);
    h.tick(400);
    let effects = h.round_with_picture(turn + 1, next, None);
    assert!(has_start_turn(&effects, turn + 1));
    request_text(&effects)
}

#[track_caller]
fn refused(h: &mut Harness, turn: u64, line: &str) {
    let effects = h.reply(turn, &format!("{line}\nlook\n"));
    assert!(act_commands(&effects).is_empty());
    assert_eq!(
        h.machine.steps.last().unwrap().result,
        StepResult::Rejected(REFUSED.into())
    );
}

#[test]
fn a_blink_does_not_buy_eight_more_reloads() {
    let mut h = browser_task("Read the page", page(1));
    for turn in 1..=4 {
        let text = blink(&mut h, turn, RELOAD, page(turn + 1));
        assert_eq!(
            text.matches(SAME).count(),
            usize::from(matches!(turn, 2 | 3))
        );
        assert_eq!(text.matches(FIRM).count(), usize::from(turn == 4));
        assert!(!text.contains("only painted") && !text.contains(REPEATED_NOTICE));
        if turn == 2 {
            assert!(text.contains("2 tries. Trying again will not help."));
            assert!(text.contains("it cannot be reached from here"));
            assert!(text.contains("open it and name it in your answer"));
            assert!(text.contains("write done now and tell the user what the page says"));
        }
    }
    for (turn, line) in [(5, RELOAD), (6, "key ctrl+r"), (7, "key f5"), (8, RELOAD)] {
        refused(&mut h, turn, line);
        let next = h.round_with_picture(turn + 1, page(turn + 1), None);
        if turn < 8 {
            let text = request_text(&next);
            assert!(text.contains(REFUSED) && text.contains(&format!("{FIRM}{turn} tries")));
        } else {
            assert!(!has_start_turn(&next, turn + 1));
        }
    }
    assert_eq!(h.machine.next_command, 5);
    assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    assert_eq!(
        h.machine.detail.as_deref(),
        Some("the same screen kept coming back after 8 tries")
    );
}

#[test]
fn web_app_retries_explain_unreachable_sites_and_how_to_open_another_site() {
    let mut h = apps_in("Wiki");
    h.input(Input::Start {
        text: "Read".into(),
    });
    h.round_with_picture(
        1,
        page(1),
        Some(Ok(RunningApps {
            window: AppWindow::WebApp {
                chrome: true,
                other_site: r#"start "Search""#.into(),
            },
            current_running: true,
            ..Default::default()
        })),
    );
    let warning = "If the page says the site cannot be reached, it cannot be reached from here, in no other app or browser either.";
    for turn in 1..=4 {
        let text = blink(&mut h, turn, RELOAD, page(turn + 1));
        assert_eq!(text.contains(warning), turn >= 2, "{text}");
        if matches!(turn, 2 | 3) {
            assert!(text.contains(&format!("{SAME}{turn} tries. Trying again will not help.")));
            assert!(text.contains(r#"start "Search" to open it and name it in your answer"#));
            assert!(
                text.contains("Otherwise write done now")
                    && text.contains("use a different control")
            );
        } else if turn == 4 {
            assert!(text.contains(&format!("{FIRM}4 tries.")));
            assert!(text.contains(r#"start "Search" for another site, a different action elsewhere, or done saying what is missing"#));
            assert!(text.contains("reloads and the same address will be skipped"));
        }
        assert!(!text.contains("another site's address"));
    }
    refused(&mut h, 5, "key ctrl+r");
}

#[test]
fn returning_from_the_same_browser_error_resumes_the_web_app_retries() {
    let error = |frame| {
        let mut picture = page(frame);
        picture.scene.focused_window_title = Some("Error".into());
        picture
    };
    let app = || {
        Some(Ok(RunningApps {
            window: AppWindow::WebApp {
                chrome: true,
                other_site: r#"start "Chrome""#.into(),
            },
            current_running: true,
            ..Default::default()
        }))
    };
    let mut h = apps_in("Video");
    h.input(Input::Start {
        text: "Read".into(),
    });
    h.round_with_picture(1, error(1), app());
    blink(&mut h, 1, RELOAD, error(2));
    assert!(blink(&mut h, 2, RELOAD, error(3)).contains(&format!("{SAME}2 tries")));
    connect_switch(&mut h, 3, "start Chrome\n", "Chrome");
    h.round_with_picture(
        4,
        focused_browser_picture(1, NEW_TAB),
        Some(Ok(RunningApps {
            window: AppWindow::Browser,
            current_running: true,
            ..Default::default()
        })),
    );
    assert_eq!(
        typed_text(&h.reply(4, "type \"example.org\\n\"\nlook\n")),
        "example.org"
    );
    assert_return(&h.result(3, ActionResult::Ok));
    let mut browser_error = error(2);
    browser_error.scene.focused_window_title = Some("Error - Google Chrome".into());
    h.change_with_scene(2, h.now, 0.9, browser_error.scene.clone());
    h.result(4, ActionResult::Ok);
    h.tick(400);
    let browser = h.round_with_picture(5, browser_error, None);
    assert!(has_start_turn(&browser, 5) && !request_text(&browser).contains(SAME));
    connect_switch(&mut h, 5, "switch Video\n", "Video");
    let back = request_text(&h.round_with_picture(6, error(4), app()));
    assert!(back.contains(&format!("{SAME}2 tries")), "{back}");
    assert!(back.contains("in no other app or browser either"));
    assert!(!back.contains(REVISIT_NOTICE));
    assert!(blink(&mut h, 6, RELOAD, error(5)).contains(&format!("{SAME}3 tries")));
    assert!(blink(&mut h, 7, RELOAD, error(6)).contains(&format!("{FIRM}4 tries")));
    refused(&mut h, 8, RELOAD);
}

#[test]
fn a_changed_page_or_a_new_session_discards_the_parked_retries() {
    for launched in [false, true] {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Read".into(),
        });
        h.round_with_picture(1, page(1), None);
        blink(&mut h, 1, RELOAD, page(2));
        blink(&mut h, 2, RELOAD, page(3));
        connect_switch(&mut h, 3, "switch Editor\n", "Editor");
        h.start_round(4, 1);
        h.text(4, "start Mail\n");
        h.input(connected(h.machine.run_epoch, "Mail", launched));
        let next = screen(4, false, u32::from(!launched), 0, 0);
        let back = request_text(&h.round_with_picture(5, next.clone(), None));
        assert!(!back.contains(SAME));
        assert!(!blink(&mut h, 5, RELOAD, next).contains(SAME));
    }
}

#[test]
fn recent_error_lines_can_alternate_but_a_new_counter_or_list_is_progress() {
    for variants in [2, 3] {
        let error = |n| screen(n, false, 0, (n % variants) as u8 * 90, 0);
        let mut h = browser_task("Read the page", error(1));
        for turn in 1..=variants + 3 {
            let text = blink(&mut h, turn, RELOAD, error(turn + 1));
            assert_eq!(
                text.contains(SAME),
                turn == variants + 1 || turn == variants + 2
            );
            assert_eq!(text.contains(FIRM), turn == variants + 3);
        }
    }

    let mut h = browser_task("Next", page(1));
    for turn in 1..=10 {
        let next = screen(turn + 1, false, (turn / 5) as u32, 0, turn as u8 * 20);
        let text = blink(&mut h, turn, "click 260 150", next);
        assert!(!text.contains(SAME) && !text.contains(FIRM));
    }
}

#[test]
fn a_checkbox_is_a_real_change_even_if_it_toggles() {
    let mut h = browser_task("Check", page(1));
    for turn in 1..=9 {
        let next = screen(turn + 1, false, 0, 0, if turn % 2 == 1 { 240 } else { 0 });
        let text = blink(&mut h, turn, "click 70 100", next);
        assert!(!text.contains(SAME) && !text.contains(FIRM));
    }
}

#[test]
fn a_blinking_caret_is_ignored_but_a_tiny_mark_elsewhere_resets_the_run() {
    let form = |frame, caret, mark| {
        let image = image::RgbImage::from_fn(320, 192, |x, y| {
            let bar = caret && x == 57 && (81..97).contains(&y);
            let dot = mark && x == 210 && y == 105;
            image::Rgb([if bar || dot { 0 } else { 255 }; 3])
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
            .encode_image(&image)
            .unwrap();
        Picture {
            jpeg: jpeg.into(),
            scene: SceneState {
                text_focus: TextFocus::Text,
                ..scene()
            },
            ..page(frame)
        }
    };
    let mut h = browser_task("Save", form(1, false, false));
    blink(&mut h, 1, "key enter", form(2, true, false));
    assert!(blink(&mut h, 2, "key enter", form(3, false, false)).contains(SAME));
    let text = blink(&mut h, 3, "key enter", form(4, true, true));
    assert!(!text.contains(SAME) && !text.contains(FIRM));
    assert!(!blink(&mut h, 4, "key enter", form(5, true, true)).contains(FIRM));
}

#[test]
fn alternating_a_reload_key_and_a_click_gives_only_one_reminder() {
    let mut h = browser_task("Read it", page(1));
    for (turn, line) in [
        (1, RELOAD),
        (2, "key ctrl+r"),
        (3, RELOAD),
        (4, "key ctrl+r"),
    ] {
        let text = blink(&mut h, turn, line, page(turn + 1));
        assert!(!text.contains(BACK_AND_FORTH_NOTICE) && !text.contains(RETURNED));
        assert_eq!(text.matches(FIRM).count(), usize::from(turn == 4));
    }
    refused(&mut h, 5, "key ctrl+shift+r");
}

#[test]
fn open_counts_once_when_the_same_screen_returns() {
    let mut h = browser_task("Visit", browser_picture(2, GUIDE));
    for turn in 1..=2 {
        let text = blink(
            &mut h,
            turn,
            &format!("open \"example.org/{turn}\""),
            browser_picture(turn + 2, GUIDE),
        );
        assert_eq!(text.contains(&format!("{SAME}2 tries")), turn == 2);
    }
}

#[test]
fn mixed_retries_count_once_and_leave_another_address_and_control_available() {
    let browser = |frame| browser_picture(frame, GUIDE);
    let mut h = browser_task("Visit", browser(2));
    blink(&mut h, 1, "click 120 80", browser(3));
    let text = blink(&mut h, 2, "key ctrl+r", browser(4));
    assert!(text.contains(&format!("{SAME}2 tries")));

    // Automatic focus, type and Enter belong to a single try.
    assert_ctrl_l(&h.reply(3, "type \"https://example.org/page\\n\"\nlook\n"));
    h.result(3, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), "https://example.org/page");
    assert_return(&h.result(4, ActionResult::Ok));
    h.change_with_scene(5, h.now, 0.02, browser(5).scene);
    h.result(5, ActionResult::Ok);
    h.tick(400);
    let text = request_text(&h.round_with_picture(4, browser(5), None));
    assert!(text.contains(&format!("{SAME}3 tries")));

    let text = blink(&mut h, 4, "key enter", browser(6));
    assert!(text.contains(&format!("{FIRM}4 tries")));
    refused(&mut h, 5, "type \"https://example.org/page\"\nkey enter");
    let text = request_text(&h.round_with_picture(6, browser(7), None));
    assert!(text.contains(&format!("{FIRM}5 tries")));
    refused(&mut h, 6, "click 120 80");
    h.round_with_picture(7, browser(8), None);
    assert_ctrl_l(&h.reply(7, "type \"https://another.org/\\n\"\nlook\n"));
    h.result(7, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), "https://another.org/");
    assert_return(&h.result(8, ActionResult::Ok));
    h.change_with_scene(9, h.now, 0.02, browser(9).scene);
    h.result(9, ActionResult::Ok);
    h.tick(400);
    h.round_with_picture(8, browser(9), None);
    assert_eq!(act_commands(&h.text(8, "click 50 90\n")), [10]);
}

#[test]
fn readall_neither_spends_a_try_nor_resets_the_clicks_around_it() {
    for moved_to_top in [false, true] {
        let mut h = browser_task("Read it", page(1));
        blink(&mut h, 1, RELOAD, page(2));
        assert_eq!(h.machine.repetition.same_screen.rounds, 1);
        assert_eq!(act_commands(&h.reply(2, "readall\n")), [2]);
        h.result(
            2,
            ActionResult::Page(PageText::from_copy(&"x".repeat(250), 1)),
        );
        let top = |frame| screen(frame, false, u32::from(moved_to_top), 0, 0);
        let after_read = request_text(&h.round_with_picture(3, top(3), None));
        assert!(!after_read.contains(SAME) && !after_read.contains(FIRM));
        assert_eq!(h.machine.repetition.same_screen.rounds, 1);
        let after_click = blink(&mut h, 3, RELOAD, top(4));
        assert!(after_click.contains(&format!("{SAME}2 tries")));

        assert_eq!(act_commands(&h.reply(4, "readall 2\n")), [4]);
        h.result(4, ActionResult::Page(None));
        let no_text = request_text(&h.round_with_picture(5, top(5), None));
        assert!(no_text.contains(NO_TEXT) && !no_text.contains(SAME));
        assert_eq!(h.machine.repetition.same_screen.rounds, 2);
        assert!(blink(&mut h, 5, RELOAD, top(6)).contains(&format!("{SAME}3 tries")));
        assert!(blink(&mut h, 6, RELOAD, top(7)).contains(&format!("{FIRM}4 tries")));
        refused(&mut h, 7, RELOAD);
    }
}

#[test]
fn waiting_looking_notes_prose_apps_and_copying_do_not_spend_tries() {
    let mut h = Harness::apps();
    h.input(Input::Start {
        text: "Visit".into(),
    });
    h.round_with_picture(1, page(1), None);
    blink(&mut h, 1, RELOAD, page(2));
    h.reply(2, "wait 1000\nlook\n");
    h.tick(1000);
    h.round_with_picture(3, page(3), None);
    h.reply(3, "The site is offline.\n");
    h.round_with_picture(4, page(4), None);
    h.reply(4, "note \"checking\"\napps\n");
    h.input(Input::Listed {
        epoch: h.machine.run_epoch,
        result: Ok("Mail running".into()),
    });
    h.round_with_picture(5, page(5), None);
    for (turn, line) in [(5, "switch Mail\n"), (6, "start Mail\n")] {
        h.reply(turn, line);
        h.input(Input::Retargeted {
            epoch: h.machine.run_epoch,
            result: Ok(None),
        });
        h.round_with_picture(turn + 1, page(turn + 1), None);
    }
    for (turn, line) in [(7, "key ctrl+c"), (8, "scroll 110 80 down")] {
        let text = blink(&mut h, turn, line, page(turn + 1));
        assert!(!text.contains(SAME) && !text.contains(FIRM));
    }
    let text = blink(&mut h, 9, RELOAD, page(10));
    assert!(text.contains(&format!("{SAME}2 tries")));
}

#[test]
fn takeover_correction_and_changing_apps_allow_fresh_attempts() {
    for reset in ["takeover", "correction", "switch"] {
        let mut h = Harness::apps();
        h.input(Input::Start {
            text: "Visit".into(),
        });
        h.round_with_picture(1, page(1), None);
        for turn in 1..=4 {
            blink(&mut h, turn, RELOAD, page(turn + 1));
        }
        match reset {
            "takeover" => {
                h.input(Input::Port(AgentPortEvent::Preempted {
                    lease: LEASE,
                    command: None,
                    escape: false,
                }));
                h.input(Input::Resume);
            }
            "correction" => {
                h.input(Input::Say {
                    text: "Try now".into(),
                });
            }
            _ => connect_switch(&mut h, 5, "switch Editor\n", "Editor"),
        }
        h.round_with_picture(6, page(6), None);
        let text = blink(&mut h, 6, RELOAD, page(7));
        assert!(!text.contains(SAME) && !text.contains(FIRM), "{reset}");
    }
}

#[test]
fn cleanup_blocks_reloads_without_counting_screen_retries() {
    let mut h = browser_task("Read it", browser_picture(1, START_PAGE));
    open_page(&mut h, 1, "click 20 90", GUIDE, false);
    let next = |frame| browser_picture(frame, GUIDE);
    for turn in 2..=5 {
        blink(&mut h, turn, "key ctrl+r", next(turn + 1));
    }
    h.text(6, "done \"Unavailable\"\n");
    let check = request_text(&h.round_with_picture(7, next(7), None));
    assert!(check.contains("Before the user gets this answer"));
    assert!(!check.contains(FIRM));
    assert!(act_commands(&h.reply(7, "key ctrl+r\n")).is_empty());
    let text = request_text(&h.round_with_picture(8, next(8), None));
    assert!(text.contains("not run: the answer is saved"));
    assert!(!text.contains(SAME) && !text.contains(FIRM));
    assert_eq!(h.machine.repetition.same_screen.rounds, 4);
}

#[test]
fn a_saved_retry_only_counts_once_on_the_same_picture_after_restart() {
    for changed in [false, true] {
        let mut h = browser_task("Read it", page(1));
        for turn in 1..=3 {
            blink(&mut h, turn, RELOAD, page(turn + 1));
        }
        h.reply(4, "key f5\nlook\n");
        h.change(5, h.now, false, 0.02);
        h.result(4, ActionResult::Ok);
        let effects = h.tick(400);
        let data = serde_json::to_string(saved(&effects).unwrap()).unwrap();
        let mut record: TaskRecord = serde_json::from_str(&data).unwrap();
        record.restart();
        h.machine = TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0).unwrap();
        h.input(Input::Resume);
        let next = screen(6, false, 0, 0, if changed { 200 } else { 0 });
        let text = request_text(&h.round_with_picture(6, next, None));
        assert_eq!(text.contains(&format!("{FIRM}4 tries")), !changed);
        if !changed {
            refused(&mut h, 5, RELOAD);
        }
    }
}
