# 0004: One common way to talk to agents

**Status:** accepted, 24 December 2026

## Decision

Essorun talks to agents through the [Agent Client Protocol](https://agentclientprotocol.com) (ACP), and uses ready-made connectors first. The first version supports Codex, Claude Code, OpenCode, Antigravity CLI and Gemini CLI, added in that order.

## Why

One protocol for all agents is less work, and structured messages are more reliable than reading text from a terminal.

## Other options

- Write our own connector for every agent: much more work.
- Read the agent's terminal text: breaks easily when the agent changes.

## What follows

- The connectors for Codex and Claude Code need Node.js. The daemon does not.
- Both Google agents are included, because Gemini CLI is now for company licences and Antigravity CLI is for personal plans.
- Agents support different features, so Essorun asks each one what it can do. Models and settings come from the agent too.
- Essorun does not depend on ACP alone. An agent's own interface or its terminal can be used where ACP is not enough.
