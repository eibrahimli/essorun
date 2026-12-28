use super::*;
use crate::clock::MINUTE;

fn put(history: &mut History, item: Item, min: i64) -> Changed {
    history
        .push(Entry {
            number: history.newest() + 1,
            at: Moment(min * MINUTE),
            item,
        })
        .unwrap()
}

fn step(id: &str, kind: &str, files: &[&str]) -> Item {
    Item::Tool(ToolStep {
        id: id.into(),
        kind: Some(kind.into()),
        files: files.iter().map(PathBuf::from).collect(),
        state: Some(ToolState::Done),
        ..ToolStep::default()
    })
}

fn state(state: SessionState, reason: Option<&str>) -> Item {
    Item::State {
        state,
        reason: reason.map(str::to_owned),
    }
}

fn agent(history: &History, turn: usize) -> &AgentTurn {
    match &history.turns[turn] {
        Turn::Agent(turn) => turn,
        Turn::User { .. } => panic!("agent turn"),
    }
}

#[test]
fn joins_text_only_when_adjacent_and_updates_the_turn_of_an_old_tool() {
    let mut history = History::default();
    put(
        &mut history,
        Item::User {
            files: Vec::new(),
            text: "Check the login.".into(),
        },
        0,
    );
    put(&mut history, state(SessionState::Working, None), 0);
    put(&mut history, step("read", "read", &["a.rs", "b.rs"]), 0);
    put(&mut history, step("edit", "edit", &["a.rs", "b.rs"]), 3);
    put(
        &mut history,
        Item::Text {
            text: "The ".into(),
        },
        4,
    );
    put(
        &mut history,
        Item::Text {
            text: "login works.".into(),
        },
        4,
    );
    put(
        &mut history,
        Item::State {
            state: SessionState::Ready,
            reason: None,
        },
        4,
    );
    put(
        &mut history,
        Item::User {
            files: Vec::new(),
            text: "Check the tests.".into(),
        },
        5,
    );
    let change = put(
        &mut history,
        Item::Tool(ToolStep {
            id: "read".into(),
            output: Some("first".into()),
            more_output: Some(" line".into()),
            ..ToolStep::default()
        }),
        5,
    );
    assert_eq!(change.turns, [1]);
    let Turn::Agent(turn) = &history.turns[1] else {
        panic!("agent turn")
    };
    assert_eq!(
        turn.summary(Moment(9 * MINUTE)),
        "Worked for 4 min, read 2 files, changed 2"
    );
    assert_eq!(turn.tools[0].tool.output.as_deref(), Some("first line"));
    let Block::Text(text) = &turn.blocks[0] else {
        panic!("answer text")
    };
    assert_eq!(text.pieces, ["The login works."]);
}

#[test]
fn the_answer_names_one_question_and_a_stop_closes_the_rest() {
    let mut history = History::default();
    for _ in 0..2 {
        put(
            &mut history,
            Item::Question {
                step: ToolStep::default(),
                choices: Vec::new(),
            },
            0,
        );
    }
    put(
        &mut history,
        Item::Answered {
            question: 2,
            choice: Some("allow".into()),
        },
        1,
    );
    assert_eq!(history.open_question().unwrap().number, 1);
    put(
        &mut history,
        Item::State {
            state: SessionState::Ready,
            reason: Some("You stopped the agent.".into()),
        },
        2,
    );
    assert!(history.open_question().is_none());
    let Turn::Agent(turn) = &history.turns[0] else {
        panic!("agent turn")
    };
    assert_eq!(
        turn.ending.as_ref().unwrap().text.as_deref(),
        Some("You stopped the agent.")
    );
    assert_eq!(turn.questions[0].answer, Some(None));
    assert_eq!(turn.questions[1].answer, Some(Some("allow".into())));
}

#[test]
fn stale_and_missing_entries_never_create_text() {
    let mut history = History::default();
    put(
        &mut history,
        Item::Notice {
            text: "No changes yet.".into(),
        },
        0,
    );
    let wrong = |number| Entry {
        number,
        at: Moment(0),
        item: Item::User {
            files: Vec::new(),
            text: "Extra text".into(),
        },
    };
    assert_eq!(history.push(wrong(1)).unwrap(), Changed::default());
    assert_eq!(
        history.push(wrong(3)),
        Err(Gap {
            expected: 2,
            received: 3
        })
    );
    assert_eq!(history.turns.len(), 1);
}

#[test]
fn work_does_not_count_the_time_in_which_it_waits_for_the_user() {
    use SessionState::{NeedsYou, Ready, Working};
    let mut history = History::default();
    put(&mut history, state(Working, None), 0);
    let question = Item::Question {
        step: ToolStep::default(),
        choices: Vec::new(),
    };
    put(&mut history, question, 2);
    put(&mut history, state(NeedsYou, None), 2);
    assert!(!history.is_working());
    let answer = Item::Answered {
        question: 2,
        choice: Some("yes".into()),
    };
    put(&mut history, answer, 60);
    put(&mut history, state(Working, None), 60);
    assert!(history.is_working());
    put(&mut history, state(Ready, None), 63);
    let turn = agent(&history, 0);
    assert_eq!(turn.summary(Moment(90 * MINUTE)), "Worked for 5 min");
}

#[test]
fn a_notice_at_rest_is_no_work_and_a_message_ends_what_is_open() {
    let mut history = History::default();
    let notice = |text: &str| Item::Notice { text: text.into() };
    put(&mut history, notice("The agent ended."), 0);
    put(&mut history, notice("It said goodbye."), 0);
    assert_eq!(history.turns.len(), 1);
    assert!(!history.is_working());
    assert!(!agent(&history, 0).has_summary());
    put(&mut history, state(SessionState::Working, None), 1);
    let change = put(
        &mut history,
        Item::User {
            files: Vec::new(),
            text: "Go on.".into(),
        },
        3,
    );
    assert_eq!(change.turns, [0, 1]);
    let turn = agent(&history, 0);
    assert_eq!(turn.summary(Moment(99 * MINUTE)), "Worked for 2 min");
}

#[test]
fn a_reason_to_work_separates_two_answers() {
    let mut history = History::default();
    let text = |text: &str| Item::Text { text: text.into() };
    put(&mut history, state(SessionState::Working, None), 0);
    put(&mut history, text("Done."), 0);
    let next = "Now the message \"Test it\" is sent.";
    put(&mut history, state(SessionState::Working, Some(next)), 0);
    put(&mut history, text("Tested."), 0);
    let blocks = &agent(&history, 0).blocks;
    assert!(
        matches!(&blocks[..], [Block::Text(_), Block::Notice(words), Block::Text(_)] if words == next)
    );
}

#[test]
fn a_question_knows_the_earlier_step_and_keeps_its_place() {
    let mut history = History::default();
    let tool = |title: Option<&str>, input: Option<&str>, output: Option<&str>| ToolStep {
        id: "change".into(),
        kind: Some("edit".into()),
        title: title.map(str::to_owned),
        input: input.map(str::to_owned),
        output: output.map(str::to_owned),
        files: vec!["a.rs".into()],
        state: Some(ToolState::Waiting),
        ..ToolStep::default()
    };
    put(&mut history, state(SessionState::Working, None), 0);
    let known = tool(Some("Change a file"), Some("a.rs"), None);
    put(&mut history, Item::Tool(known), 0);
    let question = Item::Question {
        step: tool(None, None, Some("new line")),
        choices: Vec::new(),
    };
    put(&mut history, question, 0);
    put(
        &mut history,
        Item::Text {
            text: "Later.".into(),
        },
        0,
    );
    let step = &history.question(3).unwrap().step;
    assert_eq!(step.title.as_deref(), Some("Change a file"));
    assert_eq!(step.input.as_deref(), Some("a.rs"));
    assert_eq!(step.output.as_deref(), Some("new line"));
    let turn = agent(&history, 0);
    assert_eq!(turn.tools.len(), 1);
    assert!(matches!(
        turn.blocks[..],
        [Block::Question(0), Block::Text(_)]
    ));

    let newer = tool(None, Some("b.rs"), None);
    put(&mut history, Item::Tool(newer), 0);
    let step = &history.question(3).unwrap().step;
    assert_eq!(step.input.as_deref(), Some("b.rs"));
    let answer = Item::Answered {
        question: 3,
        choice: Some("no".into()),
    };
    put(&mut history, answer, 0);
    put(&mut history, Item::Tool(tool(None, Some("c.rs"), None)), 0);
    let turn = agent(&history, 0);
    assert_eq!(turn.questions[0].step.input.as_deref(), Some("b.rs"));
    assert_eq!(turn.summary(Moment(0)), "Worked for 0 s");
}

#[test]
fn work_under_a_minute_is_shown_in_whole_seconds() {
    let mut history = History::default();
    put(&mut history, state(SessionState::Working, None), 0);
    let turn = agent(&history, 0);
    assert_eq!(turn.summary(Moment(12_999)), "Working for 12 s");
    assert_eq!(turn.summary(Moment(60_000)), "Working for 1 min");
    history
        .push(Entry {
            number: 2,
            at: Moment(12_999),
            item: state(SessionState::Ready, None),
        })
        .unwrap();
    assert_eq!(
        agent(&history, 0).summary(Moment(60_000)),
        "Worked for 12 s"
    );
}
