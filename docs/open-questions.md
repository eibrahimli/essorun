# Open questions

Nothing here is decided. When a question is answered, it moves to the [decisions](decisions/README.md) and is removed from this list.

## Workspaces

- How are sessions backed up?
- Which package cache does the setup command use? The builder [suggests](decisions/0019-commands-in-a-sandbox.md) one that belongs to Essorun.

## Safety

- How well can each agent be kept inside its workspace on the Mac? On Linux, Codex and Claude Code [stay inside](results/step-1-proof.md).
- Which private folders of the user may an agent not read? Today it can read almost everything, as agents normally can. The builder suggests hiding `.ssh`, `.aws`, `.gnupg` and the logins of other programs.
- May an agent use the user's own skills, hooks and servers again? They are [off](results/step-1-proof.md#what-this-costs), because they run outside the sandbox.

## Moving a running session

- Which agents can do this first?
- How do unsaved changes move, and what happens when a move fails halfway?

## Apps

- Which fonts and which dark background? `#101216` from the logo, or something slightly lighter?
- Which screens are designed first?
- Which terminal component does the desktop app use?
- How are the apps signed and updated?
- How do people who run their own server get phone notifications?

## Logo and name

- Who makes the editable vector version of the logo?
- Has the name been checked as a trademark? A first search in October 2026 found no product with this name, but that is not a legal check.

## The first version as a whole

- When is the complete first version, including the apps, finished?
