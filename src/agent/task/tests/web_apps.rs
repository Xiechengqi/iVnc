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
fn only_the_switch_or_start_notice_explains_the_web_app_window() {
    for (command, launched) in [("switch Wiki\n", false), ("start Wiki\n", true)] {
        let mut h = Harness::apps();
        assert!(!request_text(&h.start_task()).contains("no address bar"));
        h.text(1, command);
        h.input(connected(h.machine.run_epoch, "Wiki", launched));
        let first = request_text(&h.round_with_apps(2, 1, running(web_app())));
        assert!(first.contains(r#"Now operating "Wiki""#), "{first}");
        assert!(first.contains("only its own site (no address bar or tabs)"));
        assert_eq!(first.matches(BROWSER).count(), 1);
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
    for key in ["ctrl+l", "ctrl+t", "F6"] {
        let mut h = apps_in("Wiki");
        h.start_task_with_apps(running(web_app()));
        let batch = format!("key {key}\ntype \"example.org\"\nkey enter\n");
        let result = h.reply(1, &batch);
        assert!(act_commands(&result).is_empty());
        assert!(matches!(&h.machine.steps.last().unwrap().result,
            StepResult::Rejected(reason) if reason.contains("No address bar or tabs") && reason.contains(BROWSER)));
        let text = request_text(&h.round_with_apps(2, 2, Some(Err("store failed".into()))));
        assert!(text.contains(BROWSER), "{text}");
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
fn a_browser_like_title_cannot_trigger_automatic_ctrl_l_in_a_web_app() {
    let mut h = apps_in("Wiki");
    h.input(Input::Start {
        text: "Read".into(),
    });
    h.round_with_picture(1, browser_picture(1, GUIDE), running(web_app()));
    let effects = h.reply(1, "type \"example.org\"\n");
    assert_eq!(typed_text(&effects), "example.org");
}

fn waiting(window: AppWindow, scene: SceneState) -> Harness {
    let mut h = Harness::apps();
    h.input(Input::Start {
        text: "Read".into(),
    });
    h.round_with_scene_apps(1, 1, scene, running(window));
    h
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
