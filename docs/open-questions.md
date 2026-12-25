# Open questions

Nothing here is decided. When a question is answered, it moves to the [decisions](decisions/README.md) and is removed from this list.

## Workspaces

- How does a project say which ignored files, such as `.env`, are copied into a new workspace?
- How do projects without Git work?
- Which machine is offered first for a new workspace, and which VPS when there are several?
- When you delete a session, is the copy that the agent keeps on that machine deleted too?
- How are sessions backed up?

## Jobs

- What happens when the clocks change and 02:30 comes twice, or not at all?
- Can a job have a spending limit?

## Safety

- What may an agent do without asking in a normal session? For scheduled jobs this is [decided](decisions/0012-workspace-permissions.md).
- How well can each agent be kept inside its workspace on Linux and on the Mac? Step 1 of the [plan](plans/server-and-daemon.md) tests this.
- How is an agent kept away from the daemon's keys, which are on the same machine?
- Which encryption library do we use? It must be well known and reviewed.
- How are passwords and keys hidden when they appear in an agent's output?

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

## Logo and name

- Who makes the editable vector version of the logo?
- Has the name been checked as a trademark? A first search in October 2026 found no product with this name, but that is not a legal check.

## The first version as a whole

- When is the complete first version, including the apps, finished?
