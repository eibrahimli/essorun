# The server

The server runs on your private network. It passes locked commands to machines
that are online. It keeps locked copies of session history and the latest
session state, so devices can read them when a machine is off.

The server keeps the signed list of devices, their confirmations, and locked
keys. It can see which machine wrote a copy and how large it is. It cannot
read the text or the names inside. See [Security](security.md).

Pair a daemon with [`essorun pair`](command-line.md#connect-this-machine-to-a-server).
The daemon keeps running if the server goes away. On reconnect it checks the
signed device list before accepting commands. It compares copies and sends the
missing entries and session states. A machine that sees a different list stops
accepting commands until you pair it again. Its status tells you what happened.

A session's full history stays on its machine. If an entry or state is too
large for the server, the locked copy says it was shortened. After a new
pairing, the machine sends its sessions from the beginning with new keys.
Copies from the former pairing stay on the server.

If one session cannot be copied, the others still are, and `essorun status`
names the session and the reason. Before sending a batch of entries or a session
state, the daemon saves how far that part goes. If the server has more than this
record, the daemon pauses that copy to keep different histories from mixing.
This can happen after restoring a machine backup. Pair the machine again to copy
all of it.

A deleted locked copy can stay in unused parts of the database file until
those parts are written over.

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

## The administrator's password

A new start always [needs the password of the administrator](decisions/0075-a-new-start-needs-the-password.md).
So run the server as a system user of its own, whose folder nobody else can
open. Then `first-start`, `new-start` and `restore` work only with `sudo`.

Look whether your user can use `sudo` without a password. Run
`sudo -k`, and then `sudo -n true`. It has to say that a password is needed.
When it says nothing, every program of your user can become the administrator,
also an agent in [YOLO](security.md#yolo).

## Backups

Use SQLite's `.backup` command while the server is running. For example, open
`server.db` with `sqlite3` and enter `.backup server-backup.db`. Keep the backup
in a private folder.

If you copy files by hand, stop the server first. Keep `server.db` and any
`server.db-wal` file from the same stopped server together. The WAL holds recent
writes that may still be missing from the database file.

For an older database, start with `run --restore` to keep access closed. Then
use `restore` to review the list and open the server. During first start and new start,
compare the six words at the device and at the server before you agree.

### When you have only the 24 words

1. After bringing back a backup, run
   `essorun-server --folder <path> run --restore --listen <address:port>`.
   If you ran `restore` by mistake on a working server, leave the server
   running. End any waiting `restore` command before the next step.
2. In another terminal on the server machine, run
   `essorun-server --folder <path> new-start`. While it waits, a device can
   read the saved list with the 24 words that match it.
3. Use a device that supports recovery. Enter those 24 words on the device
   and start a new list. Save the new 24 words it gives you.
4. Compare the six words shown on the device and in the server terminal.
   If they match, type `yes` in the server terminal. The server opens when it
   saves the new list. If you type `no` or the ten minutes pass, it stays closed.
5. Pair the other devices and machines again. They are out of the new list.
   The device can read the copies the server has. If you brought back a
   backup, any sessions and entries written after it return when their
   machine copies them again.
