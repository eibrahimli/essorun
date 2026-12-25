# 0021: Fetch before a workspace is made

**Status:** accepted, 24 December 2026

## Decision

Before Essorun creates a workspace, it fetches the main branch from the remote, the copy on a Git host such as GitHub. When that fails, or when there is no remote, it uses the local main branch and says so.

## Why

A job at night should start from the newest code, and a short network problem should not stop it.

## Other options

- Always use the local branch: often old on a server.
- Stop when the fetch fails: a job would be lost for a small reason.

## What follows

- Fetching never changes the user's own branches or files.
