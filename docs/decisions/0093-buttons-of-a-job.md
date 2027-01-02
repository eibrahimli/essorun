# 0093: The buttons of a job

**Status:** accepted, 2 January 2027

## Decision

- A job has the buttons **Run now**, **Run again** and **Edit**.
- **Run again** asks each time: repeat only the step that failed, or do everything from the beginning.
- The buttons on the page of a job have an icon and a name. **Delete** is in a menu behind a button with three dots.

## Why

A job that failed at night often needs only its last step again, for example the check or the push. Sometimes the work itself was wrong, and then the agent has to start again. Only the user knows which one it is.

The name says what an icon alone cannot: a triangle could mean "start now" or "go on". In the menu, **Delete** is not pressed by accident.

## Other options

- **Run again** always repeats the failed step: then a new start is only possible with **Run now**, and the user has to know that.
- Only icons: shorter, but the user has to learn them.

## What follows

- "Only the step that failed" keeps the work of the agent and goes on with the same run. "Everything from the beginning" makes a new run, and the old one stays.
- The first choice is not there when no step can be repeated.
- The buttons inside windows have only names.
