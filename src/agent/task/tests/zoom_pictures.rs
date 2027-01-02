use super::*;
use crate::agent::store::{AgentStore, PICTURE_DIR};

// Use the JPEG and rectangle from the task, just as the runner does.
#[track_caller]
pub(super) fn crop(h: &mut Harness, effects: &[Effect]) -> Vec<Effect> {
    let input = effects.iter().find_map(|effect| match effect {
        Effect::Keep {
            turn,
            picture,
            rect,
            ..
        } => Some(Input::Kept {
            turn: *turn,
            result: pictures::Crop::new(picture.clone(), *rect).and_then(|crop| crop.finish()),
        }),
        _ => None,
    });
    h.input(input.expect("crop requested"))
}

#[test]
fn only_the_four_latest_captioned_zooms_can_fill_markers() {
    let mut h = browser_task("Compare", browser_picture(1, GUIDE));
    let mut effects = h.reply(
        1,
        &format!(
            "{}zoom 0 0 20 20 \"tiny\"\nzoom 0 0 80 80 \" \"\nzoom 0 0 80 80\n",
            (1..=5)
                .map(|n| format!("zoom 20 20 100 100 \"cover {n}\"\n"))
                .collect::<String>()
        ),
    );
    for _ in 1..=5 {
        assert!(effects
            .iter()
            .any(|e| matches!(e, Effect::Keep { sharp: false, .. })));
        effects = crop(&mut h, &effects);
    }
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::Fetch { zoom: Some(r), .. }
        if r.x1 == 0 && r.y1 == 0 && r.x2 == 625 && r.y2 == 833)));
    let record = h.machine.record(h.now);
    assert!(record.pictures().is_empty() && record.view.pictures.is_empty());
    assert!(!serde_json::to_string(&record).unwrap().contains("cover "));
    assert_eq!(record.view.steps.len(), 1);
    assert_eq!(record.view.steps[0].kind, "round");
    let prompt = request_text(&h.round_with_picture(2, browser_picture(2, GUIDE), None));
    assert!(prompt.contains("zoom 20 20 100 100"));
    assert!(prompt.contains(KEEP_NOTICE));
    for n in 1..=5 {
        assert!(!prompt.contains(&format!("cover {n}")), "{prompt}");
    }
    for hidden in ["tiny", "kept as picture", "at least 40 pixels"] {
        assert!(!prompt.contains(hidden), "{prompt}");
    }
    let end = h.reply(2, "done \"甲[picture 4]乙[picture 1][picture 5]\"");
    let answer = &saved(&end).unwrap().view;
    assert_eq!(answer.summary.as_deref(), Some("甲乙"));
    assert_eq!(answer.placements, [(1, 4), (2, 1)]);
    assert_eq!(answer.pictures.len(), 2);
    assert_eq!(answer.pictures[0].caption, "cover 2");
    assert_eq!(answer.pictures[1].caption, "cover 5");
}

#[tokio::test]
async fn captioned_zoom_survives_replacetab_and_restart_during_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(AgentStore::open_at(root.path()).unwrap());
    let id = store.reserve_task().unwrap();
    let page = |frame, title| scaled_tabs(frame, title, 292, 2, false, &[], 1.0);
    let mut h = browser_task("Compare", page(1, NEW_TAB));
    click_cycle(&mut h, 1, 1, 1, 1);
    h.round_with_picture(2, page(2, GUIDE), None);
    let zoom = h.reply(2, "zoom 250 30 490 110 \"first three cards\"\n");
    crop(&mut h, &zoom);
    h.round_with_picture(3, page(3, GUIDE), None);
    let close = h.reply(3, "replacetab\ndone \"Maple[picture 1]\"\n");
    assert_replace_tab(&close, 2, 3);
    h.result(2, ActionResult::Ok);
    h.tick(400);
    let live = h.machine.record(h.now);
    assert!(live.view.tidying);
    assert_eq!(live.view.summary.as_deref(), Some("Maple"));
    assert_eq!(live.view.placements, [(5, 1)]);
    let p = &live.view.pictures[0];
    assert_eq!(p.caption, "first three cards");
    assert_eq!(p.page.as_deref(), Some("Harbor guide"));
    assert_eq!((p.width, p.height), (240, 80));
    let jpeg = p.jpeg.clone();
    store.enqueue(Box::new(live));
    assert_eq!(store.picture(id, 1).unwrap().as_slice(), &*jpeg);

    let end = h.round_with_picture(4, page(4, NEW_TAB), None);
    let answer = &saved(&end).unwrap().view;
    assert_eq!(answer.state, TaskState::Done);
    assert_eq!(answer.placements, [(5, 1)]);
    assert_eq!(answer.pictures[0].jpeg, jpeg);

    let restored = AgentStore::open_at(root.path()).unwrap();
    restored.recover(1234).unwrap();
    let history = restored.answer(id).unwrap().view;
    assert_eq!(history.state, TaskState::Done);
    assert_eq!(history.placements, answer.placements);
    assert_eq!(history.pictures[0].caption, "first three cards");
    assert_eq!(restored.picture(id, 1).unwrap().as_slice(), &*jpeg);
}

#[tokio::test]
async fn zoom_crops_never_append_or_compete_with_kept_pictures() {
    for reply in [
        "done \"Bird\"",
        "done \"Bird[picture 0][picture 9]\"",
        "keep 0 0 60 60 \"Finch\"\ndone \"Bird[picture 1][picture 2]\"",
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(AgentStore::open_at(root.path()).unwrap());
        let id = store.reserve_task().unwrap();
        let files = || {
            std::fs::read_dir(root.path().join(PICTURE_DIR))
                .unwrap()
                .count()
        };
        let mut h = browser_task("Identify", browser_picture(1, GUIDE));
        let first = h.reply(1, "zoom 20 20 100 100 \"wing\"\nzoom 0 0 90 90 \"tail\"\n");
        let second = crop(&mut h, &first);
        crop(&mut h, &second);
        store.enqueue(Box::new(h.machine.record(h.now)));
        assert!(store.picture(id, 1).is_none());
        assert_eq!(files(), 0);
        h.round_with_picture(2, browser_picture(2, GUIDE), None);
        let mut end = h.reply(2, reply);
        let explicit = reply.starts_with("keep");
        if explicit {
            end = crop(&mut h, &end);
        }
        let record = saved(&end).unwrap();
        assert_eq!(record.view.summary.as_deref(), Some("Bird"));
        store.enqueue(Box::new(record.clone()));
        if explicit {
            assert_eq!(record.view.placements, [(4, 1)]);
            assert_eq!(record.view.pictures[0].caption, "Finch");
            assert_eq!(
                store.picture(id, 1).unwrap().as_slice(),
                &*record.view.pictures[0].jpeg
            );
        } else {
            assert!(record.view.placements.is_empty() && record.view.pictures.is_empty());
        }
        assert!(store.picture(id, 2).is_none());
        assert_eq!(files(), usize::from(explicit));
    }
}

#[tokio::test]
async fn a_correction_can_replace_a_shown_zoom_with_the_first_keep() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(AgentStore::open_at(root.path()).unwrap());
    let id = store.reserve_task().unwrap();
    let mut h = browser_task("Compare", browser_picture(1, START_PAGE));
    click_cycle(&mut h, 1, 1, 1, 1);
    h.round_with_picture(2, browser_picture(2, GUIDE), None);
    let zoom = h.reply(2, "zoom 0 0 80 80 \"Old\"\n");
    crop(&mut h, &zoom);
    h.round_with_picture(3, browser_picture(3, GUIDE), None);
    let answer = h.text(3, "done \"Old[picture 1]\"\n");
    assert!(view(&answer).unwrap().tidying);
    store.enqueue(Box::new(saved(&answer).unwrap().clone()));
    let old = store.picture(id, 1).unwrap();

    h.round_with_picture(4, browser_picture(4, GUIDE), None);
    let correction = h.input(Input::Say {
        text: "Use the second one".into(),
    });
    store.enqueue(Box::new(saved(&correction).unwrap().clone()));
    h.round_with_picture(5, browser_picture(5, GUIDE), None);
    let keep = h.reply(5, "keep 0 0 60 60 \"New\"\ndone \"New[picture 1]\"\n");
    let answer = crop(&mut h, &keep);
    let record = saved(&answer).unwrap();
    let new = &record.view.pictures[0];
    assert_eq!(new.caption, "New");
    assert_ne!(new.jpeg.as_ref(), old.as_slice());
    store.enqueue(Box::new(record.clone()));
    assert!(store
        .picture(id, 1)
        .is_some_and(|jpeg| jpeg == new.jpeg.as_ref()));
}

#[test]
fn failed_crops_are_silent_and_missing_markers_still_disappear() {
    let mut h = Harness::new(TaskSettings::default());
    h.start_task();
    // The harness's default picture has no decodable JPEG.
    let zoom = h.reply(1, "zoom 10 20 200 300 \"private caption\"\n");
    let effects = crop(&mut h, &zoom);
    assert_eq!(fetches(&effects), [2]);
    let prompt = request_text(&h.start_round(2, 2));
    assert!(prompt.contains("zoom 10 20 200 300"));
    assert!(!prompt.contains("private caption") && !prompt.contains("no picture available"));
    let end = h.reply(2, "done \"A[picture 1]B\"");
    let answer = &saved(&end).unwrap().view;
    assert_eq!(answer.summary.as_deref(), Some("AB"));
    assert!(answer.placements.is_empty() && answer.pictures.is_empty());
}

#[tokio::test]
async fn stopping_or_restarting_before_an_answer_leaves_no_zoom_files() {
    for stop in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(AgentStore::open_at(root.path()).unwrap());
        let id = store.reserve_task().unwrap();
        let mut h = browser_task("Read", browser_picture(1, GUIDE));
        let first = h.reply(1, "zoom 0 0 80 80 \"one\"\nzoom 0 0 60 60 \"two\"\n");
        let pending = crop(&mut h, &first);
        if stop {
            h.input(Input::Stop);
            crop(&mut h, &pending);
        }
        let record = h.machine.record(h.now);
        assert!(record.pictures().is_empty());
        assert!(!record
            .view
            .steps
            .iter()
            .any(|s| s.kind == "keep" || s.kind == "zoom"));
        store.enqueue(Box::new(record));
        assert!(store.picture(id, 1).is_none());
        let restored = AgentStore::open_at(root.path()).unwrap();
        restored.recover(1234).unwrap();
        assert_eq!(
            std::fs::read_dir(root.path().join(PICTURE_DIR))
                .unwrap()
                .count(),
            0
        );
    }
}
