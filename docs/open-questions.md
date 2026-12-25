# Open questions

Nothing here is decided. When a question is answered, it moves to the [decisions](decisions/README.md) and is removed from this list.

## Workspaces

- How are sessions backed up?
- Which package cache does the setup command use? The builder [suggests](decisions/0019-commands-in-a-sandbox.md) one that belongs to Essorun. This is how it is built now.
- Should Essorun fill Git submodules when it makes a workspace? Today it leaves their folders empty.
- When the local main branch has commits that the remote one does not have, which one is the newest? Today a workspace starts from the local one, because nothing is missing in it. When both have their own commits, the remote one counts ([decision 0021](decisions/0021-newest-main-branch.md)).
- How does the work of a normal session become a commit? A job [commits by itself](decisions/0016-job-results.md). In a normal session the user does it in the workspace for now. The builder suggests a command and a button for it.

## Safety

- Setup and check commands cannot make sockets for programs on the same machine (Unix sockets). Some test tools need them and then fail. Should a project be able to allow them? The builder suggests a setting for each project, which is off at first.
- With internet access, a setup command can also reach programs on the same machine that listen on a network address, such as a database. Is that acceptable? The builder has an idea for a stricter way, but Git over SSH would not work with it.
- Should the 24 words also give control over the machines? Today they bring back all history, and each machine is paired again on the machine itself. With more power, whoever finds the words could also give orders to the machines.
- Which private folders of the user may an agent not read? Today it can read almost everything, as agents normally can. The builder suggests hiding `.ssh`, `.aws`, `.gnupg`, the logins of other programs, and the user's own conversations with the agents.
- Is it enough how Codex deletes a conversation? Its files are gone at once, but old text can stay in unused parts of two of its database files until Codex writes over them. Only deleting these databases would be stricter, and they belong to all conversations of Codex in Essorun.
- May an agent use the user's own skills, hooks and servers again? They are [off](results/step-1-proof.md#what-this-costs), because they run outside the sandbox.
- Should a run whose work changes workflow files wait for the user before it is pushed? Today it does not wait, and GitHub can [run these files](security.md#jobs-that-make-a-pull-request) as soon as the branch is there.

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
