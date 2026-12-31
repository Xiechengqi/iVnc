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
            name: Some(name.to_owned()),
            running: true,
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

#[test]
fn open_and_the_local_web_app_share_failed_attempts() {
    let mut h = apps_in("Browser");
    h.input(Input::Start {
        text: "Read".into(),
    });
    h.round_with_picture(
        1,
        page(1, "New Tab"),
        apps("Wiki", "https://zh.wikipedia.org/", true),
    );
    for turn in 1..=2 {
        assert_eq!(
            act_commands(&h.reply(turn, "open \"en.wikipedia.org/wiki/Test\"\n")),
            [turn]
        );
        let result = page(turn + 1, "en.wikipedia.org");
        h.change_with_scene(result.frame, h.now, 0.9, result.scene.clone());
        h.result(
            turn,
            ActionResult::Opened(result.scene.focused_window_key.unwrap()),
        );
        h.tick(400);
        h.round_with_picture(turn + 1, result, None);
    }
    let reason = "not run: wikipedia.org does not answer. Any other site may answer; name it.";
    refused(&mut h, 3, "start Wiki\n", reason);
    h.round_with_picture(4, page(4, "en.wikipedia.org"), None);
    refused(&mut h, 4, "open \"zh.wikipedia.org\"\nreadall\n", reason);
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
    let notice = "x.com does not answer from here (2 tries, also other addresses and apps). It will not be opened again in this task. If another site can have the answer, look it up there now without asking. The answer must name that site and say that x.com could not be reached. Reply done without an answer only when only x.com can have it.";
    assert_eq!(text.matches(notice).count(), 1, "{text}");
    connect_switch(&mut h, 4, "start Browser\n", "Browser");
    h.round_with_picture(5, page(1, "New Tab"), apps("X", "https://x.com", true));
    let reason = "not run: x.com does not answer. Any other site may answer; name it.";
    refused(
        &mut h,
        5,
        "type \"https://x.com/home\\n\"\nkey enter\n",
        reason,
    );
    let next = request_text(&h.round_with_picture(6, page(2, "New Tab"), None));
    assert_eq!(next.matches(reason).count(), 1, "{next}");
    assert_eq!(next.matches(notice).count(), 1, "{next}");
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
            "not run: wikipedia.org does not answer. Any other site may answer; name it.",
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
    let reason = "not run: 127.0.0.1:9000 does not answer. Any other site may answer; name it.";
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
        "not run: example.com.cn does not answer. Any other site may answer; name it.",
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
        assert!(request_text(&next).contains("x.com does not answer from here"));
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

#[test]
fn selecting_the_address_before_typing_cannot_bypass_the_wikipedia_block() {
    let wiki = |turn| Picture {
        scene: SceneState {
            focused_window_title: Some("zh.wikipedia.org - Google Chrome".into()),
            ..scene()
        },
        ..picture(turn)
    };
    let mut h = browser_task("Read", wiki(1));
    for (turn, host) in [(1, "zh"), (2, "zh"), (3, "zh"), (4, "en")] {
        let id = h.machine.next_command;
        let reply = format!("click 400 62 \"地址栏\"\nkey ctrl+a\ntype \"https://{host}.wikipedia.org/wiki/Art?private\"\nkey enter\n");
        assert_eq!(act_commands(&h.reply(turn, &reply)), [id]);
        h.result(id, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [id + 1]);
        h.result(id + 1, ActionResult::Ok);
        let typing = h.tick(120);
        let site = format!("{host}.wikipedia.org");
        if turn <= 2 {
            assert_eq!(
                typed_text(&typing),
                format!("https://{site}/wiki/Art?private")
            );
            assert_eq!(h.machine.activity().unwrap().site.as_ref(), Some(&site));
            assert_return(&h.result(id + 2, ActionResult::Ok));
        } else {
            assert!(act_commands(&typing).is_empty());
            assert_eq!(h.machine.next_command, id + 2);
        }
        let step = h.machine.steps.last().unwrap();
        assert_eq!(step.kind, "type");
        assert_eq!(step.site.as_ref(), Some(&site));
        assert!(!step.text.contains("private"));
        if turn <= 2 {
            assert_eq!(step.result, StepResult::Ok);
            h.result(id + 3, ActionResult::Ok);
        } else {
            assert_eq!(
                step.result,
                StepResult::Rejected(
                    "not run: wikipedia.org does not answer. Any other site may answer; name it."
                        .into()
                )
            );
        }
        assert!(act_commands(&h.tick(400)).is_empty());
        let next = h.round_with_picture(turn + 1, wiki(turn + 1), None);
        assert!(has_start_turn(&next, turn + 1));
        assert_eq!(h.machine.sites.blocked("wikipedia.org"), turn >= 2);
    }
}

#[test]
fn field_edits_preserve_focus_without_identifying_text_or_password_fields_as_addresses() {
    for key in [
        "ctrl+a",
        "ctrl+v",
        "ctrl+c",
        "ctrl+x",
        "ctrl+z",
        "backspace",
        "delete",
        "home",
        "end",
        "left",
        "right",
        "shift+backspace",
        "shift+delete",
        "shift+home",
        "shift+end",
        "shift+left",
        "shift+right",
    ] {
        let mut h = browser_task("Read", browser_picture(1, GUIDE));
        h.reply(
            1,
            &format!("key ctrl+l\nkey {key}\ntype \"example.org\\n\"\n"),
        );
        h.result(1, ActionResult::Ok);
        assert_eq!(act_commands(&h.tick(120)), [2], "{key}");
        h.result(2, ActionResult::Ok);
        assert_eq!(typed_text(&h.tick(120)), "example.org", "{key}");
        assert_eq!(
            h.machine.activity().unwrap().site.as_deref(),
            Some("example.org"),
            "{key}"
        );
        assert_return(&h.result(3, ActionResult::Ok));
    }

    for focus in [TextFocus::Text, TextFocus::Password] {
        let mut p = browser_picture(1, GUIDE);
        p.scene.text_focus = focus;
        let mut h = browser_task("Fill in", p);
        h.text(1, "key ctrl+a\n");
        h.result(1, ActionResult::Ok);
        h.tick(120);
        assert_eq!(
            typed_text(&h.reply(1, "type \"example.org\\n\"\n")),
            "example.org\n"
        );
        assert!(h.machine.activity().unwrap().site.is_none());
        assert!(act_commands(&h.result(2, ActionResult::Ok)).is_empty());
        assert!(h.machine.steps.last().unwrap().site.is_none());
    }
}

#[test]
fn x_still_loading_under_new_tab_stays_blocked_across_looks_and_waits() {
    let mut h = browser_task("Read X", page(1, "New Tab"));
    submit(&mut h, 1, "https://x.com/", "x.com");
    act_and_fetch(&mut h, 2, "key ctrl+t", page(3, "New Tab"));
    assert_ctrl_l(&h.reply(3, "type \"https://x.com/home\"\nkey enter\n"));
    h.result(5, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), "https://x.com/home");
    assert_return(&h.result(6, ActionResult::Ok));
    h.result(7, ActionResult::Ok);
    assert_eq!(fetches(&h.tick(400)), [4]);
    let loading = |frame| chrome_page(frame, true, 255);
    assert!(!has_start_turn(
        &h.round_with_picture(4, loading(4), None),
        4
    ));
    assert_eq!(fetches(&h.loading_for(20)), [4]);
    for (turn, wait) in [(4, 0), (5, 3000), (6, 10000), (7, 10000)] {
        let p = loading(h.machine.latest_frame + 1);
        let text = request_text(&h.round_with_picture(turn, p, None));
        assert!(
            text.contains("x.com does not answer from here (2 tries"),
            "{turn}: {text}"
        );
        assert!(!text.contains("reply wait 10000"));
        if wait == 0 {
            h.reply(turn, "look\n");
        } else {
            refused(
                &mut h,
                turn,
                &format!("wait {wait}\n"),
                "not run: x.com does not answer. Any other site may answer; name it.",
            );
        }
    }
    assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    assert_eq!(h.machine.detail.as_deref(), Some("x.com cannot be reached"));
}

#[test]
fn a_wait_or_reload_after_queued_input_does_not_apply_to_the_old_site() {
    for tail in ["wait 2000", "key ctrl+r"] {
        let mut h = browser_task("Read", page(1, "New Tab"));
        submit(&mut h, 1, "https://zh.wikipedia.org/", "Error");
        submit(&mut h, 2, "https://en.wikipedia.org/", "en.wikipedia.org");
        assert!(h.machine.sites.blocked("wikipedia.org"));
        let actions = h.reply(
            3,
            &format!("type \"https://www.bing.com/search?q=wikipedia.org\"\nkey enter\n{tail}\n"),
        );
        assert_ctrl_l(&actions);
        h.result(7, ActionResult::Ok);
        assert_eq!(
            typed_text(&h.tick(120)),
            "https://www.bing.com/search?q=wikipedia.org"
        );
        assert_return(&h.result(8, ActionResult::Ok));
        h.result(9, ActionResult::Ok);
        assert_eq!(h.machine.sites.blocked_page(), None);
        let actions = h.tick(120);
        if tail.starts_with("wait") {
            assert!(h.machine.round.as_ref().unwrap().wait.is_some());
            assert_eq!(fetches(&h.tick(2000)), [4]);
        } else {
            assert_eq!(act_commands(&actions), [10]);
            h.result(10, ActionResult::Ok);
            assert_eq!(fetches(&h.tick(400)), [4]);
        }
        let text =
            request_text(&h.round_with_picture(4, page(4, "wikipedia.org - Search - Bing"), None));
        assert!(!text.contains(
            "not run: wikipedia.org does not answer. Any other site may answer; name it."
        ));
        assert!(h.machine.sites.blocked("wikipedia.org"));
    }
}

#[test]
fn a_final_answer_after_a_closing_key_restores_the_only_blank_tab() {
    for key in ["ctrl+w", "ctrl+f4", "alt+f4", "ctrl+shift+w", "ctrl+q"] {
        let mut h = browser_task("Read X", strip_picture(1, NEW_TAB, &[6], 1.0));
        let error = strip_picture(2, "x.com - Google Chrome", &[10], 1.0);
        act_and_fetch(&mut h, 1, "key enter", error);
        let picture = h.picture();
        assert!(act_commands(&h.text(2, &format!("key {key}\n"))).is_empty());
        assert!(act_commands(&h.text(2, "wait 100\nlook\ndone \"无法打开 X。\"\n")).is_empty());
        assert_replace_tab(&h.text_done(2, false), 2, 2);
        h.result(2, ActionResult::Ok);
        h.tick(400);
        let next = h.round_with_picture(3, strip_picture(3, NEW_TAB, &[6], 1.0), None);
        assert!(!has_start_turn(&next, 3));
        assert_eq!(h.machine.state, TaskState::Done);
        assert_eq!(h.machine.summary.as_deref(), Some("无法打开 X。"));
        h.assert_picture(&picture);
    }
}

#[test]
fn a_replacement_still_requires_a_final_done_and_a_temporary_tab() {
    for (first, reply) in [
        (START_PAGE, "key ctrl+w\ndone \"wrong\"\n"),
        (NEW_TAB, "key ctrl+w\ndone \"wrong\"\nkey enter\n"),
        (NEW_TAB, "key ctrl+w\ninvalid line\ndone \"wrong\"\n"),
    ] {
        let mut h = browser_task("Read", strip_picture(1, first, &[6], 1.0));
        act_and_fetch(&mut h, 1, "key enter", strip_picture(2, GUIDE, &[10], 1.0));
        assert!(act_commands(&h.reply(2, reply)).is_empty());
        assert!(h.machine.done_check.answer.is_none());
        assert_eq!(h.machine.next_command, 2);
    }
}

#[test]
fn closing_a_started_app_delivers_the_final_answer_even_if_the_port_exits_first() {
    for case in [
        "before result",
        "after result",
        "lost result",
        "lost fetch",
        "lease ended",
    ] {
        let mut h = inside_started_app("Read X", "chrome", "Chrome");
        let before = h.picture();
        assert!(act_commands(&h.text(2, "key ctrl+w\n")).is_empty());
        assert_eq!(act_commands(&h.reply(2, "done \"无法打开 X。\"\n")), [1]);
        match case {
            "after result" | "lost fetch" => {
                h.result(1, ActionResult::Ok);
                if case == "lost fetch" {
                    h.input(Input::AppsChecked {
                        turn: 2,
                        text: Some("无法打开 X。".into()),
                        remaining: vec![],
                    });
                    assert_eq!(fetches(&h.tick(400)), [3]);
                    h.input(Input::Fetch {
                        epoch: h.machine.run_epoch,
                        round: 3,
                        result: Err("connection lost".into()),
                    });
                }
            }
            "lost result" => {
                h.result(1, ActionResult::Unknown);
            }
            _ => {}
        }
        let event = if case == "lease ended" {
            AgentPortEvent::LeaseEnded {
                lease: LEASE,
                reason: LeaseEndReason::Closed,
            }
        } else {
            AgentPortEvent::Closed
        };
        h.input(Input::Port(event));
        assert_eq!(h.machine.state, TaskState::Done, "{case}");
        assert_eq!(h.machine.summary.as_deref(), Some("无法打开 X。"), "{case}");
        assert_eq!(h.machine.steps.last().unwrap().result, StepResult::Ok);
        assert!(h.machine.error.is_none());
        assert!(h.machine.record(h.now).started_apps.is_empty());
        h.assert_picture(&before);
    }
}

#[test]
fn closing_a_started_app_without_an_answer_returns_to_the_list() {
    for reply in ["key alt+f4\n", "key ctrl+q\ndone \"wrong\"\nkey enter\n"] {
        let mut h = inside_started_app("Read X", "chrome", "Chrome");
        assert_eq!(act_commands(&h.reply(2, reply)), [1]);
        h.result(1, ActionResult::Ok);
        h.change_with_scene(3, h.now, 1.0, SceneState::default());
        let effects = h.input(Input::Port(AgentPortEvent::Closed));
        assert!(effects
            .iter()
            .any(|e| matches!(e, Effect::RunningApps { round: 3, .. })));
        assert_eq!(h.machine.state, TaskState::Running);
        assert_eq!(h.machine.target, Target::None);
        assert!(h.machine.lease.is_none());
        assert!(h.machine.record(h.now).started_apps.is_empty());
        let next = h.running_apps(
            3,
            Ok(RunningApps {
                others: vec!["Mail".into()],
                ..Default::default()
            }),
        );
        let text = request_text(&next);
        assert_eq!(text.matches("Chrome was closed.").count(), 1, "{text}");
        assert!(!text.contains("wrong"));
        assert_eq!(request_images(&next).len(), 1);
        let effects = h.reply(3, "switch Mail\n");
        assert!(effects.iter().any(|e| matches!(e, Effect::Retarget { .. })));
        assert_eq!(h.machine.state, TaskState::Running);
    }
}

#[test]
fn only_an_immediate_exit_after_our_own_close_is_expected() {
    for case in [
        "preexisting",
        "click",
        "rejected",
        "delayed",
        "still running",
        "unknown",
    ] {
        let mut h = inside_started_app("Read X", "chrome", "Chrome");
        if case == "preexisting" {
            h.machine.cleanup.inherited = std::mem::take(&mut h.machine.cleanup.started);
        }
        let reply = if case == "click" {
            "click 100 100\n"
        } else {
            "key ctrl+w\n"
        };
        assert_eq!(act_commands(&h.reply(2, reply)), [1]);
        match case {
            "rejected" => {
                h.result(1, ActionResult::Rejected("failed".into()));
            }
            "unknown" => {
                h.result(1, ActionResult::Unknown);
                h.tick(500);
                assert_eq!(h.machine.reason, Some(PauseReason::Error));
                assert!(h.machine.detail.as_ref().unwrap().contains("unknown"));
                continue;
            }
            _ => {
                h.result(1, ActionResult::Ok);
                if case == "delayed" {
                    h.tick(10_000);
                }
                if case == "still running" {
                    h.tick(400);
                    h.start_round(3, 3);
                }
            }
        }
        h.input(Input::Port(AgentPortEvent::Closed));
        assert_eq!(h.machine.error, Some(TaskError::AppClosed), "{case}");
        assert_eq!(h.machine.reason, Some(PauseReason::Error), "{case}");
    }
}

fn weibo_login(frame: u64) -> Picture {
    let mut login = browser_picture(frame, "登录 - 微博 - Google Chrome");
    login.scene.window_count = 2;
    login.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
    login
}

#[test]
fn weibo_back_in_a_new_window_explains_once_and_only_blocks_that_window() {
    let mut results = browser_picture(1, "微\n博 \"首页\" - Google Chrome");
    let mut h = browser_task("Find a post", results.clone());
    let opened = act_and_fetch(&mut h, 1, "click 120 80", weibo_login(2));
    assert!(!request_text(&opened).contains("opened in its own window"));
    let back = act_and_fetch(&mut h, 2, "key alt+left", weibo_login(3));
    let hint = r#"This page opened in its own window, so there is nothing to go back to. key ctrl+w closes it and returns to "微博 \"首页\" - Google Chrome"."#;
    assert_eq!(request_text(&back).matches(hint).count(), 1);
    results.frame = 4;
    results.scene.window_count = 2;
    act_and_fetch(&mut h, 3, "key alt+tab", results.clone());
    results.frame = 5;
    let original = act_and_fetch(&mut h, 4, "key alt+left", results.clone());
    assert!(!request_text(&original).contains(hint));
    let again = act_and_fetch(&mut h, 5, "key alt+tab", weibo_login(6));
    assert!(!request_text(&again).contains(hint));
    refused(
        &mut h,
        6,
        "key alt+left\nkey alt+right\n",
        "not run: this page opened in its own window, so there is nothing to go back to",
    );
    let next = h.round_with_picture(7, weibo_login(7), None);
    assert!(!request_text(&next).contains(hint));
    results.frame = 8;
    results.scene.window_count = 1;
    act_and_fetch(&mut h, 7, "key ctrl+w", results);
    assert!(act_commands(&h.reply(8, "key ctrl+w\n")).is_empty());
}

#[test]
fn a_new_window_needs_a_click_and_no_evidence_of_history() {
    for case in [
        "same count",
        "same focus",
        "unknown",
        "two added",
        "other app",
        "key",
        "title",
        "pixels",
    ] {
        let mut h = browser_task("Find a post", browser_picture(1, START_PAGE));
        let mut p = weibo_login(2);
        match case {
            "same count" => p.scene.window_count = 1,
            "same focus" => p.scene.focused_window_key = scene().focused_window_key,
            "unknown" => p.scene.focused_window_key = None,
            "two added" => p.scene.window_count = 3,
            "other app" => p.scene.focused_window_title = Some("Editor".into()),
            _ => {}
        }
        let input = if case == "key" {
            "key ctrl+n"
        } else {
            "click 120 80"
        };
        act_and_fetch(&mut h, 1, input, p.clone());
        p.frame = 3;
        if case == "title" {
            let mut changed = p.scene.clone();
            changed.focused_window_title = Some(GUIDE.into());
            h.change_with_scene(3, h.now, 0.01, changed);
            p.frame = 4;
        }
        if case == "pixels" {
            p.jpeg = browser_picture(1, GUIDE).jpeg;
        }
        let next = act_and_fetch(&mut h, 2, "key alt+left", p.clone());
        assert!(
            !request_text(&next).contains("nothing to go back to"),
            "{case}"
        );
        p.frame += 1;
        let again = act_and_fetch(&mut h, 3, "key alt+left", p);
        assert!(
            !request_text(&again).contains("nothing to go back to"),
            "{case}"
        );
    }
}

const SEARCH_NOTICE: &str = "Searching by typing words in the address bar does not work here. Type a full search address instead, e.g. https://www.bing.com/search?q=WORDS.";

#[track_caller]
fn start_search(h: &mut Harness, turn: u64, words: &str) -> u64 {
    let id = h.machine.next_command;
    assert_ctrl_l(&h.reply(
        turn,
        &format!("key ctrl+l\ntype \"{words}\"\nkey enter\nlook\n"),
    ));
    assert!(act_commands(&h.result(id, ActionResult::Ok)).is_empty());
    assert!(act_commands(&h.tick(119)).is_empty());
    assert_eq!(typed_text(&h.tick(1)), words);
    assert_return(&h.result(id + 1, ActionResult::Ok));
    id + 2
}

#[test]
fn explicit_address_bar_focus_then_words_and_enter() {
    let mut h = browser_task("Search", page(1, "Guide"));
    let enter = start_search(&mut h, 1, "plain words");
    h.result(enter, ActionResult::Ok);
    // A key starts a watch before the following input or look. Type does not.
    assert!(h.machine.round.as_ref().unwrap().watch.is_some());
    h.tick(120);
    assert_eq!(h.machine.phase, Phase::Settling);
    assert_eq!(fetches(&h.tick(280)), [2]);
    assert_eq!(h.machine.steps_in_quota, 1);
}

#[test]
fn failed_address_bar_search_notice_refusal_and_search_site_failure() {
    let mut h = browser_task("上海中心大厦有多高", page(1, "New Tab"));
    let text = submit(&mut h, 1, "上海中心大厦 高度 层数", "www.google.com");
    assert!(text.contains(SEARCH_NOTICE), "{text}");
    assert!(!h.machine.sites.blocked("google.com"));

    // The second turn is already on the error page. Open a new tab for the retry.
    act_and_fetch(&mut h, 2, "key ctrl+t", page(3, "New Tab"));
    refused(
        &mut h,
        3,
        "type \"上海中心大厦 多少层\"\nkey enter\n",
        &format!("not typed: {SEARCH_NOTICE}"),
    );
    assert_eq!(h.machine.steps.last().unwrap().text, "type 10 characters");
    assert!(has_start_turn(
        &h.round_with_picture(4, page(4, "New Tab"), None),
        4
    ));

    // A different site answering does not rehabilitate the default search engine.
    submit(
        &mut h,
        4,
        "https://www.bing.com/search?q=上海中心大厦",
        "上海中心大厦 - Bing",
    );
    assert!(!h.machine.sites.blocked("bing.com"));
    assert!(h.machine.sites.search_refusal().is_some());
    submit(&mut h, 5, "https://google.com/", "www.google.com");
    assert!(h.machine.sites.blocked("google.com"));
    refused(
        &mut h,
        6,
        "type \"https://www.google.com/search?q=x\\n\"\n",
        "not run: google.com does not answer. Any other site may answer; name it.",
    );
}

#[test]
fn wikipedia_search_still_loading_under_new_tab_teaches_the_lesson_until_results_arrive() {
    let mut h = browser_task("上海中心大厦有多高", page(1, "New Tab"));
    let enter = start_search(&mut h, 1, "上海中心大厦 高度 层数");
    h.result(enter, ActionResult::Ok);
    assert_eq!(fetches(&h.tick(400)), [2]);
    assert!(!has_start_turn(
        &h.round_with_picture(2, chrome_page(2, true, 255), None),
        2
    ));
    assert!(h.machine.sites.search_refusal().is_none());
    assert_eq!(fetches(&h.loading_for(20)), [2]);
    let frame = h.machine.latest_frame + 1;
    let slow = h.round_with_picture(2, chrome_page(frame, true, 255), None);
    let text = request_text(&slow);
    assert!(text.contains(SEARCH_NOTICE), "{text}");

    h.reply(2, "look\n");
    let blank = h.round_with_picture(3, chrome_page(frame + 1, false, 255), None);
    assert!(has_start_turn(&blank, 3));
    assert!(h.machine.sites.search_refusal().is_some());
    h.reply(3, "look\n");
    let late = h.round_with_picture(4, page(frame + 2, "上海中心大厦 - Google Search"), None);
    assert!(has_start_turn(&late, 4));
    assert!(!request_text(&late).contains(SEARCH_NOTICE));
    assert!(h.machine.sites.search_refusal().is_none());
    start_search(&mut h, 4, "上海中心大厦 多少层");
}

#[test]
fn a_new_tab_search_failure_attributes_the_host_when_the_failed_page_shows_it() {
    let mut h = browser_task("Search", page(1, "New Tab"));
    let enter = start_search(&mut h, 1, "plain words");
    h.result(enter, ActionResult::Ok);
    assert_eq!(fetches(&h.tick(400)), [2]);
    assert!(!has_start_turn(
        &h.round_with_picture(2, chrome_page(2, true, 255), None),
        2
    ));
    assert_eq!(fetches(&h.loading_for(20)), [2]);
    let frame = h.machine.latest_frame + 1;
    let slow = h.round_with_picture(2, chrome_page(frame, true, 255), None);
    assert!(request_text(&slow).contains(SEARCH_NOTICE));

    h.reply(2, "look\n");
    let failed = h.round_with_picture(3, page(frame + 1, "www.google.com"), None);
    assert!(has_start_turn(&failed, 3));
    assert!(h.machine.sites.search_refusal().is_some());
    submit(&mut h, 3, "https://google.com/", "www.google.com");
    assert!(h.machine.sites.blocked("google.com"));
}

#[test]
fn only_content_in_the_search_tab_clears_the_lesson() {
    for switch in ["look", "key ctrl+tab", "window"] {
        let mut h = browser_task("Search", page(1, "New Tab"));
        submit(&mut h, 1, "plain words", "www.google.com");
        assert!(h.machine.sites.search_refusal().is_some());
        let mut results = page(3, "Results - Google Search");
        if switch == "key ctrl+tab" {
            act_and_fetch(&mut h, 2, switch, results);
        } else {
            if switch == "window" {
                results.scene.focused_window_key = Some(uuid::Uuid::from_u128(42));
            }
            h.reply(2, "look\n");
            assert!(has_start_turn(&h.round_with_picture(3, results, None), 3));
        }
        assert_eq!(
            h.machine.sites.search_refusal().is_none(),
            switch == "look",
            "{switch}"
        );
    }
}

#[test]
fn search_words_in_a_field_or_unconfirmed_bar_are_never_refused() {
    for focus in [
        TextFocus::Text,
        TextFocus::Password,
        TextFocus::None,
        TextFocus::Unknown,
    ] {
        let mut h = browser_task("Search", page(1, "New Tab"));
        submit(&mut h, 1, "上海中心大厦 高度", "www.google.com");
        let mut field = page(3, "Guide");
        field.scene.text_focus = focus;
        act_and_fetch(&mut h, 2, "key ctrl+tab", field);
        assert!(h.machine.sites.search_refusal().is_some());
        let id = h.machine.next_command;
        assert_eq!(
            typed_text(&h.reply(3, "type \"上海中心大厦 高度\"\nkey enter\n")),
            "上海中心大厦 高度"
        );
        assert_return(&h.result(id, ActionResult::Ok));
    }

    for doubtful in ["http://", "covid-19"] {
        let mut h = browser_task("Search", page(1, "New Tab"));
        submit(&mut h, 1, "plain words", "www.google.com");
        assert_ctrl_l(&h.reply(2, &format!("key ctrl+l\ntype \"{doubtful}\"\n")));
        h.result(4, ActionResult::Ok);
        assert_eq!(typed_text(&h.tick(120)), doubtful);
    }
}

#[test]
fn a_repeat_search_after_explicit_focus_stops_before_typing_or_enter() {
    for focus in ["key ctrl+l", "key ctrl+t", "click 50 14"] {
        let mut h = browser_task("Search", page(1, "New Tab"));
        submit(&mut h, 1, "plain words", "www.google.com");
        assert_eq!(
            act_commands(&h.reply(2, &format!("{focus}\ntype \"other words\"\nkey enter\n"))),
            [4]
        );
        h.result(4, ActionResult::Ok);
        assert!(act_commands(&h.tick(120)).is_empty());
        assert_eq!(h.machine.next_command, 5);
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected(format!("not typed: {SEARCH_NOTICE}"))
        );
    }
}

#[test]
fn a_search_page_with_content_or_a_user_event_clears_the_lesson() {
    let mut h = browser_task("Search", page(1, "New Tab"));
    submit(
        &mut h,
        1,
        "上海中心大厦 高度",
        "上海中心大厦 - Google Search",
    );
    assert!(h.machine.sites.search_refusal().is_none());

    for event in ["message", "resume", "takeover"] {
        let mut h = browser_task("Search", page(1, "New Tab"));
        submit(&mut h, 1, "上海中心大厦 高度", "Error");
        assert!(h.machine.sites.search_refusal().is_some(), "{event}");
        match event {
            "message" => {
                h.input(Input::Say {
                    text: "try again".into(),
                });
            }
            "resume" => {
                h.input(Input::Pause);
                h.input(Input::Resume);
            }
            _ => {
                h.input(Input::Port(AgentPortEvent::Preempted {
                    lease: LEASE,
                    command: None,
                    escape: false,
                }));
            }
        }
        assert!(h.machine.sites.search_refusal().is_none(), "{event}");
    }
}

#[test]
fn the_example_is_not_bing_when_bing_itself_is_blocked() {
    let mut h = browser_task("Search", page(1, "New Tab"));
    submit(&mut h, 1, "https://www.bing.com/search?q=a", "Error");
    submit(&mut h, 2, "https://www.bing.com/search?q=b", "www.bing.com");
    assert!(h.machine.sites.blocked("bing.com"));
    let enter = start_search(&mut h, 3, "上海中心大厦 高度");
    h.result(enter, ActionResult::Ok);
    h.tick(400);
    let text = request_text(&h.round_with_picture(4, page(4, "www.google.com"), None));
    let notice = "Searching by typing words in the address bar does not work here. Type the full address of another search engine instead.";
    assert!(text.lines().any(|line| line == notice), "{text}");
    assert_eq!(h.machine.sites.search_refusal(), Some(notice));
}

fn blocked_site_on_blank_tab() -> Harness {
    let mut h = browser_task("Read", page(1, "New Tab"));
    submit(&mut h, 1, "https://zh.wikipedia.org/", "Error");
    submit(&mut h, 2, "https://zh.wikipedia.org/", "zh.wikipedia.org");
    assert!(h.machine.sites.blocked("wikipedia.org"));
    act_and_fetch(&mut h, 3, "key ctrl+t", page(4, "New Tab"));
    h
}

#[track_caller]
fn preparation_refusal(h: &mut Harness, turn: u64, typed: &str, reason: &str) {
    let escape = h.machine.next_command;
    let click = if turn % 2 == 0 {
        "click 50 10"
    } else {
        "click 50 40 \"search box\""
    };
    let reply = format!("key escape\n{click}\nkey ctrl+a\ntype \"{typed}\\n\"\n");
    assert_eq!(act_commands(&h.reply(turn, &reply)), [escape]);
    h.result(escape, ActionResult::Ok);
    assert_eq!(act_commands(&h.tick(400)), [escape + 1]);
    h.result(escape + 1, ActionResult::Ok);
    assert_eq!(act_commands(&h.tick(400)), [escape + 2]);
    h.result(escape + 2, ActionResult::Ok);
    let effects = h.tick(400);
    assert!(act_commands(&effects).is_empty());
    assert_eq!(
        h.machine.steps.last().unwrap().result,
        StepResult::Rejected(reason.into())
    );
}

#[test]
fn neutral_preparation_commands_do_not_reset_unreachable_rounds() {
    let mut h = blocked_site_on_blank_tab();
    let reason = "not run: wikipedia.org does not answer. Any other site may answer; name it.";
    for turn in 4..=6 {
        preparation_refusal(&mut h, turn, "https://zh.wikipedia.org/wiki/A", reason);
        if turn < 6 {
            h.round_with_picture(turn + 1, page(turn + 2, "New Tab"), None);
        }
    }
    assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    assert_eq!(
        h.machine.detail.as_deref(),
        Some("wikipedia.org cannot be reached")
    );
}

#[test]
fn a_real_page_click_between_refusals_restarts_unreachable_rounds() {
    let mut h = blocked_site_on_blank_tab();
    let reason = "not run: wikipedia.org does not answer. Any other site may answer; name it.";
    preparation_refusal(&mut h, 4, "https://zh.wikipedia.org/wiki/A", reason);
    h.round_with_picture(5, page(5, "New Tab"), None);

    let click = h.machine.next_command;
    assert_eq!(act_commands(&h.reply(5, "click 50 40\n")), [click]);
    h.result(click, ActionResult::Ok);
    assert_eq!(fetches(&h.tick(400)), [6]);
    h.round_with_picture(6, page(6, "New Tab"), None);
    assert!(h.machine.idle_rounds.is_none());

    for turn in 6..=8 {
        preparation_refusal(&mut h, turn, "https://zh.wikipedia.org/wiki/B", reason);
        if turn == 7 {
            assert_eq!(h.machine.reason, None);
        }
        if turn < 8 {
            h.round_with_picture(turn + 1, page(turn + 2, "New Tab"), None);
        }
    }
    assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
}

#[test]
fn refused_address_bar_searches_count_as_unreachable_rounds() {
    let mut h = browser_task("Search", page(1, "New Tab"));
    submit(&mut h, 1, "plain words", "www.google.com");
    assert!(h.machine.sites.search_refusal().is_some());
    act_and_fetch(&mut h, 2, "key ctrl+t", page(3, "New Tab"));
    let reason = &format!("not typed: {SEARCH_NOTICE}");
    for turn in 3..=5 {
        preparation_refusal(&mut h, turn, "other words", reason);
        if turn < 5 {
            h.round_with_picture(turn + 1, page(turn + 2, "New Tab"), None);
        }
    }
    assert_eq!(h.machine.reason, Some(PauseReason::Stuck));
    assert_eq!(
        h.machine.detail.as_deref(),
        Some("searching in the address bar does not work here")
    );
}

#[track_caller]
fn type_after_page_box_click(h: &mut Harness, turn: u64, text: &str) {
    let click = h.machine.next_command;
    let reply = format!("click 50 40 \"address bar\"\ntype \"{text}\"\nkey enter\n");
    assert_eq!(act_commands(&h.reply(turn, &reply)), [click]);
    h.result(click, ActionResult::Ok);
    assert_ctrl_l(&h.tick(120));
    h.result(click + 1, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), text);
    assert_return(&h.result(click + 2, ActionResult::Ok));
    h.result(click + 3, ActionResult::Ok);
}

#[track_caller]
fn slow_loading_prompt(h: &mut Harness, turn: u64) -> String {
    let frame = h.machine.latest_frame + 1;
    let loading = chrome_page(frame, true, 255);
    assert!(!has_start_turn(
        &h.round_with_picture(turn, loading, None),
        turn
    ));
    assert_eq!(h.machine.phase, Phase::Loading);
    assert_eq!(fetches(&h.loading_for(20)), [turn]);
    let frame = h.machine.latest_frame;
    let loading = chrome_page(frame, true, 255);
    let prompt = h.round_with_picture(turn, loading, None);
    assert!(has_start_turn(&prompt, turn));
    request_text(&prompt)
}

#[test]
fn live_page_box_sequence_redirects_bing_and_counts_one_failure_before_it_opens() {
    let mut h = browser_task("上海中心大厦有多高", page(1, "New Tab"));
    type_after_page_box_click(&mut h, 1, "上海中心大厦 高度 楼层");
    assert_eq!(fetches(&h.tick(400)), [2]);
    let search_prompt = slow_loading_prompt(&mut h, 2);
    assert!(search_prompt.contains(SEARCH_NOTICE), "{search_prompt}");

    let address = "https://www.bing.com/search?q=上海中心大厦高度";
    type_after_page_box_click(&mut h, 2, address);
    assert_eq!(fetches(&h.tick(400)), [3]);
    let address_prompt = slow_loading_prompt(&mut h, 3);
    assert!(
        address_prompt.contains("The page has been loading for 20 seconds"),
        "{address_prompt}"
    );
    assert!(!h.machine.sites.blocked("bing.com"));

    let reason = &format!("not typed: {SEARCH_NOTICE}");
    preparation_refusal(&mut h, 3, "上海中心大厦 多少层", reason);
    assert!(!h.machine.sites.blocked("bing.com"));
    let frame = h.machine.latest_frame + 1;
    let still_loading = chrome_page(frame, true, 255);
    let next = h.round_with_picture(4, still_loading, None);
    assert!(has_start_turn(&next, 4));
    let text = request_text(&next);
    assert!(text.contains("The page has been loading for"), "{text}");
    assert!(
        !text.contains("bing.com does not answer from here (2 tries"),
        "{text}"
    );
    assert!(!h.machine.sites.blocked("bing.com"));

    let frame = h.machine.latest_frame + 1;
    let opened = page(frame, "上海中心大厦 - Bing");
    h.change_with_scene(opened.frame, h.now, 0.9, opened.scene.clone());
    assert_eq!(fetches(&h.tick(80)), [4]);
    let content = h.round_with_picture(4, opened, None);
    assert!(has_start_turn(&content, 5));
    assert!(!request_text(&content).contains("bing.com does not answer from here"));
    assert!(!h.machine.sites.blocked("bing.com"));
}

#[test]
fn escape_and_scroll_after_ctrl_l_keep_the_bar_focus_for_a_blocked_type() {
    let mut h = blocked_site_on_blank_tab();
    let focus = h.machine.next_command;
    assert_eq!(act_commands(&h.reply(4, "key ctrl+l\n")), [focus]);
    h.result(focus, ActionResult::Ok);
    assert_eq!(fetches(&h.tick(400)), [5]);
    h.round_with_picture(5, page(5, "New Tab"), None);

    let escape = h.machine.next_command;
    assert_eq!(
        act_commands(&h.reply(5, "key escape\nscroll 100 100 down 1\nlook\n")),
        [escape]
    );
    h.result(escape, ActionResult::Ok);
    assert_eq!(act_commands(&h.tick(400)), [escape + 1]);
    h.result(escape + 1, ActionResult::Ok);
    assert_eq!(fetches(&h.tick(400)), [6]);
    h.round_with_picture(6, page(6, "New Tab"), None);

    refused(
        &mut h,
        6,
        "type \"https://zh.wikipedia.org/wiki/A\\n\"\n",
        "not run: wikipedia.org does not answer. Any other site may answer; name it.",
    );
}

fn type_in_bar(h: &mut Harness, address: &str) {
    h.machine.sites.acted(
        &Command::Type {
            text: address.into(),
        },
        sites::host(address).as_deref(),
        false,
        false,
        true,
    );
}

#[test]
fn ctrl_l_enter_with_a_blocked_leftover_is_refused() {
    let mut h = blocked_site_on_blank_tab();
    type_in_bar(&mut h, "https://zh.wikipedia.org/wiki/A");
    let focus = h.machine.next_command;
    assert_eq!(
        act_commands(&h.reply(4, "key ctrl+l\nkey enter\n")),
        [focus]
    );
    h.result(focus, ActionResult::Ok);
    assert!(act_commands(&h.tick(400)).is_empty());
    assert_eq!(
        h.machine.steps.last().unwrap().result,
        StepResult::Rejected(
            "not run: wikipedia.org does not answer. Any other site may answer; name it.".into()
        )
    );
}

fn blocked_site_on_error_tab() -> Harness {
    let mut h = browser_task("Read", page(1, "New Tab"));
    submit(&mut h, 1, "https://zh.wikipedia.org/", "Error");
    submit(&mut h, 2, "https://zh.wikipedia.org/", "zh.wikipedia.org");
    assert_eq!(h.machine.sites.blocked_page(), Some("wikipedia.org"));
    h
}

#[test]
fn ctrl_l_enter_with_a_good_leftover_opens_it() {
    let mut h = blocked_site_on_error_tab();
    type_in_bar(&mut h, "https://example.org/");
    let focus = h.machine.next_command;
    assert_eq!(
        act_commands(&h.reply(3, "key ctrl+l\nkey enter\n")),
        [focus]
    );
    h.result(focus, ActionResult::Ok);
    assert_eq!(act_commands(&h.tick(400)), [focus + 1]);
    h.result(focus + 1, ActionResult::Ok);
    assert!(h.machine.sites.known_page());
}

#[test]
fn ctrl_l_enter_after_a_tab_change_does_not_use_the_old_leftover() {
    let mut h = blocked_site_on_blank_tab();
    type_in_bar(&mut h, "https://zh.wikipedia.org/wiki/A");
    act_and_fetch(&mut h, 4, "key ctrl+t", page(5, "New Tab"));
    let focus = h.machine.next_command;
    assert_eq!(
        act_commands(&h.reply(5, "key ctrl+l\nkey enter\n")),
        [focus]
    );
    h.result(focus, ActionResult::Ok);
    assert_eq!(act_commands(&h.tick(400)), [focus + 1]);
    h.result(focus + 1, ActionResult::Ok);
}

#[test]
fn ctrl_l_enter_on_a_blocked_page_is_refused() {
    let mut h = blocked_site_on_error_tab();
    let focus = h.machine.next_command;
    assert_eq!(
        act_commands(&h.reply(3, "key ctrl+l\nkey enter\n")),
        [focus]
    );
    h.result(focus, ActionResult::Ok);
    assert!(act_commands(&h.tick(400)).is_empty());
    assert_eq!(
        h.machine.steps.last().unwrap().result,
        StepResult::Rejected(
            "not run: wikipedia.org does not answer. Any other site may answer; name it.".into()
        )
    );
}
