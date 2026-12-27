# Results of step M1: the proof of the Mac app

**Date:** 26 December 2026. **System:** MacBook Pro with an M5 Pro chip and 48 GB of memory, macOS 27.3.

Step M1 of the [plan](../plans/mac-app.md) asks [four questions](../plans/mac-app.md#four-risks-checked-first). A small program answered them. Step M3 has replaced and removed it. Its code is in commit 555f492, in `crates/desktop-proof`.

| Question | Answer |
| --- | --- |
| **Look and speed.** Can GPUI draw the screens as they are in Figma, and does a long conversation move smoothly? | Yes. The main window is almost the same as its drawing. With four parts, 10,000 entries in each and four writing agents, the processor needs less than 8.3 ms for every picture, which is enough for 120 pictures a second |
| **Terminals.** Do the agents' own terminals look right and react without a delay? | Yes. Codex and Claude Code both worked in it. The program itself adds about half a millisecond between a key and the finished picture |
| **Writing.** Can the message box handle all letters, different keyboards and a pasted picture? | Letters and pictures: yes. Dictation starts, but only when the program is a real Mac app (`.app`). Other keyboards pass the tests, but nobody has tried one by hand. [Four points](#writing) are open |
| **Resources.** Memory, opening and building? | Good. The window opens in 0.1 to 0.5 s. The app needs 54 to 91 MB, measured with a hidden window. A small change is built in 2 seconds |

**The measurements used a hidden window**, so that they did not disturb the work on this Mac. After that, the maintainer [tried the program by hand](#tried-by-hand). What is still open is in [Not tested](#not-tested).

## What was used

| Part | Version | Licence |
| --- | --- | --- |
| [GPUI Kit](https://github.com/longbridge/gpui-kit), without its ready-made look | 1.1.0 | Apache-2.0 |
| [GPUI](https://gpui.rs), which comes with it | 0.3.0 | Apache-2.0 |
| [`alacritty_terminal`](https://crates.io/crates/alacritty_terminal) | 0.26.0 | Apache-2.0 |
| [IBM Plex](https://github.com/IBM/plex) Sans and Mono, as part of the program | 3.006 and 2.005 | OFL-1.1 |
| Rust, only for the Mac app | 1.100.1 | |
| Codex and Claude Code | 0.180.0 and 2.1.353 | |

- **A newer Rust.** GPUI 0.3 does not build with Rust 1.99, which the rest of Essorun uses. It always follows the newest Rust. The Mac app therefore has a Rust version of its own, and everything else stays on 1.99.
- **Licences.** No library has a GPL or AGPL licence. One small library, `option-ext`, has the MPL-2.0. It may be used in an MIT program, but changes to its own files must stay open.
- **Nothing else changed.** The libraries of the server and the daemon kept their versions.

The maintainer [chose these libraries](../decisions/0065-gpui-kit-and-alacritty-terminal.md) after this proof.

## Look and speed

### Look

The window with one, two and four parts, and the outline while dragging, were drawn in dark and light and laid next to the drawings. Tests compare the most important places and sizes. They differ by 1 point at most.

What still looks different:

- Text looks slightly bolder than in Figma.
- Code inside a sentence stands about 1 point higher.
- A closing backtick in IBM Plex Sans lands on the letter before it. This comes from the font or the text system of macOS.

Splitting works with the docking part of GPUI Kit: a tab or a session from the list can be dragged to an edge or between two tabs, and Esc stops it. Two things from [decision 0055](../decisions/0055-split-the-window-freely.md) are not possible with it as it is:

- The smallest size of a part is always 100 points. So the outline also appears when there is too little room.
- A double click on the line between two parts cannot make both sides equal.

The very last tab of the window stays open, because an [empty part is not drawn](../ui.md#not-decided-or-not-drawn) yet. GPUI Kit can close it.

### Speed

Four parts, 10,000 entries in each, and an agent in each part that writes about 30 times a second. All times are for the optimised build.

| What happens | Median | 95 of 100 below | 99 of 100 below | Worst |
| --- | --- | --- | --- | --- |
| Scroll through all 10,000 entries, almost one page in each step | 1.6 ms | 2.0 ms | 2.1 ms | 4.5 ms |
| Scroll slowly | 1.0 ms | 1.4 ms | 3.1 ms | 3.5 ms |
| Four long answers (20 KB each) grow in view | 6.1 ms | 6.4 ms | 6.5 ms | 6.8 ms |

- **What the time is:** all work of the processor for one new picture. At 120 pictures a second there are 8.3 ms for it. The 120 steps in a second are simulated.
- **The graphics card** needs at most 6.7 ms more for the whole window. This includes copying the picture back, which a real window does not do. It works at the same time as the processor, not after it.
- **The number of entries does not matter**, because only the visible ones are drawn.
- **Long answers are the slow case.** GPUI Kit draws every paragraph of a visible answer, also the ones outside the window. An answer that is much longer than 20 KB costs more. **Suggestion for M3:** cut long answers into several entries.
- **The development build is much slower.** There, the long answers need about 56 ms. Smoothness can only be judged in the optimised build.

## Terminals

Real Codex (`gpt-6-luna`) and Claude Code (Haiku) ran in the terminal, in a small sample project. Typing, a new line with Shift-Return, the answer, colours and closing worked with both. After closing, no program was left.

| Time from a key to the finished picture | Median | 99 of 100 below | Worst |
| --- | --- | --- | --- |
| Drawn at once | 0.5 ms | 1.1 ms | 1.1 ms |
| Drawn at the pace of a screen, with at least 8.3 ms between two pictures | 10.7 ms | 11.0 ms | 11.0 ms |

- The first row is the delay of the program itself, with `cat` as the other side. The second row also contains the waiting for the next picture. The way from the keyboard to the program, the graphics card and the screen are not included.
- While a program writes without a pause, a picture of the terminal needs 1.4 ms at most. The longest time without a new picture was 29 ms, which is about three pictures of a fast screen. Part of it comes from the test, which does not always wake up in time.
- All 256 colours and true colours, all kinds of underlines, box and block graphics, wide characters, emoji and letters such as ə ğ ş are drawn right.

What M7 has to know:

- **Closing needs care.** A Mac does not let a program end while its last output is unread. Without a helper that reads it, closed terminals stayed in the background. The proof reads the rest, and ends the program by force after 2 seconds. The helper has to read often, because macOS gives only about 1 KB at a time. With a pause of 5 ms after each part, the check on GitHub ended a program too early.
- A child program that leaves the group of the terminal can survive.
- Programs in the terminal inherit some open files of the app. The daemon should close them first.
- An agent in the terminal cannot copy text to the clipboard of the Mac by itself. This is off, because any program could do it.
- Option writes letters, as on most keyboards. So shortcuts of an agent with Option do not work at first.

## Writing

The text box of GPUI Kit is used, with a frame of our own. All of this passes in tests:

- **Letters:** ə ğ ş ı İ ö ç ü ß, Polish and Vietnamese, Cyrillic, Greek, Arabic, Hebrew, Chinese, Japanese, Korean and emoji. Moving, deleting, selecting, undo, copy and paste treat what looks like one letter as one letter.
- **Unfinished text**, as with Pinyin or accents: Return does not send it.
- **Pictures:** PNG, JPEG and TIFF from the clipboard, several one after another, with a small preview that can be removed. With a picture of 5000 × 3000, the window goes on at once, and the preview follows in less than a second. This was measured in the development build and with a test clipboard.
- **Files** that were copied in the Finder appear as a path.

Four points are open. They come from reading the source of the libraries, and nobody has tried them on a real keyboard:

1. **Hold a key for an accent.** While the small menu is open, Return sends the message too early.
2. **Korean and dictation.** Dictation starts, but macOS changes text that was already written. This can put the cursor or a syllable in the wrong place.
3. **Arabic and Hebrew.** The left and right arrows go the wrong way for the eye.
4. **Text and picture together.** When a website copies both, only the text arrives. From several pictures copied at once, only the first arrives.

## Resources

| What | Result |
| --- | --- |
| Until the window is there, hidden | median 0.10 to 0.13 s, the first start after a build about 0.5 s |
| Memory, one part | 54 MB |
| Memory, four parts | 57 MB |
| Memory, one part with 10,000 entries | 78 MB |
| Memory, four parts with 10,000 entries each | 91 MB |
| First build, development | 41 s |
| First build, optimised | 83 s |
| Build after a small change, development | 1.7 s |
| Build after a small change, optimised | 24 s |
| Size of the program | 19 MB |

- Memory is the "footprint" that macOS counts for a program, after three seconds. In the first two seconds it is about 90 MB higher.
- A visible window probably needs about 40 MB more. It keeps up to three pictures of itself, with 20 MB each, and the hidden one had only one.
- All builds used 4 of the 18 processor cores with a low priority. The libraries were already downloaded.
- Apple's compiler for graphics programs is not needed. GPUI translates them when the app starts, which is part of the time above.

From these numbers come the [limits for the later steps](../plans/mac-app.md#how-each-step-is-checked). They leave room for the real pages.

## Tried by hand

The maintainer tried the optimised build in a visible window, with four parts and 10,000 entries in each.

| What | Result |
| --- | --- |
| Scroll with the trackpad | Smooth |
| Paste a real screenshot | Works. The small preview cannot be opened large. This is not needed for now |
| Drag a session from the list, or a tab of a lower part | Splits the window |
| Drag a tab of the top row | At first, the whole window moved. This is repaired |
| Drag the empty place beside the top tabs | Moves the window |
| Dictation, with the plain program started from a terminal | Does not start, although the **Edit** menu shows it |
| Dictation, with the same program as a real Mac app (`.app`) | Starts |
| Time until the window is there | 0.41 s at the first start, then 0.14 and 0.18 s |
| Time between two pictures | Median 8.3 ms, which is 120 pictures a second |

- **The top row of tabs** lies where macOS moves a window. Now the app decides itself what is moved. A hidden window cannot show this kind of mistake.
- **Dictation needs a real Mac app.** So a later test of it has to use an `.app`, not the plain program. The program also has an **Edit** menu now. Whether dictation needs this menu too was not tried.
- **Some pictures came after 33 ms.** GPUI draws only 30 pictures a second while another window is in front. This is probably the reason, because the numbers also count that time.
- **One pause of 2.7 s** without a new picture was measured. Its reason is not known. Moving the window or another window in front of it could be the reason.

## Not tested

- **Memory of a visible window.**
- **A real keyboard:** other keyboards, Pinyin, accents and the emoji picker.
- **Dictation of a longer text,** and whether the cursor stays in the right place.
- **Files from the Finder** on the real clipboard.
- **The screen reader.** The parts of the message box have names, but VoiceOver was not tried.
- **Other Macs,** older versions of macOS, and a screen with 60 pictures a second.
- **Long work** of an agent in the terminal, and four terminals at once.
- **Pages with real sessions.** Everything in the window is an example.

## What the maintainer decided

All questions of this proof are answered:

- The libraries and the newer Rust are [decided](../decisions/0065-gpui-kit-and-alacritty-terminal.md).
- The [limits](../plans/mac-app.md#how-each-step-is-checked) for speed and memory are part of the plan.
- Essorun builds the smallest size of a part and the double click on the line itself, in M3. It does not wait for GPUI Kit.

## Try it yourself

The program is no longer in the newest version, so get commit 555f492 first. Then go to the folder `crates/desktop-proof`, because the newer Rust is chosen there. The first line builds the program with 4 cores and a low priority. `--report` prints the measured times when the window closes.

```
nice -n 15 cargo build --release -j 4
cargo run --release -- --report
cargo run --release -- --parts 4 --entries 10000 --writing --report
cargo run --release -- terminal --report
cargo run --release -- terminal --folder <a small test project> -- codex -m gpt-6-luna
cargo run --release -- terminal --folder <a small test project> -- claude --model haiku
```

Dictation needs a real Mac app: a folder `Proof.app/Contents` with an `Info.plist`, and with the built program in `MacOS`. The proof does not make it by itself.

`--light` shows the light version. These commands repeat the measurements:

```
cargo test --release measure_ -- --ignored --nocapture --test-threads=1
```
