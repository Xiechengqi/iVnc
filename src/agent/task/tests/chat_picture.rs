use super::*;

fn page(title: &str, focus: TextFocus) -> SceneState {
    SceneState {
        focused_window_title: Some(title.into()),
        text_focus: focus,
        ..scene()
    }
}

// Answers with the given lines and returns the mark on the picture they used.
fn act(h: &mut Harness, turn: u64, lines: &str) -> Option<(Option<(f64, f64)>, (f64, f64))> {
    h.reply(turn, lines);
    // A line may wait for the screen before it is carried out.
    while h.machine.phase == Phase::Round {
        let active = h.machine.round.as_ref().and_then(|r| r.active.as_ref());
        if let Some(id) = active.map(|active| active.id) {
            h.result(id, ActionResult::Ok);
        }
        h.tick(50);
    }
    let mark = h.picture().mark?;
    Some((mark.from, mark.to))
}

// The next picture, once the screen has settled.
fn next(h: &mut Harness, round: u64, scene: SceneState) {
    for _ in 0..40 {
        if h.machine.phase == Phase::Preflight {
            break;
        }
        h.tick(400);
    }
    let before = h.picture().number;
    h.round_with_scene(round, round, scene);
    assert!(h.picture().number > before);
}

#[test]
fn the_last_place_is_marked_while_its_page_stays() {
    let mut h = Harness::new(TaskSettings::default());
    h.start_task();
    h.reply(1, "look\n");
    next(&mut h, 2, page("Form", TextFocus::None));
    assert!(h.picture().mark.is_none());
    let point = Some((None, (0.3, 0.2)));
    let typed = "click 300 200 \"Name\"\nkey ctrl+a\ntype \"Alex\"\n";
    assert_eq!(act(&mut h, 2, typed), point);
    next(&mut h, 3, page("Form", TextFocus::Text));
    let shown = h.picture();
    assert_eq!(shown.mark.as_ref().unwrap().to, (0.3, 0.2));
    let json = serde_json::to_string(&h.machine.view(h.now)).unwrap();
    assert!(json.contains(&format!("\"picture\":{}", shown.number)));
    assert_eq!(
        act(&mut h, 3, "drag 100 200 500 600\n"),
        Some((Some((0.1, 0.2)), (0.5, 0.6)))
    );
    next(&mut h, 4, page("Form", TextFocus::None));
    // Tab moved the focus away from the last click.
    assert_eq!(act(&mut h, 4, "click 300 200\nkey tab\n"), None);
    next(&mut h, 5, page("Form", TextFocus::None));
    assert_eq!(act(&mut h, 5, "scroll 300 200 down 1\n"), point);
    next(&mut h, 6, page("Result", TextFocus::None));
    assert!(h.picture().mark.is_none());
}

#[test]
fn pictures_of_passwords_and_logins_are_private() {
    for (title, focus, private) in [
        ("Mail", TextFocus::Text, false),
        ("Mail", TextFocus::Password, true),
        ("登录 - Mail", TextFocus::None, true),
        ("Sign in", TextFocus::Unknown, true),
    ] {
        let mut h = Harness::new(TaskSettings::default());
        h.start_task();
        h.reply(1, "look\n");
        h.round_with_scene(2, 2, page(title, focus));
        assert_eq!(h.picture().private, private, "{title}");
    }
}
