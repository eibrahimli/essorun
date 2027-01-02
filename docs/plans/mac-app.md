# Plan: Mac app

**Status:** approved on 26 December 2026. M1 to M3 start now ([decision 0059](../decisions/0059-start-the-mac-app-now.md)). The [last section](#progress) shows how far each step is.

With the Mac app, the user controls all machines from one window. The [UI page](../ui.md) describes how it looks and works, and every screen is drawn in Figma. This plan says in which order the app is built, what it needs from the daemon and the server, and how each step is checked.

The steps are called M1 to M11, so that nobody mixes them up with the steps of the [server and daemon](server-and-daemon.md).

## Finished when

With the app, a user can:

1. **Work:** start Codex and Claude Code side by side, answer their questions, and stop them.
2. **Check:** see what an agent changed, and comment on a line.
3. **Leave:** close the app while agents work, open it later, and see everything they did.
4. **Schedule:** make, pause and delete a job, and see each of its runs.
5. **Use a terminal:** a plain one, an agent in its own terminal, and a copy of a chat.
6. **Use the VPS:** connect it, and work on it in the same way as on the Mac.
7. **Get back in:** use the 24 words on a Mac with no keys to open the history still available. Under the relay plan, [the administrator must allow recovery](../decisions/0082-a-server-on-the-internet.md#decision).

**It has failed if** a click allows more than the user read, a text that the user wrote is lost, something looks sent or finished that is not, or an agent or a job stops because the app was closed.

## Four risks, checked first

1. **Look and speed.** [GPUI](../decisions/0006-gpui-desktop-app.md) has not reached version 1.0. Can it draw the screens as they are in Figma? Does a conversation with 10,000 entries still move smoothly while four agents write at the same time?
2. **Terminals.** Do the agents' own terminals look right, and do they react to every key without a delay?
3. **Writing.** Can the message box handle all letters, different keyboards and a pasted picture?
4. **Resources.** How much memory does the app use, how fast does it open, and how long does a build take?

Step M1 answered these questions with a small program. M3 has replaced and removed it. The answers are in the [results](../results/mac-app-proof.md), and the [limits](#how-each-step-is-checked) for the later steps come from its numbers. If one answer is bad, the work stops and the maintainer decides how to go on.

## How the app is built

After M1, there are three new crates in the same Cargo workspace:

| Crate | What it does |
| --- | --- |
| `crates/client` | Talks to a daemon: directly on the same machine, and later through the server. The command-line tool uses it too |
| `crates/blocks` | The building blocks of every screen: colours, text styles, icons, buttons, rows, status marks and so on. It knows nothing about sessions |
| `crates/desktop` | The app: its state, the window and the pages |

```
pages ◄── state ◄── client ◄── daemons     what happened
pages ──► state ──► client ──► daemons     what the user wants
```

- **One state for the whole app.** It holds the projects, sessions and jobs of all machines. A page only reads the state and asks it to do something. It never talks to a daemon itself.
- **An example daemon.** It exists only in the development version, and answers with the names and texts of the drawings. So every page can be built, tested and compared with its drawing without a real agent.
- **The window never waits.** Everything that takes time happens in the background.
- **The daemon keeps the main copy.** The app remembers only its own things: tabs and parts, the look, the last agent and model, and text that was not sent yet. They are in the private folder of Essorun, which agents [cannot read](../architecture.md#where-data-is-kept).

## Steps

Each step ends with something you can try. It has a pull request of its own, or several small ones.

| Step | What is built | Needs | Try it |
| --- | --- | --- | --- |
| **M1. Proof** | A small program that answers the four questions above | Nothing | Split the window, scroll the long conversation, write in the message box, run an agent in the terminal |
| **M2. Building blocks** | All colours, text styles, icons, buttons, rows and status marks of the Mac screens, in dark and light | M1 | A window that shows every block, next to its drawing |
| **M3. Window** | The list on the left, tabs, free splitting, conversations, a new session, the project page, and the menu bar with the usual shortcuts. All of it with the example daemon | M2 | Click through the app |
| **M4. Sessions** | The same pages with the real daemon of this Mac | M3, steps 3 and 4 | Work with Codex and Claude Code on the Mac |
| **M5. Changed files** | What an agent changed, and comments on lines | M4 | Comment on a line, and the agent repairs it |
| **M6. Jobs** | All jobs, the runs of one job, a new job, and jobs under "Needs you" | M4, step 3 | Plan a job and watch it start |
| **M7. Terminals** | The daemon runs terminals, and the app shows them | M4 | Open a copy of a chat in Codex |
| **M8. Machines and devices** | First start, recovery key, pairing, getting back in, the settings, and work through the server | M4, step 5 | Start a session on the VPS, close the Mac, and read the result later |
| **M9. More choices** | Pictures and files, renaming, work without a new worktree, permission modes, and all five agents | M4, steps 5 and 7 | Send a screenshot to an agent |
| **M10. Package** | An app that is installed, opened and updated like any other, with notifications and the licences of its libraries | M4 | Open it from the Applications folder |
| **M11. Final check** | The seven points above, with a real project | All | The maintainer decides whether it is finished |

- A step number without an M belongs to the plan of the server and daemon.
- M4 is the first step that changes the daemon and the shared core. So it waits until steps 3 and 4 are merged, and nobody works on the same files at the same time.
- After M4, the steps M5, M6, M7 and M10 do not need each other. Their order can change.
- Until M8, the app works only with the daemon of this Mac and needs no keys. Buttons for later steps are grey until then.

### Which screens belong to which step

These are all 44 screens of the Mac, with the names from the [UI page](../ui.md#which-screens-are-drawn).

| Step | Screens |
| --- | --- |
| M3 | Main window, more choices, two agents, four parts, drag a session to split, menu of a tab, new session with the list of models and the reasoning, project, menu of a session, look |
| M4 | Project settings, no projects, agent not signed in, Essorun is not running |
| M5 | Changed files |
| M6 | Jobs, new job, save a job with Full access |
| M7 | Terminal button of a chat, copy of a chat in a terminal, plain terminal below a chat, new session with Terminal, an agent in its own terminal, plain terminal |
| M8 | Welcome, recovery key, check the words, add a machine, connect this Mac, the three ways, type the 24 words, machines, devices, add a phone, remove a device, recovery key in the settings, private network off |
| M9 | A message with pictures and a file, new session in the project's own folder, warning when another session works there, choose the permission mode, warning before Full access, rename a session |
| M10 | Notifications |

### What can be built at the same time

Several builders can work on one step. First, one of them builds what the others need.

| Step | First | Then at the same time |
| --- | --- | --- |
| M1 | An empty window with the fonts and colours | Look and speed; terminals; writing. The resources are measured at the end |
| M2 | Colours, text styles, fonts, icons, the window that shows all blocks, and the button as an example for the rest | Status marks; small controls, such as switch and checkbox; rows; menus and windows on top of a page; message boxes; the cards for questions and problems; tabs |
| M3 | The state, the example daemon, and a window with the list and one empty part | The list on the left; tabs and splitting; the conversation; a new session; the project page and the look |
| M4 | `crates/client`, and news about all sessions in the daemon | The list; the conversation with questions and stop; a new session; archive and delete; problems |
| M5 | Changed files in the daemon | The page; comments on lines |
| M6 | Jobs in the state | The list and the page of a job; a new job; jobs under "Needs you" |
| M7 | Terminals in the daemon, and the page that shows one | Each agent in its own terminal; the copy of a chat; the terminal below a chat |
| M8 | The way through the server in `crates/client` | First start and pairing; getting back in; machines and devices; work without a connection |
| M9 | Nothing | Each of the four choices |
| M10 | The package | Notifications; updates |

Three rules keep the builders out of each other's way:

- Each page has its own folder, and each building block has its own file. A builder changes only their own.
- Only one builder at a time changes what all of them share: the colours, the state, the example daemon, `Cargo.toml` and `crates/core/src/api.rs`.
- Somebody who did not build it compares each page and block with this plan and with the drawing.

## What the daemon has to learn

| What | Today | For |
| --- | --- | --- |
| News about a machine | `Watch` sends the status, projects, all sessions and jobs, then changes and deletions | M4 |
| The number of changed files of a session | Included in machine news. The number can be unknown | M4 |
| Delete a reviewed session | `DeleteReviewed` checks the title, state, archive flag and unmerged work warning | M4 |
| The changed files of a session, with their lines | `ChangedFiles` compares the workspace with the commit where the work began | M5 |
| Which finished and failed jobs the user has seen | It is not saved | M6 |
| Terminals: open, type, change the size, close, show earlier output again, and start an agent in one, also with a copy of a chat | [Planned together with the apps](../decisions/0056-chat-or-terminal.md) | M7 |
| Free disk space, the safety check, and limits that the user can change | It warns when the disk is almost full, and the limits are fixed | M8 |

- Each row is a small pull request of its own, before the page that needs it, with tests on Linux and on the Mac.
- All of this also has to pass through the server. So it should be known before step 5 decides how messages look.
- The way through the server belongs in `crates/client`, so that the app and the command-line tool share it.

The file count includes edits and removals, new files that Git does not ignore, and paths changed in commits since the session began. A rename can count twice. In the project's own folder, the user's edits count too. Edits by hand are counted with the next change of the session or the next time somebody starts watching after everyone has disconnected. The count leaves out the contents of nested Git projects and submodules. A sparse checkout or an unavailable workspace can have an unknown count. A file that Git normally passes through an external filter can count as changed.

The review shows the difference that remains. A file changed and then restored can appear in the count above the chat and be absent from the review. The [filters](../decisions/0081-changed-files.md) use the paths reported by completed file operations. Each matching file shows its whole difference, including any edits by hand. A shared file can contain work from several turns.

For reviewed deletion, the daemon checks the session and its work before closing the agent, then checks again. If closing the agent changes the work, the session stays and the next message opens the agent again. The warning describes how much work is there. Different edits can produce the same warning, and another program or a person can still edit the folder.

## What is not drawn

The [UI page](../ui.md#not-decided-or-not-drawn) lists it. The builder makes it from the building blocks that exist, without new colours or sizes, and shows a picture in the pull request. The maintainer decides.

## Questions before each step

They are in the [open questions](../open-questions.md). A step starts when the maintainer has answered its questions. Those of M3 are answered: [which sessions the list shows](../decisions/0067-recent-sessions-in-the-list.md), [how small a part can be](../decisions/0068-smallest-size-of-a-part.md), and [with which tabs the app opens](../decisions/0069-open-with-the-tabs-of-last-time.md). The question of M4 is answered too: [the app offers another agent when one cannot start](../decisions/0073-offer-the-other-agent.md). So are those of M6: [when a job leaves "Needs you"](../decisions/0092-when-a-job-leaves-needs-you.md) and [which buttons it has](../decisions/0093-buttons-of-a-job.md).

| Before | Questions |
| --- | --- |
| M7 | How long does a terminal stay open? Is **Open a copy** there only for agents that can do it? |
| M8 | What does the page of a machine show? Does a new recovery key ask for the fingerprint first? Does the app try again by itself while the server does not answer? |
| M9 | In which mode does a new session start? Does **Full access** count for one session only, and which warning comes before it? Are the [suggestions about the names](../open-questions.md#apps) right? |
| M10 | Which notifications does the Mac show? How is the app signed and updated? Does it bring the command-line tool with it? How do the connectors get Node.js? Which Macs can use it? |

For M10: an app that opens on other Macs without a warning needs [Apple's paid account](https://developer.apple.com/programs/), which costs 99 US dollars a year.

## How each step is checked

1. Everything that needs no window has normal tests, for example how the steps of an agent become "Worked for 4 min, read 12 files".
2. Every page has tests in a hidden window. They click and type, and compare places and sizes with the drawing.
3. The app takes a picture of every page, in dark and light and in the size of the drawings (1440 × 900). It is laid next to the drawing. Each difference is repaired, or explained in the pull request.
4. Everything can be reached with the keyboard, and has a name for the screen reader.
5. From M4 on, every step is also tried with the real Codex and Claude Code.
6. The optimised build stays within these limits on the maintainer's Mac:

| What | Limit |
| --- | --- |
| The work of the processor for one new picture, also while a long conversation moves | 8.3 ms |
| From a key in the terminal to its finished picture, in the app itself | 5 ms |
| Until the window is there | 0.5 s |
| Memory with four long conversations | 200 MB |

## Not in this plan

The phone apps, versions for Windows and Linux, moving a running session between machines, and notifications on phones.

## Notes for the builder

- The work is done on the maintainer's own Mac. Only one build or test runs at a time, with at most 4 processor cores and a low priority.
- M1 tried these libraries, and the maintainer [chose them](../decisions/0065-gpui-kit-and-alacritty-terminal.md). Both have the Apache-2.0 licence:
  - [GPUI Kit](https://github.com/longbridge/gpui-kit) 1.1, without its ready-made look. It brings GPUI 0.3, the text box, long lists, tabs and splitting, Markdown, and tools that click through a window and take pictures.
  - [`alacritty_terminal`](https://crates.io/crates/alacritty_terminal) 0.26. It understands what a program writes into a terminal, and Essorun draws it. The other option, [`libghostty-vt`](https://github.com/uzaaft/libghostty-rs), needs one more compiler.
- This command opens the window with all building blocks: `cargo run -p essorun-blocks --features testing --example gallery`. It has to run in the folder `crates/blocks`, because the Mac app needs a newer Rust than the rest. After `--`, it accepts `--light`, `--group cards` for one group, and `--drawings <folder>` to show the drawings next to the blocks.
- Run `cargo run -p essorun-desktop` from `crates/desktop` to open the app with the daemon of this Mac. Add `-- --light` or `-- --dark` to choose a look.
- Run `cargo run -p essorun-desktop --features example -- --example` for the drawn tabs. After `--example`, add `--entries 10000` for long conversations or `--writing` for agents that write all the time. The example keeps its tabs and texts in `Essorun Example`.
- This command measures the speed: `cargo test --release -p essorun-desktop --all-features measure_ -- --ignored --nocapture --test-threads=1`.
- The code of the terminal from M1 is in commit 555f492, in `crates/desktop-proof/src/terminal`. M7 can start from it.
- The tests that make pictures need the graphics card, so they run only with `-- --include-ignored`. The check on GitHub leaves them out. With the variable `ESSORUN_PICTURES`, they save their pictures in that folder.
- Dictation starts only in a real Mac app (`.app`), as the [proof](../results/mac-app-proof.md#tried-by-hand) showed. A test by hand that needs dictation has to use an `.app`.
- The tools that click through the app are never in the installed version. With them, another program on the Mac could control the app.
- The app never writes the text of a conversation into a log.
- The libraries of the app are only for the Mac, so builds on Linux leave them out. On GitHub, the app gets a check of its own, which runs only when the app or a crate that it uses has changed. The general check leaves the app out.
- The maintainer gives the drawings to the builder. Icons and status marks are used as SVG files from Figma. Pictures of the screens stay out of the repository, except the four on the UI page.
- The parts and their lines are written in Essorun, because GPUI Kit has no smallest size that the app can choose, and no double click on the line between two parts.
- Left to the builder: the names of modules, how the state is stored, and how the example daemon is written.

## Progress

| Step | Status |
| --- | --- |
| M1. Proof | Done. The [results](../results/mac-app-proof.md) are written, and the libraries are [decided](../decisions/0065-gpui-kit-and-alacritty-terminal.md) |
| M2. Building blocks | Done. What was not drawn is a [suggestion](../open-questions.md#apps) |
| M3. Window | Done. What was not drawn is a [suggestion](../open-questions.md#apps) |
| M4. Sessions | Done. What was not drawn is a [suggestion](../open-questions.md#apps) |
| M5. Changed files | Done. The [Commit button can wait](../decisions/0081-changed-files.md) |
| M6. Jobs | Built, and waits for the maintainer. Finished and failed jobs come under "Needs you" when the daemon remembers which runs were seen. What was not drawn is a [suggestion](../open-questions.md#apps) |
| M7. Terminals | Not started |
| M8. Machines and devices | Not started |
| M9. More choices | Not started |
| M10. Package | Not started |
| M11. Final check | Not started |
