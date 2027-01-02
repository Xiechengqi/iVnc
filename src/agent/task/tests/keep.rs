use super::zoom_pictures::crop;
use super::*;
use crate::agent::{
    engine::Part,
    store::{AgentStore, PICTURE_DIR},
};

const PRODUCT: &str = "Maple desk - Google Chrome";
const OTHER: &str = "Cedar chair - Google Chrome";
const MARKERS: &str = "In done put each marker right after its text.";

fn page(frame: u64, title: &str) -> Picture {
    let mut p = chrome_page(frame, false, 20);
    p.scene.focused_window_title = Some(title.into());
    p
}

#[track_caller]
fn before_frame(effects: &[Effect]) -> &str {
    let request = request(effects);
    assert!(!request.instructions.contains(KEEP_NOTICE));
    let parts = &request.messages.last().unwrap().parts;
    let Part::Text(text) = &parts[0] else {
        panic!("missing frame text")
    };
    assert!(matches!(parts[1], Part::Jpeg(_)));
    text.split_once("[frame ").unwrap().0
}

#[track_caller]
fn assert_no_keep(effects: &[Effect]) {
    let text = before_frame(effects);
    assert!(
        !text.contains(KEEP_NOTICE)
            && !text.contains("Kept: ")
            && !text.contains(KEEP_ANOTHER_NOTICE),
        "{text}"
    );
}

#[test]
fn a_product_gets_the_last_notice_on_every_round_and_markers_follow_the_actual_keeps() {
    let mut h = Harness::new(TaskSettings::default());
    h.input(Input::Start {
        text: "Compare desks and chairs".into(),
    });
    let first = h.round_with_picture(1, page(1, PRODUCT), None);
    assert_eq!(
        before_frame(&first),
        format!("{ASK_REMINDER}\n{KEEP_NOTICE}\n\n")
    );
    h.reply(1, "note \"Maple 12\"\nlook\n");
    let again = h.round_with_picture(2, page(2, PRODUCT), None);
    assert!(before_frame(&again).ends_with(&format!("{KEEP_NOTICE}\n\n")));
    assert_eq!(request_text(&again).matches(KEEP_NOTICE).count(), 1);

    let keep = h.reply(2, "keep 10 100 110 210 \"Maple\"\nlook\n");
    crop(&mut h, &keep);
    let same = h.round_with_picture(3, page(3, &format!("(99+) {PRODUCT}")), None);
    let one = format!("Kept: [picture 1] \"Maple\". {MARKERS}");
    assert!(before_frame(&same).ends_with(&format!("{one}\n\n")));
    assert!(!request_text(&same).contains(KEEP_NOTICE));
    h.reply(3, "look\n");
    let next = h.round_with_picture(4, page(4, OTHER), None);
    assert!(
        before_frame(&next).ends_with(&format!(
            "{FIRST_VISIT_NOTICE}\n{one} {KEEP_ANOTHER_NOTICE}\n\n"
        )),
        "{}",
        request_text(&next)
    );
    assert_eq!(request_text(&next).matches(MARKERS).count(), 1);

    // Identical coordinates on a different page are a new picture.
    let keep = h.reply(4, "keep 10 100 110 210 \"Cedar\"\nlook\n");
    crop(&mut h, &keep);
    let back = h.round_with_picture(5, page(5, PRODUCT), None);
    let two = format!("Kept: [picture 1] \"Maple\", [picture 2] \"Cedar\". {MARKERS}");
    assert!(before_frame(&back).ends_with(&format!("{two}\n\n")));
    h.reply(5, "look\n");
    let revisit = h.round_with_picture(6, page(6, OTHER), None);
    assert!(before_frame(&revisit).ends_with(&format!("{REVISIT_NOTICE}\n{two}\n\n")));
    let stored = serde_json::to_string(&h.machine.record(h.now)).unwrap();
    for text in [
        "No picture is kept",
        "If this page shows another",
        MARKERS,
        "Kept: [picture",
    ] {
        assert!(!stored.contains(text));
    }
    let end = h.reply(6, "done \"Maple[picture 1], Cedar[picture 2]\"\n");
    assert_eq!(view(&end).unwrap().placements, [(5, 1), (12, 2)]);
}

#[test]
fn only_a_real_browser_or_web_app_page_gets_the_notice() {
    for title in [
        NEW_TAB,
        UNTITLED,
        "新标签页 - Chromium",
        "about:blank — Mozilla Firefox",
        "www.shop.example - Chromium",
        "Loading… - Google Chrome",
        "Problem loading page — Mozilla Firefox",
        "404 Not Found - Google Chrome",
        "Privacy error - Chromium",
        "Shopping list - Editor",
    ] {
        let mut h = Harness::new(TaskSettings::default());
        h.input(Input::Start {
            text: "Compare".into(),
        });
        assert_no_keep(&h.round_with_picture(1, page(1, title), None));
    }
    for (loading, ink, blank, windows) in [
        (true, 20, false, 1),
        (false, 255, false, 1),
        (false, 20, true, 1),
        (false, 20, false, 0),
    ] {
        let mut h = Harness::new(TaskSettings::default());
        h.input(Input::Start {
            text: "Compare".into(),
        });
        let mut p = chrome_page(1, loading, ink);
        p.scene.focused_window_title = Some(PRODUCT.into());
        p.scene.blank = blank;
        p.scene.window_count = windows;
        assert_no_keep(&h.round_with_picture(1, p, None));
    }
    for chrome in [true, false] {
        let mut h = Harness::apps();
        let apps = RunningApps {
            current_running: true,
            window: AppWindow::WebApp {
                chrome,
                other_site: "start Browser".into(),
            },
            ..Default::default()
        };
        let first = h.start_task_with_apps(Some(Ok(apps)));
        assert!(before_frame(&first).ends_with(&format!("{KEEP_NOTICE}\n\n")));
    }
}

#[test]
fn the_notice_does_not_count_as_a_reply_or_reset_repetition() {
    let mut h = browser_task("Compare", page(1, PRODUCT));
    for turn in 1..=3 {
        h.reply(turn, "no command here\n");
        if turn < 3 {
            let next = h.round_with_picture(turn + 1, page(turn + 1, PRODUCT), None);
            assert!(
                before_frame(&next).ends_with(&format!("{NO_COMMAND_NOTICE}\n{KEEP_NOTICE}\n\n"))
            );
            assert_eq!(h.machine.no_valid_rounds, turn as usize);
        }
    }
    assert_eq!(h.machine.reason, Some(PauseReason::Stuck));

    let mut h = browser_task("Compare", page(1, PRODUCT));
    for turn in 1..=4 {
        h.reply(turn, "zoom 10 100 110 210\n");
        let next = h.round_with_picture(turn + 1, page(turn + 1, PRODUCT), None);
        assert_eq!(h.machine.repetition.zooming.rounds, turn as usize);
        if turn < 4 {
            assert!(before_frame(&next).contains(KEEP_NOTICE));
        } else {
            assert!(before_frame(&next).contains(ZOOM_HINT));
            assert_no_keep(&next);
        }
    }
}

#[test]
fn picture_and_login_advice_scroll_blocks_and_cleanup_preclude_both_forms() {
    const CLEANUP: &str = "Before the user gets this answer, clean up.";
    for kept in [false, true] {
        for warning in [
            MAGNIFIER_NOTICE,
            LOGIN_CHECK_PREFIX,
            PICTURE_FINISH_NOTICE,
            SCROLL_HINT,
            CLEANUP,
        ] {
            let mut h = browser_task("Compare", page(1, PRODUCT));
            if kept {
                let effects = h.text(1, "keep 10 100 110 210 \"Maple\"\n");
                crop(&mut h, &effects);
            }
            if warning == CLEANUP {
                request_cleanup(&mut h);
            } else {
                h.reply(1, "look\n");
                match warning {
                    MAGNIFIER_NOTICE => h.machine.click_wait.pending = Some(ClickNotice::Magnifier),
                    LOGIN_CHECK_PREFIX => {
                        h.machine.click_wait.pending = Some(ClickNotice::Blocked(2))
                    }
                    PICTURE_FINISH_NOTICE => h.machine.click_wait.picture_watch.warning_due = true,
                    SCROLL_HINT => {
                        h.machine.repetition.scrolling.rounds = FIRM_SCROLL_ROUNDS;
                        h.machine.repetition.scrolling.changes = 5;
                    }
                    _ => unreachable!(),
                }
            }
            let next = h.round_with_picture(2, page(2, PRODUCT), None);
            assert!(
                before_frame(&next).contains(warning),
                "{warning} missing from {}",
                request_text(&next)
            );
            assert_no_keep(&next);
            if warning == SCROLL_HINT {
                assert!(h.machine.round.as_ref().unwrap().block_scroll);
                assert_eq!(h.machine.repetition.scrolling.rounds, FIRM_SCROLL_ROUNDS);
            }
        }
    }
}

#[test]
fn marker_list_quotes_short_titles_and_stops_asking_at_five() {
    let mut h = browser_task("Compare", page(1, PRODUCT));
    for turn in 1..=6 {
        let effects = h.reply(
            turn,
            &format!("keep 10 100 110 210 \"Item {turn}\"\nlook\n"),
        );
        crop(&mut h, &effects);
        if turn == 1 {
            h.machine.kept[0].caption = format!("A\n\"B\"{}", "图".repeat(100));
        }
        let next = h.round_with_picture(
            turn + 1,
            page(turn + 1, &format!("Page {turn} - Chromium")),
            None,
        );
        let notice = before_frame(&next);
        assert!(notice.contains(&format!(r#"Kept: [picture 1] "A\"B\"{}""#, "图".repeat(76))));
        assert_eq!(notice.matches("[picture ").count(), (turn as usize).min(5));
        assert!(notice.contains(MARKERS));
        assert_eq!(notice.contains(KEEP_ANOTHER_NOTICE), turn < 5);
    }
}

#[test]
fn the_ten_pixel_tolerance_uses_the_sent_image_in_both_coordinate_modes() {
    for (space, width, edges) in [
        (CoordinateSpace::ImagePixels, 1280, [1, 11, 22]),
        (CoordinateSpace::Normalized, 2000, [1, 6, 12]),
    ] {
        let mut h = Harness::new(TaskSettings {
            coordinate_space: space,
            ..Default::default()
        });
        h.input(Input::Start {
            text: "Compare".into(),
        });
        let mut first = picture(1);
        first.image_width = width;
        first.width = width * 2;
        first.scene.focused_window_title = Some(PRODUCT.into());
        h.round_with_picture(1, first, None);
        for (index, x) in edges.into_iter().enumerate() {
            let keep = h.text(1, &format!("keep {x} 100 200 300 \"Item {index}\"\n"));
            assert!(keep.iter().any(|e| matches!(e, Effect::Keep { .. })));
            h.input(Input::Kept {
                turn: 1,
                result: Ok(Kept::default()),
            });
        }
        assert_eq!(h.machine.kept.len(), 2);
        assert_eq!(h.machine.kept[0].caption, "Item 1");
        assert_eq!(h.machine.kept[1].caption, "Item 2");
    }
}

#[test]
fn a_distinct_edge_window_or_caption_stays_distinct_and_a_failed_crop_changes_nothing() {
    let mut h = browser_task("Compare", page(1, PRODUCT));
    let first = h.reply(
        1,
        "keep 10 100 110 210 \"Tea cup\"\nkeep 10 100 121 210 \"Teacup\"\nlook\n",
    );
    let second = crop(&mut h, &first);
    crop(&mut h, &second);
    assert_eq!(h.machine.kept.len(), 2);
    let mut window = page(2, PRODUCT);
    window.scene.focused_window_key = Some(uuid::Uuid::new_v4());
    let next = h.round_with_picture(2, window.clone(), None);
    assert!(before_frame(&next).contains(KEEP_ANOTHER_NOTICE));
    let third = h.reply(2, "keep 10 100 110 210 \"Mug\"\nlook\n");
    crop(&mut h, &third);
    assert_eq!(h.machine.kept.len(), 3);
    let old = h.machine.kept.clone();
    h.round_with_picture(3, window, None);
    h.reply(3, "keep 150 110 280 210 \" TEA CUP \"\nlook\n");
    h.input(Input::Kept {
        turn: 3,
        result: Err("bad JPEG".into()),
    });
    assert_eq!(h.machine.kept, old);
    let next = h.round_with_picture(4, page(4, PRODUCT), None);
    assert!(!before_frame(&next).contains(KEEP_ANOTHER_NOTICE));
    assert!(request_text(&next).contains("bad JPEG"));
}

#[tokio::test]
async fn replacing_by_area_or_caption_updates_one_file_and_the_number_survives_restart() {
    for (title, command, name) in [
        (PRODUCT, "keep 20 90 100 220 \"Cup\"", "Cup"),
        (OTHER, "keep 150 110 280 210 \" CAFÉ \"", "CAFÉ"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(PICTURE_DIR);
        let store = Arc::new(AgentStore::open_at(root.path()).unwrap());
        let id = store.reserve_task().unwrap();
        let path = dir.join(format!("{id}-1.jpg"));
        let mut h = browser_task("Compare", page(1, PRODUCT));
        let first = h.reply(1, "keep 10 100 110 210 \"Café\"\nlook\n");
        let effects = crop(&mut h, &first);
        store.enqueue(Box::new(saved(&effects).unwrap().clone()));
        assert!(store.picture(id, 1).is_none());
        let original = std::fs::read(&path).unwrap();
        h.round_with_picture(2, page(2, title), None);
        let replacement = h.reply(2, &format!("{command}\nlook\n"));
        let effects = crop(&mut h, &replacement);
        assert_eq!(h.machine.kept.len(), 1);
        let new = h.machine.kept[0].jpeg.clone();
        assert_ne!(&*new, original);
        store.enqueue(Box::new(saved(&effects).unwrap().clone()));
        assert!(store.picture(id, 1).is_none());
        assert_eq!(std::fs::read(&path).unwrap(), &*new);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        drop(store);

        let store = Arc::new(AgentStore::open_at(root.path()).unwrap());
        let record = store.recover(1234).unwrap().unwrap();
        h.machine =
            TaskMachine::restore(*record, TaskSettings::default(), false, h.now, 1234).unwrap();
        h.input(Input::Resume);
        let same = h.round_with_picture(h.machine.next_round - 1, page(3, title), None);
        let list = format!("Kept: [picture 1] \"{name}\". {MARKERS}");
        assert!(before_frame(&same).ends_with(&format!("{list}\n\n")));
        assert_eq!(request_text(&same).matches("kept as picture 1").count(), 2);
        h.reply(3, "look\n");
        let other = if title == PRODUCT { OTHER } else { PRODUCT };
        let next = h.round_with_picture(h.machine.next_round - 1, page(4, other), None);
        assert!(before_frame(&next).ends_with(&format!("{list} {KEEP_ANOTHER_NOTICE}\n\n")));
        let end = h.reply(4, "done \"Cup[picture 1]\"\n");
        store.enqueue(Box::new(saved(&end).unwrap().clone()));
        assert_eq!(store.picture(id, 1).unwrap(), &*new);
        store.delete_tasks(Some(id)).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn recovery_lists_only_surviving_files_without_renumbering_them() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(AgentStore::open_at(root.path()).unwrap());
    let id = store.reserve_task().unwrap();
    let mut h = browser_task("Compare", page(1, PRODUCT));
    for (turn, name) in [(1, "Maple"), (2, "Cedar")] {
        let keep = h.reply(turn, &format!("keep 10 100 110 210 \"{name}\"\nlook\n"));
        let effects = crop(&mut h, &keep);
        store.enqueue(Box::new(saved(&effects).unwrap().clone()));
        if turn == 1 {
            h.round_with_picture(2, page(2, OTHER), None);
        }
    }
    assert!(store.picture(id, 1).is_none());
    std::fs::remove_file(root.path().join(PICTURE_DIR).join(format!("{id}-1.jpg"))).unwrap();
    let store = AgentStore::open_at(root.path()).unwrap();
    let record = store.recover(1234).unwrap().unwrap();
    h.machine = TaskMachine::restore(*record, TaskSettings::default(), false, h.now, 1234).unwrap();
    h.input(Input::Resume);
    let next = h.round_with_picture(h.machine.next_round - 1, page(3, PRODUCT), None);
    assert!(before_frame(&next).ends_with(&format!(
        "Kept: [picture 2] \"Cedar\". {MARKERS} {KEEP_ANOTHER_NOTICE}\n\n"
    )));
    let fill = h.reply(
        3,
        "keep 10 100 110 210 \"Oak\"\ndone \"Cedar[picture 2] Oak[picture 1]\"\n",
    );
    let answer = crop(&mut h, &fill);
    assert_eq!(view(&answer).unwrap().placements, [(5, 2), (9, 1)]);
}
