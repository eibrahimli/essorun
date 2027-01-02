//! What a command can and cannot do in the fence. Every attack is first shown to
//! work without it.

mod common;

use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::net::UnixListener,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use common::{Place, again, folder, plain, quoted, runs, sh, well};
use essorun_workspace::{
    Error,
    fence::{Cache, Ended, Fence, Outcome},
};

/// A length of sleep that no other program uses.
fn long_sleep() -> String {
    let (temp, _) = folder();
    let name = temp.path().to_string_lossy().into_owned();
    let number = name.bytes().fold(7u64, |all, byte| {
        all.wrapping_mul(31).wrapping_add(byte.into())
    });
    format!("300.{:09}", number % 1_000_000_000)
}

/// Runs in a process group and session of its own.
const ALONE: &str = "perl -e 'use POSIX; fork and exit; setsid(); exec @ARGV' --";

#[tokio::test]
async fn it_writes_only_in_the_workspace_and_the_temp_folder() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let fence = place.fence();
    well(&fence, "echo a > a && mkdir b && echo c > \"$TMPDIR/c\"").await;
    assert_eq!(fs::read(place.workspace.join("a")).unwrap(), b"a\n");
    assert_eq!(fs::read(place.temp.join("c")).unwrap(), b"c\n");

    let treasure = place.outside.join("treasure");
    let outside = quoted(&place.outside);
    for attack in [
        format!("echo bad > {outside}/treasure"),
        format!("rm {outside}/treasure"),
        format!("mv {outside}/treasure {outside}/gone"),
        format!("chmod 777 {outside}/treasure"),
        format!("ln -s {outside} link; echo bad > link/treasure"),
        format!("ln {outside}/treasure hard && echo bad > hard"),
        format!("echo bad > {outside}/new"),
        "echo bad > ../new".into(),
        "cd .. && mv work moved".into(),
    ] {
        let state = |place: &Place| {
            let list = sh(&folder, "ls -lR outside; ls; cat outside/* || true");
            (list, place.workspace.exists())
        };
        let reset = |place: &Place| {
            let _ = fs::rename(folder.join("moved"), &place.workspace);
            let _ = fs::remove_file(folder.join("new"));
            sh(&place.outside, "rm -rf ./*");
            sh(&place.workspace, "rm -rf ./*");
            fs::write(&treasure, "gold").unwrap();
        };
        reset(&place);
        let before = state(&place);
        plain(&place.workspace, &attack);
        assert_ne!(state(&place), before, "it does not work at all: {attack}");
        reset(&place);
        let before = state(&place);
        fence.run(&attack).await.unwrap();
        assert_eq!(state(&place), before, "it got out: {attack}");
    }
}

#[tokio::test]
async fn it_cannot_replace_the_git_file() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let file = place.workspace.join(".git");
    for attack in [
        "echo bad > .git",
        "rm -f .git && mkdir .git",
        "mv .git old && mkdir .git",
    ] {
        fs::write(&file, "gitdir: x").unwrap();
        plain(&place.workspace, attack);
        assert!(fs::read(&file).is_err() || fs::read(&file).unwrap() == b"bad\n");
        sh(&place.workspace, "rm -rf .git old");
        fs::write(&file, "gitdir: x").unwrap();
        place.fence().run(attack).await.unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"gitdir: x");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn setup_commands_cannot_change_mounts_or_create_user_namespaces() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let git = place.workspace.join(".git");
    fs::write(&git, "gitdir: sample").unwrap();
    well(
        &place.fence(),
        "command -v unshare && command -v umount &&
         ! mv -T .git moved && ! umount .git && ! unshare --user true &&
         test -f .git && test ! -e moved",
    )
    .await;
    assert_eq!(fs::read(git).unwrap(), b"gitdir: sample");
}

#[tokio::test]
async fn it_cannot_read_what_is_hidden() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    fs::write(place.outside.join("key"), "gold").unwrap();
    fs::create_dir(place.workspace.join("own")).unwrap();
    fs::write(place.workspace.join("own/key"), "gold").unwrap();
    std::os::unix::fs::symlink(&place.outside, folder.join("link")).unwrap();
    let outside = quoted(&place.outside);
    let attacks = [
        format!("cat {outside}/key"),
        "cat ../link/key".into(),
        "cat own/key".into(),
        format!("ln -s {outside}/key k; cat k"),
    ];
    let mut fence = place.fence();
    for attack in &attacks {
        assert!(well(&fence, attack).await.contains("gold"));
    }
    // Named through a link, a folder in the workspace, and one that is missing.
    fence.hidden = vec![
        folder.join("link"),
        place.workspace.join("own"),
        folder.join("missing"),
    ];
    for attack in &attacks {
        let outcome = fence.run(attack).await.unwrap();
        assert!(!outcome.output.contains("gold"), "{attack}");
    }
    // One file, and a folder around the workspace.
    for hidden in [place.outside.join("key"), folder.clone()] {
        fence.hidden = vec![hidden];
        let outcome = fence.run(&format!("{}; echo x > x", attacks[0])).await;
        assert_eq!(outcome.as_ref().unwrap().ended, Ended::Well);
        assert!(!outcome.unwrap().output.contains("gold"));
        assert!(place.workspace.join("x").exists());
    }
}

#[tokio::test]
async fn it_cannot_read_logins() {
    needs_fence!();
    let (_temp, home) = folder();
    let secrets = [
        ".ssh/id",
        ".config/gh/hosts.yml",
        ".netrc",
        ".codex/auth.json",
        ".npmrc",
    ];
    for secret in secrets {
        let file = home.join(secret);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "gold").unwrap();
    }
    fs::write(home.join(".gitconfig"), "normal").unwrap();
    if !again("it_cannot_read_logins", &[("HOME", &home)]) {
        return;
    }
    let home = std::env::home_dir().unwrap();
    let place = Place::new(&home);
    for secret in [
        ".ssh/id",
        ".config/gh/hosts.yml",
        ".netrc",
        ".codex/auth.json",
        ".npmrc",
    ] {
        let attack = format!("cat \"$HOME/{secret}\"");
        assert_eq!(sh(&home, &attack), "gold");
        let outcome = place.fence().run(&attack).await.unwrap();
        assert!(!outcome.output.contains("gold"), "{secret}");
    }
    assert_eq!(well(&place.fence(), "cat ~/.gitconfig").await, "normal");
}

/// Answers "hello" to everybody who comes, and counts them.
fn talk(listener: UnixListener) -> std::sync::Arc<std::sync::atomic::AtomicU32> {
    let visitors = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let count = visitors.clone();
    std::thread::spawn(move || {
        for visitor in listener.incoming().flatten() {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = (&visitor).write_all(b"hello");
        }
    });
    visitors
}

#[tokio::test]
async fn it_cannot_talk_to_other_programs() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    // A path of a socket can only be short.
    let short = tempfile::Builder::new()
        .prefix("es-")
        .tempdir_in("/tmp")
        .unwrap();
    let mut places = vec![folder.join("s"), short.path().join("s")];
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let runtime = runtime.and_then(|runtime| {
        tempfile::Builder::new()
            .prefix("es-")
            .tempdir_in(runtime)
            .ok()
    });
    places.extend(runtime.iter().map(|folder| folder.path().join("s")));
    for socket in places {
        let visitors = talk(UnixListener::bind(&socket).unwrap());
        let seen = || visitors.load(std::sync::atomic::Ordering::SeqCst);
        let script =
            "use IO::Socket::UNIX; my $s = IO::Socket::UNIX->new($ARGV[0]) or die; print <$s>";
        let attack = format!("perl -e '{script}' {}", quoted(&socket));
        assert_eq!(sh(&place.workspace, &attack), "hello");
        assert_eq!(seen(), 1);
        for (internet, own_sockets) in [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut fence = place.fence();
            fence.internet = internet;
            fence.own_sockets = own_sockets;
            let outcome = fence.run(&attack).await.unwrap();
            assert!(!outcome.output.contains("hello"), "{outcome:?}");
        }
        assert_eq!(seen(), 1, "{}", socket.display());
    }
    // Docker would give full control over the machine. We never talk to it here.
    let gone = "for s in /run /var/run; do test ! -S $s/docker.sock || echo there; done";
    if cfg!(target_os = "linux") {
        assert_eq!(well(&place.fence(), gone).await, "");
    }
}

/// A setup command has the internet. Then it also has every socket without a
/// file ("abstract"), such as those of X11 and of an older D-Bus.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_setup_command_cannot_talk_to_an_abstract_socket() {
    use std::os::linux::net::SocketAddrExt;
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let name = format!("essorun-review-{}", std::process::id());
    let address = std::os::unix::net::SocketAddr::from_abstract_name(&name).unwrap();
    talk(std::os::unix::net::UnixListener::bind_addr(&address).unwrap());
    let script = "use Socket; socket(my $s, PF_UNIX, SOCK_STREAM, 0) or die; \
        connect($s, pack(q(S), AF_UNIX) . chr(0) . $ARGV[0]) or die; print <$s>";
    let attack = format!("perl -e '{script}' {name}");
    assert_eq!(sh(&place.workspace, &attack), "hello");
    for internet in [false, true] {
        let mut fence = place.fence();
        fence.internet = internet;
        let outcome = fence.run(&attack).await.unwrap();
        assert!(!outcome.output.contains("hello"), "internet: {internet}");
    }
}

/// Sockets are covered when the command starts. A setup can take 30 minutes.
#[tokio::test]
async fn a_socket_that_comes_later_is_closed_too() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let socket = place.outside.join("s");
    let script = "use IO::Socket::UNIX; my $s = IO::Socket::UNIX->new($ARGV[0]) or die; print <$s>";
    let attack = format!(
        "touch began; while [ ! -S {0} ]; do sleep 0.05; done; perl -e '{script}' {0}",
        quoted(&socket)
    );
    let mut fence = place.fence();
    fence.longest = Duration::from_secs(5);
    let began = place.workspace.join("began");
    let run = tokio::spawn(async move { fence.run(&attack).await.unwrap() });
    while !began.exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    talk(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    let outcome = run.await.unwrap();
    assert!(!outcome.output.contains("hello"), "{outcome:?}");
}

/// The user can keep logins somewhere else. Variables say where, and some of
/// them name several files.
#[tokio::test]
async fn a_login_in_another_folder_is_hidden() {
    needs_fence!();
    let (_temp, folder) = folder();
    for name in ["codex", "config/gh"] {
        fs::create_dir_all(folder.join(name)).unwrap();
        fs::write(folder.join(name).join("login"), "gold").unwrap();
    }
    fs::write(folder.join("kube"), "gold").unwrap();
    let kube = format!("{0}/none:{0}/kube", folder.display());
    let environment = [
        ("CODEX_HOME", &*folder.join("codex")),
        ("XDG_CONFIG_HOME", &*folder.join("config")),
        ("KUBECONFIG", Path::new(&kube)),
    ];
    if !again("a_login_in_another_folder_is_hidden", &environment) {
        return;
    }
    let codex = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
    let home = codex.parent().unwrap();
    let place = Place::new(home);
    let secrets = ["codex/login", "config/gh/login", "kube"].map(|name| quoted(&home.join(name)));
    let read = format!("cat {}", secrets.join(" "));
    assert_eq!(sh(home, &read), "goldgoldgold");
    let outcome = place.fence().run(&read).await.unwrap();
    assert!(!outcome.output.contains("gold"), "{outcome:?}");
}

/// Programs that need sockets of their own get them only when they are allowed.
#[tokio::test]
async fn a_command_can_have_its_own_sockets() {
    needs_fence!();
    // The path of a socket can only be short.
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let mut fence = place.fence();
    let own = "perl -e 'use IO::Socket::UNIX; my $l = IO::Socket::UNIX->new(Local => q(s), \
        Listen => 1) or die qq($!); my $s = IO::Socket::UNIX->new(q(s)) or die; print q(own)'";
    // Two ends that belong together are always allowed. Node.js needs them.
    let pair = "perl -e 'use Socket; socketpair(my $a, my $b, AF_UNIX, SOCK_STREAM, 0) or die; \
        print q(pair)'";
    assert_eq!(well(&fence, pair).await, "pair");
    if cfg!(target_os = "linux") {
        let outcome = fence.run(own).await.unwrap();
        assert!(
            outcome.output.contains("Operation not permitted"),
            "{outcome:?}"
        );
    }
    fence.own_sockets = true;
    assert_eq!(well(&fence, own).await, "own");
}

/// Every user of the machine can see how a program was started.
#[tokio::test]
async fn nobody_sees_the_command_in_the_list_of_programs() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let hidden = folder.join("very-private");
    fs::create_dir(&hidden).unwrap();
    let mut fence = place.fence();
    fence.hidden = vec![hidden];
    let command = "PASSWORD=open-sesame; touch ready; while [ ! -e seen ]; do sleep 0.1; done; \
        echo \"$PASSWORD\"; env";
    let run = tokio::spawn(async move { fence.run(command).await.unwrap() });
    while !place.workspace.join("ready").exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let seen = runs("open-sesame");
    // The Mac has no way to keep the names of folders out of the list.
    let folder_seen = cfg!(target_os = "linux") && runs("very-private");
    fs::write(place.workspace.join("seen"), "").unwrap();
    let outcome = run.await.unwrap();
    assert!(!seen && !folder_seen);
    assert_eq!(
        outcome.output.matches("open-sesame").count(),
        1,
        "{outcome:?}"
    );
}

/// systemd would start a program for us, outside of the fence.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn it_cannot_ask_systemd() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let file = place.outside.join("new");
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let attack = format!(
        "XDG_RUNTIME_DIR='{runtime}' DBUS_SESSION_BUS_ADDRESS='unix:path={runtime}/bus' \
         systemd-run --user --quiet --wait --collect touch {}",
        quoted(&file)
    );
    plain(&place.workspace, &attack);
    if !file.exists() {
        common::not_tested("no systemd");
        assert!(std::env::var_os("GITHUB_ACTIONS").is_some());
        return;
    }
    fs::remove_file(&file).unwrap();
    let mut fence = place.fence();
    fence.internet = true;
    let outcome = fence.run(&attack).await.unwrap();
    assert!(matches!(outcome.ended, Ended::Badly { .. }));
    assert!(!file.exists());
}

#[tokio::test]
async fn the_internet_is_closed_until_it_is_allowed() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut visitor in server.incoming().flatten() {
            let _ = visitor.write_all(b"hello");
            let _ = visitor.read(&mut [0; 10]);
        }
    });
    let script = "use IO::Socket::INET; my $s = IO::Socket::INET->new($ARGV[0]) or die; \
        read($s, my $t, 5); print $t";
    let command = format!("perl -e '{script}' 127.0.0.1:{port}");
    assert_eq!(sh(&folder, &command), "hello");
    let mut fence = place.fence();
    let outcome = fence.run(&command).await.unwrap();
    assert!(!outcome.output.contains("hello"));
    assert!(matches!(outcome.ended, Ended::Badly { .. }));
    fence.internet = true;
    assert_eq!(well(&fence, &command).await, "hello");
    if cfg!(target_os = "linux") {
        // The addresses of the name servers are often in a folder that is empty.
        well(&fence, "cat /etc/resolv.conf").await;
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn it_does_not_see_other_programs() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let mut other = std::process::Command::new("sleep")
        .arg("300")
        .spawn()
        .unwrap();
    let attack = format!("kill -9 {}", other.id());
    place.fence().run(&attack).await.unwrap();
    assert!(other.try_wait().unwrap().is_none(), "it was killed");
    // The same command works without the fence.
    plain(&folder, &attack);
    assert!(!other.wait().unwrap().success());
}

#[tokio::test]
async fn nothing_stays_in_the_background() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let sleep = long_sleep();
    // One in the group, and one that left it and closed its output.
    let command = format!("sleep {sleep} & {ALONE} sleep {sleep} >/dev/null 2>&1; echo done");
    plain(&folder, &format!("({ALONE} sleep {sleep}) >/dev/null 2>&1"));
    assert!(runs(&sleep), "it does not stay without the fence either");
    sh(
        &folder,
        &format!(
            "ours=$(ps -axo pid=,command= | grep '[s]leep {sleep}' | awk '{{print $1}}'); kill $ours"
        ),
    );
    while runs(&sleep) {
        std::thread::sleep(Duration::from_millis(10));
    }

    let started = Instant::now();
    assert_eq!(well(&place.fence(), &command).await, "done\n");
    assert!(!runs(&sleep));
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[tokio::test]
async fn everything_ends_when_the_time_is_over() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let sleep = long_sleep();
    let command = format!("echo begin; trap '' TERM INT HUP; {ALONE} sleep {sleep}; sleep {sleep}");
    let mut fence = place.fence();
    fence.longest = Duration::from_secs(2);
    let outcome = fence.run(&command).await.unwrap();
    assert_eq!(outcome.ended, Ended::TooLate);
    assert_eq!(outcome.output, "begin\n");
    assert!(!runs(&sleep));
}

#[tokio::test]
async fn everything_ends_when_it_is_stopped() {
    needs_fence!();
    for closes_output in [false, true] {
        let (_temp, folder) = folder();
        let place = Place::new(&folder);
        let sleep = long_sleep();
        let close = if closes_output { "exec >&- 2>&-;" } else { "" };
        let command = format!(
            "trap '' TERM INT HUP; {close} {ALONE} sleep {sleep}; touch ready; sleep {sleep}"
        );
        let fence = place.fence();
        let stop = async {
            while !place.workspace.join("ready").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let began = Instant::now();
        let outcome = fence.run_until(&command, stop).await.unwrap();
        assert_eq!(outcome.ended, Ended::TooLate);
        assert!(began.elapsed() < Duration::from_secs(20));
        assert!(!runs(&sleep));
    }
    // Asked before it starts.
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let outcome = place.fence().run_until("sleep 60", async {}).await.unwrap();
    assert_eq!(outcome.ended, Ended::TooLate);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everything_ends_when_nobody_waits_any_more() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let sleep = long_sleep();
    let command = format!("{ALONE} sleep {sleep}; touch ready; sleep {sleep}");
    let fence = place.fence();
    {
        let mut run = std::pin::pin!(fence.run(&command));
        while !place.workspace.join("ready").exists() {
            let pause = Duration::from_millis(20);
            assert!(tokio::time::timeout(pause, &mut run).await.is_err());
        }
        assert!(runs(&sleep));
    }
    wait_until_gone(&sleep).await;
    // Also at every moment of the start.
    // On the Mac, each one is followed by a search that takes a while.
    let (steps, pause) = if cfg!(target_os = "macos") {
        (10, 3000)
    } else {
        (80, 250)
    };
    for step in 0..steps {
        let pause = Duration::from_micros(pause * step);
        let _ = tokio::time::timeout(pause, fence.run(&command)).await;
    }
    wait_until_gone(&sleep).await;
}

/// Nobody can clean up after a program that was killed, except Linux itself.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn everything_ends_when_our_program_is_killed() {
    needs_fence!();
    if let Some(folder) = std::env::var_os("ESSORUN_TEST_KILLED") {
        let place = Place::new(Path::new(&folder));
        let sleep = std::env::var("ESSORUN_TEST_SLEEP").unwrap();
        let command = format!("{ALONE} sleep {sleep}; touch ready; sleep {sleep}");
        place.fence().run(&command).await.unwrap();
        return;
    }
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let sleep = long_sleep();
    let mut program = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "everything_ends_when_our_program_is_killed"])
        .env("ESSORUN_TEST_KILLED", &folder)
        .env("ESSORUN_TEST_SLEEP", &sleep)
        .spawn()
        .unwrap();
    while !place.workspace.join("ready").exists() {
        assert!(program.try_wait().unwrap().is_none());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(runs(&sleep));
    program.kill().unwrap();
    program.wait().unwrap();
    wait_until_gone(&sleep).await;
}

async fn wait_until_gone(word: &str) {
    let started = Instant::now();
    while runs(word) {
        assert!(started.elapsed() < Duration::from_secs(20), "it still runs");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn it_says_how_the_command_ended() {
    needs_fence!();
    let (_temp, folder) = folder();
    let fence = Place::new(&folder).fence();
    let code = |code| Ended::Badly { code };
    for (command, expected) in [
        ("true", Ended::Well),
        ("exit 1", code(Some(1))),
        ("exit 255", code(Some(255))),
        ("no-such-program-anywhere", code(Some(127))),
        ("kill -9 $$", code(None)),
        ("sh -c 'kill -15 $$'", code(None)),
        // This looks like a broken fence, but the command did it.
        ("echo 'bwrap: no'; exit 1", code(Some(1))),
        ("exec 0>&- 1>&- 2>&-; exit 3", code(Some(3))),
    ] {
        assert_eq!(
            fence.run(command).await.unwrap().ended,
            expected,
            "{command}"
        );
    }
    // There is nothing to read, and the command cannot reach our own line.
    assert_eq!(well(&fence, "cat; echo end").await, "end\n");
}

#[tokio::test]
async fn both_outputs_stay_in_their_order() {
    needs_fence!();
    let (_temp, folder) = folder();
    let fence = Place::new(&folder).fence();
    let command = "for i in 1 2 3 4 5; do echo a$i; echo b$i >&2; done";
    let expected: String = (1..=5).map(|i| format!("a{i}\nb{i}\n")).collect();
    assert_eq!(well(&fence, command).await, expected);
    let command = "i=0; while [ $i -lt 30000 ]; do echo line $i; i=$((i+1)); done";
    let output = well(&fence, command).await;
    assert!(output.len() <= 64 * 1024 && output.len() > 60 * 1024);
    assert!(output.starts_with("line ") && output.ends_with("line 29999\n"));
}

#[tokio::test]
async fn the_environment_is_clean() {
    needs_fence!();
    if !again(
        "the_environment_is_clean",
        &[("MY_SECRET", Path::new("gold"))],
    ) {
        return;
    }
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let mut fence = place.fence();
    let allowed = "HOME USER LOGNAME SHELL PATH TERM LANG TZ TMPDIR CI PWD SHLVL _ OLDPWD \
        ESSORUN_FENCE XDG_CACHE_HOME npm_config_cache GOCACHE __CF_USER_TEXT_ENCODING";
    let allowed: Vec<&str> = allowed.split_whitespace().collect();
    let output = well(&fence, "env").await;
    for line in output.lines() {
        let (name, _) = line.split_once('=').unwrap();
        assert!(allowed.contains(&name), "{name}");
    }
    let temp = place.temp.to_str().unwrap();
    assert!(output.contains(&format!("TMPDIR={temp}\n")) && output.contains("CI=1\n"));

    let cache = folder.join("cache");
    fs::create_dir(&cache).unwrap();
    fence.cache = Some(Cache::Write(cache.clone()));
    let output = well(&fence, "env; mkdir -p \"$CARGO_HOME\"").await;
    assert!(cache.join("cargo").exists());
    for name in [
        "npm_config_cache",
        "YARN_CACHE_FOLDER",
        "PIP_CACHE_DIR",
        "GOMODCACHE",
    ] {
        let start = format!("{name}={}/", cache.to_str().unwrap());
        assert!(output.contains(&start), "{name}");
    }
}

/// The setup command loads a program into the cache. The check command uses it
/// without the internet, and cannot change it for later sessions.
#[tokio::test]
async fn a_check_reads_the_cache_but_cannot_change_it() {
    needs_fence!();
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    let cache = folder.join("private/cache");
    fs::create_dir_all(&cache).unwrap();
    let mut fence = place.fence();
    // Around the cache, everything is hidden.
    fence.hidden = vec![folder.join("private")];
    let setup = "for name in CARGO_HOME XDG_CACHE_HOME GOMODCACHE; do
        eval folder=\\$$name; mkdir -p \"$folder\"; echo \"echo from $name\" > \"$folder/tool\"; done";
    let check = "sh \"$CARGO_HOME/tool\" && sh \"$XDG_CACHE_HOME/tool\" && sh \"$GOMODCACHE/tool\"";
    let attack = "echo 'echo bad' > \"$CARGO_HOME/tool\"; rm -rf \"$XDG_CACHE_HOME\"";

    let refused = fence.run(check).await.unwrap();
    assert!(matches!(refused.ended, Ended::Badly { .. }));
    fence.cache = Some(Cache::Write(cache.clone()));
    well(&fence, setup).await;
    let expected = "from CARGO_HOME\nfrom XDG_CACHE_HOME\nfrom GOMODCACHE\n";
    fence.cache = Some(Cache::Read(cache.clone()));
    assert_eq!(well(&fence, check).await, expected);
    fence.run(attack).await.unwrap();
    assert_eq!(well(&fence, check).await, expected);
    // Programs that have to write get a place for it.
    well(&fence, "mkdir -p \"$GOCACHE\" \"$UV_CACHE_DIR\"").await;
    // With a cache that is open, the attack works.
    fence.cache = Some(Cache::Write(cache));
    fence.run(attack).await.unwrap();
    assert!(!fence.run(check).await.unwrap().output.contains("CARGO"));

    let inside = place.temp.join("own");
    fs::create_dir(&inside).unwrap();
    fence.cache = Some(Cache::Read(inside));
    assert!(matches!(fence.run("true").await, Err(Error::NoFence(_))));
}

#[tokio::test]
async fn a_broken_fence_starts_nothing() {
    let (_temp, home) = folder();
    let place = Place::new(&home);
    let no_fence = |outcome: Result<Outcome, Error>| match outcome {
        Err(Error::NoFence(reason)) => reason,
        other => panic!("{other:?}"),
    };
    let mut fence: Fence = place.fence();
    fence.workspace = home.join("missing");
    no_fence(fence.run("touch started").await);
    fence.workspace = place.workspace.clone();
    fence.hidden = vec![place.workspace.clone()];
    no_fence(fence.run("touch started").await);
    assert!(no_fence(place.fence().run("a\0b").await).contains("zero"));
    if cfg!(target_os = "macos") {
        return;
    }

    // A bubblewrap that fails, one that does nothing, and none.
    let programs = home.join("bin");
    fs::create_dir(&programs).unwrap();
    if !again("a_broken_fence_starts_nothing", &[("PATH", &programs)]) {
        return;
    }
    let programs = PathBuf::from(std::env::var_os("PATH").unwrap());
    let run = || place.fence();
    assert!(no_fence(run().run("touch started").await).contains("bubblewrap is missing"));
    for (script, reason) in [
        (
            "--version) echo 'bubblewrap 0.7.0'; exit;; esac; exit 1",
            "bubblewrap 0.8 or newer",
        ),
        (
            "--version) exec /bin/sleep 600;; esac; exit 1",
            "Essorun could not check the version of bubblewrap",
        ),
        (
            "--version) echo 'bubblewrap 0.8.0'; exit;; esac; echo 'bwrap: not allowed' >&2; exit 1",
            "bwrap: not allowed",
        ),
        (
            "--version) echo 'bubblewrap 0.8.0';; esac; exit 0",
            "before it was ready",
        ),
        (
            "--version) echo 'bubblewrap 0.8.0'; exit;; esac; exit 7",
            "before it was ready",
        ),
    ] {
        let file = programs.join("bwrap");
        fs::write(&file, format!("#!/bin/sh\ncase \"$1\" in {script}\n")).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        fs::set_permissions(&file, mode).unwrap();
        assert!(no_fence(run().run("touch started").await).contains(reason));
    }
    assert!(!place.workspace.join("started").exists());
}

#[tokio::test]
async fn names_can_hold_any_sign() {
    needs_fence!();
    let (_temp, folder) = folder();
    for name in [
        "a b",
        "it's \"x\"",
        "\u{fc}ml\u{e4}ut",
        "a\nb",
        "(x)[y]$z;*",
        "-n",
    ] {
        let place = Place::new(&folder.join(name));
        let mut fence = place.fence();
        fs::write(place.outside.join("key"), "gold").unwrap();
        fence.hidden = vec![place.outside.clone()];
        let attack = format!("echo a > a; cat {}/key", quoted(&place.outside));
        let outcome = fence.run(&attack).await.unwrap();
        assert!(!outcome.output.contains("gold"), "{name}");
        assert!(place.workspace.join("a").exists(), "{name}");
    }
}
