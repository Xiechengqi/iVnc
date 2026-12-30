use super::*;

fn apps(name: &str, url: &str, browser: bool) -> Option<Result<RunningApps, String>> {
    Some(Ok(RunningApps {
        window: if browser {
            AppWindow::Browser
        } else {
            AppWindow::WebApp {
                chrome: true,
                other_site: "start Browser".into(),
            }
        },
        web_apps: vec![WebApp {
            id: name.to_lowercase(),
            name: Some(name.to_lowercase()),
            site: web_app_site(url).unwrap(),
        }],
        current_running: true,
        ..Default::default()
    }))
}

fn blank_app(name: &str, url: &str) -> (Harness, SceneState) {
    let mut h = apps_in(name);
    h.input(Input::Start {
        text: "Read".into(),
    });
    let blank = SceneState {
        blank: true,
        focused_window_title: Some(name.into()),
        ..scene()
    };
    h.round_with_scene_apps(1, 1, blank.clone(), apps(name, url, false));
    h.reply(1, "wait 12000\nlook\n");
    h.tick(12_000);
    let text = request_text(&h.round_with_scene(2, 2, blank.clone()));
    assert!(text.contains("still blank after 12 s"), "{text}");
    (h, blank)
}

fn page(frame: u64, tab: &str) -> Picture {
    let mut picture = chrome_page(frame, false, 20);
    picture.scene.focused_window_title = Some(format!("{tab} - Google Chrome"));
    picture
}

#[track_caller]
fn submit(h: &mut Harness, turn: u64, address: &str, tab: &str) -> String {
    let id = h.machine.next_command;
    assert_ctrl_l(&h.reply(turn, &format!("type \"{address}\\n\"\nlook\n")));
    h.result(id, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), address);
    assert_return(&h.result(id + 1, ActionResult::Ok));
    let result = page(turn + 1, tab);
    h.change_with_scene(result.frame, h.now, 0.9, result.scene.clone());
    h.result(id + 2, ActionResult::Ok);
    h.tick(400);
    let effects = h.round_with_picture(turn + 1, result, None);
    assert!(has_start_turn(&effects, turn + 1));
    request_text(&effects)
}

#[track_caller]
fn refused(h: &mut Harness, turn: u64, reply: &str, reason: &str) {
    let before = h.machine.next_command;
    let effects = h.reply(turn, reply);
    assert!(act_commands(&effects).is_empty(), "{reply}");
    assert!(!effects.iter().any(|e| matches!(
        e,
        Effect::Retarget { .. } | Effect::Keep { .. } | Effect::Close { .. }
    )));
    assert_eq!(h.machine.next_command, before);
    assert_eq!(
        h.machine.steps.last().unwrap().result,
        StepResult::Rejected(reason.into()),
        "{reply}"
    );
}

#[test]
fn x_blank_twice_then_browser_and_app_retries_pause_in_seven_rounds() {
    let (mut h, blank) = blank_app("X", "https://www.x.com/home");
    assert_eq!(act_commands(&h.reply(2, "key ctrl+r\n")), [1]);
    h.result(1, ActionResult::Ok);
    h.tick(400);
    h.round_with_scene(3, 3, blank.clone());
    h.reply(3, "wait 12000\nlook\n");
    h.tick(12_000);
    let text = request_text(&h.round_with_scene(4, 4, blank));
    assert!(text.contains("x.com does not answer from here (2 tries, also other addresses and apps). It will not be opened again in this task. Use another site and name it, or reply done and say that x.com cannot be reached."), "{text}");
    connect_switch(&mut h, 4, "start Browser\n", "Browser");
    h.round_with_picture(5, page(1, "New Tab"), apps("X", "https://x.com", true));
    let reason = "not run: x.com does not answer";
    refused(
        &mut h,
        5,
        "type \"https://x.com/home\\n\"\nkey enter\n",
        reason,
    );
    let next = request_text(&h.round_with_picture(6, page(2, "New Tab"), None));
    assert!(next.contains(reason) && next.contains("2 tries"));
    refused(&mut h, 6, "switch X\n", reason);
    h.round_with_picture(7, page(3, "New Tab"), None);
    refused(&mut h, 7, "start x\n", reason);
    assert_eq!(h.machine.next_turn - 1, 7);
    assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    assert_eq!(
        h.machine.view(h.now).detail.as_deref(),
        Some("x.com cannot be reached")
    );
    h.input(Input::Resume);
    h.round_with_picture(8, page(4, "New Tab"), None);
    assert_ctrl_l(&h.reply(8, "type \"x.com\\n\"\n"));
}

#[test]
fn wikipedia_app_and_browser_share_failures_across_bing_results_in_seven_rounds() {
    let (mut h, _) = blank_app("Wiki", "https://zh.wikipedia.org/");
    connect_switch(&mut h, 2, "start Browser\n", "Browser");
    h.round_with_picture(
        3,
        page(1, "New Tab"),
        apps("Wiki", "https://zh.wikipedia.org", true),
    );
    let text = submit(
        &mut h,
        3,
        "https://zh.wikipedia.org/wiki/Art",
        "zh.wikipedia.org",
    );
    assert!(
        text.contains("wikipedia.org does not answer from here (2 tries"),
        "{text}"
    );
    let results = "wikipedia.org - Search - Bing";
    submit(
        &mut h,
        4,
        "https://bing.com/search?q=zh.wikipedia.org",
        results,
    );
    assert!(h.machine.sites.blocked_page().is_none());
    for (turn, host) in [(5, "zh"), (6, "en"), (7, "zh.m")] {
        refused(
            &mut h,
            turn,
            &format!("type \"https://{host}.wikipedia.org/wiki/Art\"\nkey enter\n"),
            "not run: wikipedia.org does not answer",
        );
        if turn < 7 {
            h.round_with_picture(turn + 1, page(turn + 1, results), None);
        }
    }
    assert_eq!(h.machine.next_turn - 1, 7);
    assert_eq!(
        h.machine.detail.as_deref(),
        Some("wikipedia.org cannot be reached")
    );
}

#[test]
fn youtube_answer_in_four_rounds_is_delivered_after_two_refusals() {
    let mut h = Harness {
        machine: TaskMachine::for_target(1, TaskSettings::default(), Target::None, true, 0),
        now: Instant::now(),
    };
    h.input(Input::Start {
        text: "Find a video".into(),
    });
    h.input(Input::Acquire {
        epoch: 1,
        result: AcquireInput::Unavailable("No application is selected yet.".into()),
    });
    h.running_apps(1, Ok(RunningApps::default()));
    h.text(1, "start YouTube\n");
    h.input(Input::AppStarted {
        id: "youtube".into(),
        generation: "new".into(),
    });
    h.input(connected(h.machine.run_epoch, "YouTube", false));
    h.round_with_apps(2, 1, apps("YouTube", "https://youtube.com", false));
    h.reply(2, "click 120 80\nlook\n");
    h.result(1, ActionResult::Ok);
    h.tick(400);
    h.start_round(3, 2);
    h.reply(3, "look\n");
    h.start_round(4, 3);
    let picture = h.machine.last_picture.clone().unwrap();
    h.reply(4, "done “视频不可用。\"\n");
    h.input(Input::AppsChecked {
        turn: 4,
        text: Some("视频不可用。".into()),
        remaining: vec![RemainingApp {
            label: "\"YouTube\"".into(),
            close_by: "YouTube".into(),
        }],
    });
    let check = request_text(&h.start_round(5, 4));
    assert!(check.contains("Reply close \"YouTube\" now"));
    let reason = "not run: the answer is saved. Reply close \"YouTube\".";
    refused(&mut h, 5, "click 210 120 \"Reload\"\nlook\n", reason);
    assert!(request_text(&h.start_round(6, 5)).contains(reason));
    refused(
        &mut h,
        6,
        "type \"https://youtube.com\\n\"\nkey ctrl+t\n",
        reason,
    );
    assert_eq!(h.machine.next_turn - 1, 6);
    assert_eq!(h.machine.state, TaskState::Done);
    assert_eq!(h.machine.summary.as_deref(), Some("视频不可用。"));
    assert!(h.machine.record(h.now).started_apps.contains_key("youtube"));
    h.assert_picture(&picture);
}

#[test]
fn registrable_domains_and_local_ports() {
    for (url, expected) in [
        (
            "https://WWW.ZH.m.Wikipedia.ORG:8443/wiki/A",
            "wikipedia.org",
        ),
        ("https://a.news.example.com.cn/article", "example.com.cn"),
        ("https://b.example.co.uk/", "example.co.uk"),
        ("http://one.example.cn/", "example.cn"),
        ("http://127.0.0.1:80/", "127.0.0.1:80"),
        ("127.0.0.1:8080", "127.0.0.1:8080"),
        ("http://[::1]:9123/", "[::1]:9123"),
        ("https://intranet:444/path", "intranet:444"),
        ("http://intranet/", "intranet"),
    ] {
        assert_eq!(web_app_site(url).as_deref(), Some(expected), "{url}");
    }
    for phrase in [
        "site:wikipedia.org article",
        "3.14",
        "who owns x.com?",
        "foo@example.org",
    ] {
        assert_eq!(web_app_site(phrase), None);
    }
}

#[test]
fn one_error_per_submission_or_reload_and_ip_ports_stay_separate() {
    let mut h = browser_task("Read", page(1, "New Tab"));
    submit(&mut h, 1, "http://127.0.0.1:9000", "127.0.0.1");
    h.reply(2, "look\n");
    h.round_with_picture(3, page(3, "127.0.0.1"), None);
    assert_eq!(h.machine.sites.blocked_page(), None);
    let next = act_and_fetch(&mut h, 3, "key f5", page(4, "503 Service Unavailable"));
    assert!(request_text(&next).contains("127.0.0.1:9000 does not answer from here (2 tries"));
    let reason = "not run: 127.0.0.1:9000 does not answer";
    refused(&mut h, 4, "key ctrl+shift+r\n", reason);
    h.round_with_picture(5, page(5, "503 Service Unavailable"), None);
    refused(&mut h, 5, "wait 1001\nlook\n", reason);
    h.round_with_picture(6, page(6, "503 Service Unavailable"), None);
    h.reply(6, "wait 1000\nlook\n");
    assert_eq!(fetches(&h.tick(1000)), [7]);
    h.round_with_picture(7, page(7, "503 Service Unavailable"), None);
    submit(&mut h, 7, "http://127.0.0.1:9001", "Other app");
    assert!(h.machine.sites.blocked("127.0.0.1:9000"));
    assert_eq!(h.machine.sites.blocked_page(), None);
}

#[test]
fn a_reload_click_counts_only_on_an_error_and_stays_available() {
    let mut h = browser_task("Read", page(1, "New Tab"));
    submit(&mut h, 1, "https://www.example.com.cn", "Privacy error");
    let next = act_and_fetch(
        &mut h,
        2,
        "click 210 120 \"Reload\"",
        page(3, "www.example.com.cn"),
    );
    assert!(request_text(&next).contains("example.com.cn does not answer from here (2 tries"));
    refused(
        &mut h,
        3,
        "type \"help.example.com.cn\\n\"\n",
        "not run: example.com.cn does not answer",
    );
    h.round_with_picture(4, page(4, "www.example.com.cn"), None);
    act_and_fetch(
        &mut h,
        4,
        "click 210 120 \"Reload\"",
        page(5, "Example home"),
    );
    assert!(!h.machine.sites.blocked("example.com.cn"));
    submit(&mut h, 5, "https://help.example.com.cn/", "Error");
    assert_eq!(h.machine.sites.blocked_page(), None);
}

#[test]
fn text_in_a_field_and_a_search_phrase_are_not_submissions_of_the_failed_site() {
    let mut h = browser_task("Read", page(1, "New Tab"));
    submit(&mut h, 1, "https://zh.wikipedia.org/", "Error");
    submit(&mut h, 2, "https://en.wikipedia.org/", "en.wikipedia.org");
    assert!(h.machine.sites.blocked("wikipedia.org"));
    act_and_fetch(&mut h, 3, "key ctrl+t", page(4, "New Tab"));
    submit(
        &mut h,
        4,
        "find wikipedia.org news",
        "wikipedia.org news - Bing",
    );
    h.reply(5, "look\n");
    h.round_with_picture(6, focused_browser_picture(6, "Search - Chromium"), None);
    assert_eq!(
        typed_text(&h.reply(6, "type \"https://wikipedia.org/\"\n")),
        "https://wikipedia.org/"
    );
    assert!(h.machine.sites.blocked("wikipedia.org"));
    assert_eq!(h.machine.sites.blocked_page(), None);
}

#[test]
fn bare_host_without_a_navigation_is_not_a_failure_and_a_user_message_resets_failures() {
    let mut h = browser_task("Read", page(1, "x.com"));
    act_and_fetch(
        &mut h,
        1,
        "click 120 120 \"Something else\"",
        page(2, "x.com"),
    );
    act_and_fetch(&mut h, 2, "key ctrl+r", page(3, "x.com"));
    assert_eq!(h.machine.sites.blocked_page(), None);
    act_and_fetch(&mut h, 3, "key ctrl+r", page(4, "x.com"));
    assert!(h.machine.sites.blocked("x.com"));
    h.input(Input::Say {
        text: "Try again".into(),
    });
    assert!(!h.machine.sites.blocked("x.com"));
}

#[test]
fn readall_is_never_automatic_on_a_blocked_site() {
    let mut h = browser_task("Read", page(1, "x.com"));
    for turn in 1..=2 {
        act_and_fetch(&mut h, turn, "key ctrl+r", page(turn + 1, "x.com"));
    }
    assert_eq!(h.machine.sites.blocked_page(), Some("x.com"));
    for turn in 3..=7 {
        let next = act_and_fetch(&mut h, turn, SCROLL_DOWN, page(turn + 1, "x.com"));
        assert!(has_start_turn(&next, turn + 1) && act_commands(&next).is_empty());
        assert!(request_text(&next).contains("x.com does not answer"));
    }
    assert!(h.machine.read_attempts.is_empty());
}

#[test]
fn only_cleanup_is_admitted_and_an_allowed_action_resets_the_counter() {
    let reason = "not run: the answer is saved. Reply close \"Editor\".";
    for line in [
        "key ctrl+l",
        "key ctrl+t",
        "key ctrl+r",
        "key f5",
        "type \"example.org\\n\"",
        "start Editor",
        "switch Mail",
        "skill Test",
        "scroll 50 50 down 1",
        "readall",
        "keep 0 0 100 100 \"picture\"",
        "wait 2001",
        "ask Again?",
        "click 100 100",
        "apps",
        "zoom 0 0 50 50",
    ] {
        let mut h = app_cleanup_round(&["Editor"], "done \"Saved\"\n", scene());
        refused(&mut h, 2, &format!("{line}\nlook\n"), reason);
        assert!(
            request_text(&h.start_round(3, 3)).contains(reason),
            "{line}"
        );
        h.reply(3, "wait 2000\nlook\n");
        h.tick(2000);
        h.start_round(4, 4);
        refused(&mut h, 4, "key ctrl+t\n", reason);
        assert!(has_start_turn(&h.start_round(5, 5), 5));
        h.reply(5, "done \"Updated\"\n");
        assert_eq!(h.machine.summary.as_deref(), Some("Updated"));
    }
    let mut h = app_cleanup_round(&["Editor"], "done \"Saved\"\n", scene());
    h.reply(2, "readall\n");
    assert!(request_text(&h.start_round(3, 3)).contains(reason));
    h.reply(3, "readall\n");
    assert_eq!(h.machine.summary.as_deref(), Some("Saved"));
}

#[test]
fn a_close_can_open_an_unsaved_changes_dialog_but_a_different_page_cannot() {
    let mut h = Harness::new(TaskSettings::default());
    h.start_task();
    request_cleanup(&mut h);
    h.start_round(2, 2);
    let dialog = SceneState {
        focused_window_title: Some("Save changes to draft?".into()),
        focused_window_key: Some(uuid::Uuid::from_u128(11)),
        window_count: 2,
        ..scene()
    };
    assert_eq!(act_commands(&h.reply(2, "key ctrl+w\n")), [2]);
    h.result(2, ActionResult::Ok);
    h.tick(400);
    h.round_with_scene(3, 3, dialog.clone());
    assert_eq!(act_commands(&h.reply(3, "key tab\n")), [3]);
    h.result(3, ActionResult::Ok);
    h.tick(400);
    h.round_with_scene(4, 4, dialog);
    assert_eq!(act_commands(&h.reply(4, "click 100 100 \"Cancel\"\n")), [4]);
    h.result(4, ActionResult::Ok);
    h.tick(400);
    h.start_round(5, 5);
    assert!(act_commands(&h.reply(5, "click 100 100 \"Reload\"\n")).is_empty());
    h.start_round(6, 6);
    h.reply(6, "done\n");
    // The dialog changed the windows. As before, done rechecks the result.
    assert!(request_text(&h.start_round(7, 7)).contains(PLAIN_CLEANUP));
    h.reply(7, "done\n");
    assert_eq!(h.machine.summary.as_deref(), Some("30"));
}

#[test]
fn only_eight_failed_sites_survive_and_takeover_clears_them() {
    let mut h = browser_task("Read", page(1, "New Tab"));
    for i in 1..=9 {
        let domain = format!("example{i}.org");
        submit(&mut h, i, &format!("https://www.{domain}/"), &domain);
    }
    submit(&mut h, 10, "https://example1.org/", "Error");
    assert!(!h.machine.sites.blocked("example1.org"));
    submit(&mut h, 11, "https://example9.org/", "Error");
    assert!(h.machine.sites.blocked("example9.org"));
    h.input(Input::Port(AgentPortEvent::Preempted {
        lease: LEASE,
        command: None,
        escape: false,
    }));
    assert_eq!(h.machine.reason, Some(PauseReason::Takeover));
    assert!(!h.machine.sites.blocked("example9.org"));
}

#[test]
fn an_address_requires_submission_and_must_end_on_an_error() {
    let mut h = browser_task("Read", page(1, "New Tab"));
    assert_ctrl_l(&h.reply(1, "type \"https://docs.example.test/page\"\nlook\n"));
    h.result(1, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), "https://docs.example.test/page");
    h.result(2, ActionResult::Ok);
    h.tick(400);
    h.round_with_picture(2, page(2, "docs.example.test"), None);
    act_and_fetch(&mut h, 2, "key enter", page(3, "docs.example.test"));
    assert!(!h.machine.sites.blocked("example.test"));
    // A full address is a loading title, even after a reload.
    act_and_fetch(
        &mut h,
        3,
        "key ctrl+r",
        page(4, "https://docs.example.test/page"),
    );
    assert!(!h.machine.sites.blocked("example.test"));
    h.reply(4, "look\n");
    h.round_with_picture(5, page(5, "docs.example.test"), None);
    assert!(h.machine.sites.blocked("example.test"));
}

#[test]
fn a_kept_app_is_no_longer_a_cleanup_switch_target() {
    let mut h = inside_started_app("Open Parcel Desk", "pd", "Parcel Desk");
    h.text(2, "done \"saved\"\n");
    h.input(Input::AppsChecked {
        turn: 2,
        text: Some("saved".into()),
        remaining: vec![RemainingApp {
            label: "\"Parcel Desk\" (pd)".into(),
            close_by: "Parcel Desk".into(),
        }],
    });
    h.start_round(3, 3);
    h.reply(3, "close pd\n");
    h.start_round(4, 4);
    refused(
        &mut h,
        4,
        "switch Parcel Desk\n",
        "not run: the answer is saved. Finish cleanup or reply done.",
    );
    h.start_round(5, 5);
    h.reply(5, "done\n");
    assert_eq!(h.machine.summary.as_deref(), Some("saved"));
    assert!(h.machine.record(h.now).started_apps.contains_key("pd"));
}

#[test]
fn a_form_error_can_be_repaired_until_the_answer_is_confirmed() {
    for confirm_by_close in [true, false] {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        let first = h.reply(1, "click 500 300 \"Submit\"\ndone \"sent\"\n");
        assert_eq!(act_commands(&first), [1]);
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let error = SceneState {
            focused_window_title: Some("Form error — email required".into()),
            text_focus: TextFocus::Text,
            ..scene()
        };
        let check = request_text(&h.round_with_scene(2, 2, error));
        assert!(check.contains("Check the result in this new picture first."));
        assert!(h.machine.done_check.cleaning_up());
        assert!(!h.machine.done_check.cleanup_only());
        let repair = h.reply(
            2,
            "type \"me@example.org\"\nkey enter\ndone \"sent after repair\"\n",
        );
        assert_eq!(typed_text(&repair), "me@example.org");
        assert_return(&h.result(2, ActionResult::Ok));
        h.result(3, ActionResult::Ok);
        h.tick(400);
        let sent = SceneState {
            focused_window_title: Some("Message sent".into()),
            ..scene()
        };
        let check = request_text(&h.round_with_scene(3, 3, sent.clone()));
        assert!(
            check.contains("Check the result in this new picture first."),
            "{check}"
        );
        assert!(!h.machine.done_check.cleanup_only());
        let turn = if confirm_by_close {
            assert_eq!(act_commands(&h.reply(3, "key ctrl+w\n")), [4]);
            h.result(4, ActionResult::Ok);
            h.tick(400);
            h.start_round(4, 4);
            4
        } else {
            assert_eq!(
                act_commands(&h.reply(3, "click 100 100 \"Details\"\nlook\n")),
                [4]
            );
            h.result(4, ActionResult::Ok);
            h.tick(400);
            h.round_with_scene(4, 4, sent.clone());
            h.reply(4, "done \"sent after repair\"\n");
            h.round_with_scene(5, 5, sent);
            5
        };
        assert!(h.machine.done_check.cleanup_only());
        let reason = "not run: the answer is saved. Finish cleanup or reply done.";
        refused(&mut h, turn, "key ctrl+t\n", reason);
        h.start_round(turn + 1, turn + 1);
        refused(&mut h, turn + 1, "type \"again\"\n", reason);
        assert_eq!(h.machine.summary.as_deref(), Some("sent after repair"));
    }
}

#[test]
fn a_tentative_answer_does_not_restrict_notes_questions_or_launches() {
    let mut h = Harness::apps();
    h.start_task();
    request_cleanup(&mut h);
    h.start_round(2, 2);
    for turn in 2..=3 {
        h.reply(turn, &format!("note \"Check {turn}\"\n"));
        h.start_round(turn + 1, turn + 1);
    }
    assert_eq!(h.machine.done_check.progress.missed, 0);
    assert!(h.machine.may_launch());
    connect_switch(&mut h, 4, "start Editor\n", "Editor");
    h.start_round(5, 1);
    h.reply(5, "ask \"Which address?\"\n");
    assert_eq!(h.machine.reason, Some(PauseReason::Question));
}

#[test]
fn checking_a_tentative_answer_preserves_the_normal_keep_and_readall_feedback() {
    let mut h = Harness::new(TaskSettings::default());
    h.start_task();
    request_cleanup(&mut h);
    h.start_round(2, 2);
    assert_eq!(act_commands(&h.reply(2, "readall\n")), [2]);
    h.result(2, ActionResult::Rejected("no text".into()));
    h.tick(400);
    let text = request_text(&h.start_round(3, 3));
    assert!(!text.contains("the answer is saved"), "{text}");
    let effects = h.reply(3, "keep 0 0 100 100 \"error message\"\nlook\n");
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::Keep { turn: 3, .. })));
    h.input(Input::Kept {
        turn: 3,
        result: Ok(Kept::default()),
    });
    let text = request_text(&h.start_round(4, 4));
    assert!(text.contains("kept as picture 1"), "{text}");
    assert_eq!(h.machine.done_check.progress.missed, 0);
}

#[test]
fn a_close_after_other_input_does_not_confirm_a_tentative_answer() {
    let mut h = Harness::new(TaskSettings::default());
    h.start_task();
    request_cleanup(&mut h);
    h.start_round(2, 2);
    assert_eq!(act_commands(&h.reply(2, "key enter\nkey ctrl+w\n")), [2]);
    h.result(2, ActionResult::Ok);
    assert_eq!(act_commands(&h.tick(120)), [3]);
    h.result(3, ActionResult::Ok);
    h.tick(400);
    h.start_round(3, 3);
    assert!(!h.machine.done_check.cleanup_only());
    assert_eq!(
        typed_text(&h.reply(3, "type \"correction\"\n")),
        "correction"
    );
}

#[test]
fn notes_and_refused_non_input_lines_leave_a_later_close_in_the_reply() {
    let reason = "not run: the answer is saved. Reply close \"YouTube\".";
    for prefix in [
        "note \"Video watched\"",
        "keep 0 0 100 100 \"picture\"",
        "skill Test",
        "apps",
        "zoom 0 0 50 50",
        "wait 2001",
    ] {
        let mut h = app_cleanup_round(&["YouTube"], "done \"Saved\"\n", scene());
        assert!(!h.machine.may_launch());
        let effects = h.reply(2, &format!("{prefix}\nclose \"YouTube\"\n"));
        assert!(!effects
            .iter()
            .any(|e| matches!(e, Effect::Keep { .. } | Effect::List { .. })));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::Close { name, .. } if name == "YouTube")),
            "{prefix}"
        );
        if prefix.starts_with("note") {
            assert_eq!(h.machine.context.history.notes(), ["Video watched"]);
        } else {
            assert_eq!(
                h.machine.steps.last().unwrap().result,
                StepResult::Rejected(reason.into()),
                "{prefix}"
            );
        }
        h.input(Input::Closed {
            epoch: h.machine.run_epoch,
            result: Ok("YouTube".into()),
        });
        assert_eq!(h.machine.summary.as_deref(), Some("Saved"));
        assert!(h.machine.record(h.now).started_apps.is_empty());
    }
}

#[test]
fn notes_do_not_count_as_cleanup_and_refused_input_stops_the_batch() {
    for first in [
        "note \"First\"",
        "note \"First\"\nkeep 0 0 100 100 \"poster\"\nskill Video",
        "key ctrl+t",
        "start Mail",
        "switch Mail",
        "ask More?",
        "readall",
    ] {
        let mut h = app_cleanup_round(&["Editor"], "done \"Saved\"\n", scene());
        let reply = if first.starts_with("note") {
            format!("{first}\n")
        } else {
            format!("{first}\nclose Editor\n")
        };
        let effects = h.reply(2, &reply);
        assert!(!effects.iter().any(|e| matches!(
            e,
            Effect::Close { .. } | Effect::Retarget { .. } | Effect::Act { .. }
        )));
        assert_eq!(h.machine.done_check.progress.missed, 1, "{first}");
        h.start_round(3, 3);
        h.reply(3, "note \"Second\"\n");
        assert_eq!(h.machine.summary.as_deref(), Some("Saved"));
        assert!(h.machine.record(h.now).started_apps.contains_key("Editor"));
    }
}

#[test]
fn confirmed_cleanup_can_close_the_extra_browser_but_cannot_quit_the_users_web_app() {
    for key in [
        "alt+f4",
        "ctrl+shift+w",
        "ctrl+f4",
        "ctrl+w",
        "ctrl+q",
        "ctrl+shift+q",
    ] {
        let mut h = apps_in("Wiki");
        h.start_task_with_apps(apps("Wiki", "https://wikipedia.org/", false));
        assert_eq!(act_commands(&h.reply(1, "key ctrl+t\nlook\n")), [1]);
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let extra = SceneState {
            focused_window_title: Some(GUIDE.into()),
            focused_window_key: Some(uuid::Uuid::from_u128(11)),
            window_count: 2,
            ..scene()
        };
        h.round_with_scene(2, 2, extra.clone());
        h.reply(2, "done \"Saved\"\n");
        h.round_with_scene(3, 3, extra);
        assert!(h.machine.done_check.cleanup_only());
        let actions = h.reply(3, &format!("key {key}\n"));
        if key.ends_with('q') {
            assert!(act_commands(&actions).is_empty());
            assert!(
                matches!(&h.machine.steps.last().unwrap().result, StepResult::Rejected(s) if s.contains("user's window")),
                "{key}"
            );
        } else {
            assert_eq!(act_commands(&actions), [2], "{key}");
        }
    }
}
