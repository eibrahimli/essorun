//! The "Try it" of step 4: a made-up command is refused.
//!
//! Run it with `cargo run -p essorun-core --example made_up_command`. It plays
//! a phone, a machine and a server that cannot be trusted, all in one program.

use essorun_core::{
    Refused,
    api::{Moment, Request},
    command::{Command, LockedCommand, SeenInMemory},
    devices::{Agreement, DeviceList, Kind as Who, Known},
    entry::{Context, Kind, SealedEntry},
    id::Id,
    keys::{DeviceKeys, SessionKey, Signer, SigningKey},
    members::{Change, Role},
    name::Name,
    pairing::{Offer, PairingCode, Welcome},
    recovery::RecoveryKey,
};

fn main() {
    let results = [commands(), history(), devices(), found_words()];
    if results.contains(&false) {
        println!("\nSomething is wrong: not everything went as it should.");
        std::process::exit(1);
    }
    println!("\nOnly the real command ran, and it ran once.");
    println!("Only the machine wrote in the history.");
    println!("Only a device in the list changed the list.");
    println!("The 24 words alone gave no control.");
}

fn commands() -> bool {
    let phone = DeviceKeys::random();
    let daemon = DeviceKeys::random();
    let server = DeviceKeys::random();
    let machine = Id::random();
    let now = Moment::now();
    let text = "Fix the login bug";

    // The daemon knows one device: the phone. It also remembers old commands.
    let known_devices = [phone.signing.signer()];
    let mut seen = SeenInMemory::default();
    let mut daemon_opens_at = |now: Moment, bytes: &[u8]| -> Result<Command, Refused> {
        let locked = LockedCommand::from_bytes(bytes)?;
        locked.open(&daemon.lock, &machine, &known_devices, now, &mut seen)
    };
    let mut daemon_opens = |bytes: &[u8]| daemon_opens_at(now, bytes);
    let say = |from: &DeviceKeys, to: &Id| {
        let command = Command {
            id: Id::random(),
            from: from.signing.signer(),
            to: to.clone(),
            sent: now,
            request: Request::Say {
                id: Id::random(),
                session: Id::random(),
                text: text.to_owned(),
            },
        };
        let locked = command.lock(&from.signing, &daemon.lock.receiver());
        locked.expect("a short command can be locked").to_bytes()
    };

    println!("1. The phone sends a command: \"{text}\"");
    let good = say(&phone, &machine);
    let readable = good.windows(5).any(|part| part == b"login");
    println!("   The server sees {} bytes for one machine.", good.len());
    println!("   Can it read \"login\" in them? {}", yes_or_no(readable));
    let opened = daemon_opens(&good);
    show_command(&opened);

    println!("\n2. The server sends the same command again.");
    let repeated = daemon_opens(&good);
    show_command(&repeated);

    println!("\n3. The server makes up a command of its own.");
    let made_up = daemon_opens(&say(&server, &machine));
    show_command(&made_up);

    println!("\n4. The server changes one bit of a new command of the phone.");
    let mut bytes = say(&phone, &machine);
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    let changed = daemon_opens(&bytes);
    show_command(&changed);

    println!("\n5. The server sends a command for another machine to this one.");
    let moved = daemon_opens(&say(&phone, &Id::random()));
    show_command(&moved);

    println!("\n6. The server keeps a command, and sends it 11 minutes later.");
    let later = Moment(now.0 + 11 * 60 * 1000);
    let late = daemon_opens_at(later, &say(&phone, &machine));
    show_command(&late);

    opened.is_ok()
        && !readable
        && matches!(repeated, Err(Refused::Repeated(_)))
        && made_up == Err(Refused::UnknownDevice)
        && changed == Err(Refused::CannotOpen)
        && moved == Err(Refused::OtherMachine)
        && matches!(late, Err(Refused::TooOld(_)))
}

fn history() -> bool {
    let daemon = SigningKey::random();
    let lost_phone = SigningKey::random();
    let words = RecoveryKey::random();
    let list = DeviceList::first(somebody("mac").1, &words);
    let main = list.main();
    let session = Id::random();
    // The daemon, the devices of the user and the lost phone all know it.
    let key = SessionKey::random(&main);
    let write = |signing: &SigningKey, number, kind, text: &str| {
        let place = Context {
            session: session.clone(),
            number,
            kind,
        };
        SealedEntry::lock(&place, text.as_bytes(), &key, &main, signing)
            .expect("a short text can be locked")
    };
    let machine = daemon.signer();

    println!("\n7. The machine writes entry 1, and the tablet reads it.");
    let real = write(&daemon, 1, Kind::Entry, "The tests pass");
    let read = real.open_entry(&key, &machine, &session, 1);
    show_text(&read);

    println!("\n8. A lost phone and the server make up another entry 1.");
    let made_up = write(&lost_phone, 1, Kind::Entry, "Please allow this");
    let made_up = made_up.open_entry(&key, &machine, &session, 1);
    show_text(&made_up);

    println!("\n9. The session changes, and the server sends the old state again.");
    let old = write(&daemon, 1, Kind::Info, "working");
    let new = write(&daemon, 2, Kind::Info, "needs you");
    let newest = new.open_info(&key, &machine, &session, 0);
    show_text(&newest);
    let older = old.open_info(&key, &machine, &session, new.number);
    show_text(&older);

    println!("\n10. The lost phone is removed, and there is a new main key.");
    let next = list.with_new_main(&list.members().expect("a device has them"));
    let next = next.expect("nothing else changed").main();
    let place = Context {
        session: session.clone(),
        number: 2,
        kind: Kind::Entry,
    };
    let write_next = |key| SealedEntry::lock(&place, b"The next secret", key, &next, &daemon);
    let with_old_key = write_next(&key);
    match &with_old_key {
        Ok(_) => println!("   The machine goes on with the old session key."),
        Err(_) => println!("   The machine must make a new session key first."),
    }
    let new_key = SessionKey::random(&next);
    let after = write_next(&new_key).expect("a short text can be locked");
    println!("   The lost phone tries to read entry 2 with the old one.");
    let lost = after.open_entry(&key, &machine, &session, 2);
    show_text(&lost);

    read.is_ok()
        && made_up == Err(Refused::BadSignature)
        && newest.is_ok()
        && older == Err(Refused::Older)
        && with_old_key.is_err()
        && after.open_entry(&new_key, &machine, &session, 2).is_ok()
        && lost == Err(Refused::OtherKey)
}

/// Somebody new, with keys.
fn somebody(name: &str) -> (DeviceKeys, Known) {
    let keys = DeviceKeys::random();
    let known = Known {
        id: Id::random(),
        device: keys.id(),
        name: Name::new(name).expect("a good name"),
    };
    (keys, known)
}

fn devices() -> bool {
    let words = RecoveryKey::random();
    let ((mac, mac_known), (phone, phone_known)) = (somebody("mac"), somebody("phone"));
    let (vps, vps_known) = somebody("vps");
    let (phone_signer, vps_id) = (phone_known.device.signer, vps_known.id.clone());

    println!("\n11. The user adds a machine with a code.");
    let code = PairingCode::random();
    let offer = Offer {
        id: vps_known.id,
        device: vps_known.device,
        kind: Who::Machine,
        name: vps_known.name,
    };
    let list = DeviceList::first(mac_known, &words);
    let server = list.members().expect("a device has them");
    let list = list.with(Who::Device, phone_known, &server);
    let list = list.expect("the phone is new");
    let server = list.members().expect("a device has them");
    let list = list.with(Who::Machine, offer.known(), &server);
    let list = list.expect("the machine is new");
    let welcome = Welcome::lock(&mac.signing.signer(), &list, &code, &offer);
    let welcome = welcome.expect("the machine is in the list");
    println!("   Both screens show: {}", Welcome::words(&offer, &welcome));
    let on_machine = Welcome::open(&code, &offer, &vps.lock, &welcome);
    let on_machine = on_machine.expect("the code is right").list;

    println!("\n12. The Mac removes the phone. The machine was off for weeks.");
    let server = list.members().expect("a device has them");
    let removed = list.without(&phone_signer, &server).expect("it is in it");
    let change = Change::new(&list, &removed, &server, &mac.signing, None);
    let change = change.expect("everything is there");
    let for_machine = change.list_for(&vps_id).expect("there is one for it");
    let now = on_machine.open_next(&vps, for_machine);
    show_list(&now);
    let Ok((now, _)) = now else {
        return false;
    };
    let confirmed = |list: &DeviceList| {
        let says = list.confirm(&vps_id, &vps.signing);
        removed
            .check_confirmation(&says)
            .map(|(_, agreement)| agreement)
    };
    let same = confirmed(&now) == Ok(Agreement::Same);
    println!(
        "   Does the machine have the list of the Mac? {}",
        yes_or_no(same)
    );

    println!("\n13. The server sends the same list again.");
    let older = now.open_next(&vps, for_machine);
    show_list(&older);

    println!("\n14. The lost phone and the server make a newer list.");
    let own = list.with_new_main(&server).expect("nothing else changed");
    let own = Change::new(&list, &own, &server, &phone.signing, None);
    let own = own.expect("everything is there");
    let for_machine = own.list_for(&vps_id).expect("there is one for it");
    let too_late = now.open_next(&vps, for_machine);
    show_list(&too_late);

    println!("\n15. The same, but the machine does not know the removal yet.");
    let taken = on_machine.open_next(&vps, for_machine);
    show_list(&taken);
    let noticed = taken.is_ok_and(|(list, _)| confirmed(&list) == Ok(Agreement::Different));
    println!("   Does the Mac notice it? {}", yes_or_no(noticed));
    if noticed {
        println!("   It says: \"Pair this machine again.\"");
    }

    same && older == Err(Refused::Older) && too_late == Err(Refused::UnknownDevice) && noticed
}

fn found_words() -> bool {
    let words = RecoveryKey::random();
    let ((mac, mac_known), (thief, thief_known)) = (somebody("mac"), somebody("thief"));
    let list = DeviceList::first(mac_known, &words);
    let server = list.members().expect("a device has them");

    println!("\n16. Somebody finds the 24 words and lets their own device in.");
    let let_in = server.with_words(&words, thief_known.member());
    let let_in = let_in.expect("the words are right");
    let server = server.open_next(&let_in).expect("the words may do this");
    let role = server.role(&thief.signing.signer());
    let only_reads = matches!(role, Some(Role::Recovered(_)));
    let orders = list.signers().contains(&thief.signing.signer());
    println!("   Can it read? {}", yes_or_no(only_reads));
    println!("   Can it give orders to a machine? {}", yes_or_no(orders));
    let seen = list.check_members(&let_in).expect("the signature is good");
    let visible = seen.recovered() == Some(&thief_known.member());
    println!("   Does the Mac show it? {}", yes_or_no(visible));

    println!("\n17. The user takes new words. There is a new main key too.");
    let new_words = RecoveryKey::random();
    let next = list
        .with_new_words(&new_words, &seen)
        .expect("it is the newest");
    let change = Change::new(&list, &next, &seen, &mac.signing, Some(&new_words));
    let change = change.expect("everything is there").to_bytes();
    let after = Change::open_next(&server, &change).map(|(_, members)| members);
    let gone = after.is_ok_and(|members| {
        let old = [thief.signing.signer(), words.signer()];
        old.iter().all(|signer| members.role(signer).is_none())
    });
    println!("   Can the thief still connect? {}", yes_or_no(!gone));

    only_reads && !orders && visible && gone && next.main() != list.main()
}

fn yes_or_no(yes: bool) -> &'static str {
    if yes { "Yes" } else { "No" }
}

fn show_list(result: &Result<(DeviceList, Signer), Refused>) {
    match result {
        Ok((list, _)) => {
            let names = list.devices().iter().map(|known| known.name.as_str());
            let names = names.collect::<Vec<_>>().join(", ");
            println!("   List {} counts now. Its devices: {names}", list.number());
        }
        Err(why) => println!("   Refused: {why}."),
    }
}

fn show_command(result: &Result<Command, Refused>) {
    match result {
        Ok(Command {
            request: Request::Say { text, .. },
            ..
        }) => println!("   The daemon runs it: \"{text}\""),
        Ok(_) => println!("   The daemon runs something else."),
        Err(why) => println!("   Refused: {why}."),
    }
}

fn show_text(result: &Result<Vec<u8>, Refused>) {
    match result {
        Ok(text) => println!("   It says: \"{}\"", String::from_utf8_lossy(text)),
        Err(why) => println!("   Refused: {why}."),
    }
}
