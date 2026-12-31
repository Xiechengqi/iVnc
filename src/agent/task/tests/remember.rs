use super::*;
use crate::agent::store::AgentStore;

const COMMAND: &str = "remember \"name\" \"meaning\" (example: remember \"my shop\" \"Blue Bird Store\") saves for later tasks in this application what the user's own words say a name means\n";
const NOTICE: &str = r#"Does the user's request itself say who or what one of their names means (X is Y, X (Y), "X" means Y), or ask to remember something? Then add as the first line of this reply: remember "X" "Y", Y being only the exact words of the request for it, nothing added. If it does not, or only asks whether it is so, do not write remember."#;

fn enabled(text: &str) -> Harness {
    let mut h = Harness::apps();
    h.machine.allow_remember();
    h.input(Input::Start { text: text.into() });
    h
}

#[track_caller]
fn notice(effects: &[Effect], expected: bool) {
    let text = request_text(effects);
    assert!(text.contains("[frame "));
    assert_eq!(
        text.contains(&format!("{NOTICE}\n\n[frame ")),
        expected,
        "{text}"
    );
}

#[test]
fn command_and_final_picture_notice_need_apps_and_a_store() {
    for mut h in [Harness::apps(), Harness::new(TaskSettings::default())] {
        if !h.machine.apps_enabled {
            h.machine.allow_remember();
        }
        let first = h.start_task();
        notice(&first, false);
        assert!(!request(&first).instructions.contains(COMMAND));
        h.reply(1, "remember \"fill\" \"form\"\nlook\n");
        assert!(request_text(&h.start_round(2, 2)).contains("unknown command"));
    }
    let mut h = enabled("Compare desks and chairs");
    let mut product = chrome_page(1, false, 20);
    product.scene.focused_window_title = Some("Maple desk - Google Chrome".into());
    let first = h.round_with_picture(1, product, None);
    let req = request(&first);
    assert!(req
        .instructions
        .contains(&format!("{COMMAND}note \"fact\"")));
    let baseline = Harness::apps().start_task();
    assert_eq!(
        req.instructions.replace(COMMAND, ""),
        request(&baseline).instructions
    );
    assert!(!req.has_memories);
    assert!(request_text(&first).contains(&format!("{KEEP_NOTICE}\n{NOTICE}\n\n[frame ")));
}

#[test]
fn only_finished_picture_rounds_count_and_a_new_app_or_message_restarts_the_notice() {
    let mut h = enabled("土豆姐是 @poteto");
    notice(&h.start_round(1, 1), true);
    assert!(has_cancel(&h.change(2, h.now, false, 0.7), 1));
    h.tick(80);
    notice(&h.start_round(1, 2), true);
    h.reply(2, "look\n");
    notice(&h.start_round(2, 3), true);
    h.reply(3, "look\n");
    notice(&h.start_round(3, 4), false);
    connect_switch(&mut h, 4, "switch Editor\n", "Editor");
    notice(&h.start_round(4, 5), true);
    h.reply(5, "look\n");
    notice(&h.start_round(5, 6), true);
    h.reply(6, "look\n");
    notice(&h.start_round(6, 7), false);
    h.input(Input::Say {
        text: "看看她最近发了什么".into(),
    });
    notice(&h.start_round(7, 8), true);
    h.reply(8, "remember \"土豆姐\" \"from screen\"\nlook\n");
    let next = h.start_round(8, 9);
    notice(&next, false);
    assert!(request_text(&next).contains("continue the task"));
    assert!(!request_text(&next).contains("from screen"));
    connect_switch(&mut h, 9, "switch Mail\n", "Mail");
    notice(&h.start_round(9, 10), false);
    h.reply(10, "ask \"谁？\"\n");
    h.input(Input::Say {
        text: "就是她".into(),
    });
    notice(&h.start_round(10, 11), true);
    h.input(Input::Pause);
    h.input(Input::Resume);
    notice(&h.start_round(11, 12), false);
}

#[test]
fn list_round_needs_no_picture_but_cannot_save_and_does_not_offer_to_remember() {
    let mut h = Harness::apps();
    h.machine.target = Target::None;
    h.machine.allow_remember();
    h.input(Input::Start {
        text: "土豆姐是 @poteto".into(),
    });
    h.input(Input::Acquire {
        epoch: 1,
        result: AcquireInput::Unavailable("No application is selected yet.".into()),
    });
    let list = h.running_apps(1, Ok(RunningApps::default()));
    assert!(request(&list).instructions.contains(COMMAND));
    assert!(!request_text(&list).contains(NOTICE));
    connect_switch(
        &mut h,
        1,
        "remember \"土豆姐\" \"poteto\"\nswitch Mail\n",
        "Mail",
    );
    let next = h.start_round(2, 1);
    assert!(request_text(&next).contains("no current local desktop application"));
    notice(&next, false);
    assert!(h.machine.memories.is_empty());
}

#[test]
fn previous_tasks_instructions_notes_titles_page_and_questions_are_not_user_evidence() {
    let mut h = Harness::apps();
    h.machine.settings.custom_instructions = Some("customaccount".into());
    h.machine.context = h.machine.settings.context(true);
    h.machine.allow_remember();
    h.machine.follow_up(
        12,
        Some("oldaccount".into()),
        BTreeMap::new(),
        Default::default(),
    );
    h.input(Input::Start {
        text: "去 X 看土豆姐".into(),
    });
    h.machine.page_copy.received(
        PageText::from_copy("pageaccount", 1).unwrap(),
        "window",
        &mut h.machine.page_links,
        false,
    );
    let mut p = picture(1);
    p.scene.focused_window_title = Some("titleaccount".into());
    let first = h.round_with_picture(1, p, None);
    assert!(request_text(&first).contains("oldaccount"));
    h.reply(
        1,
        "note \"noteaccount\"\nask \"土豆姐是 askaccount 吗？\"\n",
    );
    h.input(Input::Say { text: "对".into() });
    h.start_round(2, 2);
    for value in [
        "oldaccount",
        "customaccount",
        "titleaccount",
        "pageaccount",
        "askaccount",
        "noteaccount",
    ] {
        h.text(2, &format!("remember \"土豆姐\" \"{value}\"\n"));
        assert!(h.machine.pending_memory().is_none());
    }
    h.reply(2, "ask \"是哪一个账号？\"\n");
    h.input(Input::Say {
        text: "@PoTeTo".into(),
    });
    h.start_round(3, 3);
    h.text(3, "remember “土豆姐” “poteto”\ndone “完成”\n");
    let write = h.machine.pending_memory().unwrap();
    assert_eq!(write.candidate.value, "@PoTeTo");
    h.machine
        .remembered(memory::Outcome::Failed(memory::Failure::MemoryIo));
    let effects = h.tick(0);
    let task = view(&effects).unwrap();
    assert_eq!(task.state, TaskState::Done);
    assert_eq!(task.memories[0].error, Some(memory::Failure::MemoryIo));
    assert!(task
        .steps
        .iter()
        .all(|step| !step.text.contains("remember")));
}

#[test]
fn done_finishes_before_the_stream_ends_and_ignores_trailing_remember() {
    let mut h = enabled("土豆姐是 @poteto");
    h.start_round(1, 1);
    let effects = h.text(1, "done “完成”\nremember “土豆姐” “poteto”\n");
    assert!(h.machine.pending_memory().is_none());
    let task = view(&effects).unwrap();
    assert_eq!(task.state, TaskState::Done);
    assert!(task.memories.is_empty());
}

#[tokio::test]
async fn undo_after_two_saves_restores_the_value_before_the_task() {
    for previous in [Some("@original"), None] {
        let store = Arc::new(AgentStore::in_memory());
        let task = store.reserve_task().unwrap();
        if let Some(value) = previous {
            store.save_memory("mail", None, "土豆姐", value).unwrap();
        }
        let mut h = enabled("土豆姐是 @poteto");
        h.start_round(1, 1);
        h.reply(1, "remember “土豆姐” “poteto”\nask “还有要改的吗？”\n");
        let write = h.machine.pending_memory().unwrap();
        h.machine
            .remembered(store.remember(&write, "Mail".into()).unwrap());
        h.tick(0);
        assert_eq!(h.machine.memories[0].value, "@poteto");
        h.input(Input::Say {
            text: "土豆姐是 @poteto2".into(),
        });
        h.start_round(2, 2);
        h.reply(2, "remember “土豆姐” “poteto2”\ndone “完成”\n");
        let write = h.machine.pending_memory().unwrap();
        h.machine
            .remembered(store.remember(&write, "Mail".into()).unwrap());
        let effects = h.tick(0);
        let view = view(&effects).unwrap();
        assert_eq!(view.state, TaskState::Done);
        assert_eq!(view.memories.len(), 1);
        let change = &view.memories[0];
        assert_eq!(change.value, "@poteto2");
        assert_eq!(change.previous.as_deref(), previous);
        store.enqueue(Box::new(h.machine.record(h.now)));
        store.undo_memory(task, &change.id).unwrap();
        let entries = store.memories(Some("mail")).unwrap();
        assert_eq!(entries.first().map(|m| m.value.as_str()), previous);
    }
}

#[tokio::test]
async fn storage_results_do_not_take_input_slots_and_three_saves_survive_a_restart() {
    let store = Arc::new(AgentStore::in_memory());
    assert_eq!(store.reserve_task().unwrap(), 1);
    store.save_memory("mail", None, "A", "1").unwrap();
    let mut h = enabled("A=1 B=2 C=3 D=4 E=5");
    h.machine.settings.mode = TaskMode::Careful;
    h.start_round(1, 1);
    h.reply(1, "remember \"A\" \"1\"\nkey a\nremember \"B\" \"2\"\n");
    for _ in 0..2 {
        let write = h.machine.pending_memory().unwrap();
        h.machine
            .remembered(store.remember(&write, "Mail".into()).unwrap());
    }
    assert_eq!(act_commands(&h.tick(0)), [1]);
    h.result(1, ActionResult::Ok);
    h.tick(400);
    let second = h.start_round(2, 2);
    assert!(request_text(&second).contains("remember -> already saved"));
    notice(&second, false);
    assert_eq!(h.machine.memories.len(), 1);
    h.input(Input::Pause);
    store.enqueue(Box::new(h.machine.record(h.now)));
    let record = store.recover(0).unwrap().unwrap();
    h.machine = TaskMachine::restore(*record, TaskSettings::default(), true, h.now, 0).unwrap();
    h.machine.allow_remember();
    h.input(Input::Resume);
    h.start_round(3, 3);
    h.reply(
        3,
        "remember \"C\" \"3\"\nremember \"D\" \"4\"\nremember \"E\" \"5\"\nlook\n",
    );
    while let Some(write) = h.machine.pending_memory() {
        h.machine
            .remembered(store.remember(&write, "Mail".into()).unwrap());
    }
    h.tick(0);
    assert!(request_text(&h.start_round(4, 4)).contains("three memories already saved"));
    assert_eq!(h.machine.memories.len(), 3);
    assert_eq!(store.memories(None).unwrap().len(), 4);
}
