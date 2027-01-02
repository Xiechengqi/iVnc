use super::*;
use crate::agent::engine::{Part, TurnRequest};

fn sent(byte: u8) -> Sent {
    Sent {
        jpeg: [byte].into(),
        ..Default::default()
    }
}

/// The texts and pictures of the user's own messages, without the screen round.
fn said(request: &TurnRequest) -> Vec<String> {
    let (_, earlier) = request.messages.split_last().unwrap();
    let parts = earlier.iter().flat_map(|m| &m.parts);
    parts
        .map(|part| match part {
            Part::Text(text) => text.lines().next().unwrap().into(),
            Part::Jpeg(jpeg) => format!("<{}>", jpeg[0]),
            _ => unreachable!(),
        })
        .collect()
}

fn blank(h: &mut Harness, round: u64) -> Vec<Effect> {
    h.input(Input::Acquire {
        epoch: h.machine.run_epoch,
        result: AcquireInput::Unavailable("No application is selected yet.".into()),
    });
    h.running_apps(round, Ok(RunningApps::default()))
}

fn start(images: Vec<Sent>) -> Harness {
    let mut h = Harness {
        machine: TaskMachine::for_target(1, TaskSettings::default(), Target::None, true, 0),
        now: Instant::now(),
    };
    h.machine.attach(images);
    h.input(Input::Start {
        text: "what is this".into(),
    });
    h
}

#[test]
fn a_request_with_pictures_shows_them_in_every_round_and_needs_no_application() {
    const ENOUGH: &str = "If the pictures the user sent are enough to answer";
    let mut h = start(vec![sent(1), sent(2)]);
    let first = blank(&mut h, 1);
    assert!(request_text(&first).contains(ENOUGH));
    let texts = said(request(&first));
    assert!(texts[0].starts_with("what is this"));
    assert!(texts[1].contains("not the screen"));
    assert_eq!(texts[2..], ["<1>", "<2>"]);
    h.reply(1, "bogus\n");
    let second = h.running_apps(2, Ok(RunningApps::default()));
    assert_eq!(said(request(&second))[..4], texts);
    h.reply(2, "done \"a cat\"\n");
    assert_eq!(h.machine.state, TaskState::Done);
    let numbers = h.machine.view(h.now).images;
    assert_eq!(
        numbers.iter().map(|i| (i.number, i.at)).collect::<Vec<_>>(),
        [(101, 0), (102, 0)]
    );

    // Without them nothing changes, and an answer still needs a screen.
    let mut h = start(Vec::new());
    assert!(!request_text(&blank(&mut h, 1)).contains(ENOUGH));
    h.reply(1, "done \"a cat\"\n");
    assert_eq!(h.machine.state, TaskState::Running);
}

#[test]
fn pictures_of_a_correction_follow_that_correction_also_after_a_restart() {
    let mut h = start(vec![sent(1)]);
    blank(&mut h, 1);
    h.reply(1, "ask \"Which one?\"\n");
    h.input(Input::Say {
        text: "see below".into(),
    });
    // The second one arrives while the model still answers.
    blank(&mut h, 2);
    h.machine.attach(vec![sent(2)]);
    let effects = h.input(Input::Say {
        text: "this one".into(),
    });
    let Some(Effect::Save(record)) = effects.iter().find(|e| matches!(e, Effect::Save(_))) else {
        panic!("not saved");
    };
    assert_eq!(record.view.images.last().unwrap().at, 2);
    let mut json: TaskRecord =
        serde_json::from_str(&serde_json::to_string(record).unwrap()).unwrap();
    assert!(json.view.images.iter().all(|i| i.jpeg.is_empty()));
    json.restart();
    json.view.images = record.view.images.clone();
    h.machine = TaskMachine::restore(json, TaskSettings::default(), true, h.now, 0).unwrap();
    h.machine.attach(vec![sent(3)]);
    h.input(Input::Say { text: "go".into() });
    let round = h.machine.next_round - 1;
    let texts = said(request(&blank(&mut h, round)));
    let place = |what: &str| texts.iter().position(|t| t.starts_with(what)).unwrap();
    assert_eq!(texts[place("what is this") + 2], "<1>");
    assert_eq!(texts[place("this one") + 2], "<2>");
    assert_eq!(texts[place("go") + 2], "<3>");
    assert!(!texts[place("see below") + 1].starts_with("The user sent"));
}

#[test]
fn a_task_that_continues_the_conversation_still_has_the_earlier_pictures() {
    let mut h = Harness {
        machine: TaskMachine::for_target(2, TaskSettings::default(), Target::None, true, 0),
        now: Instant::now(),
    };
    let earlier = crate::agent::images::inherit((1..=5).map(sent).collect());
    h.machine.attach(earlier);
    h.machine.attach(vec![sent(9)]);
    h.input(Input::Start {
        text: "and this".into(),
    });
    let texts = said(request(&blank(&mut h, 1)));
    assert!(texts[1].contains("earlier in this conversation"));
    assert_eq!(texts[2..6], ["<2>", "<3>", "<4>", "<5>"]);
    assert!(texts[6].contains("with this message"));
    assert_eq!(texts[7..], ["<9>"]);
}
