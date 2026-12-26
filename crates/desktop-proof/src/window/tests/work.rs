//! How much work the window is.

use super::*;
use crate::report::Summary;

#[test]
fn the_window_scrolls_by_itself_and_turns_round() {
    let mut window = Opened::with_entries(2, 20, false);
    let main = window.main.clone();
    let conversation = window.conversation(LOGIN);
    let mut distance = px(-40.);
    let mut seen = Vec::new();
    for _ in 0..200 {
        distance = window.update(|_, cx| speed::step(&main, distance, cx));
        let top = window.update(|_, cx| conversation.read(cx).list.logical_scroll_top());
        seen.push(top.item_ix);
    }
    let first = seen.iter().position(|top| *top == 0);
    let first = first.expect("it reached the beginning");
    assert!(seen[first..].iter().any(|top| *top > 10), "{seen:?}");
}

/// What the window had to do in each step of 1/120 second.
#[derive(Default)]
struct Work {
    /// The agents write and the user scrolls.
    updates: Vec<Duration>,
    /// Each whole time that the window was drawn, without the graphics card.
    /// Some of them also take over an answer that was understood.
    draws: Vec<Duration>,
    /// An update with all the draws that follow from it. A hidden window is
    /// drawn once for each part that has something new. A real one waits
    /// for its next picture, so this is more than it needs. Without anything new,
    /// there is no time.
    steps: Vec<Option<Duration>>,
    /// Mostly Markdown. In the real app, this happens in the background.
    others: Vec<Duration>,
}

const STEP: Duration = Duration::from_nanos(1_000_000_000 / 120);

impl Work {
    /// Does what happens until the next picture. `scroll` says how far each
    /// part moves, and gets how much of it can be seen.
    fn step(
        &mut self,
        window: &mut Opened,
        parts: &[Entity<Conversation>],
        scroll: impl Fn(Pixels) -> Pixels,
    ) -> bool {
        let drawn = |cx: &App| -> usize { parts.iter().map(|part| part.read(cx).frame).sum() };
        let writes = self.steps.len().is_multiple_of(4);
        let draws = self.draws.len();
        let mut moved = false;
        let (cx, handle) = (&mut window.hidden.cx, window.hidden.window);
        let (mut step, mut before, begin) = cx
            .update_window(handle, |_, window, cx| {
                let begin = Instant::now();
                for part in parts {
                    part.update(cx, |part, cx| {
                        if writes {
                            part.write(cx);
                        }
                        let distance = scroll(part.list.viewport_bounds().size.height);
                        if distance != px(0.) {
                            moved |= part.scroll(distance, cx);
                        }
                    });
                }
                let update = begin.elapsed();
                self.updates.push(update);
                let begin = Instant::now();
                if moved {
                    window.draw(cx).clear(cx);
                    self.draws.push(begin.elapsed());
                }
                let step = update + begin.elapsed();
                (step, drawn(cx), Instant::now())
            })
            .expect("the window is open");
        // The window is also drawn at the end of an update that changed it.
        let mut note = |time: Duration, now: usize| {
            if now == before {
                return false;
            }
            before = now;
            self.draws.push(time);
            step += time;
            true
        };
        note(begin.elapsed(), cx.update(|cx| drawn(cx)));
        loop {
            let begin = Instant::now();
            if !cx.background_executor.tick() {
                break;
            }
            let time = begin.elapsed();
            if !note(time, cx.update(|cx| drawn(cx))) {
                self.others.push(time);
            }
        }
        let is_new = self.draws.len() > draws;
        self.steps.push(is_new.then_some(step));
        moved
    }

    fn print(&self, name: &str) {
        let seconds = STEP.as_secs_f64() * self.steps.len() as f64;
        let ms = |time: Duration| time.as_secs_f64() * 1_000.;
        let each = |times: &[Duration]| {
            let summary = Summary::of(times).expect("something happened");
            format!(
                "median {:.2} ms, 95th {:.2} ms, 99th {:.2} ms, worst {:.2} ms",
                ms(summary.median),
                ms(summary.slow),
                ms(summary.very_slow),
                ms(summary.worst)
            )
        };
        let per_second = |times: &[Duration]| {
            let all: Duration = times.iter().sum();
            ms(all) / seconds
        };
        let steps: Vec<Duration> = self.steps.iter().copied().flatten().collect();
        let late = steps.iter().filter(|step| **step > STEP).count();
        println!(
            "\n{name}: {} steps, {seconds:.1} s of use",
            self.steps.len()
        );
        println!("  update:     {}", each(&self.updates));
        println!("  one draw:   {}", each(&self.draws));
        println!("  whole step: {}", each(&steps));
        println!(
            "  {late} of the {} steps with a new picture needed more than 8.3 ms",
            steps.len()
        );
        println!("  background: {}", each(&self.others));
        println!(
            "  in each second: {:.0} ms of work for the window, {:.0} ms in the background, \
             {:.0} draws",
            per_second(&steps),
            per_second(&self.others),
            self.draws.len() as f64 / seconds
        );
    }
}

fn all_conversations(window: &mut Opened) -> Vec<Entity<Conversation>> {
    [LOGIN, PAGES, TRANSLATE, INVOICES]
        .map(|session| window.conversation(session))
        .into()
}

/// The entries that can be seen in a part.
fn visible(part: &Conversation) -> impl Iterator<Item = usize> {
    let end = part.list.viewport_bounds().bottom();
    let first = part.list.logical_scroll_top().item_ix;
    (first..part.entries.len()).take_while(move |entry| {
        let bounds = part.list.bounds_for_item(*entry);
        bounds.is_some_and(|bounds| bounds.top() < end)
    })
}

/// Prints how much work the window has with four parts and four agents that
/// write 30 times in each second. A screen with 120 pictures in each second
/// leaves 8.3 ms for one.
#[test]
#[ignore = "only for its numbers"]
fn measure_four_parts_with_four_writing_agents() {
    through_all_entries();
    slowly();
    with_long_answers();
}

/// As fast as a part can go without leaving an entry out.
fn through_all_entries() {
    const ENTRIES: usize = 10_000;
    let mut window = Opened::with_entries(4, ENTRIES, true);
    let parts = all_conversations(&mut window);
    let mut seen = vec![vec![false; ENTRIES]; parts.len()];
    let mut work = Work::default();
    loop {
        window.update(|_, cx| {
            for (part, seen) in parts.iter().zip(&mut seen) {
                for entry in visible(part.read(cx)).take_while(|entry| *entry < ENTRIES) {
                    seen[entry] = true;
                }
            }
        });
        if !work.step(&mut window, &parts, |height| -(height - px(20.))) {
            break;
        }
    }
    for seen in seen {
        let missing = seen.iter().filter(|seen| !**seen).count();
        assert_eq!(missing, 0, "every entry was seen in every part");
    }
    let turns = window.entries(LOGIN).len() - ENTRIES;
    assert!(turns > 10, "the agents wrote meanwhile");
    work.print("Up through all 10,000 entries in each part");
}

fn slowly() {
    let mut window = Opened::with_entries(4, 10_000, true);
    let parts = all_conversations(&mut window);
    let mut work = Work::default();
    for _ in 0..600 {
        assert!(work.step(&mut window, &parts, |_| px(-40.)));
    }
    work.print("40 points in each step");
}

/// Four answers with at least 20 KB, which can be seen while they grow.
fn with_long_answers() {
    let mut window = Opened::with_entries(4, 10_000, true);
    let parts = all_conversations(&mut window);
    let long = |seed: usize| {
        let mut text = String::new();
        for turn in 0.. {
            text.push_str(&story::written(seed, turn));
            text.push_str("\n\n");
            if text.len() > 20_000 {
                break;
            }
        }
        text
    };
    window.update(|_, cx| {
        for (seed, part) in parts.iter().enumerate() {
            part.update(cx, |part, cx| {
                let last = part.entries.len() - 1;
                let Entry::Agent(turn) = &mut part.entries[last] else {
                    panic!("the agent writes");
                };
                turn.answer = long(seed);
                for piece in ["```ts", "\n- "] {
                    assert!(turn.answer.contains(piece), "{piece:?} is missing");
                }
                part.answers.remove(&last);
                part.writer.as_mut().expect("it writes").rest = long(seed + 10);
                part.list.remeasure_items(last..last + 1);
                cx.notify();
            });
        }
    });
    window.draw();
    let on_screen = |window: &mut Opened| -> Vec<usize> {
        window.update(|_, cx| {
            let length = |part: &Entity<Conversation>| {
                let part = part.read(cx);
                let last = part.entries.len() - 1;
                assert!(visible(part).any(|entry| entry == last));
                part.answers[&last].text.read(cx).rendered_text().len()
            };
            parts.iter().map(length).collect()
        })
    };
    let before = on_screen(&mut window);
    let mut work = Work::default();
    for _ in 0..240 {
        work.step(&mut window, &parts, |_| px(0.));
    }
    // 60 pieces with 9 letters each, some of them only for the Markdown.
    for (before, after) in before.into_iter().zip(on_screen(&mut window)) {
        assert!(before > 15_000, "{before}");
        assert!(after > before + 400, "it grew from {before} to {after}");
    }
    work.print("Four visible answers with 20 KB that grow");
}
