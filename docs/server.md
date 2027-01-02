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

The server stops growing its session storage when free disk space drops below
1 GiB or 5% of the filesystem, whichever is smaller. It also puts 8 MiB aside for
changes to the device list. It does this when it starts and when it saves a copy.
If less than 16 MiB are free at that moment, it cannot put them aside.

## Server names

The full server line lets your device check the server's key, even if the name lookup changes.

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

## Install

This needs Linux with systemd. Copy `essorun-server` to the machine and run it
there with a private address of that machine:

```
sudo ./essorun-server install --listen <address:port>
```

It shows what it will do and asks for `yes`. Then it

- makes the system user `essorun-server`, who cannot log in,
- puts the program at `/usr/local/bin/essorun-server`,
- writes the service `/etc/systemd/system/essorun-server.service`,
- starts the server, now and together with the machine.

The data are in `/var/lib/essorun-server`. Only the server's user and the
administrator can open this folder.

`install` never changes a firewall. If one blocks the port, open it yourself,
and only for your private network.

If there is a user, a folder or a service of that name which is not its own,
`install` changes nothing and says what it found. The same goes for extra settings
for this service, such as the ones `systemctl edit` makes. If a step fails, it says what
was done. Repair the cause and run the same command again. It deletes no data.

`essorun-server install --print --listen <address:port>` only prints the
service. It changes nothing and needs no `sudo`.

If `sudo` does not find `essorun-server` later, use the full path of the program.

### What the service may do

The service can write only to its own folder and to temporary files that nobody
else sees. It cannot see home folders, devices or other programs. It cannot get
new rights. The service has a 512 MiB memory limit and a limit on tasks. After a
crash it starts again. Only for a port below 1024 it gets one right: to open such
a port.

### Several addresses

Give `--listen` up to four times. All addresses lead to the same server and
share its [limits](#connection-limits). `essorun-server address` names the first
one. For another one, use `essorun-server address <address:port>`.

An address can be missing for a while, for example until a private network
starts. The others work in the meantime, and the server tries the missing one
again every few seconds. The log says when one is missing and when it opens. It
gives only its place in the list, such as "address 2". `essorun-server status`
shows the addresses and which are open.
If none can be used at the start, the server ends with an error. The service
then starts it again until one is there.

### A machine behind a translated address

Some providers give a VPS only a private address and pass a public one on to it.
Listen on the private address there. For devices that use the other address,
get the line with `essorun-server address <host:port>`.

The server cannot see that its private address is reached from outside. So it
does not ask for `--public` there. Keep the port closed for the internet until
[public addresses are enabled](plans/open-relay.md#pull-requests-in-order).

### Update

Make a [backup](#backups). Then run `install` with the new program and all the
addresses again:

```
sudo ./essorun-server install --listen <address:port>
```

It replaces the program and the service and starts the server again. The folder
stays as it is.

### Read the log

```
sudo journalctl -u essorun-server
```

### Take it away

```
sudo systemctl disable --now essorun-server &&
sudo rm /etc/systemd/system/essorun-server.service &&
sudo systemctl daemon-reload &&
sudo rm /usr/local/bin/essorun-server
```

The user and the folder stay. The folder holds the keys, the list of devices and
all locked copies. If you do not need them any more, delete them with
`sudo rm -r /var/lib/essorun-server && sudo userdel essorun-server`.

## Commands

All commands use the folder `/var/lib/essorun-server`. For a server in another
private folder, give each command `--folder <path>`. The server
creates the folder with permissions for its owner only. The local commands
contact the running server through a socket in that folder.

| Command | What it does |
| --- | --- |
| `essorun-server install --listen <address:port>` | [Runs the server as a service](#install). |
| `essorun-server run --listen <address:port>` | Listens at a private IPv4 address, or at a private IPv6 address in brackets. Give `--listen` up to four times. The service uses this command. |
| `essorun-server first-start` | Prints the full server line and a start code. Lets you review and approve the first device for an empty server. |
| `essorun-server address [host:port]` | Prints the full server line for the host and port you give. With no argument it uses the first listening address. |
| `essorun-server new-door-key` | Changes the door key and closes stranger connections that used the old one. Paired devices and machines receive the new key on their locked connection or at their next login. |
| `essorun-server new-server-key` | Replaces the server key and the door key after you type `yes`. Prints the new full line. |
| `essorun-server new-start` | Prints a start code and lets you review and approve a new list of devices. It keeps the locked session copies. |
| `essorun-server restore` | Closes access after you bring back a database backup and prints a start code. To open the server again, end this command and make a [new start](#backups) with the computer that has the latest list. |
| `essorun-server status` | Shows whether the server is ready, empty or closed for restore, and which addresses are open. Counts refused and pushed-out connections, first messages without a usable door token, and refused start proofs. |

`install` and `run` also know `--public` for a public address. This version
[still refuses public addresses](plans/open-relay.md#pull-requests-in-order),
with it and without it.

## Connection limits

A computer can use 32 connections, a phone 16, and a machine one. A terminal
that follows a remote session uses two. At its own limit, a computer or phone
can replace a connection after about 50 seconds of silence. If all its
connections are live, a verified login gets a busy reply and can try again.
A machine always replaces its one connection. When the known places are full, a new login can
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

The full server line includes the [door key](security.md#the-connection-to-the-server).
The server checks its proof in the first TLS message before doing key
exchange or signing. Connections with a valid proof can use the shared
places. Paired devices also have 48 shared login places for reconnecting
after a key change. A computer that was off during the change can use the
new line if those places are full. A machine can use `essorun move` to take
the line and keep its pairing. A removed device
keeps the door key it received. After a theft, use a computer to remove the
device first. Then change the door key with `essorun-server new-door-key`.
Both key commands leave the device list as it is. Devices still on the list
receive the new door key when they sign in.

After two seconds of silence the server sends an upgrade greeting only to
clients with private source addresses. A TLS first message has up to five
seconds to finish. There are up to 512 places, including 16 for remembered
addresses. A newcomer below its group's limit can take the oldest place from
the busiest network in its lane. For global IPv6 the server chooses the
busiest /48, then the busiest /64 in it. A /56 can use up to a quarter of
its lane. Private IPv6 addresses count separately. A private /64 can use
up to 128 shared first-message places. The small login pool for stale or
missing door keys counts global IPv6 places by /48 and limits each /56 to
four attempts per second. Across groups it opens up to 64 per second. It keeps
two credits for groups with no waiting login.

The shared login pool for callers with a valid token counts private IPv6 addresses separately, including unique
local and link-local addresses. One private IPv6 /64 or global IPv6 /48 can use
up to 12 of the 16 shared places. Each global IPv6 /64 can use up to four.
An IPv4 address
written inside IPv6 counts as IPv4. A crowded group can lose a place to a
newcomer, even during the short time normally allowed for signing in. A flood
can still fill the network or keep a client from signing in, especially when
the flood and the client share an address. In a simulation, 1,000 unrelated IPv4 addresses at 4,000 attempts per
second kept out newcomers even though none had a door key.

Connections and messages have rate limits. Large messages also need room in the
memory of the server. So a stolen device that is still in the list cannot use it
all up, and cannot shut out your other devices while you remove it:

| | On the way in | On the way out |
| --- | --- | --- |
| Needs room | From 64 KiB | From 2 KiB, and every command and answer |
| Only for this device or machine | 1.5 MiB | 256 KiB |
| Shared by all | 32 MiB | 64 MiB |
| The most of it for one device or machine | 16 MiB | 20 MiB |

On the way in, a message waits up to 20 seconds for room. Then the connection
closes. On the way out, a command counts for the device that sends it, and all
else for the one that reads it. If the shared room is full, the sender hears that
the server is busy, and the command did not run. A machine keeps its answer and
tries again. A device that already holds all it may have loses its connection
when another answer comes for it.

A message that moves has 20 seconds plus its time at 8 KiB/s, and ten minutes at
most. It ends earlier if nothing moves for 20 seconds. Messages behind it wait
without a time limit of their own. A machine does not run a command that arrives
after the time that its device gave it, and says so.

The system keeps at most 128 KiB in each direction for a connection. On a line
with a long delay, this limits the speed of one connection.

Strangers can stay for up to three minutes on their
own. A start proposal, a staged restore or an accepted pairing offer can
extend that time. A new machine or computer waits on a stranger connection.
If that connection breaks, it tries again after at most five seconds.
It can send an offer when a connected device opens its slot. The device
waits up to 15 seconds for the offer. If it leaves before then, the slot closes.
Other waiting strangers cannot take an open slot or push out its invited connection.
Each device can have up to eight unfinished pairings at a time.

Up to three stranger connections that proved the start code keep their places.
Signing in with the same key or the same recovery words does not end such a
connection. A new proof of the start code from that key does.

The server log reports refused and pushed out connections at most once a
minute. These counts contain no addresses or keys.

## First setup

1. Put the server and computer on your private network. [Install](#install) the
   server.
2. On the server, run `sudo essorun-server first-start`.
3. On the computer, run `essorun setup`. Paste the full server line and then
   the start code when asked.
   If your computer reaches a different host or port, get its full line
   with `essorun-server address <host:port>`.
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
So the server runs as a system user of its own, whose folder nobody else can
open. [`install`](#install) makes both. Then local commands such as `first-start`, `address`, `new-door-key`
and `new-server-key` work only for the server user or with `sudo`.

Look whether your user can use `sudo` without a password. Run
`sudo -k`, and then `sudo -n true`. It has to say that a password is needed.
When it says nothing, every program of your user can become the administrator,
also an agent with [Full access](security.md#full-access).

### Start codes

Each approval has a fresh start code. Share it privately from the server
terminal. It expires after ten minutes or when that approval ends. Changing
the door key or the server key also ends the approval. Setup keeps the code in memory and
asks for it again if you restart setup and need to send the proposal again.
The server stores only a count of refused proofs in its status.

Update the server and its clients together. Older clients receive an upgrade
message.

## Replace the server key

Run `sudo essorun-server new-server-key` in the server's
terminal and type `yes`. The server closes every remote connection and starts
using both new keys at once. Devices need the new line to connect again.

Copy the printed line from that terminal. Use `essorun-server address <host:port>`
there if devices reach another host or port. Give the line privately to each
device. On a daemon machine run `essorun move`. On a computer you can also use
`essorun setup --server '<line>'`.

## Backups

Use SQLite's `.backup` command while the server is running. For example, open
`server.db` with `sqlite3`, enter `.backup server-backup.db`, then exit
`sqlite3` with `.quit`. Keep the backup in a private folder.
The backup brings back both the server key and the door
key from the date of the backup. `server-key.db` beside the live database
holds only the short form of the current public key. Leave that marker in place
when you restore the database.

If you run an older server version, stop the server before making a backup.

To bring a backup back, stop the server first. Then move `server.db`,
`server.db-wal`, `server.db-shm` and `server.db-journal` out of the folder
together, and only then put the backup there as `server.db`. The side files
may be missing.
An old `server.db-wal` beside a restored database **brings back the newer list and
can damage the database**.

For the planned public relay, see [what a stolen backup can
expose](plans/open-relay.md#threats).

If you copy files by hand, stop the server first. Keep `server.db` and any
`server.db-wal` file from the same stopped server together, also when you bring
them back. The WAL holds recent writes that may still be missing from the database
file.

If the database and marker disagree, the server opens only its local socket.
Bring back the matching database, or run `new-server-key` locally and give
devices the fresh line. A server with no marker makes fresh keys, including on
the first start of this version and after a database-only copy to a new folder.
If the server already has devices, it logs why they need the new line.

A restore of the whole folder can also bring back the old marker. The server
cannot detect that rollback. Devices that took the new line refuse the old key.
Replace the key again before sharing a line from the restored folder.

For an older database, start with `run --restore` to keep access closed until
you approve the list. If the marker also blocks the network, resolve the key
first and get the line with `essorun-server address`. If the server is already
running, `restore` closes access and waits for a signed list to review. The
command-line tool sends no list to `restore`. Use the new start below to reopen
the server with the tool.

If you [installed](#install) the server, bring a backup back like this. If a
command fails, stop and fix the error before going on.

1. Stop the service and move the old database to a new folder. The command
   prints the folder. The WAL, SHM and journal files may be missing.

   ```
   sudo sh -ec '
       systemctl stop essorun-server
       old=$(mktemp -d /root/essorun-old.XXXXXXXX)
       printf "Keeping the old database in %s\n" "$old"
       cd /var/lib/essorun-server
       mv server.db "$old/"
       for file in server.db-wal server.db-shm server.db-journal; do
           if [ -e "$file" ] || [ -L "$file" ]; then
               mv "$file" "$old/"
           fi
       done
   '
   ```

2. Put the backup there for the user of the server:

   ```
   sudo install -o essorun-server -g essorun-server -m 600 <backup> /var/lib/essorun-server/server.db
   ```

3. Close the access. Use a port from 1024 here:

   ```
   sudo -u essorun-server essorun-server run --restore --listen <address:port>
   ```

   When it says that it listens, or that network access is closed, end it with
   Ctrl+C.
4. Run `sudo systemctl start essorun-server`. Access stays closed until you approve
   the list.

The command-line tool can reopen the server with a new start. If you have
the computer with the latest list, run `sudo essorun-server new-start`
on the server and `essorun setup --new-start` on that computer. Paste the
line and the start code from the restored server. Approve the address if asked. This uses
the computer's saved list even if the server key or door key changed. If
you start again at a different server, the prompt names the old and new
addresses. Compare the six words before you agree, then pair your other
devices and machines again.

### When you have only the 24 words

1. If you [installed](#install) the server, bring the backup back with the
   [four steps above](#backups), so that the service runs again. For another
   server, run `essorun-server run --restore --listen <address:port>` after
   bringing back the backup, and leave it running.
   If the key marker blocks the network, run `new-server-key` locally first.
   If you ran `restore` by mistake on a working server, leave the server
   running. End any waiting `restore` command before the next step.
2. In another terminal on the server machine, run
   `sudo essorun-server new-start`. The start code allows a
   device with the matching 24 words to read the saved list during this approval.
3. Run `essorun setup --with-words` on the computer and paste the restored
   server's line. Enter the start code, then the 24 words from the time of the backup. Save and
   check the new 24 words the tool gives you. If this computer has a newer
   signed list or made another start since the backup, use `--new-start`
   on this computer so the next devices can receive the newer keys too.
4. Compare the six words shown on the device and in the server terminal.
   If they match, type `yes` in the server terminal. The server opens when it
   saves the new list. If you type `no` or the ten minutes pass, it stays closed.
5. Pair the other devices and machines again. They are out of the new list.
   The device can read the copies the server has. If you brought back a
   backup, any sessions and entries written after it return when their
   machine copies them again.
