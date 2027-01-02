# Results of step 6: the trouble test

**Date:** January 2027. **System:** Ubuntu 24.04, Git 2.43.

Step 6 of the [plan](../plans/server-and-daemon.md) asks: what happens when something ends in the middle of work? This page holds what was seen when the daemon and the program it started ended together by `kill -9`. Nothing could clean up after that. Then the daemon started again. The tests use a made-up agent, a second repository on the same machine as the remote, and a made-up `gh`.

## Inside Git, and before an answer

| Everything ended | What was left | After the next start |
| --- | --- | --- |
| While Git fetched the main branch | A lock of Git in the project | **Fault, repaired.** The run stopped. Git refused every later fetch of this branch, also by hand |
| While Git made the worktree | A half-made worktree | Git made it again |
| While Git made the branch | A lock of Git in the project | **Fault, repaired.** The run stopped. Git refused to make this branch |
| While Git wrote the files of the workspace | A half-filled folder | The workspace was made again |
| While Git saved the files for the commit | A part of a file in Git's folder | The work was committed |
| After Git wrote the commit, before the branch had it | A commit that no branch uses | The work was committed, once on the branch |
| While Git moved the branch to the commit | A lock of Git in the project | **Fault, repaired.** The run failed. Git refused every later change of this branch |
| After the branch had the commit | Git's list of files in the workspace was old | **Fault, repaired.** The run finished, but `git status` in the workspace called the new files deleted. Now Essorun completes the list, and keeps what somebody staged before the restart |
| While the remote received the push | No branch on the remote | The branch was pushed |
| After the remote took the push | The branch is on the remote, and the daemon does not know it | The daemon found it there and went on |
| After GitHub made the pull request | The daemon does not know it | The daemon found it and made no second one |
| The same, but GitHub makes it only after the daemon has looked | The daemon does not know it | GitHub refused the second one, and the daemon found the first |

With the repairs, each of these runs finished with one message to the agent, one commit on its branch, one branch on the remote and one pull request. No lock was left. The history of the session says "Essorun has started again".

**How a lock is removed.** A lock can also belong to the user's own Git. So Essorun writes a note before its own Git changes a branch, and removes no lock without this note. For the branch of a run, the lock must also be empty or hold the commit from the note.

For a fetch, nobody knows the commit before. So each fetch has its own note with the name of the branch. The daemon and its Git lock this note together, and it is free only when both have ended. A lock of Git is removed only if all of this is true:

- An earlier fetch of this branch never came to its end.
- No other fetch of this branch by Essorun works, also not a Git that lost its daemon.
- The lock was already there when the new fetch began.
- The lock is at least 5 seconds old. It could belong to the user's own Git, which normally holds it only for a moment.

Otherwise the lock stays, and a later fetch looks again.

**How Git's list of files is completed.** Before the branch gets the commit, Essorun keeps a copy of the list. After a restart, only files that are still as they were in this copy get the version of the commit. Everything that somebody staged or took out since then stays, and no file on the disk changes. In the middle of a merge nothing changes. There is one limit: if somebody staged exactly the version from before the commit, Essorun cannot see that.

## Still open

- A restart of the whole machine, and a sudden loss of power.
- The real GitHub. Only the made-up `gh` lost its answers.
- An end while Git **deletes** the branch of a session. Git then also leaves `packed-refs.lock`. Until somebody removes that file, no branch of the project can be deleted, also not by hand. This was seen with Git alone, and it is not repaired.
