# Plan: a relay that can be reached from the internet

**Status:** the maintainer agreed to the original plan on 29 December 2026. The [progress](#progress) says what is built. The builder suggests refusing public addresses until the [last change of pull request 8](#pull-requests-in-order), after the test and review.

The maintainer decided the goal, the rule for the 24 words, and that the open part is protected as much as possible ([0082](../decisions/0082-a-server-on-the-internet.md)). The steps below are the builder's suggestions.

## Goal

Everybody runs their own server on a VPS. Their Mac, and later their phone, reach it over the internet with nothing but Essorun. No other network program is needed on any device.

**What stays the same**

- Session text and commands stay locked. The server cannot read them. Devices still check the signed list.
- Jobs and agents go on when the server is attacked or off.
- A new start still needs the administrator's password ([0075](../decisions/0075-a-new-start-needs-the-password.md)).
- A private network stays possible, and stays the default. Once [public addresses are enabled](#pull-requests-in-order), the server needs `--public` to open one.

This replaces [decision 0008](../decisions/0008-private-server.md).

## What the user does

**On the VPS, once**

1. Install `essorun-server`.
2. Run `sudo essorun-server install --public`. It makes the system user, the private folder and the service. *New command.*
3. Open the port in the firewall of the VPS, and in the one of the provider if there is one. Port 443 is the default.
4. Run `sudo essorun-server first-start`. Copy the full server line and the separate start code.

**On the Mac, once**

5. Paste the full line, including the door key. Until the Mac app has its setup screens (step M8), use the terminal.
   Run `essorun setup` and paste the start code when asked.
6. Save the 24 words, type three of them, compare the six words with the server, and type `yes` there.

**For each further machine:** Run `essorun pair` and paste the line when asked. `sudo essorun-server address` shows the line again.

**For the phone, later:** install the app and scan the QR code on the Mac. The code holds the full line, including the server key and the door key.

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

The last column assumes the server key is safe. See [the risk of a stolen key](#threats).

| Moment | What somebody on the way can do today | With this plan |
| --- | --- | --- |
| First start | See the public parts. Change the proposal, and then the six words differ | See the connection or cut it. The saved server key lets the device refuse a false server |
| Pairing | Stop it. With the code too, take the place of the new one, and then the six words differ | Stop it |
| Normal use | See devices, sessions, sizes and times. Delete copies, block a machine, hold messages back | See an address, sizes and times. Cut the connection |
| Back in with the 24 words | See that it happens. Show an older list | See that a connection exists |
| Moving to another address | Send the user to a false server. It cannot show the signed list with their keys | The move checks the saved server key. See [how to replace a stolen key](#replacing-a-stolen-server-key) |

## Threats

| What a stranger could try | What stops it today | What we add |
| --- | --- | --- |
| Find the server with a scan | Private address | It can be found. The old upgrade greeting is sent only to private source addresses |
| Listen, or stand in between | The private network | TLS 1.3, and the server's key in the address |
| Pose as the server with a key from a stolen backup while standing in between | The private network. There is no server key in backups today | [Replace the stolen key](#replacing-a-stolen-server-key). Until devices take the new key, the false server could see who connects, delete copies and block a machine. Session text stays locked |
| Guess a pairing code | 128 random bits, and only a connected device may ask | Nothing needed |
| Guess the 24 words | 256 random bits, one login in 3 seconds | Nothing needed |
| Use found words | They need the private network too | The words work only while the administrator allows it, with their password |
| Take an empty server | The administrator must agree, and six words | A start code. Without it, nobody can even ask |
| Disturb during the ten minutes of a start | Nothing | The same start code |
| Fill all places with connections | 16 for strangers, 4 for each address | More places, a longest time, and places kept for addresses from which a known device came lately |
| Do this with many IPv6 addresses | Nothing | A whole IPv6 network (/64) counts as one address |
| Do this with a removed phone | Nothing. **It can lock everybody out** | A removed device counts as a stranger. Each device has a small number of places |
| Fill all places from 16 or more networks | Nothing | A [door key](#the-door-key) keeps out callers who only found the port. First-message places and the small login pool can still fill without the key |
| Talk to the server without being asked | A stranger may offer a pairing at any time | A stranger gets nothing, unless a connected device opened a pairing or the administrator opened a start |
| Fill the 16 places for pairing | 4 for each address | Many more places. The address with the most loses one first |
| Send very slowly, or send pings for ever | 10 seconds for the login only | A longest time for each message and each stranger |
| Keep the processor busy | A stranger's login attempts slow down from the second try. Later tries are refused for a time | Limits per second for new connections and for messages |
| Fill the disk | Strangers cannot write to it | The log only counts strangers, and has no line for each |
| Use a weakness in the program | Session text stays locked | A strict service with its own user, few rights, a memory limit and a restart after a crash. See [updates](#answers) |
| A very large flood from many places | Nothing | Nothing. Only the provider can help. Jobs go on |

**A removed or stolen device.** After its removal, it gets only the public list up to its own removal. Before that, a stolen unlocked phone can do what [Security](../security.md#protecting-the-server) says. It no longer has to be in the private network, so removing it quickly matters more.

**What the server sees** grows a little: the internet addresses of the devices, so roughly where they are.

## The recommended design

**TLS 1.3 directly over TCP, port 443 by default, with a key that belongs to the server.**

1. At its first start, the server makes a key of its own. A database backup contains the private key that was stored when the backup was made.
2. The line that a user copies has four parts. It has a name or number, a port, a short form of the server's public key and a door key. The short form uses 128 bits, written in 28 letters like a pairing code. It has a check for typing mistakes.
3. A device connects only when the server proves this key. No certificate from a company is needed, no domain, and no renewal. When the key does not fit, Essorun says so and does not go on. There is no "continue anyway".
4. The device signs the server's key at login. Today login fails when the device and server use different IP addresses or ports for the server end of the connection.
5. The locked connection is the only one, also in a private network. Two ways would mean two things to test, and somebody could force the weaker one.

### The door key

The door key is a random secret. A caller without it cannot take the places kept for callers who know it. Anybody who has seen the line has the door key. A known device proves itself with its own key and stays welcome when the door key changes. Pull requests 3 and 4 work out how to stop somebody from reusing a proof they saw before.

The builder suggests a local command for the administrator to replace the door key if the line was shared. `essorun-server address` then shows the new line. Give it privately to anyone who still needs to pair.

### Replacing a stolen server key

The builder suggests that the administrator replace the private key from the server console or a trusted SSH session. The server switches to the new key. The administrator gets the new line there and shares it privately. On each computer, phone and daemon, the user confirms the new line before reconnecting. The device checks the new server key and the signed device list before keeping its pairing. It refuses to connect to the stolen key once the new line is saved.

After restoring a database, keep network access closed until the administrator has set the current key from a trusted source or made a fresh one. An older backup may have a replaced key or no key at all. If the key changes, devices need the new line.

**Names and IPv6.** An address may be a name, an IPv4 number or an IPv6 number in brackets. See [how Essorun looks up names and tries their addresses](../server.md#server-names). When the VPS gets a new number, a name needs no change on the devices.

**What an address touches today:** `setup`, `pair`, `--join`, saved computer profiles and daemon pairings, status, messages and login. Old addresses have neither key. Keep them working in pull request 3. Once the locked connection is required, ask for the new line before connecting.

**Library:** `rustls`. Its first outside review was in [2020](https://cure53.de/pentest-report_rustls.pdf) and found only small things. It gets security repairs several times a year, so updates matter. See [Security](../security.md#were-the-libraries-checked-by-others) for the library and its provider. To check in pull request 4: a bare server key without a certificate, the size of the program, and the build on the Mac and Android.

### Options

| | A. TLS on TCP with the server's own key | B. WebSocket over TLS with a public certificate | C. Our protocol with a Noise handshake on TCP |
| --- | --- | --- | --- |
| Domain | Not needed | Needed, or a certificate for a number that lasts [about six days](https://letsencrypt.org/2026/01/15/6day-and-ip-general-availability) | Not needed |
| Extra work for the user | None | Renewal must keep working. Validation for a name can use [DNS](https://letsencrypt.org/docs/challenge-types/#dns-01-challenge) | None |
| Who must be trusted | Only the line that was copied | Every company that gives out certificates, and the owner of the domain | Only the line that was copied |
| Office and hotel networks | Expected to work where TLS on port 443 is allowed | Can also pass a web proxy | May be blocked where only TLS is allowed |
| Code that strangers can reach | TLS | TLS, HTTP and WebSocket | The `snow` library and our handshake code. Snow's [README](https://github.com/mcginty/snow#security) lists one [Trail of Bits audit](https://github.com/trailofbits/publications/blob/bf5f47b1b4a53560e36b81655142329751230883/reviews/2024-03-agilebits-snow-securityreview.pdf), in March 2024. It found a few minor issues |
| Phone app | Uses the shared core | Uses the shared core. Needed for a web app | Uses the shared core |
| Cost to build | Middle | High | Middle |

**Why A?** Setup takes as few steps as C. Standard TLS on port 443 is expected to work on more networks than C. A has fewer layers than B. B can come later for a web app or a relay for everybody. Opening the present protocol would expose the traffic described [above](#what-is-true-today).

**Networks.** Most networks allow connections to port 443. Other ports are often closed in offices and hotels. Some offices open every TLS connection to look inside. There, Essorun will refuse to connect, and that is right. Networks that allow only a web proxy will not work with A. The way over a phone's own internet helps then.

**When a web server already uses port 443** on the VPS, the relay takes another port, for example 8443. Then some office networks will not reach it. A web server can also pass the connection on unopened. But then all strangers seem to come from one address, so our limits per address do not work. That is not part of this plan.

**Phone systems.** Apple's rules for app connections apply to its own web functions, [not to lower-level connections](https://developer.apple.com/tutorials/data/documentation/security/preventing-insecure-network-connections.md) like ours. Android comes first anyway. Neither was tried.

## Pull requests, in order

Each one has its tests and works alone. The server refuses public addresses until the last change of number 8, even with `--public`. That change follows the test and review of everything together. "Review" means the strict security review by somebody who did not build it.

| # | What | Tests | Try it | Review |
| --- | --- | --- | --- | --- |
| 1 | `docs:` the new decision, and the [answers](#answers). Say clearly that a home network without encryption is not a "private network" in our sense | - | Read it | - |
| 2 | `fix:` limits. A removed device counts as a stranger. Places for each device. IPv6 by network. A longest time. Limits per second. More places for pairing. Counts instead of log lines | A removed device from many addresses cannot keep the owner out. A slow sender is cut. Pairing works during a flood | `essorun-server status` shows the counts | Yes |
| 3 | `feat:` support names, IPv6, the server key and the door key in addresses. Keep existing connections working | Wrong and strange addresses. A name with a broken IPv6. An old saved address still connects. The full line keeps the door key when saved | Read and save the full line in a test | - |
| 4 | `feat:` the locked connection, the server's key, the door check and the new login. `essorun-server address` and a command to change the door key. Old programs get a clear message where possible | A false server, a wrong key, a changed byte, rubbish before the login and a server behind address translation. A missing, wrong or old door key and a reused proof. Paired devices still connect after a door key change. Measure login time and memory | Set up a test server in the private network and work through it | **Yes, the strictest** |
| 5 | `feat:` move to another address after checking the saved server key and signed list. Add [server key replacement](#replacing-a-stolen-server-key) and let devices take the new line | A crash. A false server. An old saved address takes the new line and keeps its pairing. Devices refuse a replaced key. An older backup cannot put that key back into use | Move a test machine there and back, then replace the server key | Yes |
| 6 | `feat:` the start code for `first-start`, `new-start` and `restore`. The words work only while the administrator allows it. A stranger gets nothing unless a pairing or a start is open | Strangers cannot ask, not even in the ten minutes. An old code does not count | Set up an empty test server | Yes |
| 7 | `feat:` build `--public`, several addresses at once, and `install` with the strict service. Keep public addresses refused | Public addresses are refused with or without `--public`. The service restarts after a crash and has no other rights | Install on a test machine | Yes |
| 8 | `feat:` test the candidate on an isolated server and update the pages. Enable public listening in the release build in the last change, after the test and review | Flood it, send slowly and send rubbish for an hour. The owner stays connected and can log in again. Set and check a memory limit. Verify that the release still requires `--public` | Run the test | **Yes, of everything together, before enabling public addresses** |

- Number 2 is useful at once, also for the private network. It should come first even if the rest waits.
- Number 4 changes the protocol. Roll out only after the upgrade test in number 5. Update the server, Mac and machines together. Give each device the new line once.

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
2. Switch the private network on again on the Mac. Use the move command from pull request 5 with the private line for the same server.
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
| May the address be a long line with keys in it? | The builder suggests the [full line](#the-recommended-design) with both keys |
| How does the user hear about an important update? | The builder suggests a separate pull request for signed updates and a notice in `essorun-server status`. Test signature checks and the notice before recommending public use |
| How long does the private way stay on the maintainer's VPS? | Until the phone app works. Suggested, and agreed with the plan |

## Progress

| # | Status |
| --- | --- |
| 1. Decision and plan | This page |
| 2. Limits | Built in pull request 34. A flood from 16 or more networks can still keep out a device that was not connected lately. See the [door key](#the-door-key) |
| 3. Addresses | Names and IPv6 work on the private network. The stores can keep a full line with keys. Connections with keys need step 4 |
| 4. Locked connection | Built in pull request 42. Machines that were paired before need step 5 to take the new line, so install both together |
| 5. Move and replace keys | Built in pull request 43. See [move](../command-line.md#move-to-a-new-server-line) and [key replacement](../server.md#replace-the-server-key) |
| 6. Start code and pairing admission | Built in pull request 44. See [start codes](../server.md#start-codes) |
| 7. `--public`, several addresses and `install` | Built in pull request 45. See [install](../server.md#install). Public addresses stay refused |
| 8. Test and enable public addresses | The [load test](#load-test) and the review of everything together are done. The review found four points to repair, and the [limits for large messages](../server.md) and shared login places now cover them. Next: at least three days of normal private use, and then the last change. Until then public addresses stay refused |

## Load test

`crates/server/tests/load.rs` runs the release program in a closed network of its own, with the limits of the service. Nothing in it can reach another machine. To run it on Linux with `bwrap`:

```
cargo build --locked --release -p essorun-server
ESSORUN_LOAD_MINUTES=6 cargo test --locked -p essorun-server --test load -- --ignored --nocapture
```

Without `ESSORUN_LOAD_MINUTES` it takes one hour. Strangers from about a thousand networks connect and say nothing, send very slowly, send rubbish, log in with the full server line, or use a removed device. At the end they do all of it together. One hour on a small Linux server, with about 848,000 connections:

| What | Result |
| --- | --- |
| The owner's open connection | Never broke. 3,721 of 3,721 requests were answered, the slowest in 0.4 seconds |
| A new login from an address that was used lately | 252 of 252 worked, the slowest in 0.4 seconds |
| A new login from a network that was never used, during the flood | 103 of 120 worked. The others had to try again |
| Memory | 5 MB before, 19 MB at most. It was the same after 1, 6 and 60 minutes |
| Open files | 577 at most, of 1,024 |
| Log | 21 KB |

The flood came from the same machine and used two processor cores. A flood that fills the line of the server was not tested, and only the provider can help against it. Keeping many devices busy during a flood was not tested either.

## Not checked

Measured for step 4 with a release build on a small Linux server, over the local connection, in three runs. One login took 3 to 16 ms on the server and 5 to 23 ms on the device. The server used about 4.3 MB of memory without devices and 6 MB with 64 idle ones. The numbers and the sizes of the programs are in pull request 42.

The Android build is still unchecked. A login over a real or slow network was not measured. Office networks and iPhone are still untested.
