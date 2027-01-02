# Security

Everything you send to an agent, and everything it answers, is locked before it leaves your device or the machine that runs the agent. This is called end-to-end encryption. The server passes messages along but cannot read them.

The choices behind this page are [0082](decisions/0082-a-server-on-the-internet.md), [0013](decisions/0013-end-to-end-encryption.md), [0014](decisions/0014-notifications-without-private-text.md), [0051](decisions/0051-choose-the-permission-mode.md), [0052](decisions/0052-permission-modes-for-jobs.md), [0056](decisions/0056-chat-or-terminal.md) and [0072](decisions/0072-a-phone-cannot-remove-devices.md).

The network and recovery steps here describe the current private server. See the [plan for a server on the internet](plans/open-relay.md).

## What must be true

- The server stores and passes on session text in locked form.
- A break-in on one machine does not open the sessions of other machines.
- Losing a phone does not mean losing your history.
- Somebody with your unlocked phone cannot remove your other devices. Two [ways around this](#protecting-the-server) are still open.
- A notification never shows private text.
- We use [well-known, reviewed encryption libraries](decisions/0032-encryption-library.md) and never invent our own encryption.
- An agent cannot read the daemon's keys, although both run as the same user ([decision 0030](decisions/0030-daemon-runs-as-the-user.md)). [Full access](#full-access) and [terminals](#terminals) are exceptions, and the other permission modes still [have to be tested](open-questions.md#safety).

## Keys

| Key | Where it is | What it does |
| --- | --- | --- |
| Main key | On your devices ([where exactly](decisions/0031-where-the-main-key-is.md)), and on the server, locked for each of your devices and for your recovery key | Opens all your sessions |
| Session key | One for each session: on the machine that runs it, and on the server, locked for your main key. It is replaced when your main key changes | Opens that one session |
| Device key | One for each phone, computer app and daemon | Proves who sent a message |
| Recovery key | Only with you, for example in a password manager | Opens your main key, and proves to the server that you have the words |

A daemon never gets your main key. It gets only the public half: enough to lock new sessions for you, but not to open sessions from other machines.

A daemon accepts a command only when one of your devices signed it, and only for 10 minutes. So the server, or someone who breaks into it, cannot start agents in your name, and cannot keep a command and use it later.

A daemon also signs everything that it writes. So the server cannot make up an answer of an agent.

## Setting up

1. Your VPS, phone and computer join the same private network. Copy the full server line and the start code from the server's own terminal.
2. Your first device creates the main key and shows the recovery key as 24 words.
3. Setup ends only after you confirm that you saved the words.
4. To add a machine, run `essorun pair` on it and scan the QR code with a connected device.
5. To add a phone, scan a QR code shown by a connected device. To add a computer app, the connected device must be a computer too. [What to do with only a phone](#when-you-have-only-a-phone).

Here, a *computer* is a device with the Mac app or the command-line tool.

A QR code works once and expires after a few minutes. Every pairing screen also shows a one-time code to type or paste, which follows the same rules ([decision 0046](decisions/0046-qr-code-and-one-time-code.md)). Both screens then show the same 6 words, once before the new one is added and once at the end. When somebody else may have seen the code, compare them both times. If they differ, stop and start again with a new code.

With a computer, you can create a new recovery key at any time. It always comes with a new main key, so the old words open nothing that is written later. Until the apps exist, the command-line tool creates the main key and uses a one-time code instead of a QR code.

When a device is not on the private network, Essorun says so instead of showing a general connection error.

### The Mac Keychain

On a Mac, Essorun keeps the key that opens its private settings in the
Keychain. This protects the settings if someone copies the disk or a backup
without access to the unlocked Keychain. The Keychain item trusts macOS's
`/usr/bin/security`, so an Essorun update should leave that access in place.
With the Keychain unlocked, any program running as you outside the agent
sandbox can use the same tool to read the key and open the settings.
Essorun's agent sandbox keeps the private folder out of reach. If the Keychain
is locked over SSH, run `security unlock-keychain` before trying again.

## Getting back in after losing a phone

The new phone joins your private network first. Then there are three ways back:

| Way | What you do | What returns |
| --- | --- | --- |
| Another device | Scan the QR code that it shows | All history |
| Recovery key | Open a new start with the administrator's password. Enter its start code and the 24 words on your computer | All history. You get new words, and pair your machines again |
| Your VPS | Log in to the VPS, run `essorun pair` and scan the QR code | Sessions from that VPS only. Pair your other machines again |

When all three are gone, old chats stay locked. Your code is still in your folders and in Git.

### Removing the lost phone

Remove it with a computer. The server cuts it off at once, and your other devices switch to a new main key, so it cannot read new messages. If the lost phone reconnects with the current door key, it can read the public list up to its removal. With a stale door key, after proving its device key it gets only a removal notice. Old messages that it already downloaded may still be on it, protected by the phone's own screen lock.

- Each machine confirms that it knows about the removal. Essorun shows which machines have not confirmed yet. Until then, the phone still counts there.
- If Essorun says "Pair this machine again", do it soon. Somebody else may still have access to that machine.
- Your 24 words still open everything, so you need no new ones. But take new ones when the words were on the phone too, for example in a password manager.
- Look at the devices and machines that the lost phone added. Essorun shows them, so that you can remove them too.

The VPS alone cannot remove a phone completely, because it never has your main key. When you have no computer, make a new start, as described next. The lost phone is not in the new list.

### When you have only a phone

A phone can add phones and machines. But it cannot remove a device or machine, add a computer, or make a new main key or new words. Otherwise somebody with your unlocked phone could [lock you out](decisions/0072-a-phone-cannot-remove-devices.md). When a phone pairs a machine again, the old entry stays in the list until a computer removes it. A phone cannot undo a pairing either. So compare the 6 words before you add somebody with it.

- **To add a computer,** type your 24 words on the computer, and allow a new start on the machine of the server. All history is there. You get new words. Pair your phone and your machines again.
- **To remove somebody or to get new words** without a computer, make the new start with your phone. Pair everybody who should stay again.

### If a lost computer was faster than you

Somebody with your unlocked computer can remove your other devices or set new words before you act. Then log in to the machine of the server and allow a new start there. There are three ways to make it. Take the first one that you can:

1. With a good computer, also when it was removed.
2. With your 24 words on another computer, when the lost computer did not replace them.
3. With your phone. But a phone cannot add a computer. So your computers stay out until you make another new start with one of them.

Everything that this device or the words could open stays open. You get new words, or keep the last ones that this device set itself. Pair your other devices and machines again. Your machines then send their sessions again.

### If somebody finds your 24 words

They need the start code from an open approval before the server will let
them use the words. The administrator opens the approval with their password.
The proof of the start code counts for one locked connection. When the
approval ends, access through the words ends too. Keep the 24 words private.
Someone who has both the words and a copy of the server data can open that
copy on their own.

## Notifications

| When | Message |
| --- | --- |
| The agent asks a question | Codex needs your answer |
| The agent needs permission | Codex needs your permission |
| A job is finished | Your job finished |
| A job has failed | Your job failed |

- Tap a notification to open the session. The app shows the real text.
- There is no "Allow" button on a notification, because you cannot see what you would allow.
- Every event also stays in the app, because phone notifications can get lost.
- Notifications arrive even when the phone is not on the private network. Opening the session needs that network.
- The locked text travels with the notification when it fits. That way the phone can show the real text in a later version, without changes to the server.

## The connection to the server

Essorun uses TLS 1.3 even on the private network. The server proves its own
Ed25519 key. Your device checks that key against the short form in the server
line. It signs its login for that particular TLS connection and server key.

Someone on the network sees the network addresses, traffic sizes and times,
and a random-looking name at the start of each connection. The name carries a
timestamp, a random number and a short proof of the door key. An observer can
block traffic or race to use an observed proof before it expires or is used.
The clocks on the device and server must agree within two minutes. The
server remembers used proofs in a fixed-size table. A full table sends callers to the small pool.
A restart can let a still-current proof be used again.

The door key gives access to shared login places. A separate, smaller set of
places lets a paired device sign in after a door key change. The door key
alone gives no access to sessions, device identities or commands. Share the
full line privately. The server's private key is in its database and backups.

### If somebody steals the server key

They can pose as the server to devices that still use that key. They can see
who connects, hold messages back, or cause locked copies to be lost. They
cannot read session text, sign commands for a device, or sign a change to the
device list. [Replace the key](server.md#replace-the-server-key) and give devices
the new line from the server's terminal. Devices that save the new line refuse
the old key.

## What the server can still see

The server sees the addresses on the private network and when devices and
machines connect or disconnect. It sees their public keys, which devices are
phones, who added or removed them, and when. It sees which device sends to
which machine and when.

It sees session IDs, which session somebody reads, which machine wrote each
copy, and when a copy is deleted. It sees how many messages there are, when
they arrive, their size, and whether they are history or a session state. It
also sees when your main key changes and when somebody uses the 24 words.
Project names, machine names, file names and all text are locked.

## Protecting the server

| Attack | Protection |
| --- | --- |
| A stranger looks for the server on the internet | Today the server refuses to listen on a public address, also with `--public`. See [when public addresses become possible](plans/open-relay.md#pull-requests-in-order) |
| A stranger tries to log in | Devices prove who they are by signing in. The full server line alone gives a stranger no access to the list or copies. A start needs a start code. A pairing needs a slot opened by a connected device |
| Someone tries again and again | The [connection limits](server.md#connection-limits) slow down or refuse repeated attempts. Removed devices and logins with the recovery words or recovery access use the stranger places |
| Someone breaks into the server program | Session text stays locked. The server cannot sign commands or reach your projects or the daemon's keys. The [service](server.md#what-the-service-may-do) has its own user and few rights, so it reaches little else on the machine. See [what a stolen server key allows](#if-somebody-steals-the-server-key) |
| Someone overloads the server | Your devices may lose the connection for a while. Jobs still run |
| An old version has a known weakness | Essorun does not yet sign server updates or show update notices. See the [proposal](plans/open-relay.md#answers) |

**The VPS itself:** someone who takes over the whole VPS can read the code and sessions on it. Encryption cannot prevent that. During setup, Essorun checks the VPS and warns about SSH login with a password, a firewall that is too open, missing security updates, and agents that run as the administrator.

**What stays possible:**

- Every agent on a machine can read files you attached in other sessions on that machine.
- Somebody with your unlocked phone can read everything, give orders to your machines, and add phones and machines, until you remove it.
- An order from your unlocked phone may still go around its limit. Full access on one of your computers [starts only from a computer](decisions/0074-yolo-on-a-computer.md). But a command that somebody allows from the phone may reach the keys of that computer, and they can remove your devices. Whether it can is an [open question](open-questions.md#safety). On the machine of the server, a new start [needs the administrator's password](decisions/0075-a-new-start-needs-the-password.md). When your user there can use `sudo` without a password, this does not help.
- Somebody with your unlocked phone can [fill the history of the device list](open-questions.md#safety), so that you cannot add anything. See [what to do when it fills](server.md#device-list-history).
- Somebody who controls the server **and** has a phone that you removed can still use a machine that has not heard of the removal. Essorun notices this only when the confirmation of that machine arrives.
- The server can hold messages back. A new device cannot tell whether the newest ones are missing.
- A device or machine that comes back from an old backup is like one that has not heard of a removal yet, until the server shows it the newest list. A bad server can hide it, also when a machine confirmed the removal before.
- Somebody with your unlocked phone can add a machine with the name of yours. Essorun shows this on your other devices. It cannot write into the sessions of your machine.
- Somebody with your unlocked phone cannot take away your 24 words, and they always open your newest main key. But the phone can spoil the copy of your older main keys on the server. The next change from another device repairs it. When you have no other device, nothing repairs it. Then you lose the sessions from before your main key changed last, for example from before a new start. Those that your machines still have come back.
- After restoring a backup, the `essorun` tool cannot send the links missing from the server. Run `sudo essorun-server new-start` on the server and `essorun setup --new-start` on the computer with the latest list. Use the restored server's line, review the new list on the server, and [pair the other devices and machines again](server.md#backups).
- If you approve a list from a phone first after restoring a backup, devices added since that list, including a computer, can be left out. A phone in someone else's hands can also propose that list. A removed device can be back and old 24 words can work again. The server waits for your approval on its machine. Review the list before approving it, remove any lost device, and get new words if old ones may have come back.
- When a machine comes back from an old backup and the server hides its newest messages, one message can have two texts.
- Somebody who takes over a machine can read and change the sessions of that machine, also after you removed it.
- Whoever gets a main key can read everything from its time and before.

## Websites in Claude Code

When you say Yes to a website, Claude Code can use that website for every command in the session until its program ends. If a late Yes makes the agent start again, Essorun can answer the same question once during that retry.

## Setup commands

On a Mac, a project's setup command can ask a system service outside the sandbox to check HTTPS certificates.

## Git in an agent's folder

Essorun refuses to start an agent in the project's folder when its index or current commit lists a submodule, or another worktree of the same repository is inside it. In a separate worktree, Essorun marks submodules so that ordinary Git commands skip them. It reapplies the marks each time the agent starts. In a sparse checkout, Git would take the marks away again, so a separate worktree of a project with submodules always has all files.

A separate clone inside the project can still be changed by an agent if neither Git nor Essorun lists it. If you run Git in that checkout, it can run programs from settings that the agent wrote there.

Essorun leaves new embedded repositories out of its commits, and everything that is put in place of a submodule. A run names them, and Essorun warns before it deletes them with the session. If you run `git add -A` yourself, Git warns when it adds one. Later Git commands can then open it and run programs from its settings.

## Jobs that make a pull request

A job with `--pull-request` publishes its work without a look by you. Everybody who can see the project on GitHub can read it.

- The branch and the text of the pull request can hold everything that the agent could read in the workspace. This includes what stands in ignored files that you let Essorun copy there, such as `.env`. Today an agent can also [read most other files of your user](open-questions.md#safety).
- The agent can change workflow files, and GitHub can run them as soon as the branch is there, with the rights and secrets that your project gives them.
- Text that the agent reads, for example on a web page, can try to make it do such things.

So use it only when all of this is fine for the project. Without `--pull-request`, the work stays on this machine until you push it.

Essorun itself sends only the one commit of the run, and only to the remote of the project. The text is what the agent said during the run. What you talk about with it later is not in it.

<a id="yolo"></a>

## Full access

**Full access** is a [permission mode](ui.md#permission-modes) that the user can choose for a session or a job. Some agents call it YOLO. The agent never asks, and nothing keeps it inside its workspace. It can do everything that the user can do on that machine:

- change or delete files in other projects,
- use the internet,
- read passwords and keys, also the keys of the daemon.

Someone who gets the keys of the daemon can read the sessions of that machine, but not those of other machines. The main key is not on a VPS. On a computer with the desktop app, Full access can also put the main key at risk.

An agent can be tricked by a text that it reads, for example on a website. With Full access, no question stops it then. So it is safest on a machine that holds nothing important.

On one of your computers, Full access [starts only from a computer](decisions/0074-yolo-on-a-computer.md), never from a phone. The daemon on that computer checks this:

- **Who asks:** the signed list of your devices says whether a command comes from a phone or from a computer. A request on the machine itself counts as one from a computer.
- **Where it runs:** a machine is one of your computers when the command-line tool or the desktop app has its keys there. A Mac always counts as a computer. When the daemon cannot find out, the machine counts as a computer too.
- **What a phone [cannot do](decisions/0089-phone-and-full-access.md) there:** start a session or save a job with Full access, or change one to it. It also cannot send a message, give an answer or start a run where Full access is already on. It can still read, stop and delete, and choose a mode with less freedom.
- **When a machine becomes a computer later:** sessions and jobs that got Full access from a phone do not go on until you choose the mode again on a computer. An agent that works at that moment first finishes its turn.
- A message that a phone put in the queue before a computer chose Full access is still sent, in Full access.

## Limits of permission modes

- Agents can read most files of the user, including files in `.ssh`.
- Codex in **Approve for me** can let a checked command run outside its sandbox. Such a command could reach the daemon's keys.
- Commands run by Antigravity CLI and Gemini CLI can use the internet. They can read that agent's login and the folder of their own session. Gemini CLI and its commands can also change the user's OAuth token files that Gemini CLI needs to renew its login.
- OpenCode itself can read its database, which holds its login and all its conversations. On Linux its commands run in a second sandbox and cannot see the database. The outer sandbox still lets OpenCode create the Linux user namespace needed to start the inner sandbox. The inner sandbox prevents commands from creating further user namespaces. On the Mac this second sandbox is absent. After a delete, old bytes may stay in the database log until they are overwritten. The copy of the rules from Essorun stays too.
- OpenCode sessions share only this database. Each start of a session gets new folders for settings, plugins and programs, so nothing in them reaches another session. Essorun also switches off the automations that OpenCode keeps in the database, and OpenCode does not use saved permissions from there. What stays possible: a command that can change the database can write an internet address into it, and later sessions load settings from there. These settings can start programs without a question. On a Mac, every command of OpenCode can change the database. On Linux, only commands in **Full access** can.
- An agent cannot lead Essorun to other files with a link in the place of its own folder or its workspace. Essorun does not follow such a link. The session then does not start, and the message names the folder.
- In the sandbox, Antigravity CLI cannot use the project's `.agents` folder, and Gemini CLI cannot use the project's `.gemini` folder. Antigravity CLI was seen to start hooks and servers from that folder without asking. The test hook and server in `.gemini` did not start. Essorun covers that folder as a precaution. If a folder to be covered is a link, the agent refuses to start.
- On Linux, Essorun's sandboxes for setup and check commands and these three agents need bubblewrap 0.8 or newer. A Unix datagram socket pair can still reach a datagram socket visible from inside a sandbox. The filter keeps socket pairs available for programs that use them to talk to their own children.

These trials were on Linux. See the [step 7 results](results/step-7-agents-and-modes.md).

## Terminals

The user can open a [terminal](decisions/0056-chat-or-terminal.md) in the Mac app. What is typed and shown there is private text, so it is locked like a message.

- **A plain terminal** can do everything that the user can do on that machine, like a login over SSH. It can also read the keys of the daemon.
- **An agent in its own terminal** starts in the [permission mode](ui.md#permission-modes) that the user chose. After that it follows its own settings, and Essorun cannot check them. Whether the daemon's keys can stay hidden from it is an [open question](open-questions.md#safety). Until that is answered, treat it like Full access.

So whoever can use one of your connected computers can also use your machines. [Remove a lost device](#getting-back-in-after-losing-a-phone) quickly.

## Were the libraries checked by others?

| Library | What it does | Outside review |
| --- | --- | --- |
| `crypto_box` | Locks something for one receiver | [Cure53, 2022](https://cure53.de/pentest-report_rust-libs_2022.pdf), version 0.7.1. No significant findings. We use 0.9 |
| `chacha20poly1305` | Locks text | [NCC Group, 2020](https://www.nccgroup.com/research/public-report-rustcrypto-aesgcm-and-chacha20pluspoly1305-implementation-review/). No significant findings. We use a newer version |
| `ed25519-dalek` | Signs | Only a short look by [Quarkslab, 2019](https://blog.quarkslab.com/security-audit-of-dalek-libraries.html), which checked the mathematics below it (`curve25519-dalek`) in depth. Minor issues only. We found no outside review of the version that we use |
| `rustls` | Locks and authenticates the connection using TLS 1.3 | [Cure53, 2020](https://cure53.de/pentest-report_rustls.pdf). This was an earlier version |
| `ring` | Provides the encryption and key exchange for TLS and makes the server's Ed25519 key | [Cure53, 2020](https://cure53.de/pentest-report_rustls.pdf). The audit included an earlier version of ring |

The way in which Essorun puts them together was not reviewed by an outside expert.

## How we check it

1. While a session runs, the server's database and logs contain no readable question, answer, code or project name.
2. The daemon refuses a command that the server made up.
3. A new phone gets back in through each of the three ways, and the VPS way shows only the sessions of that VPS.
4. A removed phone cannot read new messages. It cannot send commands to a machine that has confirmed the removal.
5. A notification contains no private text.
6. The server refuses to start on a public address, with and without `--public`.
7. A device that was never added is refused, and repeated attempts are blocked.
8. A phone with a changed app cannot remove a device or machine, add a computer, or change the main key or what the 24 words open. The server, the other devices and the machines all refuse it.
