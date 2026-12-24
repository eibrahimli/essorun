# 0030: The daemon runs as the user, and its keys are hidden from agents

**Status:** accepted, 24 December 2026

## Decision

The daemon runs as the user who is signed in to the agents. The server gets a system user of its own. The daemon keeps its keys in a private folder that agents may not read, and this is tested for every agent.

## Why

The agents need the user's own logins, which only that user can use. The server needs nothing of the user, so it gets no access.

## Other options

- A separate user for the daemon too: the agents would not find their logins.

## What follows

- The sandbox of the agent is the wall between an agent and the keys. When an agent cannot hide the folder, its page in the results says so.
- Someone with those keys can read the sessions of that one machine, not of the others.
