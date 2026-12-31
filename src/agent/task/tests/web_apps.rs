use super::*;

const BROWSER: &str = r#"start "Work Browser""#;
const BLANK: &str = "The page is still blank after ";
const GENERAL: &str = "The picture has not changed";

fn web_app() -> AppWindow {
    AppWindow::WebApp {
        chrome: true,
        other_site: BROWSER.into(),
    }
}

fn running(window: AppWindow) -> Option<Result<RunningApps, String>> {
    Some(Ok(RunningApps {
        window,
        current_running: true,
        ..Default::default()
    }))
}

#[test]
fn switching_or_starting_a_web_app_needs_no_extra_instructions() {
    for (command, launched) in [("switch Wiki\n", false), ("start Wiki\n", true)] {
        let mut h = Harness::apps();
        assert!(!request_text(&h.start_task()).contains("no address bar"));
        h.text(1, command);
        h.input(connected(h.machine.run_epoch, "Wiki", launched));
        let first = request_text(&h.round_with_apps(2, 1, running(web_app())));
        assert!(first.contains(r#"Now operating "Wiki""#), "{first}");
        assert!(!first.contains("only its own site") && !first.contains(BROWSER));
        h.reply(2, "look\n");
        let next = request_text(&h.round_with_apps(3, 2, running(web_app())));
        assert!(!next.contains("no address bar") && !next.contains(BROWSER));

        connect_switch(&mut h, 3, "switch Mail\n", "Mail");
        let other = request_text(&h.round_with_apps(4, 1, Some(Err("store failed".into()))));
        assert!(!other.contains("no address bar"));
        assert_eq!(act_commands(&h.reply(4, "key ctrl+l\n")), [1]);
    }
}

#[test]
fn web_app_shortcuts_stop_the_batch_before_typing() {
    let refusal = r#"No address bar in this window. Use open "https://example.org"."#;
    for key in ["ctrl+l", "alt+d", "F6"] {
        let mut h = apps_in("Wiki");
        h.start_task_with_apps(running(web_app()));
        let batch = format!("key {key}\ntype \"example.org\"\nkey enter\n");
        let result = h.reply(1, &batch);
        assert!(act_commands(&result).is_empty());
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected(refusal.into())
        );
        let text = request_text(&h.round_with_apps(2, 2, Some(Err("store failed".into()))));
        assert!(text.contains(refusal), "{text}");
        assert!(act_commands(&h.text(2, "key ctrl+l\n")).is_empty());
        assert!(act_commands(&h.text(2, "type \"example.org\"\n")).is_empty());
        assert_eq!(h.machine.next_command, 1);

        for window in [AppWindow::Browser, AppWindow::Other] {
            let mut h = Harness::apps();
            h.start_task_with_apps(running(window));
            assert_eq!(act_commands(&h.reply(1, &batch)), [1]);
        }
    }
}

#[test]
fn webkit_refers_to_the_browser_for_other_sites() {
    let mut h = waiting(
        AppWindow::WebApp {
            chrome: false,
            other_site: BROWSER.into(),
        },
        scene(),
    );
    assert!(act_commands(&h.reply(1, "key ctrl+l\n")).is_empty());
    assert_eq!(
        h.machine.steps.last().unwrap().result,
        StepResult::Rejected(format!("No address bar here. For other sites, {BROWSER}."))
    );
}

#[test]
fn a_browser_title_allows_automatic_ctrl_l_even_with_one_window() {
    let mut h = waiting(web_app(), browser_picture(1, GUIDE).scene);
    assert_ctrl_l(&h.reply(1, "type \"example.org\"\n"));
    for uncertain in [
        SceneState {
            window_count: 2,
            ..scene()
        },
        SceneState {
            focused_window_title: None,
            ..scene()
        },
    ] {
        let mut h = waiting(web_app(), uncertain);
        assert_ctrl_l(&h.reply(1, "key ctrl+l\n"));
    }
    let mut h = waiting(web_app(), scene());
    assert_eq!(
        typed_text(&h.reply(1, "type \"example.org\"\n")),
        "example.org"
    );
}

#[test]
fn ctrl_t_opens_a_normal_browser_window_in_the_web_app() {
    let open = || {
        let mut h = waiting(web_app(), scene());
        let actions = h.reply(1, "key ctrl+t\nlook\n");
        assert!(actions.iter().any(|effect| matches!(effect,
            Effect::Act { action: AgentAction::Key { keysyms }, .. }
                if keysyms.as_slice() == [CTRL_L, LOWER_T])));
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let mut browser = browser_picture(2, GUIDE);
        browser.scene.window_count = 2;
        browser.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
        assert!(has_start_turn(
            &h.round_with_picture(2, browser, running(web_app())),
            2
        ));
        h
    };
    for key in ["ctrl+l", "ctrl+t", "F6", "alt+d", "ctrl+w"] {
        assert_eq!(
            act_commands(&open().reply(2, &format!("key {key}\n"))),
            [2],
            "{key}"
        );
    }
    let mut h = open();
    assert_ctrl_l(&h.reply(2, "type \"https://example.org/path\\n\"\n"));
    h.result(2, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), "https://example.org/path");
    assert_return(&h.result(3, ActionResult::Ok));
}

#[test]
fn shortcuts_in_shipped_skills_are_allowed_in_a_web_app() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("market/apps");
    let mut checked = BTreeSet::new();
    for entry in walkdir::WalkDir::new(root).min_depth(4).max_depth(4) {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_name() != "SKILL.md" || !path.ancestors().nth(2).unwrap().ends_with("skills")
        {
            continue;
        }
        let text = std::fs::read_to_string(path).unwrap().to_ascii_lowercase();
        for key in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '+') {
            if !matches!(
                key.split_once('+'),
                Some(("ctrl" | "control" | "alt" | "shift" | "super", _))
            ) && !key
                .strip_prefix('f')
                .is_some_and(|n| n.parse::<u8>().is_ok())
            {
                continue;
            }
            let mut h = waiting(web_app(), scene());
            assert_eq!(
                act_commands(&h.reply(1, &format!("key {key}\n"))),
                [1],
                "{path:?} {key}"
            );
            checked.insert(key.to_owned());
        }
    }
    assert!(!checked.is_empty(), "no shortcuts found in shipped skills");
}

fn waiting(window: AppWindow, scene: SceneState) -> Harness {
    let mut h = Harness::apps();
    h.input(Input::Start {
        text: "Read".into(),
    });
    h.round_with_scene_apps(1, 1, scene, running(window));
    h
}

fn list_site(h: &mut Harness, name: &str, url: &str, running: bool) -> WebApp {
    let id = name.to_lowercase();
    h.machine.listed_apps.push(ListedApp {
        id: id.clone(),
        label: format!("{name:?}"),
        state: if running { "running" } else { "stopped" },
    });
    WebApp {
        id,
        name: Some(name.into()),
        site: web_app_site(url).unwrap(),
        running,
    }
}

#[test]
fn open_before_selection_names_only_one_allowed_matching_app() {
    const GENERIC: &str = "Start a browser application first, then use open.";
    for (count, running, allowed, expected) in [
        (0, false, true, GENERIC),
        (1, false, true, r#"Start "豆瓣" first, then use open."#),
        (1, true, true, r#"Switch "豆瓣" first, then use open."#),
        (2, true, true, GENERIC),
        (1, true, false, GENERIC),
    ] {
        let mut h = Harness {
            machine: TaskMachine::for_target(1, TaskSettings::default(), Target::None, true, 0),
            now: Instant::now(),
        };
        let mut apps = RunningApps::default();
        for name in ["豆瓣", "Other"].into_iter().take(count) {
            apps.web_apps
                .push(list_site(&mut h, name, "https://www.douban.com", running));
        }
        h.input(Input::Start {
            text: "Read".into(),
        });
        h.input(Input::Acquire {
            epoch: 1,
            result: AcquireInput::Unavailable("No application is selected yet.".into()),
        });
        h.running_apps(1, Ok(apps.clone()));
        if !allowed {
            // Simulate the runner pruning a revoked grant after the list was fetched.
            h.machine.assistant = Some(TaskAssistant {
                id: "a".into(),
                name: "Agent".into(),
                request_id: None,
            });
            h.machine.listed_apps.clear();
        }
        let effects = h.reply(1, "open \"movie.douban.com/a\" in Chrome.\nreadall\n");
        assert!(act_commands(&effects).is_empty());
        assert_eq!(h.machine.no_valid_rounds, 0);
        assert!(!h.machine.sites.known_page());
        let text = request_text(&h.running_apps(2, Ok(apps)));
        assert!(text.contains(expected), "{text}");
        assert!(!text.contains(NO_COMMAND_NOTICE) && !text.contains("a picture is required"));
        if expected == GENERIC {
            assert!(!text.contains("豆瓣"));
        }
    }
}

#[test]
fn browser_suggests_the_site_app_once_then_opens_even_on_another_subdomain() {
    for (running, action) in [(false, "start"), (true, "switch")] {
        let mut h = waiting(AppWindow::Browser, browser_picture(1, NEW_TAB).scene);
        let app = list_site(&mut h, "豆瓣", "https://www.douban.com", running);
        h.machine.web_apps.push(app);
        let reply = h.reply(
            1,
            "open \"movie.douban.com/private\" in \"Chrome\"\nreadall\n",
        );
        assert!(act_commands(&reply).is_empty());
        let notice =
            format!(r#""豆瓣" is the application for this site. Use {action} "豆瓣", then open."#);
        assert_eq!(h.machine.steps.len(), 1);
        assert_eq!(
            h.machine.steps[0].result,
            StepResult::Rejected(notice.clone())
        );
        assert!(!serde_json::to_string(&h.machine.view(h.now))
            .unwrap()
            .contains("private"));
        let next = h.round_with_picture(2, browser_picture(2, NEW_TAB), None);
        assert!(request_text(&next).contains(&notice));
        assert_eq!(act_commands(&h.reply(2, "open \"book.douban.com\"")), [1]);
    }
}

#[test]
fn open_respects_the_chosen_browser_web_apps_and_site_boundaries() {
    for (window, chosen, url, address) in [
        (
            AppWindow::Browser,
            true,
            "www.douban.com",
            "movie.douban.com",
        ),
        (web_app(), false, "www.douban.com", "movie.douban.com"),
        (AppWindow::Browser, false, "douban.com", "notdouban.com"),
        (
            AppWindow::Browser,
            false,
            "douban.com",
            "douban.com.example.org",
        ),
        (
            AppWindow::Browser,
            false,
            "one.github.io",
            "other.github.io",
        ),
        (AppWindow::Browser, false, "one.co.uk", "other.co.uk"),
    ] {
        let name = if matches!(window, AppWindow::Browser) {
            "Other"
        } else {
            "Mail"
        };
        let mut h = waiting(window, browser_picture(1, NEW_TAB).scene);
        h.machine.explicit_target = chosen;
        let app = list_site(&mut h, name, url, true);
        h.machine.web_apps.push(app);
        assert_eq!(
            act_commands(&h.reply(1, &format!("open \"{address}\""))),
            [1],
            "{address}"
        );
    }
    for suffix in ["https://com", "https://co.uk", "https://github.io"] {
        assert_eq!(web_app_site(suffix), None);
    }
}

#[test]
fn open_does_not_send_the_task_back_to_an_app_already_tried() {
    for started in [true, false] {
        let mut h = apps_in("Browser");
        let app = list_site(&mut h, "豆瓣", "www.douban.com", false);
        let mut apps = RunningApps {
            window: AppWindow::Browser,
            web_apps: vec![app],
            current_running: true,
            ..Default::default()
        };
        h.start_task_with_apps(Some(Ok(apps.clone())));
        let effects = h.reply(1, "start 豆瓣\nopen \"movie.douban.com\"\n");
        assert!(act_commands(&effects).is_empty());
        let turn = if started {
            h.input(connected(h.machine.run_epoch, "豆瓣", true));
            apps.window = web_app();
            apps.web_apps[0].running = true;
            h.round_with_apps(2, 1, Some(Ok(apps.clone())));
            connect_switch(&mut h, 2, "switch Browser\n", "Browser");
            3
        } else {
            h.input(Input::Retargeted {
                epoch: h.machine.run_epoch,
                result: Err("Cannot start".into()),
            });
            2
        };
        apps.window = AppWindow::Browser;
        h.round_with_picture(turn, browser_picture(2, NEW_TAB), Some(Ok(apps)));
        assert_eq!(
            act_commands(&h.reply(turn, "open \"movie.douban.com\"")),
            [1]
        );
    }
}

#[track_caller]
fn assert_open(effects: &[Effect], expected: OpenTarget) {
    assert_eq!(act_commands(effects).len(), 1);
    assert!(effects.iter().any(|e| matches!(e,
        Effect::Act { action: AgentAction::Open { target, address, .. }, .. }
            if *target == expected && address.starts_with("https://example.org/")
    )));
}

#[test]
fn open_refuses_a_changed_tab_window_or_window_count_and_prior_input() {
    let changed = StepResult::Rejected("The screen changed. Use open on the next picture.".into());
    let check = |app, before, after| {
        let mut h = waiting(app, before);
        h.change_with_scene(2, h.now, 0.01, after);
        assert!(act_commands(&h.reply(1, "open \"example.org/a\"")).is_empty());
        assert_eq!(h.machine.steps.last().unwrap().result, changed);
    };
    let tab = browser_picture(1, GUIDE).scene;
    let blank = browser_picture(1, NEW_TAB).scene;
    check(
        AppWindow::Browser,
        tab.clone(),
        browser_picture(2, START_PAGE).scene,
    );
    check(web_app(), blank, tab.clone());
    check(web_app(), tab.clone(), scene());
    check(web_app(), scene(), tab);
    let key = scene().focused_window_key;
    for (focus, count) in [
        (Some(uuid::Uuid::from_u128(11)), 1),
        (None, 1),
        (key, 0),
        (key, 2),
    ] {
        let mut after = scene();
        after.focused_window_key = focus;
        after.window_count = count;
        check(web_app(), scene(), after);
    }

    let mut h = waiting(web_app(), scene());
    assert_eq!(
        act_commands(&h.reply(1, "move 100 100\nopen \"example.org/a\"")),
        [1]
    );
    assert!(act_commands(&h.result(1, ActionResult::Ok)).is_empty());
    assert_eq!(h.machine.steps.last().unwrap().result, changed);
}

#[test]
fn open_preserves_existing_tabs_reuses_its_own_and_displays_only_the_host() {
    for (window, initial, target) in [
        (
            web_app(),
            browser_picture(1, "www.douban.com_/").scene,
            OpenTarget::WebApp,
        ),
        (
            AppWindow::Browser,
            browser_picture(1, NEW_TAB).scene,
            OpenTarget::CurrentTab,
        ),
        (
            AppWindow::Browser,
            browser_picture(1, GUIDE).scene,
            OpenTarget::NewTab,
        ),
    ] {
        let mut h = waiting(window.clone(), initial);
        let loaded = SceneState {
            focused_window_title: Some("豆瓣".into()),
            text_focus: TextFocus::Text,
            ..scene()
        };
        if target == OpenTarget::WebApp {
            h.change_with_scene(2, h.now, 0.01, loaded.clone());
        }
        let effects = h.reply(
            1,
            "open \"example.org/a?q=private\"\nclick 100 100 \"stale\"\nreadall\n",
        );
        assert_open(&effects, target);
        if target == OpenTarget::WebApp {
            assert!(effects.iter().any(|e| matches!(e,
                Effect::Act { frame: 2, focus, action: AgentAction::Open { window, .. }, .. }
                    if *focus == loaded.focused_window_key && *window == ClickWindow::from(&loaded)
            )));
        }
        let activity = h.machine.activity().unwrap();
        assert_eq!(activity.label.as_deref(), Some("open"));
        assert_eq!(activity.site.as_deref(), Some("example.org"));
        let mut page = browser_picture(3, "Results - Google Chrome");
        if target == OpenTarget::WebApp {
            page.scene.focused_window_key = Some(uuid::Uuid::from_u128(11));
            page.scene.window_count = 2;
        }
        let key = page.scene.focused_window_key.unwrap();
        h.change_with_scene(3, h.now, 0.9, page.scene.clone());
        let result = h.result(1, ActionResult::Opened(key));
        assert_eq!(h.machine.sites.focus, Some(key));
        assert!(h.machine.sites.own_tab);
        assert!(act_commands(&result).is_empty() && fetches(&result).is_empty());
        assert_eq!(h.machine.steps_in_quota, 1);
        assert_eq!(h.machine.steps.len(), 1);
        let step = &h.machine.steps[0];
        assert_eq!(
            (&*step.kind, &*step.text, step.site.as_deref()),
            ("open", "open", Some("example.org"))
        );
        assert!(!serde_json::to_string(&h.machine.view(h.now))
            .unwrap()
            .contains("private"));
        h.tick(400);
        let second = h.round_with_picture(2, page.clone(), running(window.clone()));
        assert!(has_start_turn(&second, 2));
        assert_eq!(h.machine.view(h.now).pages.last().unwrap(), "Results");
        assert!(act_commands(&h.reply(2, "open \"https://example.org/a?q=private\"\n")).is_empty());
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected("This page is already open in this tab.".into())
        );
        page.frame = 4;
        let next = h.round_with_picture(3, page, running(window));
        assert!(request_text(&next).contains("already open in this tab"));
        assert_open(
            &h.reply(3, "open \"example.org/b\""),
            OpenTarget::CurrentTab,
        );
    }
}

#[test]
fn open_offers_cleanup_and_stops_reusing_a_tab_after_a_switch() {
    let user = strip_picture(1, START_PAGE, &[6], 1.0);
    let mut h = browser_task("Compare", user.clone());
    assert_open(&h.reply(1, "open \"example.org/a\""), OpenTarget::NewTab);
    let page = strip_picture(2, GUIDE, &[6, 10], 1.0);
    h.change_with_scene(2, h.now, 0.9, page.scene.clone());
    h.result(
        1,
        ActionResult::Opened(page.scene.focused_window_key.unwrap()),
    );
    h.tick(400);
    let next = h.round_with_picture(2, page, None);
    assert_finish_notice(&next, Some(FINISH_CLOSE_TABS));
    assert!(h.machine.view(h.now).pages.contains(&"Harbor guide".into()));
    h.reply(2, "key ctrl+tab\n");
    h.result(2, ActionResult::Ok);
    h.tick(400);
    h.round_with_picture(3, Picture { frame: 3, ..user }, None);
    assert_open(&h.reply(3, "open \"example.org/a\""), OpenTarget::NewTab);
}

#[test]
fn open_refuses_non_chrome_windows_bad_addresses_and_stale_pictures() {
    for (window, scene) in [
        (AppWindow::Other, scene()),
        (
            AppWindow::Browser,
            browser_picture(1, "Page — Mozilla Firefox").scene,
        ),
        (
            AppWindow::WebApp {
                chrome: false,
                other_site: BROWSER.into(),
            },
            scene(),
        ),
    ] {
        let mut h = waiting(window, scene);
        assert!(act_commands(&h.reply(1, "open \"example.org\"\nkey enter\n")).is_empty());
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected("Use open in a focused Chrome window.".into())
        );
    }
    let mut h = browser_task("Visit", browser_picture(1, GUIDE));
    h.change_with_scene(2, h.now, 1.0, browser_picture(2, NEW_TAB).scene);
    assert!(act_commands(&h.reply(1, "open \"example.org\"")).is_empty());
    let mut h = browser_task("Visit", browser_picture(1, GUIDE));
    assert!(
        act_commands(&h.reply(1, "open \"https://user:private@example.org/\"\nkey enter\n"))
            .is_empty()
    );
    let text = request_text(&h.round_with_picture(2, browser_picture(2, GUIDE), None));
    assert!(text.contains("without a username or password") && !text.contains("private"));
}

#[test]
fn both_forms_of_bar_submission_cancel_completion_without_extra_steps() {
    for reply in [
        "type \"https://example.org/a\\n\"\n",
        "type \"search words\"\nkey enter\n",
    ] {
        let mut h = browser_task("Visit", focused_browser_picture(1, NEW_TAB));
        typed_text(&h.reply(1, reply));
        let actions = h.result(1, ActionResult::Ok);
        assert!(actions.iter().any(|e| matches!(
            e,
            Effect::Act {
                action: AgentAction::SubmitAddress,
                ..
            }
        )));
        h.result(2, ActionResult::Ok);
        assert_eq!(h.machine.steps_in_quota, 1);
        assert_eq!(h.machine.steps.len(), 2);
        assert_eq!(h.machine.steps[1].text, "key enter");
    }
    let mut h = browser_task("Visit", focused_browser_picture(1, GUIDE));
    typed_text(&h.reply(1, "type \"search words\"\nkey enter\n"));
    assert!(h.result(1, ActionResult::Ok).iter().any(|e| matches!(e,
        Effect::Act {action: AgentAction::Key { keysyms }, ..} if keysyms.as_slice() == [KEY_Return])));
    let mut h = browser_task("Visit", focused_browser_picture(1, NEW_TAB));
    typed_text(&h.reply(1, "type \"search words\"\nkey left\nkey enter\n"));
    h.result(1, ActionResult::Ok);
    h.result(2, ActionResult::Ok);
    assert!(h.tick(120).iter().any(|e| matches!(e,
        Effect::Act {action: AgentAction::Key { keysyms }, ..} if keysyms.as_slice() == [KEY_Return])));
}

#[track_caller]
fn wait(h: &mut Harness, turn: u64, ms: u64, scene: &SceneState) -> String {
    h.reply(turn, &format!("wait {ms}\nlook\n"));
    h.tick(ms);
    let effects = h.round_with_scene(turn + 1, turn + 1, scene.clone());
    assert!(has_start_turn(&effects, turn + 1));
    request_text(&effects)
}

#[test]
fn blank_page_notice_counts_elapsed_waits_without_requiring_four_rounds() {
    let blank = SceneState {
        blank: true,
        ..scene()
    };
    for window in [AppWindow::Browser, web_app()] {
        let web = window.other_site().is_some();
        let mut h = waiting(window, blank.clone());
        let first = wait(&mut h, 1, 10_000, &blank);
        assert!(!first.contains(BLANK) && !first.contains(GENERAL));
        let text = wait(&mut h, 2, 2_000, &blank);
        assert_eq!(text.matches(BLANK).count(), 1);
        assert!(text.contains("after 12 s. This site probably cannot be reached from here."));
        assert!(text.contains("reply done") && !text.contains(GENERAL));
        assert_eq!(text.contains(BROWSER), web);
        // The hint does not refuse a further wait or a real action.
        assert!(!wait(&mut h, 3, 5_000, &blank).contains(BLANK));
        assert!(wait(&mut h, 4, 1_000, &blank).contains("still blank after 18 s"));
        assert_eq!(act_commands(&h.reply(5, "click 100 100\n")), [1]);
    }
}

#[test]
fn slow_web_apps_never_prompt_for_an_address() {
    let mut h = Harness::apps();
    h.start_task_with_apps(running(web_app()));
    h.reply(1, "wait 3000\nlook\n");
    h.ended(1, 10, 2);
    assert_eq!(fetches(&h.loading_for(20)), [2]);
    let text = request_text(&h.start_round(2, h.machine.latest_frame));
    assert!(
        text.contains(BROWSER) && text.contains("wait 10000"),
        "{text}"
    );
    assert!(!text.contains("address") && !text.contains(BLANK));
}

#[track_caller]
fn assert_unreachable(text: &str) {
    let notice = "This site does not answer from here. If another site can have the answer, look it up there now without asking. The answer must name that site and say that this site could not be reached. Reply done without an answer only when only this site can have it.";
    assert_eq!(text.matches(notice).count(), 1, "{text}");
    assert!(!text.contains("reply wait 10000") && !text.contains(BLANK) && !text.contains(GENERAL));
}

#[test]
fn blank_pages_remember_warnings_across_reload_and_switch() {
    let blank = SceneState {
        blank: true,
        ..scene()
    };
    let mut h = waiting(web_app(), blank.clone());
    assert!(wait(&mut h, 1, 12_000, &blank).contains(BLANK));
    for turn in [2, 4] {
        assert_eq!(act_commands(&h.reply(turn, "key ctrl+r\nlook\n")).len(), 1);
        h.result(h.machine.next_command - 1, ActionResult::Ok);
        h.tick(400);
        h.round_with_scene(turn + 1, turn + 1, blank.clone());
        let text = wait(&mut h, turn + 1, 12_000, &blank);
        if turn == 2 {
            assert!(text.contains(BLANK));
        } else {
            assert_unreachable(&text);
        }
    }
    let mut h = waiting(web_app(), blank.clone());
    assert!(wait(&mut h, 1, 12_000, &blank).contains(BLANK));
    connect_switch(&mut h, 2, "switch Browser\n", "Browser");
    h.round_with_scene_apps(3, 1, blank.clone(), running(AppWindow::Browser));
    assert_unreachable(&wait(&mut h, 3, 12_000, &blank));
}

fn loading_picture(frame: u64, loading: bool) -> Picture {
    let mut page = chrome_page(frame, loading, if loading { 255 } else { 50 });
    page.scene.focused_window_title = Some(GUIDE.into());
    page
}

#[track_caller]
fn load_slow_address(h: &mut Harness, turn: u64, address: &str) -> String {
    let id = h.machine.next_command;
    assert_ctrl_l(&h.reply(turn, &format!("type \"{address}\\n\"\nlook\n")));
    h.result(id, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), address);
    assert_return(&h.result(id + 1, ActionResult::Ok));
    h.result(id + 2, ActionResult::Ok);
    assert_eq!(fetches(&h.tick(400)), [turn + 1]);
    let page = loading_picture(h.machine.latest_frame + 1, true);
    assert!(!has_start_turn(
        &h.round_with_picture(turn + 1, page, None),
        turn + 1
    ));
    assert_eq!(fetches(&h.loading_for(20)), [turn + 1]);
    let page = loading_picture(h.machine.latest_frame, true);
    request_text(&h.round_with_picture(turn + 1, page, None))
}

#[test]
fn an_unidentified_blank_web_app_does_not_condemn_a_slow_browser_site() {
    let blank = SceneState {
        blank: true,
        ..scene()
    };
    let mut h = waiting(web_app(), blank.clone());
    assert!(wait(&mut h, 1, 12_000, &blank).contains(BLANK));
    connect_switch(&mut h, 2, "start Browser\n", "Browser");
    let tab = h.round_with_picture(3, chrome_page(1, false, 20), running(AppWindow::Browser));
    assert!(!request_text(&tab).contains(SITE_UNREACHABLE));
    assert!(load_slow_address(&mut h, 3, "https://example.org").contains("reply wait 10000"));
}

#[test]
fn slow_page_wait_offers_follow_the_site_until_content_appears() {
    let mut h = browser_task("Read", chrome_page(1, false, 20));
    let address = "https://example.org/path";
    assert!(load_slow_address(&mut h, 1, address).contains("reply wait 10000"));
    h.reply(2, "look\n");
    let page = loading_picture(h.machine.latest_frame, true);
    let text = request_text(&h.round_with_picture(3, page, None));
    assert!(!text.contains("example.org does not answer from here"));
    assert!(text.contains("reply wait 10000"));
    h.reply(3, "look\n");
    let loaded = loading_picture(h.machine.latest_frame + 1, false);
    let content = request_text(&h.round_with_picture(4, loaded, None));
    assert!(
        !content.contains("does not answer from here") && !content.contains("reply wait 10000")
    );
    assert!(load_slow_address(&mut h, 4, address).contains("reply wait 10000"));
}

#[test]
fn blank_page_replaces_the_general_hint_only_for_a_still_blank_web_window() {
    let blank = SceneState {
        blank: true,
        ..scene()
    };
    let mut h = waiting(web_app(), blank.clone());
    for turn in 1..=4 {
        let early = wait(&mut h, turn, 2_999, &blank);
        assert!(!early.contains(BLANK) && !early.contains(GENERAL));
    }
    for turn in 5..=6 {
        let text = wait(&mut h, turn, 1_000, &blank);
        assert_eq!(text.matches(BLANK).count(), 1);
        assert!(!text.contains(GENERAL));
    }
    assert!(!wait(&mut h, 7, 1_000, &scene()).contains(BLANK));
    assert!(!wait(&mut h, 8, 1_000, &blank).contains(BLANK));

    for (window, other) in [
        (
            AppWindow::Other,
            SceneState {
                focused_window_title: Some(GUIDE.into()),
                ..blank
            },
        ),
        (AppWindow::Browser, scene()),
        (
            web_app(),
            SceneState {
                blank: true,
                ..SceneState::default()
            },
        ),
    ] {
        let mut h = waiting(window, other.clone());
        for turn in 1..=4 {
            let text = wait(&mut h, turn, 3_000, &other);
            assert!(!text.contains(BLANK));
            assert_eq!(text.contains(GENERAL), turn == 4);
        }
    }
}
