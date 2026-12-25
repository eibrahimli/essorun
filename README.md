<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/logo/logo-dark.png">
    <img src="brand/logo/logo-light.png" alt="Essorun" width="480">
  </picture>
</p>

Run coding agents on your own machines and control them from your computer or phone.

> **Status:** being built. There is nothing to install yet. The [server and daemon](docs/plans/server-and-daemon.md) come first, and the plan shows how far they are.

## What it will do

- **Keep working without you.** Start an agent on your own server, close the laptop, and continue later from another device.
- **Keep work apart.** Every session gets its own copy of the project, so agents never change your original folder.
- **Run on a schedule.** For example, run the tests every weekday at 07:15 and commit the fixes on a separate branch.
- **Ask when it matters.** A scheduled agent works freely inside its own copy. Anything riskier waits for your answer.
- **Stay private.** Messages, code and results are locked before they leave your device. The server that passes them along cannot read them.

## Supported agents

The first version will work with these agents, added in this order:

1. Codex
2. Claude Code
3. OpenCode
4. Antigravity CLI
5. Gemini CLI

You install and sign in to them yourself. Essorun never handles those logins.

## Documents

Start with the [document list](docs/README.md), or go straight to the [product](docs/product.md), the [architecture](docs/architecture.md) or the [decisions](docs/decisions/README.md).

## Contributing

Every change goes through a pull request. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

[MIT](LICENSE)
