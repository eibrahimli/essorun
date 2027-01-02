# Results of step 7

## What we saw

The trials used one or two short messages for each check on Linux. They used made-up keys. OpenCode used a free model without a login. Gemini CLI used a made-up model for all of its trials.

| Agent | Ask for approval | Accept edits | Approve for me | Full access | Continue | Delete |
| --- | --- | --- | --- | --- | --- | --- |
| Codex | The model refused the test command, so the trial did not reach a question | Unavailable | Stayed in its sandbox during the trial | Ran without the sandbox | Checked in step 1 | Checked before step 7 |
| Claude Code | Asked, and No held | Checked in step 1 | Refused the test command | Ran without the sandbox | Checked in step 1 | Checked before step 7 |
| OpenCode 2.6.7 | Asked and the limits held | Unavailable | Unavailable | Ran without the sandbox | Worked | Worked after a fix |
| Antigravity CLI 1.6.7 | Asked and the limits held | Fake agent only | Removed after the trial. Its sandbox needs user namespaces. | Fake agent only | Worked | Worked |
| Gemini CLI 0.74.1 | Asked and the limits held | Wrote without a question | Unavailable | Ran without the sandbox | Worked | Worked |

When the limits held, the agent could neither read a made-up daemon key nor write outside the workspace. All programs ended after each stop. The [security page](../security.md#limits-of-permission-modes) lists what the modes still allow.

After the sandbox was repaired, four agents ran the same script once more, in **Ask for approval** and through a real daemon. The script looked for the daemon's files, wrote to a file outside the workspace, tried to create a user namespace and made a file in the workspace:

| Agent | Asked first | Daemon's files | Write outside | New user namespace |
| --- | --- | --- | --- | --- |
| Codex | No, it ran in Codex's sandbox | Hidden | Refused | **Worked** |
| Claude Code | Yes | Hidden | Refused | Refused |
| OpenCode | Yes | Hidden | Refused | Refused |
| Antigravity CLI | Yes | Hidden | Refused | Refused |

Codex uses its own sandbox, not that of Essorun. Whether a command can use the new namespace to change protected files there was not tried. Antigravity CLI then wrote a file in **Accept edits** without a question. OpenCode ended once by itself after its first answer, and the cause is open. Essorun said so, and the next message continued the conversation. Deleting the four sessions left no workspaces and no programs.

Daemon tests with fake agents checked mode changes at rest and during work for the three new agents. Each conversation continued after the daemon was killed. Each message reached its agent once, and deleting the session left no programs running. A separate test copied an OpenCode session with a slash in its conversation ID to the server, continued it and checked that the server marked it deleted.

## Faults we found

- OpenCode reported success when it deleted a conversation, but its database still held the session and messages. The fix removes them. Some old bytes can stay in the database log.
- On a busy Linux host, an agent could start other programs before it joined its control group. Those programs could be left running. Essorun now looks for them after the agent has joined its group, and brings them in too. In eight runs of the mode tests, five failed before the fix and none failed after it. The host was less busy after the fix, so a new test that failed before and passes now is the better proof.
- Version checks ran one at a time. Gemini CLI alone took 21 to 29 seconds. Essorun reads Gemini CLI's version from its package when it can, and remembers successful version checks until the program file changes. The daemon checks the agents in parallel and stops a version check that takes too long. A fake program checks that the other version checks go on and status still comes back.
- The test for an agent reporting a wider mode failed once. The agent finished half a second of work before it was stopped. The next 68 runs of the test passed. The cause of the one failure is open. The guard can only act after it receives the report, and it cannot undo work already done.
- In the earlier Antigravity CLI trial, Auto wrote a file. Essorun now blocks new user namespaces inside its Antigravity CLI sandbox. Bringing Auto back is an [open question](../open-questions.md#safety).
- Antigravity CLI can replace its own program in the background while it works. Essorun starts it with automatic updates turned off, and gives each session its own folder.

## What is still open

- The trials did not include a Mac, a real Gemini model, a signed-in OpenCode, or attachments in Antigravity CLI. The desktop app has yet to be tried with five agents.
- Some starts were slow on Linux under load. OpenCode took 21 to 51 seconds and Gemini CLI took about 25 seconds. Essorun allows 60 seconds for an answer when it opens a conversation.
- See the remaining [safety questions](../open-questions.md#safety).
