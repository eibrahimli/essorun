# Contributing

These rules keep the project easy to follow. They apply to everyone, including coding agents, which have a few extra rules in [AGENTS.md](AGENTS.md).

## How a change gets in

1. Create a branch from `main`. Name it after the change, such as `docs/security-page` or `fix/missed-job`.
2. Keep to one topic. Two unrelated changes are two pull requests.
3. Open a pull request. Say what changes, why, and how you checked it.
4. The maintainer reviews and merges it.

Nobody pushes to `main` directly.

Start the title of commits and pull requests with the kind of change:

| Start | Use it for |
| --- | --- |
| `docs:` | Documents and rules |
| `feat:` | Something new for users |
| `fix:` | A repaired fault |
| `test:` | Tests only |
| `chore:` | Everything else, such as tools and versions |

Example: `docs: explain how to replace a lost phone`

## Decisions

Important choices are written down in [docs/decisions](docs/decisions/README.md), one file for each.

- Only the maintainer makes decisions. Suggestions belong in the pull request or in the [open questions](docs/open-questions.md).
- An accepted decision is not rewritten later. A new decision replaces it, and the old one links to the new one.

## Documents

- Use simple English and short sentences. Explain a term the first time you use it.
- Keep each fact in one place, and link to it from everywhere else.
- Do not compare Essorun with other products. Name other software only when Essorun uses it or works with it.
- Leave out private details: passwords, keys, email addresses, server names, and folder paths from your own computer.

## Code

- No code before its plan is approved and the maintainer has said to start.
- Every change in behaviour comes with a test.
- Essorun uses the [MIT licence](LICENSE). Do not add GPL or AGPL code. Keep the licence notice of any code you reuse.
