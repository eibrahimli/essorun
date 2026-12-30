# Plan: a relay that can be reached from the internet

**Status:** agreed by the maintainer on 29 December 2026. The [progress](#progress) says what is built. Until all of it is built and reviewed, the server refuses public addresses as before.

The maintainer decided the goal, the rule for the 24 words, and that the open part is protected as much as possible ([0082](../decisions/0082-a-server-on-the-internet.md)). The way there is the builder's suggestion, which they agreed to.

## Goal

Everybody runs their own server on a VPS. Their Mac, and later their phone, reach it over the internet with nothing but Essorun. No other network program is needed on any device.

**What stays the same**

- The server still cannot read anything. Commands, answers and the list of devices stay locked and signed as today.
- Jobs and agents go on when the server is attacked or off.
- A new start still needs the administrator's password ([0075](../decisions/0075-a-new-start-needs-the-password.md)).
- A private network stays possible, and stays the default. The server opens a public address only when it is told to.

This replaces [decision 0008](../decisions/0008-private-server.md).

## What the user does

**On the VPS, once**

1. Install `essorun-server`.
2. Run `sudo essorun-server install --public`. It makes the system user, the private folder and the service. *New command.*
3. Open the port in the firewall of the VPS, and in the one of the provider if there is one. Port 443 is the default.
4. Run `sudo essorun-server first-start`. It shows one line to copy.

**On the Mac, once**

5. Paste the line. Until the Mac app has its setup screens (step M8), this is done in the terminal:
   `essorun setup --server relay.example.org:443/<key of the server> --code <start code>`
6. Save the 24 words, type three of them, compare the six words with the server, and type `yes` there.

**For each further machine:** `essorun pair --server <line>`, as today. `sudo essorun-server address` shows the line again.

**For the phone, later:** install the app and scan the QR code on the Mac. The code also holds the address and the key of the server.

| | Today | With this plan |
| --- | --- | --- |
| Account for a private network | 1 | 0 |
| On the VPS, the Mac and the phone: install it, sign in, keep it on | 3 each, so 9 | 0 |
| Say "public" and open a port | 0 | 2, once |
| Each further device | 3 | 0 |

So about 8 steps go away at first, and 3 for each further device. This is counted on paper and was not tried.

## Who does the work

| Part | Work |
| --- | --- |
| **Server** | Most of it: the locked connection, limits, several addresses, the start code, the service, counts of refused strangers |
| **Shared connection** (`crates/connection`) | The locked connection and the type for an address. The Mac app, the tool, the daemon and later the phone all use this one code |
| **Daemon** | Keeps the new address, and learns to move to another one without a new pairing |
| **Command-line tool** | Takes the new line in `setup` and `pair`. New command to move a machine |
| **Mac app** | Nothing now. The screens for setup, pairing and "server not reached" belong to M8 of the [plan for the Mac app](mac-app.md). They get the way over the internet for free. The text "Your private network is off" is then right only for a private address |
| **Phone app** | Nothing now. It will need a QR code that holds the line |

## What is true today

Checked by reading the code on 29 December 2026.

- **What is locked:** all text, names and commands. This is strong, also on the open internet.
- **What is not:** the way itself. The device proves who it is, but the server does not. Around the locked parts, nothing is encrypted. A private network such as WireGuard hides this today.
- **So the present protocol is not enough alone.** Somebody on the way could see who talks to whom, delete the copies of a session for good, or block a machine until it is paired again. They could not read text or give orders.

| Moment | What somebody on the way can do today | With this plan |
| --- | --- | --- |
| First start | See the public parts. Change the proposal, and then the six words differ | Nothing, because the line holds the server's key |
| Pairing | Stop it. With the code too, take the place of the new one, and then the six words differ | Stop it |
| Normal use | See devices, sessions, sizes and times. Delete copies, block a machine, hold messages back | See an address, sizes and times. Cut the connection |
| Back in with the 24 words | See that it happens. Show an older list | See that a connection exists |
| Moving to another address | Send the user to a false server. It cannot show the signed list with their keys | Nothing, the key must be the same |

## Threats

| What a stranger could try | What stops it today | What we add |
| --- | --- | --- |
| Find the server with a scan | Private address | It is found. It says nothing before the locked connection stands |
| Listen, or stand in between | The private network | TLS 1.3, and the server's key in the address |
| Guess a pairing code | 128 random bits, and only a connected device may ask | Nothing needed |
| Guess the 24 words | 256 random bits, one login in 3 seconds | Nothing needed |
| Use found words | They need the private network too | The words work only while the administrator allows it, with their password |
| Take an empty server | The administrator must agree, and six words | A start code. Without it, nobody can even ask |
| Disturb during the ten minutes of a start | Nothing | The same start code |
| Fill all places with connections | 16 for strangers, 4 for each address | More places, a longest time, and places kept for addresses from which a known device came lately |
| Do this with many IPv6 addresses | Nothing | A whole IPv6 network (/64) counts as one address |
| Do this with a removed phone | Nothing. **It can lock everybody out** | A removed device counts as a stranger. Each device has a small number of places |
| Fill all places from 16 or more networks | Nothing | A door key in the address, see below |
| Talk to the server without being asked | A stranger may offer a pairing at any time | A stranger gets nothing, unless a connected device opened a pairing or the administrator opened a start |
| Fill the 16 places for pairing | 4 for each address | Many more places. The address with the most loses one first |
| Send very slowly, or send pings for ever | 10 seconds for the login only | A longest time for each message and each stranger |
| Keep the processor busy | Pauses after 8 tries | Limits per second for new connections and for messages |
| Fill the disk | Strangers cannot write to it | The log only counts strangers, and has no line for each |
| Use a weakness in the program | It holds only locked text | A strict service: its own user, few rights, a memory limit, and a restart after a crash. See [updates](#answers) |
| A very large flood from many places | Nothing | Nothing. Only the provider can help. Jobs go on |

**A removed or stolen device.** After its removal, it gets only the public list up to its own removal. Before that, a stolen unlocked phone can do what [Security](../security.md#protecting-the-server) says. It no longer has to be in the private network, so removing it quickly matters more.

**What the server sees** grows a little: the internet addresses of the devices, so roughly where they are.

## The recommended design

**TLS 1.3 directly over TCP, port 443 by default, with a key that belongs to the server.**

1. At its first start, the server makes a key of its own. It is in the server's database, so a backup holds it too.
2. The address that a user copies has three parts: name or number, port, and a short form of the key (128 bits, 28 letters like a pairing code, with a check for typing mistakes).
3. A device connects only when the server proves this key. No certificate from a company is needed, no domain, and no renewal. When the key does not fit, Essorun says so and does not go on. There is no "continue anyway".
4. Inside, the device logs in as today. It now signs the server's key instead of the number of the address. This also repairs a fault: today no login works behind a provider's address translation, or with a name.
5. The locked connection is the only one, also in a private network. Two ways would mean two things to test, and somebody could force the weaker one.

**The door key.** The line that a user copies also holds a random secret. A connection that does not show that it knows it takes no place that others need, and the server does no costly work for it. So somebody who only found the port with a scan cannot fill the server. A known device proves itself with its own key and stays welcome when the door key changes. How this is done without a replay is worked out in numbers 3 and 4.

**Names and IPv6.** An address may be a name, an IPv4 number or an IPv6 number in brackets. The name is looked up at each connect. All its numbers are tried, each for a short time, so that a broken IPv6 does not block a good IPv4. When the VPS gets a new number, a name needs no change on the devices.

**What an address touches today:** `setup`, `pair`, `--join`, the saved profile of a computer, the saved pairing of a daemon, the status, the messages, and the login itself. All use a number with a port. Both stores save it as text, so old ones can still be read. An old address has no key. Then Essorun asks for the new line once and does not connect.

**Library:** `rustls`. Its first outside review was in [2020](https://cure53.de/pentest-report_rustls.pdf) and found only small things. It gets security repairs several times a year, so updates matter. It is a new library, so decision [0032](../decisions/0032-encryption-library.md) gets an addition. To check in pull request 4: a bare server key without a certificate, the size of the program, and the build on the Mac and Android.

### Options

| | A. TLS on TCP with the server's own key | B. WebSocket over TLS with a public certificate | C. Our protocol with a Noise handshake on TCP |
| --- | --- | --- | --- |
| Domain | Not needed | Needed, or a certificate for a number that lasts [about six days](https://letsencrypt.org/2026/01/15/6day-and-ip-general-availability) | Not needed |
| Extra work for the user | None | Renewal must always work, and needs [port 80 or 443](https://letsencrypt.org/docs/challenge-types/) | None |
| Who must be trusted | Only the line that was copied | Every company that gives out certificates, and the owner of the domain | Only the line that was copied |
| Office and hotel networks | Good on port 443 | Best. It also passes a web proxy | Weaker. Some networks look inside and allow only TLS |
| Code that strangers can reach | TLS | TLS, HTTP and WebSocket | A small library whose authors say it had [no outside review](https://github.com/mcginty/snow) |
| Phone app | Uses the shared core | Uses the shared core. Needed for a web app | Uses the shared core |
| Cost to build | Middle | High | Middle |

**Why A:** it is the fewest steps for the user, the smallest surface for strangers, and well known. B is the right addition when there is a web app or a relay for everybody. The messages inside stay the same, so B can come later without starting again. The simplest idea, opening the present protocol as it is, is not safe enough.

**Networks.** Most networks allow connections to port 443. Other ports are often closed in offices and hotels. Some offices open every TLS connection to look inside. There, Essorun will refuse to connect, and that is right. Networks that allow only a web proxy will not work with A. The way over a phone's own internet helps then.

**When a web server already uses port 443** on the VPS, the relay takes another port, for example 8443. Then some office networks will not reach it. A web server can also pass the connection on unopened. But then all strangers seem to come from one address, so our limits per address do not work. That is not part of this plan.

**Phone systems.** Apple's rules for app connections apply to its own web functions, [not to lower-level connections](https://developer.apple.com/tutorials/data/documentation/security/preventing-insecure-network-connections.md) like ours. Android comes first anyway. Neither was tried.

## Pull requests, in order

Each one is small, has its tests, and works alone. Until number 7, the server refuses public addresses as today. "Review" means the strict security review by somebody who did not build it.

| # | What | Tests | Try it | Review |
| --- | --- | --- | --- | --- |
| 1 | `docs:` the new decision, and the [answers](#answers). Say clearly that a home network without encryption is not a "private network" in our sense | - | Read it | - |
| 2 | `fix:` limits. A removed device counts as a stranger. Places for each device. IPv6 by network. A longest time. Limits per second. More places for pairing. Counts instead of log lines | A removed device from many addresses cannot keep the owner out. A slow sender is cut. Pairing works during a flood | `essorun-server status` shows the counts | Yes |
| 3 | `feat:` an address with name, IPv6 and key, in all places and messages. Old saved addresses can still be read | Wrong, old and strange addresses. A name with a broken IPv6 | `essorun setup --server localhost...` in a test | - |
| 4 | `feat:` the locked connection, the server's key and the new login. `essorun-server address`. Old programs get a clear message where that is possible | A false server, a wrong key, a changed byte, rubbish before the login, a server behind address translation. Time and memory of a login are measured | Set up a test server in the private network and work through it | **Yes, the strictest** |
| 5 | `feat:` move a machine to another address without a new pairing. It checks key and signed list first, and changes nothing when they do not fit | A crash in the middle. A false server | Move a test machine there and back | Yes |
| 6 | `feat:` the start code for `first-start`, `new-start` and `restore`. The words work only while the administrator allows it. A stranger gets nothing unless a pairing or a start is open | Strangers cannot ask, not even in the ten minutes. An old code does not count | Set up an empty test server | Yes |
| 7 | `feat:` `--public`, several addresses at once, and `install` with the strict service | A public address without `--public` is refused. The service restarts after a crash and has no other rights | Install on a test machine | Yes |
| 8 | `test:` and `docs:` a program that attacks a test server of its own, never the real one. It floods, sends slowly and sends rubbish for an hour. All pages are brought up to date | The owner stays connected and can log in again. Memory stays below a limit that we write down | Run it | **Yes, of everything together** |

- Number 2 is useful at once, also for the private network. It should come first even if the rest waits.
- Number 4 changes the language between the parts. Server, Mac and machines must be updated on the same evening. Then each gets the new line once. Nobody is paired again, because number 5 is ready before the update is used.

## Going live on the maintainer's VPS

Every step that opens something waits for the maintainer's clear OK. No agent changes the firewall.

**Before**

1. Numbers 1 to 8 are merged, and the last review has no open point.
2. The new version has worked for at least three days in the private network, with the Mac and a machine.
3. Look which program uses port 443. Choose the port.
4. Make a backup of the server's database, and try to open it on a test server.
5. Look at the VPS itself: login over SSH only with a key, and security updates on.

**The step**

6. Add the public address to the server. The private one stays. The firewall is still closed, so nothing changes yet.
7. The maintainer opens the port, first only for their own home address. Switch the private network off on the Mac, and move the Mac to the public address. Start a session, answer a question, read a result.
8. Open it for everybody. Try the Mac over the phone's internet, and in another network.
9. Look at the counts after an hour, a day and a week.

The daemon on the VPS keeps the private address the whole time. So it is not touched.

**Back at once**

1. The maintainer closes the port. From that moment, nobody from the internet reaches the server. Jobs go on.
2. Switch the private network on again on the Mac, and run `essorun setup --server <private line>`. It is the same server with the same key, so nothing is paired again.
3. Take the public address away from the server when there is time.

So keep the private network installed for at least two weeks.

## Room for a relay for everybody

**What we keep open**

- The address already takes a name. Later, a certificate for a domain can be allowed as a second kind of proof.
- The server's proof does not depend on who opens the TLS connection. So a second layer in front is possible later.
- Signing up will only give the right to use a place on the relay. It will never give a key. The device keys and the 24 words stay with the user, and the relay stays blind.
- Who may make a first start is asked in one place in the code. Today it is the administrator. Later it can be an account.
- The login has a version number, so a later version can say which user's list it means.
- Limits are counted for each device and address. Later they can be counted for each user too.

**What we do not build now:** accounts, sign-up, passwords, email, payment, several users on one server, a limit of disk space for each user, WebSocket, a web app, phone notifications, and automatic certificates.

## Answers

| Question | Answer |
| --- | --- |
| What may somebody do who finds the 24 words? | Nothing alone. The words work only while the administrator allows it. **The maintainer chose this** |
| May the address be a long line with the key in it? | Yes, always with the key. Suggested, and agreed with the plan |
| How does the user hear about an important update? | They watch the project on GitHub. Before other people are told to open their servers, `essorun-server status` says that a newer version exists. Suggested, and agreed with the plan |
| How long does the private way stay on the maintainer's VPS? | Until the phone app works. Suggested, and agreed with the plan |

## Progress

| # | Status |
| --- | --- |
| 1. Decision and plan | This page |
| 2. Limits | Built and reviewed two times by somebody who did not write it. A flood from 16 or more networks can still keep out a device that was not connected lately. The door key is for that |
| 3 to 8 | Not started |

## Not checked

The cost of a login with TLS, the strength against a real flood, office networks, Android and iPhone are suppositions until the pull requests test them.
