use super::*;

fn saved_record(effects: &[Effect]) -> TaskRecord {
    let bytes = serde_json::to_vec(saved(effects).unwrap()).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn replacement_delivers_the_whole_table_after_tidying() {
    let page = |frame, title| tab_picture(frame, title, 292, 2, false);
    let mut h = browser_task("List the films as a table", page(1, NEW_TAB));
    click_cycle(&mut h, 1, 1, 1, 1);
    h.round_with_picture(2, page(2, GUIDE), None);
    let answer = h.picture();
    // Longer than the excerpt of the reply retained in model history.
    let table = format!(
        "豆瓣电影 Top250\n\n| 排名 | 片名 | 评分 |\n| --- | --- | --- |\n{}数据来自豆瓣。",
        "| 1 | 肖申克的救赎 | 9.7 |\n".repeat(150)
    );
    let (heading, rows) = table.split_once('\n').unwrap();
    let first = h.text(2, &format!("replacetab\ndone \"{heading}\n"));
    assert_eq!(act_commands(&first), [2]);
    h.result(2, ActionResult::Ok);
    h.tick(400);
    h.reply(2, &format!("{rows}\""));
    h.tick(400);
    let end = h.round_with_picture(3, page(3, NEW_TAB), None);
    assert!(!has_start_turn(&end, 3));
    assert_eq!(h.machine.state, TaskState::Done);
    assert_eq!(h.machine.summary.as_ref(), Some(&table));
    assert_eq!(saved_record(&end).view.summary.as_ref(), Some(&table));
    h.assert_picture(&answer);
}

#[test]
fn errors_beside_a_close_reach_the_next_request() {
    for close in ["replacetab", "closetabs"] {
        let mut h = browser_task("Read", strip_picture(1, START_PAGE, &[6], 1.0));
        h.text(1, "look\n");
        let tabs = strip_picture(2, GUIDE, &[6, 10], 1.0);
        h.round_with_picture(2, tabs.clone(), None);
        h.text(2, &format!("bad1\n{close}\nbad2\n"));
        h.reply(2, "bad3\ndone \"wrong\"\n");
        let round = if close == "closetabs" {
            assert_eq!(act_commands(&h.round_with_picture(3, tabs, None)), [1]);
            4
        } else {
            3
        };
        h.result(1, ActionResult::Ok);
        h.tick(400);
        let next = h.round_with_picture(round, strip_picture(3, START_PAGE, &[6], 1.0), None);
        let text = request_text(&next);
        assert!(text.contains("Invalid lines:\n- `bad1`: unknown command\n- `bad2`: unknown command\n- `bad3`: unknown command"), "{close}: {text}");
        assert!(!text.contains("wrong"));
    }
}

#[test]
fn notes_and_questions_survive_restart_and_use_one_line_in_history() {
    let mut h = Harness::new(TaskSettings::default());
    h.start_task();
    let mut record = saved_record(&h.reply(1, "note \"A\nB\"\nask \"Red\nor blue?\""));
    record.restart();
    h.machine = TaskMachine::restore(record, TaskSettings::default(), false, h.now, 0).unwrap();
    assert_eq!(
        h.machine.view(h.now).question.as_deref(),
        Some("Red\nor blue?")
    );
    h.input(Input::Resume);
    let prompt = request_text(&h.start_round(2, 2));
    assert!(prompt.contains("note \"A\\nB\"\nask \"Red\\nor blue?\""));
    assert!(prompt.contains("Remembered notes:\n- A / B\n\n"));
    let record = saved_record(&h.reply(2, "done \"Red\nselected\""));
    assert_eq!(record.notes, ["A\nB"]);
    assert_eq!(record.view.summary.as_deref(), Some("Red\nselected"));
    let prior = crate::agent::conversation::context(&[record], None).unwrap();
    assert!(prior.contains("Notes:\n- A / B\nApplication at the end:"));
}
