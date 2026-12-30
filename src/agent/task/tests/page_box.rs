use super::*;

fn new_tab(frame: u64) -> Picture {
    browser_picture(frame, NEW_TAB)
}

fn webkit_apps() -> Option<Result<RunningApps, String>> {
    Some(Ok(RunningApps {
        window: AppWindow::WebApp {
            chrome: false,
            other_site: "start Browser".into(),
        },
        current_running: true,
        ..Default::default()
    }))
}

#[test]
fn a_matching_page_box_click_redirects_the_next_type_to_the_bar() {
    for text in [
        "https://www.bing.com/search?q=上海中心大厦",
        "上海中心大厦 高度 楼层",
    ] {
        let mut h = browser_task("Search", new_tab(1));
        let click = h.machine.next_command;
        let first = h.reply(
            1,
            &format!("click 50 40 \"address bar\"\ntype \"{text}\"\nkey enter\n"),
        );
        assert_eq!(act_commands(&first), [click]);
        h.result(click, ActionResult::Ok);
        assert_ctrl_l(&h.tick(120));
        h.result(click + 1, ActionResult::Ok);
        assert_eq!(typed_text(&h.tick(120)), text);
        assert_return(&h.result(click + 2, ActionResult::Ok));
        h.result(click + 3, ActionResult::Ok);
    }
}

#[test]
fn a_page_box_click_in_the_previous_reply_still_redirects_the_type() {
    let mut h = browser_task("Search", new_tab(1));
    let click = h.machine.next_command;
    assert_eq!(
        act_commands(&h.reply(1, "click 50 40 \"Google search box\"\n")),
        [click]
    );
    h.result(click, ActionResult::Ok);
    h.tick(400);
    let mut focused = new_tab(2);
    focused.scene.text_focus = TextFocus::Text;
    h.round_with_picture(2, focused, None);

    let focus = h.machine.next_command;
    assert_ctrl_l(&h.reply(2, "type \"https://example.org/\"\nkey enter\n"));
    h.result(focus, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), "https://example.org/");
    assert_return(&h.result(focus + 1, ActionResult::Ok));
    h.result(focus + 2, ActionResult::Ok);
}

#[test]
fn ctrl_a_between_the_page_box_click_and_type_keeps_the_redirect() {
    let mut h = browser_task("Search", new_tab(1));
    let click = h.machine.next_command;
    let first = h.reply(
        1,
        "click 50 40 \"搜索框\"\nkey ctrl+a\ntype \"https://example.org/\"\nkey enter\n",
    );
    assert_eq!(act_commands(&first), [click]);
    h.result(click, ActionResult::Ok);
    assert_eq!(act_commands(&h.tick(120)), [click + 1]);
    h.result(click + 1, ActionResult::Ok);
    assert_ctrl_l(&h.tick(120));
    h.result(click + 2, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), "https://example.org/");
    assert_return(&h.result(click + 3, ActionResult::Ok));
    h.result(click + 4, ActionResult::Ok);
}

#[test]
fn other_page_labels_type_in_place_without_recording_a_site() {
    for label in ["Add shortcut", "Customize", ""] {
        let mut h = browser_task("Search", new_tab(1));
        let click = h.machine.next_command;
        let click_line = if label.is_empty() {
            "click 50 40".into()
        } else {
            format!("click 50 40 \"{label}\"")
        };
        h.reply(
            1,
            &format!("{click_line}\ntype \"https://example.org/\\n\"\n"),
        );
        h.result(click, ActionResult::Ok);
        assert_eq!(typed_text(&h.tick(120)), "https://example.org/\n");
        assert!(act_commands(&h.result(click + 1, ActionResult::Ok)).is_empty());
        assert!(h.machine.steps.last().unwrap().site.is_none(), "{label}");
    }
}

#[test]
fn a_real_address_bar_click_still_uses_the_bar_without_ctrl_l() {
    let mut h = browser_task("Search", new_tab(1));
    let click = h.machine.next_command;
    h.reply(
        1,
        "click 50 10 \"address bar\"\ntype \"https://example.org/\\n\"\n",
    );
    h.result(click, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), "https://example.org/");
    assert_return(&h.result(click + 1, ActionResult::Ok));
    h.result(click + 2, ActionResult::Ok);
}

#[test]
fn web_app_windows_do_not_gain_the_page_box_redirect() {
    let mut first = new_tab(1);
    first.scene.text_focus = TextFocus::Text;
    let mut h = Harness::apps();
    h.input(Input::Start {
        text: "Search".into(),
    });
    h.round_with_picture(1, first, webkit_apps());
    let click = h.machine.next_command;
    h.reply(
        1,
        "click 50 40 \"address bar\"\ntype \"https://example.org/\\n\"\n",
    );
    h.result(click, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), "https://example.org/\n");
    assert!(act_commands(&h.result(click + 1, ActionResult::Ok)).is_empty());
    assert!(h.machine.steps.last().unwrap().site.is_none());
}

#[test]
fn a_blank_page_click_that_focuses_nothing_does_not_block_ctrl_l_in_the_next_reply() {
    let mut h = browser_task("Search", new_tab(1));
    let click = h.machine.next_command;
    assert_eq!(
        act_commands(&h.reply(1, "click 50 40 \"Add shortcut\"\n")),
        [click]
    );
    h.result(click, ActionResult::Ok);
    h.tick(400);
    let unfocused = new_tab(2);
    assert_eq!(unfocused.scene.text_focus, TextFocus::None);
    h.round_with_picture(2, unfocused, None);

    let focus = h.machine.next_command;
    assert_ctrl_l(&h.reply(2, "type \"https://example.org/\\n\"\n"));
    h.result(focus, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), "https://example.org/");
    assert_return(&h.result(focus + 1, ActionResult::Ok));
    assert_eq!(
        h.machine.steps.last().unwrap().site.as_deref(),
        Some("example.org")
    );
    h.result(focus + 2, ActionResult::Ok);
}

#[test]
fn a_blank_page_click_that_focuses_text_still_types_in_place_in_the_next_reply() {
    let mut h = browser_task("Search", new_tab(1));
    let click = h.machine.next_command;
    assert_eq!(
        act_commands(&h.reply(1, "click 50 40 \"Add shortcut\"\n")),
        [click]
    );
    h.result(click, ActionResult::Ok);
    h.tick(400);
    let mut focused = new_tab(2);
    focused.scene.text_focus = TextFocus::Text;
    h.round_with_picture(2, focused, None);

    let typed = h.machine.next_command;
    assert_eq!(
        typed_text(&h.reply(2, "type \"https://example.org/\\n\"\n")),
        "https://example.org/\n"
    );
    assert!(act_commands(&h.result(typed, ActionResult::Ok)).is_empty());
    assert!(h.machine.steps.last().unwrap().site.is_none());
}
