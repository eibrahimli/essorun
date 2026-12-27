# The server

The server runs on your private network. It passes locked commands to machines
that are online. It keeps locked copies of session history and the latest
session state, so devices can read them when a machine is off.

The server keeps the signed list of devices, their confirmations, and locked
keys. It can see which machine wrote a copy and how large it is. It cannot
read the text or the names inside. See [Security](security.md).

## Commands

Give every command the same private folder with `--folder <path>`. The server
creates the folder with permissions for its owner only. The local commands
contact the running server through a socket in that folder.

| Command | What it does |
| --- | --- |
| `essorun-server run --listen <address:port>` | Listens at one private network address. |
| `essorun-server first-start` | Lets you review and approve the first device for an empty server. |
| `essorun-server new-start` | Lets you review and approve a new list of devices. It keeps the locked session copies. |
| `essorun-server restore` | Closes access after you bring back a database backup. Connect the computer with the latest list first. Check the list before you agree to open the server. |
| `essorun-server status` | Shows whether the server is ready, empty or closed for restore. |

For an older database, start with `run --restore` to keep access closed. Then
use `restore` to review the list and open the server. During first start and new start,
compare the six words at the device and at the server before you agree.
