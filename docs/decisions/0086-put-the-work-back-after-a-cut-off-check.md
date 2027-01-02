# 0086: After a cut-off check, the work of the agent comes back

**Status:** accepted, 2 January 2027

## Decision

When Essorun ends during a job's check, it moves the changed files to a folder outside of the workspace, names that folder in the history, puts the agent's work back, and repeats the check by itself. Nothing is deleted.

Only the sentences above were decided. The builder suggests the rest:

## Why

The second check saw what the first one left behind. Good work could then fail three times, and the agent was asked to correct it.

After a sudden end, nobody can tell what the check left from what the user changed by hand before Essorun started again. So Essorun does not guess, and keeps both.

## Other options

- Wait for the user when something is different: the job would not finish at night.
- Delete what is different: a change of the user could be lost.
- Repeat the check in a new workspace: the setup would have to run again, and ignored files such as `node_modules` would be missing.

## What follows

- The same happens after a normal stop, a crash and `kill -9`. When nothing is different, nothing moves and the history says nothing.
- The folder is `set-aside/<session>` in the [folder of Essorun](../command-line.md#where-everything-is). Each move gets a folder with the next number in it. It stays until the session is deleted, and Essorun asks before that.
- A commit that the user made by hand in the meantime stays.
- When the files cannot be moved, for example because the disk is full, the workspace stays as it is and the run fails with the reason. `essorun job retry` tries it again. The same happens when a program from before the restart may still run.
- A check that was cut off too often waits for the user, as before. The work comes back before that.
- A check that fails without an interruption works as before. So does the single check of `essorun job retry` after three failed checks: when it is cut off, it waits for [another retry](../command-line.md#plan-a-job).

These cannot be put back:

- files that Git ignored before the check, such as a cache. New ignored files do move away
- files over 100 MB that were there before the check and are not in Git LFS, and files of Git LFS that the agent changed
- what is inside of other Git projects and submodules in the workspace
- the time of a file, and its rights other than "executable"

The history names the files of the first two kinds.
