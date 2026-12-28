# 0078: A question waits for the user, also after the agent has finished

**Status:** accepted, 28 December 2026

## Decision

When an agent finishes its turn and a question is still open, the question stays open, also for hours. When the user says Yes later, Essorun tells the agent that it is allowed now and asks it to run the work again. A command that hangs is still cut off after two minutes.

## Why

Claude Code asks for a website while its command runs already. After two minutes without an answer it gives up the command and finishes. Somebody who starts work and goes away came back to a question that was closed, and to work that was not done.

## Other options

- A longer time limit for commands: a command that really hangs would then be silent for just as long, because Claude Code has one limit for both. Some programs also give up by themselves.
- Leave it, and only say that nobody answered: the user has to write to the agent and explain it again.

## What follows

- It works the same way for every agent. In our tries, only this kind of question in Claude Code got lost.
- No agent program runs while the question waits, so [waiting costs no place and no time](0027-waiting-is-not-working.md).
- How it was built, and not decided separately: when the agent asks exactly the same question again in the reply that follows, Essorun gives the user's answer by itself, once. Anything else is asked as usual. The [command line guide](../command-line.md#answer-after-the-agent-has-finished) describes the rest.
