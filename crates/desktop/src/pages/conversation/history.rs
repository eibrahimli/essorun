//! The rows of a conversation, their scroll position and their prepared text.

use super::{ConversationPage, command::Field};
use essorun_blocks::{command_box::CommandBox, output_box::OutputBox};
use essorun_desktop::conversation::{Block, Changed, Turn};
use gpui_kit::{
    App, Context, Entity, FocusHandle, FollowMode, InteractiveElement, IntoElement, ListAlignment,
    ListOffset, ListState, ParentElement, Pixels, Role, StatefulInteractiveElement, Styled,
    Subscription, Task, TestSupportExt as _, base::text::TextViewState, div, list, px,
};
use std::{
    collections::{BTreeSet, HashMap},
    ops::Range,
    path::PathBuf,
};

/// The height of a row that was never drawn.
const ESTIMATE: Pixels = px(40.);
/// With more new rows than this, all rows get an estimate again. The list
/// itself counts a new row as nothing until it is drawn.
const FEW: usize = 8;
const KEPT_FRAMES: usize = 45;

/// The turn, the block and the piece of an answer.
pub(super) type TextKey = (usize, usize, usize);

/// What a row of the list shows from its turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Message,
    Summary,
    Plan,
    Step(usize),
    Answer(usize, usize),
    Thought(usize, usize),
    Notice(usize),
    Question(usize),
    Ending,
    StartProblem,
}

#[derive(Clone, Copy)]
pub(super) struct Row {
    pub turn: usize,
    pub part: Part,
    /// Another version can have another height.
    version: u64,
}

pub(super) struct Prepared {
    pub text: Entity<TextViewState>,
    pub len: usize,
    pub frame: usize,
    pub prepare: Option<Task<()>>,
    pub _updates: Subscription,
}

pub(super) struct StepBoxes {
    pub command: Entity<CommandBox>,
    pub output: Entity<OutputBox>,
    pub title: String,
    pub files: Vec<String>,
    pub shown: String,
    pub fields: Vec<Field>,
    pub has_output: bool,
    pub workspace: Option<PathBuf>,
    pub changed: u64,
    pub frame: usize,
}

pub(super) struct Transcript {
    pub list: ListState,
    focus: FocusHandle,
    pub rows: Vec<Row>,
    turns: usize,
    changed: BTreeSet<usize>,
    pub answers: HashMap<TextKey, Prepared>,
    pub steps: HashMap<(usize, usize), StepBoxes>,
    open: BTreeSet<usize>,
    pub frame: usize,
    pub pinned: bool,
    /// Only pictures begin later than with the first turn.
    first: usize,
    problem: Option<(usize, bool)>,
}

impl Transcript {
    pub fn new(cx: &App) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(240.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            list,
            focus: cx.focus_handle().tab_stop(true),
            rows: Vec::new(),
            turns: 0,
            changed: BTreeSet::new(),
            answers: HashMap::new(),
            steps: HashMap::new(),
            open: BTreeSet::new(),
            frame: 0,
            pinned: false,
            first: 0,
            problem: None,
        }
    }

    pub fn forget_answers(&mut self) {
        self.answers.clear();
        self.steps.clear();
    }

    pub fn resized(&self) {
        self.list.remeasure();
    }

    pub fn changed(&mut self, change: &Changed) {
        self.changed.extend(change.turns.iter().copied());
    }

    pub fn set_pinned(&mut self, pinned: bool) {
        if self.pinned != pinned {
            self.pinned = pinned;
            self.list.remeasure();
        }
    }

    pub fn is_open(&self, turn: usize) -> bool {
        self.open.contains(&turn)
    }

    pub fn toggle(&mut self, turn: usize) {
        if !self.open.remove(&turn) {
            self.open.insert(turn);
        }
        self.changed.insert(turn);
        self.list.pause_following_tail();
    }

    pub fn remeasure(&self, turn: usize, part: Part) {
        let place = self.place(turn);
        if let Some(row) = self.rows[place.clone()]
            .iter()
            .position(|row| row.part == part)
        {
            let row = place.start + row;
            self.list.remeasure_items(row..row + 1);
        }
    }

    fn place(&self, turn: usize) -> Range<usize> {
        self.rows.partition_point(|row| row.turn < turn)
            ..self.rows.partition_point(|row| row.turn <= turn)
    }

    fn clear(&mut self) {
        self.rows.clear();
        self.turns = 0;
        self.forget_answers();
        self.list.reset(0);
        self.list.set_follow_mode(FollowMode::Tail);
    }

    fn sync(&mut self, turns: &[Turn], problem: Option<(usize, bool)>) {
        if turns.len() < self.turns {
            self.clear();
        }
        if self.problem != problem {
            self.changed.extend(self.problem.map(|(turn, _)| turn));
            self.changed.extend(problem.map(|(turn, _)| turn));
            self.problem = problem;
        }
        for turn in std::mem::take(&mut self.changed) {
            if (self.first..self.turns).contains(&turn) {
                let mut rows = Vec::new();
                self.add_rows(turn, &turns[turn], &mut rows);
                self.replace(turn, rows);
            }
        }
        let old = self.rows.len();
        let mut rows = std::mem::take(&mut self.rows);
        let known = self.turns.max(self.first);
        for (index, turn) in turns.iter().enumerate().skip(known) {
            self.add_rows(index, turn, &mut rows);
        }
        self.rows = rows;
        self.turns = turns.len();
        self.splice(old..old, self.rows.len() - old);
        self.frame += 1;
        let frame = self.frame;
        self.answers
            .retain(|_, answer| frame - answer.frame <= KEPT_FRAMES);
        self.steps
            .retain(|_, step| frame - step.frame <= KEPT_FRAMES);
    }

    fn add_rows(&self, index: usize, turn: &Turn, rows: &mut Vec<Row>) {
        let mut add = |part, version| {
            rows.push(Row {
                turn: index,
                part,
                version,
            })
        };
        let Turn::Agent(turn) = turn else {
            return add(Part::Message, 0);
        };
        let open = self.is_open(index);
        let problem = self.problem.filter(|(turn, _)| *turn == index);
        if problem.is_none()
            && (turn.has_summary()
                || turn
                    .blocks
                    .iter()
                    .any(|block| matches!(block, Block::Text(_))))
        {
            add(Part::Summary, 0);
        }
        if open {
            if !turn.plan.is_empty() {
                add(Part::Plan, 0);
            }
            for (step, tool) in turn.tools.iter().enumerate() {
                add(Part::Step(step), tool.changed);
            }
        }
        for (block, content) in turn.blocks.iter().enumerate() {
            match content {
                Block::Text(passage) => {
                    for (piece, text) in passage.pieces.iter().enumerate() {
                        add(Part::Answer(block, piece), text.len() as u64);
                    }
                }
                Block::Thought(passage) if open => {
                    for (piece, text) in passage.pieces.iter().enumerate() {
                        add(Part::Thought(block, piece), text.len() as u64);
                    }
                }
                Block::Thought(_) => {}
                Block::Notice(_) => add(Part::Notice(block), 0),
                Block::Question(question) => {
                    let answered = turn.questions[*question].answer.is_some();
                    add(Part::Question(*question), answered.into());
                }
            }
        }
        if let Some((_, alternate)) = problem {
            add(Part::StartProblem, alternate.into());
        } else if (turn.ending.as_ref()).is_some_and(|ending| ending.text.is_some()) {
            add(Part::Ending, 0);
        }
    }

    /// Tells the list only about the rows of the turn that are other ones now.
    fn replace(&mut self, turn: usize, new: Vec<Row>) {
        let place = self.place(turn);
        let old = &self.rows[place.clone()];
        let same = |(old, new): &(&Row, &Row)| old.part == new.part;
        let head = old.iter().zip(&new).take_while(same).count();
        let tail = (old[head..].iter().rev())
            .zip(new[head..].iter().rev())
            .take_while(same)
            .count();
        let (old_end, new_end) = (old.len() - tail, new.len() - tail);
        let other: Vec<usize> = (0..head)
            .map(|row| (row, row))
            .chain((0..tail).map(|row| (old_end + row, new_end + row)))
            .filter(|&(before, now)| old[before].version != new[now].version)
            .map(|(_, now)| place.start + now)
            .collect();
        let start = place.start;
        self.rows.splice(place, new);
        self.splice(start + head..start + old_end, new_end - head);
        for row in other {
            self.list.remeasure_items(row..row + 1);
        }
    }

    fn splice(&self, old: Range<usize>, count: usize) {
        if count <= FEW {
            if count + old.len() > 0 {
                self.list.splice(old, count);
            }
            return;
        }
        let follows = self.list.is_following_tail();
        let mut top = self.list.logical_scroll_top();
        self.list
            .reset_with_uniform_height(self.rows.len(), ESTIMATE);
        if follows {
            self.list.set_follow_mode(FollowMode::Tail);
        } else {
            if top.item_ix >= old.end {
                top.item_ix = top.item_ix + count - old.len();
            }
            self.list.scroll_to(top);
        }
    }
}

impl ConversationPage {
    pub(super) fn sync_transcript(&mut self, cx: &App) {
        #[cfg(all(test, feature = "example"))]
        if self.key == essorun_desktop::example::key(essorun_desktop::example::Scene::Login)
            && let Some(start) = cx.try_global::<crate::testing::ConversationPictureStart>()
            && start.0 != self.transcript.first
        {
            self.transcript.clear();
            self.transcript.first = start.0;
        }
        let state = self.state.read(cx);
        let conversation = state.conversation(&self.key);
        let problem = state.start_problem(&self.key).map(|problem| {
            (
                problem.turn,
                state.other_agent(&self.key, problem.entry).is_some(),
            )
        });
        self.transcript.sync(
            conversation.map_or(&[], |view| &view.history.turns),
            problem,
        );
    }

    pub(super) fn history_view(
        &self,
        scroll: ListState,
        short: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let focus = self.transcript.focus.clone();
        let keys = scroll.clone();
        div()
            .id("transcript")
            .test_support()
            .role(Role::ScrollView)
            .aria_label("Conversation history")
            .track_focus(&focus)
            .min_h(px(if short { 48. } else { 0. }))
            .flex_1()
            .overflow_hidden()
            .on_key_down(move |event, window, cx| {
                if !focus.is_focused(window) {
                    return;
                }
                let height = keys.viewport_bounds().size.height;
                match event.keystroke.key.as_str() {
                    "pageup" => keys.scroll_by(-height),
                    "pagedown" => keys.scroll_by(height),
                    "up" => keys.scroll_by(px(-20.)),
                    "down" => keys.scroll_by(px(20.)),
                    "home" => keys.scroll_to(ListOffset::default()),
                    "end" => keys.set_follow_mode(FollowMode::Tail),
                    _ => return,
                }
                window.refresh();
                cx.stop_propagation();
            })
            .child(
                list(scroll, cx.processor(Self::row))
                    .size_full()
                    .pt(px(13.))
                    .pb(px(6.)),
            )
    }
}
