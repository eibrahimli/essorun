# 0080: The permission modes have the same names for every agent

**Status:** accepted, 28 December 2026

## Decision

The menu for the permission mode uses four names, from careful to free:

1. **Ask for approval**
2. **Accept edits**
3. **Approve for me**
4. **Full access**

It shows only those that the chosen agent can do. **Full access** is yellow. On the Mac, a short explanation appears when the mouse is over a name.

**Full access** takes the place of the word YOLO. Plan mode is not in the menu for now, and the maintainer decides about it later.

## Why

Each agent has its own words for the same thing. With one set of names, the user learns them once. The yellow shows at once which mode is dangerous, and the menu stays short.

## Other options

- The names of each agent, as planned before: they are the same as in its terminal, but the user has to know five lists.
- An explanation below each name: always visible, but the menu becomes long.

## What follows

- The user still chooses the mode [before a session starts](0051-choose-the-permission-mode.md) and [for each job](0052-permission-modes-for-jobs.md). The warning when a job is saved with the freest mode, and the open lock on its row, stay too.
- The [UI page](../ui.md#permission-modes) says which mode of each agent stands behind a name.
- Yellow is an exception to the rule that colour only shows a status, like the [green and red lines](0040-green-and-red-lines.md).
- Older decisions, other pages and the drawings still say YOLO. It means **Full access**.
