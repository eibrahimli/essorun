# UI

**Status:** paused. The apps are designed after the server and daemon work ([decision 0003](decisions/0003-server-and-daemon-first.md)). Nothing has been drawn yet.

The design is made in Figma. Questions are asked first, and drawing starts after the answers.

## Already chosen

| Topic | Choice |
| --- | --- |
| Look | A dark and a light version of every screen |
| Colours | Black, white and grey. Colour only shows a status |
| Sessions | An agent is shown as a chat. One button opens its terminal |
| First screen on Android | A "Needs you" list, then the sessions that are still running |
| First screen on the Mac | The last session, with the "Needs you" list, projects and workspaces on the left |

"Needs you" lists agents that wait for an answer, failed jobs and finished jobs.

**Mac window**

```
┌───────────────┬───────────────────────────────┬ ─ ─ ─ ─ ─ ─ ┐
│ Needs you     │                               │ Changed       
│ Projects      │  Conversation                 │ files         │
│ Workspaces    │                               │ (hidden       
│               │  [ Message                  ] │  until opened)│
└───────────────┴───────────────────────────────┴ ─ ─ ─ ─ ─ ─ ┘
```

**Status colours**

| Colour | Meaning |
| --- | --- |
| Yellow | An agent needs you |
| Red | Something failed |
| Green | A job or check passed |

Each status also has an icon or a word, so nobody has to rely on colour alone.

## Not chosen yet

The fonts, the exact dark background and the order in which screens are designed. See the [open questions](open-questions.md#apps).
