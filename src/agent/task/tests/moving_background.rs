use super::*;

const MENU: &str = r#"click 829 282 "特别展览""#;
const BOOK: &str = r#"click 640 641 "参观预约""#;
const VISIT: &str = r#"click 697 116 "到访""#;
const OTHER_BOOK: &str = r#"click 829 398 "参观预约""#;

#[derive(Debug, PartialEq)]
enum Check {
    Pixels,
    Surroundings,
    Window,
}

#[track_caller]
fn check(effects: &[Effect]) -> Check {
    for effect in effects {
        if let Effect::Act {
            action:
                AgentAction::Click {
                    allow_line_change,
                    confirmed_window,
                    ..
                },
            focus,
            ..
        } = effect
        {
            if let Some(window) = confirmed_window {
                assert!(focus.is_some());
                assert_eq!(window, &ClickWindow::from(&scene()));
                return Check::Window;
            }
            return if *allow_line_change {
                Check::Surroundings
            } else {
                Check::Pixels
            };
        }
    }
    panic!("missing click");
}

fn after_stale(clicks: &[&str]) -> Harness {
    let mut h = Harness::apps();
    h.start_task();
    for (turn, click) in (1..).zip(clicks) {
        let effects = h.reply(turn, click);
        assert_eq!(check(&effects), Check::Pixels, "{turn}: {click}");
        h.result(act_commands(&effects)[0], ActionResult::Stale);
        h.tick(80);
        h.start_round(turn + 1, turn + 1);
    }
    h
}

#[test]
fn two_matches_survive_a_stale_click_on_another_target() {
    let mut h = after_stale(&[BOOK, VISIT, BOOK]);
    let retry = h.reply(4, r#"click 650 636 "参观 预约""#);
    assert_eq!(check(&retry), Check::Window);
    assert!(!allows_line_change(&retry));

    let mut h = after_stale(&[BOOK, VISIT, BOOK]);
    assert_eq!(check(&h.reply(4, "click 640 641")), Check::Pixels);
}

#[test]
fn four_refusals_at_any_targets_reduce_the_required_matches_to_one() {
    // The two booking links have the same label, but are far apart.
    let mut h = after_stale(&[BOOK, VISIT, OTHER_BOOK]);
    assert_eq!(check(&h.reply(4, BOOK)), Check::Pixels);

    for (next, expected) in [
        (BOOK, Check::Window),
        (VISIT, Check::Window),
        (r#"click 640 641 "到访""#, Check::Pixels),
        ("click 640 641 参观预约", Check::Pixels),
        ("click 640 641", Check::Pixels),
        (MENU, Check::Pixels),
    ] {
        let mut h = after_stale(&[BOOK, VISIT, OTHER_BOOK, "click 200 200"]);
        assert_eq!(check(&h.reply(5, next)), expected, "{next}");
    }

    let mut h = after_stale(&[BOOK, VISIT]);
    stale_click(&mut h, 3, OTHER_BOOK, false);
    h.start_round(4, 3);
    stale_click(&mut h, 4, MENU, false);
    h.start_round(5, 4);
    assert_eq!(check(&h.reply(5, BOOK)), Check::Pixels);
}

#[test]
fn only_the_eight_most_recent_refusals_can_match() {
    let clicks = [
        BOOK,
        VISIT,
        OTHER_BOOK,
        MENU,
        "click 100 100",
        "click 200 200",
        "click 300 300",
        "click 400 400",
        "click 500 500",
    ];
    let mut h = after_stale(&clicks[..8]);
    assert_eq!(check(&h.reply(9, BOOK)), Check::Window);
    let mut h = after_stale(&clicks);
    assert_eq!(check(&h.reply(10, BOOK)), Check::Pixels);
}

#[test]
fn a_forced_click_that_ran_remembers_motion_only_on_this_page() {
    for changed in [false, true] {
        let mut h = after_stale(&[BOOK, VISIT, BOOK]);
        assert_eq!(check(&h.reply(4, BOOK)), Check::Window);
        h.result(4, ActionResult::Ok);
        h.tick(400);
        h.start_round(5, 5);
        // Even the earlier refusal of Visit was cleared by the delivered click.
        assert_eq!(check(&h.reply(5, VISIT)), Check::Pixels);
        h.result(5, ActionResult::Ok);
        h.tick(400);
        let mut page = scene();
        if changed {
            page.focused_window_title = Some("Opening hours".into());
        }
        h.round_with_scene(6, 6, page.clone());
        stale_click(&mut h, 6, MENU, false);
        h.round_with_scene(7, 7, page);
        assert_eq!(
            check(&h.reply(7, MENU)),
            if changed {
                Check::Pixels
            } else {
                Check::Window
            }
        );
    }
}

#[test]
fn a_late_acknowledgement_cannot_mark_another_page_as_moving() {
    let mut h = after_stale(&[BOOK, BOOK]);
    assert_eq!(check(&h.reply(3, BOOK)), Check::Window);
    let page = SceneState {
        focused_window_title: Some("Booking".into()),
        ..scene()
    };
    h.change_with_scene(4, h.now, 0.01, page.clone());
    h.result(3, ActionResult::Ok);
    h.tick(400);
    h.round_with_scene(4, 4, page.clone());
    stale_click(&mut h, 4, MENU, false);
    h.round_with_scene(5, 5, page);
    assert_eq!(check(&h.reply(5, MENU)), Check::Pixels);
}

#[test]
fn a_failed_window_check_does_not_confirm_motion() {
    let mut h = after_stale(&[BOOK, BOOK]);
    assert_eq!(check(&h.reply(3, BOOK)), Check::Window);
    h.result(3, ActionResult::Stale);
    h.tick(80);
    h.start_round(4, 4);
    stale_click(&mut h, 4, VISIT, false);
    h.start_round(5, 5);
    assert_eq!(check(&h.reply(5, VISIT)), Check::Pixels);
}

#[test]
fn three_new_pictures_confirm_the_same_quoted_target_once() {
    let mut h = after_stale(&[
        r#"click 709 262 "  特别 展览 A  ""#,
        "click 840 285 “特别展览　a”",
    ]);
    let click = r#"click 829 282 "特别\t展览a""#;
    assert_eq!(check(&h.reply(3, click)), Check::Window);
    h.result(3, ActionResult::Ok);
    h.tick(400);
    h.start_round(4, 4);
    assert_eq!(h.machine.repetition.ineffective_clicks, 1);
    assert_eq!(h.machine.repetition.same_screen.rounds, 1);
    assert_eq!(check(&h.reply(4, click)), Check::Pixels);
    h.result(4, ActionResult::Ok);
    h.tick(400);
    let next = h.start_round(5, 5);
    assert!(request_text(&next).contains("Your last 2 clicks changed nothing."));
    assert_eq!(
        check(&h.reply(5, r#"click 200 200 "特别展览a""#)),
        Check::Pixels
    );
}

#[test]
fn all_three_labels_must_be_quoted_nonempty_and_equal() {
    for other in [
        "click 829 282",
        "click 829 282 特别展览",
        r#"click 829 282 "常设展览""#,
        r#"click 829 282 """#,
        r#"click 829 282 " \t ""#,
    ] {
        for [first, second, third] in [
            [other, MENU, MENU],
            [MENU, other, MENU],
            [MENU, MENU, other],
        ] {
            let mut h = after_stale(&[first, second]);
            assert_eq!(
                check(&h.reply(3, third)),
                Check::Surroundings,
                "{first}, {second}, {third}"
            );
        }
    }
    for empty in [
        "click 829 282",
        r#"click 829 282 "  ""#,
        "click 829 282 特别展览",
    ] {
        let mut h = after_stale(&[empty, empty]);
        assert_eq!(check(&h.reply(3, empty)), Check::Surroundings);
    }
    // Two names can look identical in the shortened command history.
    let prefix = "展".repeat(120);
    let a = format!(r#"click 829 282 "{prefix}A""#);
    let b = format!(r#"click 829 282 "{prefix}B""#);
    let mut h = after_stale(&[&a, &a]);
    assert_eq!(check(&h.reply(3, &b)), Check::Surroundings);
}

#[test]
fn more_replies_to_the_same_or_an_older_picture_do_not_confirm_a_target() {
    for (second, third) in [(1, 2), (2, 2), (2, 1), (4, 3)] {
        let mut h = Harness::apps();
        h.start_task();
        stale_click(&mut h, 1, MENU, false);
        h.start_round(2, second);
        stale_click(&mut h, 2, MENU, false);
        h.start_round(3, third);
        assert_eq!(check(&h.reply(3, MENU)), Check::Surroundings);
    }
}

#[test]
fn the_same_label_without_a_focused_window_only_relaxes_the_line_check() {
    let mut h = Harness::apps();
    h.input(Input::Start {
        text: "Visit".into(),
    });
    let unfocused = SceneState {
        focused_window_key: None,
        ..scene()
    };
    for turn in 1..=3 {
        h.round_with_scene(turn, turn, unfocused.clone());
        if turn < 3 {
            stale_click(&mut h, turn, MENU, false);
        }
    }
    assert_eq!(check(&h.reply(3, MENU)), Check::Surroundings);
}

#[test]
fn a_success_cannot_take_the_place_of_either_stale_result() {
    for success in [1, 2] {
        let mut h = Harness::apps();
        h.start_task();
        for turn in 1..=2 {
            if turn == success {
                act_and_fetch(&mut h, turn, MENU, picture(turn + 1));
            } else {
                stale_click(&mut h, turn, MENU, false);
                h.start_round(turn + 1, turn + 1);
            }
        }
        assert_eq!(check(&h.reply(3, MENU)), Check::Pixels);
    }
}

#[test]
fn only_nearby_unmodified_single_left_clicks_qualify() {
    for option in ["ctrl", "double", "triple", "right", "middle"] {
        let other = format!("{MENU} {option}");
        for [first, second, third] in [
            [other.as_str(), MENU, MENU],
            [MENU, &other, MENU],
            [MENU, MENU, &other],
        ] {
            let mut h = after_stale(&[first, second]);
            assert_eq!(check(&h.reply(3, third)), Check::Pixels, "{option}");
        }
    }
    for other in [r#"click 708 282 "特别展览""#, r#"click 829 303 "特别展览""#] {
        let mut h = after_stale(&[MENU, other]);
        assert_eq!(check(&h.reply(3, MENU)), Check::Pixels);
    }
}

#[test]
fn a_temporary_change_of_page_window_or_focus_breaks_confirmation() {
    for (change, expected) in [
        ("title", Check::Pixels),
        ("window", Check::Pixels),
        ("dialog", Check::Surroundings),
        ("text focus", Check::Surroundings),
    ] {
        let mut h = after_stale(&[MENU, MENU]);
        let mut different = scene();
        match change {
            "title" => different.focused_window_title = Some("Next page".into()),
            "window" => different.focused_window_key = Some(uuid::Uuid::from_u128(11)),
            "dialog" => different.window_count += 1,
            _ => different.text_focus = TextFocus::Text,
        }
        h.change_with_scene(4, h.now, 0.001, different);
        h.change_with_scene(5, h.now, 0.001, scene());
        assert_eq!(check(&h.reply(3, MENU)), expected, "{change}");
    }
}

#[test]
fn an_intervening_command_follows_the_ordinary_stale_click_rules() {
    for line in ["key Escape", "move 820 280"] {
        let mut h = after_stale(&[MENU, MENU]);
        act_and_fetch(&mut h, 3, line, picture(4));
        assert_eq!(check(&h.reply(4, MENU)), Check::Window, "{line}");
    }
    let mut h = after_stale(&[MENU, MENU]);
    h.reply(3, "look");
    h.start_round(4, 4);
    assert_eq!(check(&h.reply(4, MENU)), Check::Window);

    // Even a distant success ends the run, but leaves the old line retry intact.
    let mut h = after_stale(&[MENU, MENU]);
    act_and_fetch(&mut h, 3, "click 200 200", picture(4));
    assert_eq!(check(&h.reply(4, MENU)), Check::Surroundings);

    let mut h = after_stale(&[MENU, MENU]);
    act_and_fetch(&mut h, 3, "scroll 200 200 down 1", picture(4));
    assert_eq!(check(&h.reply(4, MENU)), Check::Pixels);
}

#[test]
fn a_cleanup_click_cannot_use_or_supply_confirmation() {
    let mut h = after_stale(&[MENU, MENU]);
    h.machine.done_check.next_command_at_check = h.machine.next_command;
    assert_eq!(check(&h.reply(3, MENU)), Check::Surroundings);
    let mut h = after_stale(&[MENU]);
    h.machine.done_check.next_command_at_check = h.machine.next_command;
    stale_click(&mut h, 2, MENU, false);
    h.machine.done_check.next_command_at_check = 0;
    h.start_round(3, 3);
    assert_eq!(check(&h.reply(3, MENU)), Check::Surroundings);
}

#[test]
fn confirmation_cannot_override_a_painted_button_or_a_repeated_screen() {
    let page = |frame| browser_picture(frame, "Window");
    for painted in [true, false] {
        let (mut h, turn, reason) = if painted {
            (painted_page(), 2, "picture_button")
        } else {
            let mut h = browser_task("Export", page(2));
            for turn in 1..=4 {
                act_and_fetch(&mut h, turn, "click 120 80", page(turn + 2));
            }
            assert!(h.machine.repetition.same_screen.firm());
            (h, 5, "not run: this already brought back the same screen")
        };
        // Outside the blocked spot, still within ClickPoint::near of the button.
        for n in turn..turn + 2 {
            stale_click(&mut h, n, r#"click 80 80 "Export""#, false);
            h.round_with_picture(n + 1, page(n + 2), None);
        }
        let effects = h.reply(turn + 2, r#"click 120 80 "Export""#);
        assert!(act_commands(&effects).is_empty());
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected(reason.into())
        );
    }
}
