# Open questions

Nothing here is decided. When a question is answered, it moves to the [decisions](decisions/README.md) and is removed from this list.

## Workspaces

- How are sessions backed up?
- Which package cache does the setup command use? The builder [suggests](decisions/0019-commands-in-a-sandbox.md) one that belongs to Essorun. This is how it is built now.
- Should Essorun fill Git submodules when it makes a workspace? Today it leaves their folders empty.
- A session without a [worktree of its own](decisions/0057-new-worktree-checkbox.md) works next to the user's own changes. The [filters](decisions/0081-changed-files.md) select files. When the user and agent edit the same file, how can the app show only the lines the agent changed?
- When the local main branch has commits that the remote one does not have, which one is the newest? Today a workspace starts from the local one, because nothing is missing in it. When both have their own commits, the remote one counts ([decision 0021](decisions/0021-newest-main-branch.md)).
- How does the work of a normal session become a commit? A job [commits by itself](decisions/0016-job-results.md). In a normal session the user does it in the workspace for now. The [button can wait](decisions/0081-changed-files.md).
- When the daemon ends in the middle of a job's check, the check starts again and sees the files that the first try left behind. This also happens when the daemon is stopped and started normally. A check that changes its own input can then fail although the work is good. The agent gets two more messages that ask it to correct good work. It may change that work, so the commit is not always right. After 3 failed checks the run ends as Failed, and a job that should open a pull request pushes nothing. `essorun job retry` fails too, because the leftovers are still there. Should Essorun put the agent's files back before the check starts again? The builder suggests yes, only after such an interruption.

## Safety

- Setup and check commands cannot make sockets for programs on the same machine (Unix sockets). Some test tools need them and then fail. Should a project be able to allow them? The builder suggests a setting for each project, which is off at first.
- With internet access, a setup command can also reach programs on the same machine that listen on a network address, such as a database. Is that acceptable? The builder has an idea for a stricter way, but Git over SSH would not work with it.
- Should the 24 words also give control over the machines? Today they bring back all history, and each machine is paired again on the machine itself. With more power, whoever finds the words could also give orders to the machines.
- Which private folders of the user may an agent not read? Today it can read almost everything, as agents normally can. The builder suggests hiding `.ssh`, `.aws`, `.gnupg`, the logins of other programs, and the user's own conversations with the agents.
- Is it enough how Codex deletes a conversation? Its files are gone at once, but old text can stay in unused parts of two of its database files until Codex writes over them. Only deleting these databases would be stricter, and they belong to all conversations of Codex in Essorun.
- May an agent use the user's own skills, hooks and servers again? They are [off](results/step-1-proof.md#what-this-costs), because they run outside the sandbox.
- Should a run whose work changes workflow files wait for the user before it is pushed? Today it does not wait, and GitHub can [run these files](security.md#jobs-that-make-a-pull-request) as soon as the branch is there.
- Can a command that somebody allows from an unlocked phone [reach the keys of a computer](security.md#protecting-the-server)? Full access on a computer [cannot be started from a phone](decisions/0074-yolo-on-a-computer.md).
- How do we keep room in the device list history? A stolen unlocked phone can add more phones. Each gets its own [repair limit](decisions/0084-a-phone-repairs-the-list-three-times-a-day.md), so together they can still fill the history. The builder suggests one space limit for changes from all phones, including additions. Keep room for a computer to remove devices. Check that normal pairing and repairs still work.
- Can the daemon's keys be protected while an agent runs with [Full access](security.md#full-access)?
- Can the daemon's keys be protected from an agent in [its own terminal](security.md#terminals)?
- Do the walls of Essorun hold in every [permission mode](ui.md#permission-modes)? The [step 7 trials](results/step-7-agents-and-modes.md#what-we-saw) covered some modes on Linux.
- Can Antigravity CLI offer **Approve for me** inside Essorun's sandbox? Its own sandbox needs Linux user namespaces. To offer the mode again, Essorun would need a way to start Antigravity's sandbox while keeping the workspace protections in place, and tests that show those protections hold for both the agent and its commands.
- Should a Mac always count as a computer for **Full access**, even when it has no computer keys?

## Relay

- Should TLS switch from ring to a provider with post-quantum key exchange before public addresses are enabled? Check binary size, licences, first-message limits and builds on Linux, Mac and Android before deciding. See [step 8 of the relay plan](plans/open-relay.md#pull-requests-in-order).

## Moving a running session

- Which agents can do this first?
- How do unsaved changes move, and what happens when a move fails halfway?

## Apps

- How are the apps signed and updated?
- How do people who run their own server get phone notifications?
- Does the phone get the same choice of [chat or terminal](decisions/0056-chat-or-terminal.md) as the Mac? Its drawings still show the first idea: the agent's terminal takes the place of the chat.
- Does the phone get the checkbox for a [new worktree](decisions/0057-new-worktree-checkbox.md) and the [buttons below the box](decisions/0058-buttons-below-the-message-box.md)?
- Can every agent open a copy of a conversation? Codex, Claude Code and OpenCode have a command for it. The help of Gemini CLI and Antigravity CLI names none. The suggestion is to show **Open a copy** only where it works. It was not tried with any agent yet.
- How does each agent get the model, the reasoning and the permission mode when its [terminal](decisions/0056-chat-or-terminal.md) starts? According to their help, Claude Code and Antigravity CLI accept all three. Codex has no option for the reasoning, only a setting. For Gemini CLI, no option for the reasoning was found. For OpenCode, only the model was found. None of this was tried yet.
- Can Essorun see that an agent in its own terminal waits for the user? Some agents can send a signal for this. It was not tried yet.

The [drawings of the apps](ui.md) also contain these suggestions. Which of them do we want?

- You [get new words after getting back in with the old ones](decisions/0063-new-words-after-getting-back-in.md). Should setup ask for three of the new words there? The drawings have no screen for this yet.
- Making a new recovery key asks for the screen lock, fingerprint or password of the device first.
- Each of the four [notifications](security.md#notifications) can be turned off, and the Mac shows them too.
- The page of a machine shows its safety check, its free disk space and which agents are signed in. The daemon has to report this.
- While the server does not answer, the app tries again every few seconds.
- A new session starts in a mode that asks before risky steps: **Ask for approval** for Codex and OpenCode, and **Accept edits** for Claude Code, Antigravity CLI and Gemini CLI.
- **Full access** counts for one session only. The next one starts in the normal way again.
- Choosing **Full access** for a session shows a warning first. The texts of both warnings, for a session and for a job, are suggestions too.

The [names of the permission modes](decisions/0080-same-names-for-permission-modes.md) are decided. These things about them are suggestions. Do we want them?

- The [table on the UI page](ui.md#permission-modes) says which mode of each agent stands behind a name. The short explanations there are suggestions too.
- Two modes fit none of the four names: Read-only of Codex, and Build of OpenCode, which asks almost nothing. The menu leaves them out at first.
- The phone has no mouse. There, the explanation stands below each name.
- **Full access** uses the yellow that "Needs you" has already, so there is no new colour.

The [building blocks](plans/mac-app.md#progress) of the Mac app needed some things that nobody has drawn or decided. The builder made them like this. Which of them do we want?

- A new question cannot be answered in its first half second. The same is true for a question that has just moved, and for the click that brings the window to the front. So a click or key that was meant for something else allows nothing.
- When a command does not fit into its card, **Allow** works only after the user has scrolled to its end.
- Letters that nobody can see, or that change the order of a line, are shown as a code, for example `⟨U+202E⟩`. This is so in commands, in code and in the output of a check.
- After **Send**, the text stays in the box and cannot be changed until it is really sent. When sending fails, the user can change it again.
- A window on top of a page does not react to Return, Space or Esc in its first 0.3 seconds.
- While an agent works, the three grey tones of the bands change places four times in a second. They stand still when the Mac is set to reduce motion.
- With the keyboard, the chosen control gets a line of one point in the colour of the text. Under the mouse, a row or a button gets one of the two grey tones that exist already. Something that cannot be used is grey.

The [window](plans/mac-app.md#progress) of the Mac app also has things that nobody has drawn or decided. The builder made them like this. Which of them do we want?

- **Needs you:** agents that wait come first, the newest one at the top. Then come failed jobs, then finished ones. A job that waits is there too, with its name.
- **Times:** from one hour on, a time is "2 h" or "3 days". A job of another day shows the day too.
- **Tabs:** closing the last tab opens a new session, because an empty part is not drawn. The button for splitting opens a new session beside a part that has only one tab.
- **A window that is too small** for its parts grows again as soon as the user lets go of its edge.
- **Texts that were not sent** are never thrown away. They come back with the next new session, also when their session was deleted on another device. When a message fails after its tab was closed, the list on the left says "Not sent".
- **No clear answer:** when a machine did not confirm a message, its text cannot be changed. **Try again** sends the same message, so it never arrives twice.
- **A name** is saved with Return or with a click somewhere else. Esc keeps the old one.
- **Deleting** asks first and says that the conversation and its workspace are gone for good. When work is not merged yet, a second question says how much.
- **Steps of an agent** open below their line, with the plan, the commands, their output and what the agent thought.
- **Messages that still wait** after a stop have the buttons **Continue** and **Drop**.
- **A question without a command or a text** cannot be allowed, because the user could not read what it allows.
- **More than two choices:** each further choice of an agent has a card of its own.
- **Links** in an answer show their address before they open, and only web addresses open.
- **Archived sessions** are on the page of their project, with **Bring back** and **Delete**.
- **Shortcuts:** Cmd-N and Cmd-T for a new session, Cmd-W to close a tab, Cmd-1 to Cmd-9 and Ctrl-Tab to change it, Cmd-\ and Shift-Cmd-\ to split, Option-Cmd-S for the list, and Cmd-comma for the settings.

The [work with the real daemon](plans/mac-app.md#progress) needed some more things that nobody has drawn or decided. The builder made them like this. Which of them do we want?

- **When there is nothing to show yet**, because no daemon answers or no project exists, **New session** is grey. The settings can still be opened.
- **The permission mode** of a session is not shown in the app yet. That comes with step M9. The mode of a job is shown.
- **Start with another agent** is there when the session has no answer yet. It starts a second session with the same message, with the model that the user chose last for that agent. The first session stays. The button is not there for messages with files, and not for a session in the project's own folder.
- **Another problem than the agent**, such as a setup command that fails, has the title "The session could not start" and offers no other agent.
- **Deleting while the agent works:** the window offers **Stop the agent**, and then asks again.
- **When the Mac's own daemon stops** while the app is open, the tabs stay, and **Try again** connects at once.
- **The settings of a project** show the command `essorun project change` with the name of the project, and say that the next session or run uses the change. The command `essorun project add` is there only when no machine has the project.
- **After 30 seconds without an answer**, a message counts as not confirmed. **Try again** sends the same one, so it never arrives twice.

The [queue](decisions/0085-messages-wait-in-a-queue.md) in the Mac app is drawn with one message that waits. The builder made the rest like this. Which of these things do we want?

- **Many messages:** each has one line, with its beginning and the number of its files. Three rows are visible, or one in a very low part, and the others scroll.
- **A paused queue:** the rows say "Paused" in place of "Waits". A line above them says that the queue is paused and has the button **Continue**. This is the only **Continue** of the page then.
- **Drop** is not there while messages wait in the queue, because it would remove them too. Each message has its own button to remove it, and it does not ask first.
- **Edit, when the box already has a text:** the message that comes back stands first, then an empty line, then the text that was there. Nothing can be sent from the box until the message is there.
- **Files of a message that comes back** are shown in the box, also pictures as a file with its name. They can be removed. New files cannot be added there yet.
- **No clear answer:** the row says "Not confirmed" and has the button **Try again**. An edit is also tried again by itself after the next connection, also after a restart of the app. To remove a message, the user has to press the button again.
- **While a question is open**, Return sends as before, and Cmd+Return puts the message into the queue. The box names the keys only while it shows the Stop button.
- **The run of a job** goes on only from the page of its job, because that can also publish its work. Its paused queue has the button **Open the job** in place of **Continue**.

The [jobs](plans/mac-app.md#progress) in the Mac app also have things that nobody has drawn or decided. The builder made them like this. Which of them do we want?

- **The order of jobs:** the one that runs next comes first. A paused job keeps the place of the time it would have.
- **A narrow part** shows the list or one job, with a way back. **Pause** and **Edit** move into the menu with the three dots when they do not fit.
- **A run that changed nothing** is grey and says "Nothing changed". The first drawing said "Passed" in green, but no check runs then.
- **While a run works**, it has the button **Stop**, and **Run now** is grey. An interrupted run has **Continue**, with a sentence that says what then happens, also to its pull request.
- **Deleting a job** keeps the work of its runs unless the user chooses more. Warnings of the daemon are shown before the next agreement. When the window was closed, it opens again for a warning or a report.
- **The kept sessions of a deleted job** are in no list of the app. Only the command-line tool finds them. Should the page of the project show them?
- **A machine that is away:** its jobs stay visible. When the time of a run has passed, the page says that the app does not know if it ran.
- **The time zone** of a job stays until the user writes another time. Then the time counts for the zone of the Mac.
- **A job that was changed somewhere else** while the user edits it: the page names the differences, and the user chooses the new settings or their own.
- **Cancel** in a form with changes asks before it throws them away. Closing the tab keeps the text for the next new job.
- **Saving with Full access** asks each time, also when something else in the job was changed.
- **How long a run took** is not shown when the app saw it go on after a retry or **Continue**, because the daemon only says when it began and ended.

These questions came up in the [plan for the Mac app](plans/mac-app.md), which says before which step each one needs an answer:

- How long does a terminal stay open? The suggestion is until the user closes it, its program ends, or the daemon stops. Closing the app does not end it.
- The Mac app [brings the daemon with it](decisions/0076-the-app-brings-the-daemon.md). Does it bring the command-line tool too? The suggestion is yes, because all three must have the same version.
- Which Macs can use the app? The suggestion is macOS 15 or newer, because that is the oldest one that GitHub offers for tests, and only Apple chips at first.

## Logo and name

- Who makes the editable vector version of the logo?
- Has the name been checked as a trademark? A first search in October 2026 found no product with this name, but that is not a legal check.

## The first version as a whole

- When is the complete first version, including the apps, finished?
