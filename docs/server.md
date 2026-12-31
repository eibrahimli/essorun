# The server

Today the server runs on your private network. See the [plan for a server on
the internet](plans/open-relay.md). The server passes locked commands to
machines that are online. It keeps locked copies of session history and the
latest session state, so devices can read them when a machine is off.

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
Copies from the former pairing stay on the server. After removing the old
machine from the device list, a connected computer can read those copies or
delete them with `essorun forget-copies <machine-id>`.

If one session cannot be copied, the others still are, and `essorun status`
names the session and the reason. Before sending a batch of entries or a session
state, the daemon saves how far that part goes. If the server has more than this
record, the daemon pauses that copy to keep different histories from mixing.
This can happen after restoring a machine backup. Pair the machine again to copy
all of it.

A deleted locked copy can stay in unused parts of the database file until
those parts are written over.

## Server names

A server name on a private network means you trust that network's name lookup to direct your device to the server. The signed list still protects the content.

Inside one running program, such as the daemon, connections to the same server
share a lookup that is still running. If a lookup succeeds after its caller
stopped waiting, that program can use the answer for its next connection, once
and within 30 seconds. Otherwise it looks the name up again. Each `essorun`
command is a new program, so it always starts with a lookup of its own.

Each connection has ten seconds for the lookup and login together. It tries
IPv6 and IPv4 in turn. If a TCP attempt times out, it can try that address
again within the same ten seconds.

## Device list history

A phone can refresh the list to repair shared recovery data. The server allows
three such changes per phone key in 24 hours. The [history can still
fill](open-questions.md#safety). If the server reports that it is full, make a
new start from a computer with the latest list.

## Commands

Give every command the same private folder with `--folder <path>`. The server
creates the folder with permissions for its owner only. The local commands
contact the running server through a socket in that folder.

| Command | What it does |
| --- | --- |
| `essorun-server run --listen <address:port>` | Listens at one private IPv4 address or one private IPv6 address in brackets. |
| `essorun-server first-start` | Lets you review and approve the first device for an empty server. |
| `essorun-server new-start` | Lets you review and approve a new list of devices. It keeps the locked session copies. |
| `essorun-server restore` | Closes access after you bring back a database backup. Connect the computer with the latest list first. Check the list before you agree to open the server. |
| `essorun-server status` | Shows whether the server is ready, empty or closed for restore. Shows refused and pushed out connections since the server started. |

## Connection limits

A computer can use 32 connections, a phone 16, and a machine one. A terminal
that follows a remote session uses two. At its own limit, a computer or phone
can replace a connection after about 50 seconds of silence. If all its
connections are live, the new login is refused. A machine always
replaces its one connection. When the known places are full, a new login can
replace the oldest available connection of the signer with the most places.
If the newcomer's next connection would bring it up to that signer's current
share, a computer has priority over a machine, and a machine over a phone.
At equal rank, the newcomer waits for a place.

The server keeps some login places for the last address of a known device or
machine while it is connected and for ten minutes after its last connection
ends. These places use the exact address. A device with a new IPv6 address
starts in the shared pool. Devices that use the same IPv4 address can compete
for the same login places. A restart forgets all addresses. The server remembers
each address again when a known device or machine signs in from it.

The shared pool counts private IPv6 addresses separately, including unique
local and link-local addresses. One private IPv6 /64 can use up to 12 of the
16 shared places. Global IPv6 addresses count by /64. An IPv4 address
written inside IPv6 counts as IPv4. A crowded group can lose a place to a
newcomer, even during the short time normally allowed for signing in. A flood
from many addresses can keep out devices whose addresses the server does not
remember. Jobs keep running.

Connections and messages have rate limits. An unfinished message has a time
limit based on its size. Strangers can stay for up to three minutes on their
own. A pairing offer, a start proposal, or a staged restore can extend that
time through its waiting period. When pairing places fill up, the busiest
group with an unanswered offer loses its oldest unanswered one. A device
that has taken an offer keeps its place.

The server log reports refused and pushed out connections at most once a
minute. These counts contain no addresses or keys.

## First setup

1. Put the server and computer on your private network. Run the server as
   [a system user of its own](#the-administrators-password) with
   `essorun-server --folder <path> run --listen <address:port>`.
2. In a second terminal on the server, run
   `sudo essorun-server --folder <path> first-start`. Use the same folder.
3. On the computer, run `essorun setup --server <address:port>` with a
   [host name or IP address](command-line.md#connect-this-machine-to-a-server).
   Save the 24 recovery words, then type the three words it asks for.
4. Compare the six words on the computer and the server. If all six match,
   type `yes` in the server terminal. If they differ, type `no` and start
   setup again.
5. Wait for the computer to confirm that it is set up. Then
   [add a machine](command-line.md#add-a-machine-or-computer).
6. On the computer, run `essorun machines`. Use the machine's name with
   `essorun --machine <name> list` to see the session copies on the server.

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

If you run an older server version, stop the server before making a backup.

For the planned public relay, see [what a stolen backup can
expose](plans/open-relay.md#threats).

If you copy files by hand, stop the server first. Keep `server.db` and any
`server.db-wal` file from the same stopped server together. The WAL holds recent
writes that may still be missing from the database file.

For an older database, start with `run --restore` to keep access closed.
The server's `restore` command waits for a device to supply a signed list.
The command-line tool can reopen the server with a new start. If you have
the computer with the latest list, run `sudo essorun-server --folder <path> new-start`
on the server and `essorun setup --server <address:port> --new-start` on that
computer. Compare the six words before you agree, then pair your other
devices and machines again.

### When you have only the 24 words

1. After bringing back a backup, run
   `essorun-server --folder <path> run --restore --listen <address:port>`.
   If you ran `restore` by mistake on a working server, leave the server
   running. End any waiting `restore` command before the next step.
2. In another terminal on the server machine, run
   `sudo essorun-server --folder <path> new-start`. While it waits, a device can
   read the saved list with the 24 words that match it.
3. Run `essorun setup --server <address:port> --with-words` on the computer.
   Enter the 24 words from the time of the backup. Save and check the new 24
   words the tool gives you. If this computer has a newer signed list than
   the backup, use `--new-start` on this computer so it keeps the newer keys.
4. Compare the six words shown on the device and in the server terminal.
   If they match, type `yes` in the server terminal. The server opens when it
   saves the new list. If you type `no` or the ten minutes pass, it stays closed.
5. Pair the other devices and machines again. They are out of the new list.
   The device can read the copies the server has. If you brought back a
   backup, any sessions and entries written after it return when their
   machine copies them again.
