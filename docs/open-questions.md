# Open questions

Nothing here is decided. When a question is answered, it moves to the [decisions](decisions/README.md) and is removed from this list.

## Workspaces

- How are sessions backed up?
- Which package cache does the setup command use? The builder [suggests](decisions/0019-commands-in-a-sandbox.md) one that belongs to Essorun.

## Safety

- Which private folders of the user may an agent not read? Today it can read almost everything, as agents normally can. The builder suggests hiding `.ssh`, `.aws`, `.gnupg`, the logins of other programs, and the user's own conversations with the agents.
- May an agent use the user's own skills, hooks and servers again? They are [off](results/step-1-proof.md#what-this-costs), because they run outside the sandbox.
- Can the daemon's keys be protected while an agent runs in [YOLO](security.md#yolo)?
- Do the walls of Essorun stay in every other [permission mode](ui.md#permission-modes)? Step 1 tested only one mode of Codex and one of Claude Code.

## Moving a running session

- Which agents can do this first?
- How do unsaved changes move, and what happens when a move fails halfway?

## Apps

- Which terminal component does the desktop app use?
- How are the apps signed and updated?
- How do people who run their own server get phone notifications?
- When a job is deleted, what happens to a run that is still working, and to the conversations of its earlier runs?

The [drawings of the apps](ui.md) also contain these suggestions. Which of them do we want?

- A phone cannot remove other devices, so someone who takes the phone cannot lock the user out. The Mac app and the command on the VPS can.
- Making a new recovery key asks for the screen lock, fingerprint or password of the device first.
- Each of the four [notifications](security.md#notifications) can be turned off, and the Mac shows them too.
- Jobs have the buttons **Run now**, **Run again** and **Edit**. The daemon has to support them.
- When an agent cannot start, the app offers another agent.
- The page of a machine shows its safety check, its free disk space and which agents are signed in. The daemon has to report this.
- While the server does not answer, the app tries again every few seconds.
- A new session starts in a mode that asks before risky steps: Workspace access for Codex, Accept edits for Claude Code and Antigravity CLI, Auto Edit for Gemini CLI, and Ask for OpenCode. The normal mode of OpenCode, Build, asks almost nothing.
- YOLO counts for one session only. The next one starts in the normal way again.
- Choosing YOLO for a session shows a warning first. The texts of both warnings, for a session and for a job, are suggestions too.

## Logo and name

- Who makes the editable vector version of the logo?
- Has the name been checked as a trademark? A first search in October 2026 found no product with this name, but that is not a legal check.

## The first version as a whole

- When is the complete first version, including the apps, finished?
