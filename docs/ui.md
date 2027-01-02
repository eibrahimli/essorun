# UI

**Status:** designed. Every screen of the Mac app and the Android app is drawn in Figma, in a dark and a light version. The Mac app is being built in the steps of its [plan](plans/mac-app.md), and the Android app after the server and the daemon ([decision 0059](decisions/0059-start-the-mac-app-now.md)).

This page describes how the apps look and work. The reasons are in the [decisions about the apps](decisions/README.md#the-apps).

## In short

| Topic | Choice |
| --- | --- |
| Look | [Compact and slightly rounded](decisions/0039-compact-look.md), with a dark and a light version of every screen |
| Colours | Black, white and grey. Colour only shows a status, except in [changed lines of code](decisions/0040-green-and-red-lines.md) and for the mode [**Full access**](decisions/0080-same-names-for-permission-modes.md) |
| Own character | [The three bands of the logo](decisions/0038-bands-show-the-status.md) show the status |
| Sessions | An agent is shown as a chat. On the Mac, a session can also be [a terminal](decisions/0056-chat-or-terminal.md) |
| Phone | Made for [quick answers](decisions/0035-phone-for-quick-answers.md). It opens with the "Needs you" list, then the sessions that are still running |
| Mac | [Tabs, in a window that can be split freely](decisions/0055-split-the-window-freely.md). It opens with [the tabs of last time](decisions/0069-open-with-the-tabs-of-last-time.md) |

"Needs you" lists agents that wait for an answer, [failed sessions](decisions/0077-a-failed-session-needs-you.md), failed jobs and finished jobs. A job leaves the list [when its run is opened](decisions/0092-when-a-job-leaves-needs-you.md).

## Look

The font is IBM Plex Sans. Code, commands, pairing codes and the terminal use IBM Plex Mono.

| Size | Mac | Phone |
| --- | --- | --- |
| Page title | 20 | 20 |
| Conversation | 13 | 15 |
| Lists | 13 in the list on the left, 12 in others | 15, with details in 13 |
| Buttons | 28 high | 44 to 48 high |
| Row in a list | 28 high in the list on the left | 55 high |
| List on the left | 264 wide | |
| Message box in a conversation | 46 high, and it grows with the text. The buttons are in a row [below it](decisions/0058-buttons-below-the-message-box.md) | 84 high, and it grows with the text |
| Rounded corners | 6 to 14 | 6 to 20 |

Small things such as buttons have the small corners, and large things such as a window on top of the page have the large ones.

On the phone, the area that reacts to a finger is at least 48 high, also when a button looks smaller.

**The same everywhere**

- Each icon has one meaning. For example, a gear opens the settings of the app, and sliders open the [settings of one project](decisions/0018-project-settings-on-the-machine.md).
- A button that cannot be used yet is grey.
- The time next to a session says how long it has been working or waiting.

### Colours

In Figma each colour exists twice, for example `Dark/Text` and `Light/Text`.

| Name | Dark | Light | Used for |
| --- | --- | --- | --- |
| Background | `#101216` | `#FFFFFF` | The page |
| List background | `#0B0D10` | `#F5F6F7` | The list on the Mac, the terminal |
| Raised | `#181B21` | `#F3F4F6` | Boxes, commands, message box |
| Selected | `#1F232A` | `#E6E8EC` | The chosen row |
| Line | `#282C33` | `#DADDE2` | Thin lines |
| Text | `#F4F5F6` | `#101216` | Main text |
| Text quiet | `#A3A8B2` | `#555B65` | Details |
| Text faint | `#878D98` | `#616771` | Times, numbers and small details |
| Main button | `#F4F5F6` | `#101216` | The one most important button |
| Main button text | `#101216` | `#FFFFFF` | Text on that button |
| Needs you | `#F2C14B` | `#C28800` | Yellow mark |
| Needs you text | `#F2C14B` | `#8A6000` | Yellow text |
| Failed | `#FF7A6E` | `#C4302B` | Red mark and text |
| Passed | `#5FCB8B` | `#1F7A47` | Green mark and text |
| New line | `#15291E` | `#DFF3E6` | Behind a new line of code |
| Removed line | `#331D1C` | `#FBE5E2` | Behind a removed line of code |

The status marks also use three greys for their bands: Band off, Band low and Band middle.

### Status marks

A small mark made of three bands stands next to every session and run.

| Status | Bands | Colour |
| --- | --- | --- |
| Working | They light up one after another | None |
| Needs you | All three, still | Yellow |
| Failed | The top band is missing | Red |
| Passed | All three | Green |
| Finished, not checked | The top band is only an outline | None |
| Skipped | Only outlines | None |
| Nothing is running | All three, pale | None |

A [terminal](decisions/0056-chat-or-terminal.md) has a terminal icon instead of a mark.

A word or a heading says the same, so nobody has to rely on colour alone. An interrupted job uses the mark of "Needs you". The small rows of the last runs of a job show only marks. Each result has its own shape there, and the page of the job has the words.

## The Mac app

| Dark | Light |
| --- | --- |
| <img src="images/mac-main-window-dark.png" alt="The main window on the Mac, dark: the list on the left, a conversation with Codex and a question for permission" width="430"> | <img src="images/mac-main-window-light.png" alt="The same window on the Mac, light" width="430"> |

```
┌───────────────┬──────────────────────────────┬ ─ ─ ─ ─ ─ ─ ┐
│ New session   │ tab │ tab │ tab │ +          │ tab │ +
├───────────────┼──────────────────────────────┤
│ Needs you     │ project, branch              │ Another part:
│ Jobs          │                              │ a session or
├───────────────┤  Conversation                │ changed files
│ Projects      │                              │
│  └ sessions   │                              │ (only when
├───────────────┤  [ Message                 ] │  split)
│ Machines    ⚙ │                              │
└───────────────┴──────────────────────────────┴ ─ ─ ─ ─ ─ ─ ┘
```

- Each tab is a session, a terminal, the changed files of a session, a project, the jobs or the settings.
- Dragging a tab, or a session from the list, [splits the window](decisions/0055-split-the-window-freely.md). An outline shows where it will land. A part has [a smallest size](decisions/0068-smallest-size-of-a-part.md).
- Below each project, the list shows the open sessions and those that [changed in the last 24 hours](decisions/0067-recent-sessions-in-the-list.md).
- The app opens with [the parts and tabs of last time](decisions/0069-open-with-the-tabs-of-last-time.md).
- [User messages stand on the right](decisions/0079-user-messages-on-the-right.md). Their bubbles are at most 80 percent of the column, and pictures and files sit above the text. The agent's name and work summary sit above its answer. Answers, questions and notices start on the left and use the whole column. The column is centred and is at most 710 points wide.
- The button **Terminal** of a chat [opens a copy of the conversation](decisions/0056-chat-or-terminal.md) in the agent's own terminal, or a plain terminal below the chat.
- A row [below the message box](decisions/0058-buttons-below-the-message-box.md) shows the machine, the permission mode, the model and the reasoning. In a narrow part [it stays one row](decisions/0071-one-row-below-the-box.md). On the phone they are inside the box, without the machine.

## The phone app

| Dark | Light |
| --- | --- |
| <img src="images/phone-home-dark.png" alt="Home on the phone, dark: two agents that need an answer, a failed job, a finished job and three working agents" width="300"> | <img src="images/phone-home-light.png" alt="The same screen on the phone, light" width="300"> |

```
┌──────────────────────────────┐
│ Needs you 2                ⚙ │
│ ┌──────────────────────────┐ │
│ │ Push this branch?        │ │
│ │ git push -u origin fix   │ │
│ │ [  Deny  ]   [  Allow  ] │ │
│ └──────────────────────────┘ │
│ Working 1                    │
│  Clean up old styles         │
│                          (+) │
├──────────────────────────────┤
│   Home    Projects    Jobs   │
└──────────────────────────────┘
```

- [Three buttons at the bottom](decisions/0036-three-places-on-the-phone.md) lead to the main places. The icon at the top opens machines and settings.
- The round button starts a new session.
- The terminal takes the place of the conversation, and a button leads back to the chat. This is the [first idea](open-questions.md#apps), and the Mac app works differently now.
- The terminal has an extra row of keys, such as Esc, Ctrl and the arrows, because a phone keyboard does not have them.

## How things work

| Part | How it works |
| --- | --- |
| Conversation | The steps of an agent are folded into one line, such as "Worked for 4 min". One tap opens them |
| Questions and permissions | The question, the full command and the buttons are together. [**Allow** counts once](decisions/0041-allow-means-once.md), and the conversation has **More choices**: deny and say why, which [stops the agent](decisions/0070-a-reason-stops-the-agent.md), or change the permission mode |
| Pictures and files | You can [add them to a message](decisions/0053-pictures-and-files-in-a-message.md) with **+**. They appear above the text |
| A working agent | You see what it is doing. [Stop takes the place of Send](decisions/0049-stop-a-working-agent.md) in the message box. You can keep writing your next message |
| A message for later | On the Mac, Cmd+Return while an agent works [puts the message into a queue](decisions/0085-messages-wait-in-a-queue.md). It waits in a row above the message box, where you can edit or remove it. After a stop, a failure or a restart the queue is paused until you press **Continue** |
| Menu of a session | [Rename, archive or delete it](decisions/0054-rename-a-session.md). It opens with a right click on the Mac, and by holding a finger on the session on the phone |
| New session | [One message box](decisions/0042-one-message-box.md), with buttons for the project, machine, agent, model, reasoning and [permission mode](#permission-modes). They are already filled in. On the Mac, they are [below the box](decisions/0058-buttons-below-the-message-box.md), a switch above it changes from Chat to [Terminal](decisions/0056-chat-or-terminal.md), and a checkbox decides about a [new worktree](decisions/0057-new-worktree-checkbox.md) |
| A machine that is asleep | [Nothing is sent to it](decisions/0043-no-work-for-a-sleeping-machine.md), and the VPS is offered |
| Jobs | [One row for each job](decisions/0044-one-row-for-each-job.md). Its page shows all runs, and there you can [pause or delete the job](decisions/0050-pause-or-delete-a-job.md), change it, and [run it now or again](decisions/0093-buttons-of-a-job.md). A new job has [a field for its name](decisions/0094-name-of-a-job.md). An open lock marks a job [with **Full access**](decisions/0052-permission-modes-for-jobs.md) |
| Changed files | The [file list](decisions/0081-changed-files.md) moves with the panel width. You can [comment on a line](decisions/0045-comment-on-a-line.md). There is no code editor |
| Pairing | [A QR code and a one-time code](decisions/0046-qr-code-and-one-time-code.md) |
| Recovery key | Setup [asks for three of the 24 words](decisions/0047-type-three-words.md) |
| No connection | You see [that something was not sent](decisions/0048-show-what-was-not-sent.md). Everything already on the device can still be read |
| Something is wrong | The screen says what happened and what to do next, for example the command to sign in to an agent |

## Permission modes

A permission mode says what the agent may do without asking. The user [chooses it before a session starts](decisions/0051-choose-the-permission-mode.md), and [also for each job](decisions/0052-permission-modes-for-jobs.md). [The names are the same for every agent](decisions/0080-same-names-for-permission-modes.md), from careful to free:

| Name | What the agent does |
| --- | --- |
| **Ask for approval** | It asks before risky steps |
| **Accept edits** | It changes files in its workspace without asking, and asks before other risky steps |
| **Approve for me** | A check of the agent answers its questions in the user's place |
| **Full access** | It never asks, and nothing keeps it inside its workspace |

Each agent uses these modes for the names in Essorun.

| Agent | Ask for approval | Accept edits | Approve for me | Full access |
| --- | --- | --- | --- | --- |
| Codex | Workspace access | – | Auto review | Full access |
| Claude Code | Manual | Accept edits | Auto | Bypass permissions |
| OpenCode | Set by Essorun | – | – | Set by Essorun |
| Antigravity CLI | Default | Accept edits | — | Only an option at the start |
| Gemini CLI | Default | Auto Edit | – | YOLO |

- **Full access** is yellow. On the Mac, a short explanation appears when the mouse is over a name.
- The mode is always visible in the conversation. A closed lock stands next to it, and an open lock next to **Full access**.
- A change starts with the next message. The daemon closes the old agent and opens the same conversation in the new mode. Antigravity CLI gets **Full access** when its program starts.
- Some modes depend on the machine or the model. Claude Code can leave **Approve for me** when a model cannot use it, and refuses **Full access** when it runs as the administrator.
- Plan mode, which most of these agents have, is not in the menu for now.
- The button for reasoning is there only when the model has levels to choose from.

In short Linux trials, Claude Code and OpenCode asked before a command. Codex stayed in its sandbox during **Approve for me**. Antigravity CLI asked in **Ask for approval**. Its **Accept edits** and **Full access** were tried with a fake agent. OpenCode used a free model. Gemini CLI was tried only with a made-up model. See [what each trial showed](results/step-7-agents-and-modes.md#what-we-saw) and [what the agents can reach](security.md#limits-of-permission-modes).

## Which screens are drawn

There are 59 screens for the phone and 44 for the Mac. Newer versions of some Mac screens stand beside them, for example with the messages on the right and with the buttons of a job. In Figma they are in the same groups as in this table, each with a heading.

| Group | Phone | Mac |
| --- | --- | --- |
| Main | Home, home with a long question, conversation, more choices, add a picture or file, a message with pictures and a file, a working agent, changed files, comment on a line, terminal, terminal with keyboard | Main window, more choices, a message with pictures and a file, two agents, four parts, drag a session to split, menu of a tab, changed files, terminal button of a chat, copy of a chat in a terminal, plain terminal below a chat |
| New session | New session, choose a machine, an agent, a model and the reasoning, permission modes of each of the five agents, warning before Full access, new session with Full access | New session with the list of models and the reasoning, new session in the project's own folder, warning when another session works there, choose the permission mode, warning before Full access, new session with Terminal, an agent in its own terminal, plain terminal |
| Projects | Projects, menu of a session, rename a session, delete a session, project settings | Project, project settings, menu of a session, rename a session |
| Jobs | Jobs, one job, pause or delete a job, a failed run, new job, permission mode of a job, save a job with Full access | Jobs, new job, save a job with Full access |
| First start | Welcome, recovery key, check the words, add a machine with the camera, add a machine with a typed code, machine added | Welcome, recovery key, check the words, add a machine, connect this Mac |
| Getting back in | The three ways, type the 24 words | The three ways, type the 24 words |
| Settings | Machines and settings, one machine, one device, add a device, recovery key, notifications, look | Machines, devices, add a phone, remove a device, recovery key, notifications, look |
| Empty | No sessions, no jobs, nothing needs you | No projects |
| Problems | Mac asleep, private network off, server does not answer, agent not signed in, interrupted job, disk almost full | Private network off, agent not signed in, Essorun is not running |

The names, texts, codes and models in the drawings are examples. Buttons, colours and text styles are shared parts in Figma: change one, and it changes on every screen.

## Not decided or not drawn

- Some buttons and settings in the drawings are only suggestions. They are listed in the [open questions](open-questions.md#apps).
- Not drawn: messages for a wrong code or a wrong word, the small menus for choosing a number, dragging a file into the window, dragging a session into the middle of a part or onto a row of tabs, an empty part, the message about a file that is too large, and how the bands move.
- Also not drawn for the Mac: the opened steps of an agent, lists, tables and long code in an answer, a question with several choices, the warning before a session is deleted, a session that is being prepared or waits for a free place, the button that starts another agent, the words to compare when pairing, and which machines do not know yet that a device was removed.
- The real pairing code is longer than the one in the drawings.
