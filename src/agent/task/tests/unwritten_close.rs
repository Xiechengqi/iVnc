use super::*;

const UNWRITTEN: &str = cleanup::UNWRITTEN_CLOSE;
const BIRCH: &str = "Birch - Google Chrome";

// The Weibo run setup: the model opens a page by clicking a link, zooms or
// reads it, then closes the tab. Returns once the page sits open.
fn zoomed_page(h: &mut Harness, title: &str) {
    open_page(h, 1, "click 80 80", title, false);
    h.reply(2, "zoom 20 20 100 100\n");
    h.round_with_picture(3, browser_picture(3, title), None);
}

#[test]
fn closing_a_zoomed_page_without_a_note_is_refused_once_then_goes_through() {
    let mut h = browser_task("Read the hot list", browser_picture(1, START_PAGE));
    zoomed_page(&mut h, BIRCH);
    // Turn 3: close the page just zoomed, nothing written down.
    let effects = h.reply(3, "key ctrl+w\nlook\n");
    assert!(act_commands(&effects).is_empty());
    let step = h.machine.steps.last().unwrap();
    assert_eq!(step.text, "key ctrl+w");
    assert_eq!(step.result, StepResult::Rejected(UNWRITTEN.into()));
    let next = h.round_with_picture(4, browser_picture(4, BIRCH), None);
    assert!(request_text(&next).contains(UNWRITTEN));
    // The second close goes through.
    let id = h.machine.next_command;
    assert_eq!(act_commands(&h.reply(4, "key ctrl+w\n")), [id]);
    h.result(id, ActionResult::Ok);
}

#[test]
fn a_note_or_done_anywhere_before_the_close_lets_it_through() {
    for reply in [
        // A note in an earlier round.
        ("note", "key ctrl+w\nlook\n"),
        // The note is in the same reply, after the close key.
        ("same", "key ctrl+w\nnote \"hot list: a, b\"\n"),
    ] {
        let mut h = browser_task("Read the hot list", browser_picture(1, START_PAGE));
        zoomed_page(&mut h, BIRCH);
        let id = h.machine.next_command;
        if reply.0 == "note" {
            h.reply(3, "note \"hot list: a, b\"\n");
            h.round_with_picture(4, browser_picture(4, BIRCH), None);
            assert_eq!(act_commands(&h.reply(4, reply.1)), [id], "{}", reply.0);
        } else {
            assert_eq!(act_commands(&h.reply(3, reply.1)), [id], "{}", reply.0);
        }
        h.result(id, ActionResult::Ok);
    }
}

#[test]
fn a_page_only_looked_at_a_login_page_and_cleanup_are_never_refused() {
    // Only looked at, never zoomed or read.
    let mut h = browser_task("Read", browser_picture(1, START_PAGE));
    open_page(&mut h, 1, "click 80 80", BIRCH, false);
    h.reply(2, "look\n");
    h.round_with_picture(3, browser_picture(3, BIRCH), None);
    let id = h.machine.next_command;
    assert_eq!(act_commands(&h.reply(3, "key ctrl+w\n")), [id]);
    h.result(id, ActionResult::Ok);

    // A zoomed page whose title names a login page.
    let login = "Login - Google Chrome";
    let mut h = browser_task("Read", browser_picture(1, START_PAGE));
    zoomed_page(&mut h, login);
    let id = h.machine.next_command;
    assert_eq!(act_commands(&h.reply(3, "key ctrl+w\n")), [id]);
    h.result(id, ActionResult::Ok);

    let mut h = browser_task("Read", browser_picture(1, START_PAGE));
    zoomed_page(&mut h, BIRCH);
    h.machine.done_check.next_command_at_check = 1;
    let id = h.machine.next_command;
    assert_eq!(act_commands(&h.reply(3, "key ctrl+w\n")), [id]);
    h.result(id, ActionResult::Ok);
}

#[test]
fn closing_a_started_app_with_close_uses_the_same_guard() {
    let mut h = apps_in("Chrome");
    h.input(Input::Start {
        text: "Read the hot list".into(),
    });
    h.input(Input::AppStarted {
        id: "chrome".into(),
        generation: "current".into(),
    });
    h.round_with_picture(1, browser_picture(1, START_PAGE), None);
    zoomed_page(&mut h, BIRCH);
    assert!(act_commands(&h.reply(3, "close Chrome\n")).is_empty());
    assert_eq!(
        h.machine.steps.last().unwrap().result,
        StepResult::Rejected(UNWRITTEN.into())
    );
}

#[test]
fn replacetab_and_alt_f4_use_the_same_one_refusal_per_page() {
    for close in ["replacetab", "key alt+f4"] {
        let request = if close == "key alt+f4" {
            "Read then close it"
        } else {
            "Read the hot list"
        };
        let mut h = browser_task(request, browser_picture(1, START_PAGE));
        zoomed_page(&mut h, BIRCH);
        let first = format!("{close}\n");
        assert!(act_commands(&h.reply(3, &first)).is_empty(), "{close}");
        assert_eq!(
            h.machine.steps.last().unwrap().result,
            StepResult::Rejected(UNWRITTEN.into())
        );
        h.round_with_picture(4, browser_picture(4, BIRCH), None);
        let id = h.machine.next_command;
        assert_eq!(act_commands(&h.reply(4, &first)), [id], "{close}");
        h.result(id, ActionResult::Ok);
    }
}

#[test]
fn a_note_marks_every_page_read_so_far_but_not_a_page_read_later() {
    let cedar = "Cedar - Google Chrome";
    let mut h = browser_task("Compare the pages", browser_picture(1, START_PAGE));
    open_page(&mut h, 1, "click 80 80", BIRCH, false);
    h.reply(2, "zoom 20 20 100 100\n");
    h.round_with_picture(3, browser_picture(3, BIRCH), None);
    open_page(&mut h, 3, "key ctrl+tab", cedar, false);
    h.reply(4, "note \"birch: 12\"\n");
    h.round_with_picture(5, browser_picture(5, cedar), None);
    open_page(&mut h, 5, "key ctrl+tab", BIRCH, false);
    let id = h.machine.next_command;
    assert_eq!(act_commands(&h.reply(6, "key ctrl+w\n")), [id]);
    h.result(id, ActionResult::Ok);

    let mut h = browser_task("Compare the pages", browser_picture(1, START_PAGE));
    open_page(&mut h, 1, "click 80 80", BIRCH, false);
    h.reply(2, "zoom 20 20 100 100\n");
    h.round_with_picture(3, browser_picture(3, BIRCH), None);
    h.reply(3, "note \"birch: 12\"\n");
    h.round_with_picture(4, browser_picture(4, BIRCH), None);
    open_page(&mut h, 4, "key ctrl+tab", cedar, false);
    h.reply(5, "zoom 20 20 100 100\n");
    h.round_with_picture(6, browser_picture(6, cedar), None);
    assert!(act_commands(&h.reply(6, "key ctrl+w\n")).is_empty());
    assert_eq!(
        h.machine.steps.last().unwrap().result,
        StepResult::Rejected(UNWRITTEN.into())
    );
}

#[test]
fn a_close_refused_for_the_users_tab_does_not_use_up_the_one_refusal() {
    let one = |frame, title| drawn_tabs(frame, title, 292, 1, false, &[(256, 6)]);
    let two = |frame, title| drawn_tabs(frame, title, 530, 1, false, &[(256, 6), (494, 10)]);
    let mut h = browser_task("Read the hot list", one(1, START_PAGE));
    act_and_fetch(&mut h, 1, "click 80 80", one(2, BIRCH));
    h.reply(2, "zoom 20 20 100 100\n");
    h.round_with_picture(3, one(3, BIRCH), None);

    assert!(act_commands(&h.reply(3, "key ctrl+w\n")).is_empty());
    let first = &h.machine.steps.last().unwrap().result;
    assert!(
        matches!(first, StepResult::Rejected(reason) if reason.contains("no tab was added")),
        "{first:?}"
    );
    assert!(matches!(first, StepResult::Rejected(reason) if !reason.contains(UNWRITTEN)));

    h.round_with_picture(4, one(4, BIRCH), None);
    act_and_fetch(&mut h, 4, "key ctrl+t", two(5, "New Tab - Google Chrome"));
    act_and_fetch(&mut h, 5, "key ctrl+shift+tab", two(6, BIRCH));

    assert!(act_commands(&h.reply(6, "key ctrl+w\n")).is_empty());
    assert_eq!(
        h.machine.steps.last().unwrap().result,
        StepResult::Rejected(UNWRITTEN.into())
    );
    h.round_with_picture(7, two(7, BIRCH), None);
    let id = h.machine.next_command;
    assert_eq!(act_commands(&h.reply(7, "key ctrl+w\n")), [id]);
    h.result(id, ActionResult::Ok);
}

#[test]
fn looking_waiting_notes_zooms_and_address_entries_in_the_step_quota() {
    // A reply of only look, note, wait and zoom has no input command. It is
    // one round step, so a look-only model still reaches the limit, but the
    // individual looking and writing commands are free.
    let mut h = browser_task("Read", browser_picture(1, START_PAGE));
    h.reply(1, "look\nnote \"x\"\nwait 300\n");
    h.round_with_picture(2, browser_picture(2, START_PAGE), None);
    assert_eq!(h.machine.steps_in_quota, 1);
    h.reply(2, "zoom 20 20 100 100\n");
    h.round_with_picture(3, browser_picture(3, START_PAGE), None);
    assert_eq!(h.machine.steps_in_quota, 2);
    // An address entry is one step, however the focus and the Enter were
    // sent, while a click is its own step.
    let mut h = browser_task("Read", browser_picture(1, "New Tab - Google Chrome"));
    h.text(1, "click 10 10\n");
    h.text_done(1, false);
    h.result(1, ActionResult::Ok);
    h.tick(400);
    assert_eq!(h.machine.steps_in_quota, 1);
    h.round_with_picture(2, browser_picture(2, "New Tab - Google Chrome"), None);
    assert_ctrl_l(&h.reply(2, "type \"example.com\\n\"\nkey enter\n"));
    h.result(2, ActionResult::Ok);
    assert_eq!(typed_text(&h.tick(120)), "example.com");
    assert_return(&h.result(3, ActionResult::Ok));
    h.result(4, ActionResult::Ok);
    h.tick(400);
    assert_eq!(h.machine.steps_in_quota, 2);
}
