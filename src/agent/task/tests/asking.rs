use super::*;

const LIST: &str = "iVnc's own scheduled tasks (1): \"read mail\" every day at 08:00";

fn list_task(text: &str) -> Harness {
    let mut h = Harness {
        machine: TaskMachine::for_target(1, TaskSettings::default(), Target::None, true, 0),
        now: Instant::now(),
    };
    h.machine.set_zone(Some("Asia/Shanghai".into()));
    h.machine.allow_remember();
    h.input(Input::Start { text: text.into() });
    h
}

fn blank_round(h: &mut Harness, round: u64) -> Vec<Effect> {
    h.input(Input::Acquire {
        epoch: h.machine.run_epoch,
        result: AcquireInput::Unavailable("No application is selected yet.".into()),
    });
    h.running_apps(round, Ok(RunningApps::default()))
}

fn say(h: &mut Harness, text: &str) {
    h.input(Input::Say { text: text.into() });
}

#[test]
fn a_request_about_ivncs_tasks_is_answered_from_the_first_round_without_an_application() {
    let mut h = list_task("定时任务有哪些");
    assert_eq!(
        h.machine.take_own_request().as_deref(),
        Some("定时任务有哪些")
    );
    assert!(h.machine.take_own_request().is_none());
    h.machine.set_own_list(LIST.into());
    let first = blank_round(&mut h, 1);
    let text = request_text(&first);
    assert!(text.contains(LIST) && text.contains("reply done without a picture"));
    // "定时" alone must not invite a new task.
    assert!(!text.contains(schedule::NOTICE));
    assert!(request(&first).instructions.contains(own::COMMAND));
    h.reply(1, "done \"每天 8 点：read mail\"\n");
    assert_eq!(h.machine.state, TaskState::Done);
    assert_eq!(h.machine.target, Target::None);

    // Without the list the old rule stays: no answer before a picture.
    let mut h = list_task("weather");
    assert!(h.machine.take_own_request().is_none());
    blank_round(&mut h, 1);
    h.reply(1, "done \"sunny\"\n");
    assert_eq!(h.machine.state, TaskState::Running);
    assert!(request_text(&h.running_apps(2, Ok(RunningApps::default())))
        .contains("a picture is required"));

    let mut h = list_task("定时任务里有每天 8 点的吗");
    assert!(h.machine.take_own_request().is_some());
    assert!(request_text(&blank_round(&mut h, 1)).contains(schedule::NOTICE));
}

#[test]
fn the_list_is_sent_again_after_a_failed_request_but_not_in_the_next_round() {
    let mut h = Harness::apps();
    h.machine.allow_remember();
    h.input(Input::Start {
        text: "定时任务有哪些".into(),
    });
    h.machine.set_own_list(LIST.into());
    assert!(request_text(&h.start_round(1, 1)).contains(LIST));
    failed(&mut h, 1, EngineErrorKind::Interrupted, None);
    assert!(request_text(&h.start_round(2, 2)).contains(LIST));
    h.reply(2, "look\n");
    assert!(!request_text(&h.start_round(3, 3)).contains(LIST));
}

#[test]
fn only_a_new_request_of_the_user_comes_with_the_reminder_to_check_it() {
    let mut h = Harness::apps();
    h.input(Input::Start {
        text: "print it".into(),
    });
    assert!(request_text(&h.start_round(1, 1)).contains(ASK_REMINDER));
    failed(&mut h, 1, EngineErrorKind::Interrupted, None);
    assert!(request_text(&h.start_round(2, 2)).contains(ASK_REMINDER));
    h.reply(2, "look\n");
    assert!(!request_text(&h.start_round(3, 3)).contains(ASK_REMINDER));

    // A list that answers the request leaves nothing to ask.
    let mut h = list_task("定时任务有哪些");
    h.machine.set_own_list(LIST.into());
    assert!(!request_text(&blank_round(&mut h, 1)).contains(ASK_REMINDER));

    let mut h = Harness::apps();
    h.machine.assistant = Some(codex());
    h.input(Input::Start {
        text: "print it".into(),
    });
    assert!(!request_text(&h.start_round(1, 1)).contains(ASK_REMINDER));
}

#[test]
fn ivnc_ends_the_batch_lists_without_input_and_only_for_the_users_own_tasks() {
    let mut h = list_task("what do you remember?");
    blank_round(&mut h, 1);
    let effects = h.reply(1, "ivnc\nstart Mail\n");
    let epoch = h.machine.run_epoch;
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::ListOwn { epoch: e } if *e == epoch)));
    assert!(!effects.iter().any(|e| matches!(e, Effect::Retarget { .. })));
    h.input(Input::Listed {
        epoch,
        result: Ok(LIST.into()),
    });
    let text = request_text(&h.running_apps(2, Ok(RunningApps::default())));
    assert!(text.contains(&format!("- ivnc -> {LIST}")) && text.contains("without a picture"));
    assert_eq!(h.machine.view(h.now).step_count(), 1);
    h.reply(2, "done \"nothing\"\n");
    assert_eq!(h.machine.state, TaskState::Done);

    for scheduled in [false, true] {
        let mut h = Harness::apps();
        if scheduled {
            h.machine.schedule = Some(schedule::Run {
                id: "daily".into(),
                rule: schedule::Rule::Daily {
                    time: "08:00".into(),
                    weekdays: vec![1],
                },
            });
        } else {
            h.machine.assistant = Some(codex());
        }
        h.machine.allow_remember();
        h.input(Input::Start {
            text: "定时任务有哪些".into(),
        });
        assert!(h.machine.take_own_request().is_none());
        let first = h.start_round(1, 1);
        let rules = &request(&first).instructions;
        assert!(!rules.contains("ivnc lists") && rules.contains("Nobody is there to answer."));
        let effects = h.reply(1, "ivnc\n");
        assert!(!effects.iter().any(|e| matches!(e, Effect::ListOwn { .. })));
        assert!(request_text(&h.start_round(2, 2)).contains("unknown command"));
    }
}

fn codex() -> TaskAssistant {
    TaskAssistant {
        id: "a".into(),
        name: "Codex".into(),
        request_id: None,
    }
}

const QUESTION: &str = "ask \"Which report?\" \"May\" \"June\"\n";

#[test]
fn choices_wait_with_the_question_survive_a_restart_and_leave_question_and_answer() {
    let mut h = Harness::apps();
    h.start_task();
    let effects = h.reply(1, QUESTION);
    let task = view(&effects).unwrap();
    assert_eq!(task.question.as_deref(), Some("Which report?"));
    assert_eq!(task.choices, ["May", "June"]);
    assert!(task.answered.is_empty());

    let bytes = serde_json::to_vec(&h.machine.record(h.now)).unwrap();
    let mut record: TaskRecord = serde_json::from_slice(&bytes).unwrap();
    record.restart();
    assert_eq!(record.view.choices, ["May", "June"]);
    h.machine = TaskMachine::restore(record, TaskSettings::default(), true, h.now, 1000).unwrap();
    assert_eq!(h.machine.view(h.now).choices, ["May", "June"]);

    say(&mut h, "June");
    let task = h.machine.view(h.now);
    assert!(task.question.is_none() && task.choices.is_empty());
    assert_eq!(task.corrections, ["June"]);
    assert_eq!(task.answered, [("Which report?".to_owned(), 0)]);
    let text = request_text(&h.start_round(2, 2));
    assert!(text.contains("ask \"Which report?\" \"May\" \"June\"") && text.contains("June\n"));

    // A note in between is not an answer to a question.
    h.reply(2, "look\n");
    say(&mut h, "quickly");
    h.start_round(3, 3);
    h.reply(3, "ask \"Code?\"\n");
    assert!(h.machine.view(h.now).choices.is_empty());
    say(&mut h, "1234");
    let task = h.machine.view(h.now);
    assert_eq!(task.corrections, ["June", "quickly", "1234"]);
    assert_eq!(task.answered[1], ("Code?".to_owned(), 2));
}

#[test]
fn an_old_task_without_choices_can_still_be_read() {
    let mut h = Harness::apps();
    h.start_task();
    h.reply(1, "ask \"Which report?\"\n");
    let value = serde_json::to_value(h.machine.record(h.now)).unwrap();
    assert!(value["view"].get("choices").is_none() && value["view"].get("answered").is_none());
    let record: TaskRecord = serde_json::from_value(value).unwrap();
    assert_eq!(record.view.question.as_deref(), Some("Which report?"));
}

#[test]
fn a_question_with_choices_is_asked_once_but_a_login_can_ask_again() {
    let mut h = Harness::apps();
    h.start_task();
    h.reply(1, QUESTION);
    say(&mut h, "June");
    h.start_round(2, 2);
    h.reply(2, "ask \"Which report ?\" \"June\" \"July\"\n");
    assert_eq!(h.machine.state, TaskState::Running);
    assert!(request_text(&h.start_round(3, 3))
        .contains("not asked again: the user already answered \"June\". Go by this answer"));
    h.reply(3, "ask \"To whom?\" \"Ann\" \"Bob\"\n");
    assert_eq!(h.machine.view(h.now).choices, ["Ann", "Bob"]);
    say(&mut h, "Ann");
    for turn in 4..=5 {
        h.start_round(turn, turn);
        h.reply(turn, "ask \"Please solve the picture puzzle.\"\n");
        assert_eq!(h.machine.state, TaskState::Paused);
        say(&mut h, "done");
    }
}

#[test]
fn an_answer_that_leaves_it_to_the_ai_ends_the_choices_until_the_user_writes_more() {
    for (answer, open) in [
        ("你决定", true),
        ("随便", true),
        ("你决定吧。", true),
        ("那你看着办就行", true),
        ("都可以", true),
        ("Up to you!", true),
        ("It's up to you", true),
        ("whatever", true),
        ("可以", false),
        ("不要随便删", false),
        ("June, you decide the format", false),
    ] {
        assert_eq!(leaves_it_open(answer), open, "{answer}");
    }
    let mut h = Harness::apps();
    h.start_task();
    h.reply(1, QUESTION);
    say(&mut h, "你决定");
    h.start_round(2, 2);
    h.reply(2, "ask \"To whom?\" \"Ann\" \"Bob\"\n");
    assert_eq!(h.machine.state, TaskState::Running);
    assert!(request_text(&h.start_round(3, 3)).contains("the user leaves such decisions to you"));
    h.reply(3, "ask \"Your password?\"\n");
    assert_eq!(h.machine.state, TaskState::Paused);
    say(&mut h, "I typed it");
    h.start_round(4, 4);
    h.reply(4, "ask \"To whom?\" \"Ann\" \"Bob\"\n");
    assert_eq!(h.machine.state, TaskState::Running);
    h.start_round(5, 5);
    say(&mut h, "also send it to someone");
    h.start_round(6, 6);
    h.reply(6, "ask \"To whom?\" \"Ann\" \"Bob\"\n");
    assert_eq!(h.machine.view(h.now).choices, ["Ann", "Bob"]);
}

#[test]
fn what_the_ai_chose_itself_can_still_be_confirmed_before_it_is_ordered() {
    for (question, asked) in [
        ("纯牛奶 ¥59.90，寄给李明。要提交订单吗？", true),
        ("Book the 7 pm table for two?", true),
        ("要哪种口味？", false),
    ] {
        let mut h = Harness::apps();
        h.start_task();
        h.reply(1, QUESTION);
        say(&mut h, "随便");
        h.start_round(2, 2);
        h.reply(2, &format!("ask \"{question}\" \"好\" \"不要\"\n"));
        assert_eq!(h.machine.state == TaskState::Paused, asked, "{question}");
        if asked {
            say(&mut h, "好");
            h.start_round(3, 3);
            h.reply(3, &format!("ask \"{question}\" \"好\" \"不要\"\n"));
            assert_eq!(h.machine.state, TaskState::Running);
            assert!(request_text(&h.start_round(4, 4)).contains("already answered \"好\""));
        }
    }
}

#[test]
fn waiting_for_an_answer_does_not_use_up_the_time_limit() {
    let mut h = Harness::new(TaskSettings {
        running_limit: Duration::from_secs(600),
        ..TaskSettings::default()
    });
    h.start_task();
    h.reply(1, QUESTION);
    let used = h.machine.view(h.now).elapsed_running;
    h.tick(3 * 3_600_000);
    assert_eq!(h.machine.state, TaskState::Paused);
    assert_eq!(h.machine.view(h.now).elapsed_running, used);
    say(&mut h, "June");
    assert!(has_start_turn(&h.start_round(2, 2), 2));
    assert_eq!(h.machine.state, TaskState::Running);
}

#[test]
fn permission_for_another_assistant_has_no_choices_that_could_sound_like_a_yes() {
    for (question, choices) in [("Delete the file?", 0), ("Which file?", 2)] {
        let mut h = Harness::apps();
        h.machine.assistant = Some(codex());
        h.start_task();
        h.reply(
            1,
            &format!("ask \"{question}\" \"Keep it\" \"The other\"\n"),
        );
        let task = h.machine.view(h.now);
        assert_eq!(task.question.as_deref(), Some(question));
        assert_eq!(task.choices.len(), choices, "{question}");
    }
}
