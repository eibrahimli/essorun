use essorun_core::{
    CannotLock, Refused,
    api::{Moment, Reply, Request},
    command::{Answer, Command, SeenInMemory},
    devices::{Agreement, DeviceList, Kind, Known},
    entry::{Context, Kind as Content, SealedEntry},
    envelope::SessionEnvelope,
    id::Id,
    keys::{DeviceId, DeviceKeys, SessionKey},
    members::{Change, CheckedMembers, CrashStatus, ServerState, ServerView},
    name::Name,
    pairing::{Offer, PairingCode, Welcome},
    recovery::RecoveryKey,
};

fn known(device: DeviceId, name: &str) -> Known {
    Known {
        id: Id::random(),
        device,
        name: Name::new(name).unwrap(),
    }
}

fn person(name: &str) -> (DeviceKeys, Known) {
    let keys = DeviceKeys::random();
    let known = known(keys.id(), name);
    (keys, known)
}

struct Family {
    owner: DeviceKeys,
    phone: DeviceKeys,
    machine: DeviceKeys,
    owner_id: Id,
    phone_id: Id,
    machine_id: Id,
    list: DeviceList,
    server: ServerState,
    words: RecoveryKey,
}

impl Family {
    fn new() -> Self {
        let words = RecoveryKey::random();
        let (owner, me) = person("Owner");
        let (phone, mobile) = person("Phone");
        let (machine, daemon) = person("Machine");
        let (owner_id, phone_id, machine_id) =
            (me.id.clone(), mobile.id.clone(), daemon.id.clone());
        let mut list = DeviceList::first(me, &words);
        let first = Change::start(&mut list, &owner.signing, &words).unwrap();
        let mut server = ServerState::start(&first.to_bytes()).unwrap();
        for (kind, new) in [(Kind::Device, mobile), (Kind::Machine, daemon)] {
            let checked = list.check_members(server.view(&[])).unwrap();
            let mut next = list.with(kind, new, &checked).unwrap();
            let change = Change::new(&mut next, &checked, &owner.signing, Some(&words)).unwrap();
            server.apply(&change.to_bytes()).unwrap();
            list = next;
        }
        Self {
            owner,
            phone,
            machine,
            owner_id,
            phone_id,
            machine_id,
            list,
            server,
            words,
        }
    }

    fn checked(&self) -> CheckedMembers {
        self.list.check_members(self.server.view(&[])).unwrap()
    }

    fn saved_list(&self) -> DeviceList {
        DeviceList::from_own_database(&self.list.to_secret_bytes()).unwrap()
    }

    fn plan(&self, mut next: DeviceList, words: Option<&RecoveryKey>) -> (DeviceList, Change) {
        let change = Change::new(&mut next, &self.checked(), &self.owner.signing, words).unwrap();
        (next, change)
    }

    fn paired_machine(&self) -> DeviceList {
        let offer = Offer {
            id: self.machine_id.clone(),
            device: self.machine.id(),
            kind: Kind::Machine,
            name: Name::new("Machine").unwrap(),
        };
        let code = PairingCode::random();
        let welcome = Welcome::lock(&self.owner.id().signer, &self.list, &code, &offer).unwrap();
        Welcome::open(&code, &offer, &self.machine.lock, &welcome)
            .unwrap()
            .user_agreed()
            .list
    }

    fn remove_phone(&self) -> (DeviceList, Change) {
        let next = self
            .list
            .without(&self.phone.id().signer, &self.checked())
            .unwrap();
        self.plan(next, None)
    }
}

#[test]
fn f01_a_list_only_advances_along_its_own_signed_chain() {
    let f = Family::new();
    let (removed, chosen) = f.remove_phone();
    let alternative = f
        .list
        .with(Kind::Device, person("Watch").1, &f.checked())
        .unwrap();
    let (_, other) = f.plan(alternative, None);
    assert!(matches!(
        removed.check_members(ServerView::new(&[other.members()], None)),
        Err(Refused::OtherMembers)
    ));
    assert!(!removed.signers().contains(&f.phone.id().signer));
    assert!(
        f.list
            .check_members(ServerView::new(&[chosen.members()], None))
            .is_ok()
    );
}

#[test]
fn a_server_restored_to_a_known_head_is_older() {
    let mut f = Family::new();
    let backup = f.server.clone();
    let (removed, chosen) = f.remove_phone();
    f.server.apply(&chosen.to_bytes()).unwrap();
    assert_eq!(removed.check_members(backup.view(&[])), Err(Refused::Older));
    assert!(removed.check_members(f.server.view(&[])).is_ok());
}

#[test]
fn f02_words_access_does_not_change_or_block_the_head() {
    let mut f = Family::new();
    let (_, removal) = f.remove_phone();
    let let_in = f
        .checked()
        .with_words(&f.words, person("New phone").1.member())
        .unwrap();
    f.server.let_in(&let_in).unwrap();
    let observed = f.checked();
    assert!(observed.recovered().is_some());
    assert_eq!(observed.name(), f.list.members().unwrap().name());
    f.server.apply(&removal.to_bytes()).unwrap();
    assert!(matches!(
        f.server.let_in(&let_in),
        Err(Refused::OtherMembers)
    ));
}

#[test]
fn f03_recovery_keeps_the_copy_for_the_backed_up_key() {
    let mut f = Family::new();
    let session = Id::random();
    let key = SessionKey::random(&f.list.main());
    let envelope =
        SessionEnvelope::lock(&key, &session, &f.machine_id, &f.machine.signing).unwrap();
    let (_, change) = f.remove_phone();
    f.server.apply(&change.to_bytes()).unwrap();
    let old = f.server.recovery().unwrap().restore(&f.words).unwrap();
    let signer = old.history_signers(&f.machine_id).next().unwrap();
    let main = old.main_for(envelope.main).unwrap();
    assert_eq!(envelope.open(main, &f.machine_id, &signer), Ok(key));
}

#[test]
fn f04_a_wrong_letter_does_not_prevent_a_follow_up_change() {
    let mut f = Family::new();
    let next = f
        .list
        .with(Kind::Device, person("Watch").1, &f.checked())
        .unwrap();
    let (_, first) = f.plan(next, None);
    let next = f
        .list
        .with(Kind::Device, person("Laptop").1, &f.checked())
        .unwrap();
    let (_, other) = f.plan(next, None);
    f.server.apply(&first.to_bytes()).unwrap();
    let checked = f.list.check_members(f.server.view(&[])).unwrap();
    assert!(
        f.list
            .open_next(&f.owner, &checked, other.list_for(&f.owner_id).unwrap())
            .is_err()
    );
    let mut next = f
        .list
        .go_on(&checked, Some(&f.phone.id().signer), None)
        .unwrap();
    let repaired = Change::new(&mut next, &checked, &f.owner.signing, None).unwrap();
    assert!(f.server.apply(&repaired.to_bytes()).is_ok());
}

#[test]
fn f05_crash_resolution_compares_the_names_of_competing_changes() {
    let mut f = Family::new();
    let (planned, plan) = f.remove_phone();
    let next = f
        .list
        .with(Kind::Device, person("Watch").1, &f.checked())
        .unwrap();
    let (alternative, first) = f.plan(next, None);
    assert_eq!(planned.number(), alternative.number());
    assert_eq!(plan.crash_status(&f.checked()), CrashStatus::Pending);
    f.server.apply(&first.to_bytes()).unwrap();
    let checked = f.list.check_members(f.server.view(&[])).unwrap();
    assert_eq!(plan.crash_status(&checked), CrashStatus::Different);
    assert_eq!(first.crash_status(&checked), CrashStatus::Accepted);
}

#[test]
fn f06_a_lower_confirmation_on_a_different_branch_is_different() {
    let f = Family::new();
    let (removed, _) = f.remove_phone();
    let stale = f
        .list
        .with(Kind::Device, person("Watch").1, &f.checked())
        .unwrap();
    let (stale, _) = f.plan(stale, None);
    let other = removed
        .with_new_main(&removed.check_members(ServerView::new(&[], None)).unwrap())
        .unwrap();
    let state = removed.check_members(ServerView::new(&[], None)).unwrap();
    let mut latest = other;
    Change::new(&mut latest, &state, &f.owner.signing, None).unwrap();
    let confirmation = stale.confirm(&f.owner_id, &f.owner.signing);
    assert_eq!(
        latest.check_confirmation(&confirmation).unwrap().1,
        Agreement::Different
    );
}

#[test]
fn f08_old_keys_travel_with_the_saved_device_list() {
    let f = Family::new();
    let key_name = f.list.main().name();
    let (latest, _) = f.remove_phone();
    let saved = DeviceList::from_own_database(&latest.to_secret_bytes()).unwrap();
    assert_eq!(saved.main_for(key_name), f.list.main_key().ok());
}

#[test]
fn f09_machine_replacement_is_explicit_and_keeps_both_signers() {
    let mut f = Family::new();
    let mut retired = f
        .list
        .without(&f.machine.id().signer, &f.checked())
        .unwrap();
    let change = Change::new(&mut retired, &f.checked(), &f.owner.signing, None).unwrap();
    f.server.apply(&change.to_bytes()).unwrap();
    let (_, mut new) = person("Replacement");
    new.id = f.machine_id.clone();
    let checked = retired.check_members(f.server.view(&[])).unwrap();
    assert_eq!(
        retired.with(Kind::Machine, new.clone(), &checked),
        Err(CannotLock::FormerMachine)
    );
    let next = retired.replace_machine(new.clone(), &checked).unwrap();
    assert_eq!(next.present_signer(&f.machine_id), Some(new.device.signer));
    assert!(
        next.history_signers(&f.machine_id)
            .any(|s| s == f.machine.id().signer)
    );
}

#[test]
fn f10_removing_the_device_that_set_the_words_needs_new_words() {
    let f = Family::new();
    assert_eq!(
        f.list.without(&f.owner.id().signer, &f.checked()),
        Err(CannotLock::WordsNeeded)
    );
    let new = RecoveryKey::random();
    let mut list = f
        .list
        .without_and_new_words(&f.owner.id().signer, &new, &f.checked())
        .unwrap();
    let change = Change::new(&mut list, &f.checked(), &f.phone.signing, Some(&new)).unwrap();
    assert_ne!(list.main(), f.list.main());
    assert!(!change.members().is_empty());
}

#[test]
fn f11_a_new_start_has_a_different_origin() {
    let f = Family::new();
    let restored = f.server.recovery().unwrap().restore(&f.words).unwrap();
    let (new_keys, new) = person("Another phone");
    let mut restarted = restored.start_again(new, &f.words).unwrap();
    let restart = Change::start(&mut restarted, &new_keys.signing, &f.words).unwrap();
    assert!(matches!(
        f.list
            .check_members(ServerView::new(&[restart.members()], None)),
        Err(Refused::OtherMembers)
    ));
}

#[test]
fn f12_a_change_cannot_make_an_unreadable_list() {
    let f = Family::new();
    let conflicting = DeviceId {
        signer: f.words.signer(),
        receiver: DeviceKeys::random().id().receiver,
    };
    assert!(
        f.list
            .with(Kind::Device, known(conflicting, "Tablet"), &f.checked())
            .is_err()
    );
}

#[test]
fn f13_a_removed_machine_has_only_a_history_signer() {
    let f = Family::new();
    let (retired, _) = f.plan(
        f.list
            .without(&f.machine.id().signer, &f.checked())
            .unwrap(),
        None,
    );
    let answer = Answer {
        command: Id::random(),
        reply: Reply::Done,
    };
    let answer = answer
        .lock(&f.machine.signing, &f.owner.lock.receiver())
        .unwrap();
    let read = |list| answer.open(&f.owner.lock, list, &f.machine_id, &Id::random());
    assert_eq!(read(&f.list), Err(Refused::OtherCommand));
    assert_eq!(read(&retired), Err(Refused::UnknownDevice));
    let session = Id::random();
    let key = SessionKey::random(&f.list.main());
    let envelope =
        SessionEnvelope::lock(&key, &session, &f.machine_id, &f.machine.signing).unwrap();
    assert_eq!(envelope.open_new(&f.list, &f.machine_id, &session), Ok(key));
    assert_eq!(
        envelope.open_new(&retired, &f.machine_id, &session),
        Err(Refused::UnknownDevice)
    );
    assert_eq!(retired.present_signer(&f.machine_id), None);
    assert_eq!(
        retired.history_signers(&f.machine_id).next(),
        Some(f.machine.id().signer)
    );
}

#[test]
fn a_new_session_written_before_a_main_key_change_still_opens() {
    let f = Family::new();
    let session = Id::random();
    let key = SessionKey::random(&f.list.main());
    let envelope =
        SessionEnvelope::lock(&key, &session, &f.machine_id, &f.machine.signing).unwrap();
    let (removed, _) = f.remove_phone();
    assert_eq!(
        envelope.open_new(&removed, &f.machine_id, &session),
        Ok(key)
    );
}

#[test]
fn a_session_cannot_return_to_a_former_machine_signer() {
    let mut f = Family::new();
    let mut retired = f
        .list
        .without(&f.machine.id().signer, &f.checked())
        .unwrap();
    let removal = Change::new(&mut retired, &f.checked(), &f.owner.signing, None).unwrap();
    f.server.apply(&removal.to_bytes()).unwrap();
    let (keys, mut known) = person("Replacement");
    known.id = f.machine_id.clone();
    let checked = retired.check_members(f.server.view(&[])).unwrap();
    let mut replaced = retired.replace_machine(known, &checked).unwrap();
    Change::new(&mut replaced, &checked, &f.owner.signing, None).unwrap();

    let session = Id::random();
    let main = replaced.main();
    let make = |signing, number, before| {
        let key = SessionKey::random(&main);
        let envelope =
            SessionEnvelope::lock_after(&key, &session, &f.machine_id, signing, number, before)
                .unwrap();
        let place = Context {
            session: session.clone(),
            number,
            kind: Content::Entry,
        };
        let entry = SealedEntry::lock(&place, b"hello", &key, &main, signing).unwrap();
        (envelope, entry)
    };
    let open = |entry: &SealedEntry, envelopes: &[SessionEnvelope]| {
        entry.open_history(
            &replaced,
            envelopes,
            &f.machine_id,
            &session,
            entry.number,
            &mut None,
        )
    };
    let (first, _) = make(&f.machine.signing, 0, None);
    let (next, good) = make(&keys.signing, 1, Some(first.key));
    let (old, refused) = make(&f.machine.signing, 2, Some(next.key));
    let envelopes = [first, next, old];
    assert_eq!(open(&good, &envelopes), Ok(b"hello".to_vec()));
    assert_eq!(open(&refused, &envelopes), Err(Refused::OldMachineSigner));
}

#[test]
fn f14_machine_names_exclude_invisible_letters_and_formatting() {
    for letter in [
        '\u{115f}',
        '\u{1160}',
        '\u{3164}',
        '\u{ffa0}',
        '\u{200d}',
        '\u{1bca0}',
        '\u{1bca1}',
        '\u{1bca2}',
        '\u{1bca3}',
    ] {
        assert!(Name::new(&format!("Phone{letter}")).is_err());
    }
}

#[test]
fn f15_recovery_admission_requires_a_checked_head() {
    let f = Family::new();
    let (_, candidate) = person("Recovery phone");
    let admission = f
        .checked()
        .with_words(&f.words, candidate.member())
        .unwrap();
    let (removed, _) = f.remove_phone();
    assert!(matches!(
        removed.check_members(ServerView::new(&[], Some(&admission))),
        Err(Refused::OtherMembers)
    ));
    assert_ne!(f.phone_id, candidate.id);
}

#[test]
fn f16_a_daemon_requires_a_trusted_head_after_restore() {
    let f = Family::new();
    let machine = f.paired_machine();
    let (new, change) = f.remove_phone();
    let now = Moment(1_800_000_000_000);
    let mut command = Command {
        id: Id::random(),
        from: f.owner.id().signer,
        to: f.machine_id.clone(),
        sent: now,
        request: Request::Status,
    };
    let locked = command.lock(&f.owner.signing, &new).unwrap();
    let mut seen = SeenInMemory::default();
    assert!(matches!(
        locked.open(&f.machine, &f.machine_id, &machine, now, &mut seen),
        Err(Refused::OtherList(..))
    ));
    let stale = Command {
        id: Id::random(),
        from: f.phone.id().signer,
        ..command.clone()
    };
    let stale = stale.lock(&f.phone.signing, &f.list).unwrap();
    let mut machine = DeviceList::from_own_database(&machine.to_secret_bytes()).unwrap();
    let latest = new.members().unwrap().name();
    assert_eq!(machine.resume_machine(latest), Err(Refused::OtherMembers));
    assert_eq!(
        stale.open(&f.machine, &f.machine_id, &machine, now, &mut seen),
        Err(Refused::SyncRequired)
    );
    let checked = machine
        .check_members(ServerView::new(&[change.members()], None))
        .unwrap();
    let (mut machine, _) = machine
        .open_next(
            &f.machine,
            &checked,
            change.list_for(&f.machine_id).unwrap(),
        )
        .unwrap();
    assert_eq!(
        locked.open(&f.machine, &f.machine_id, &machine, now, &mut seen),
        Err(Refused::SyncRequired)
    );
    machine.resume_machine(latest).unwrap();
    assert_eq!(
        stale.open(&f.machine, &f.machine_id, &machine, now, &mut seen),
        Err(Refused::UnknownDevice)
    );
    assert!(matches!(
        locked.open(&f.machine, &f.machine_id, &machine, now, &mut seen),
        Err(Refused::Repeated(_))
    ));
    command.id = Id::random();
    let locked = command.lock(&f.owner.signing, &new).unwrap();
    assert_eq!(
        locked.open(&f.machine, &f.machine_id, &machine, now, &mut seen),
        Ok(command)
    );
}

#[test]
fn f01b_a_later_number_does_not_restore_a_removed_phone() {
    let f = Family::new();
    let (removed, _) = f.remove_phone();
    let (stale, branch) = f.plan(f.list.with_new_main(&f.checked()).unwrap(), None);
    let state = stale.check_members(ServerView::new(&[], None)).unwrap();
    let mut newer = stale.with_new_main(&state).unwrap();
    let change = Change::new(&mut newer, &state, &f.owner.signing, None).unwrap();
    assert!(newer.number() > removed.number());
    assert!(matches!(
        removed.check_members(ServerView::new(&[branch.members(), change.members()], None)),
        Err(Refused::OtherMembers)
    ));
}

#[test]
fn f01c_a_retired_machine_cannot_reuse_its_signing_key() {
    let f = Family::new();
    let mut next = f
        .list
        .without(&f.machine.id().signer, &f.checked())
        .unwrap();
    Change::new(&mut next, &f.checked(), &f.owner.signing, None).unwrap();
    let checked = next.check_members(ServerView::new(&[], None)).unwrap();
    let known = known(f.machine.id(), "Same machine");
    assert_eq!(
        next.with(Kind::Machine, known, &checked),
        Err(CannotLock::AlreadyKnown)
    );
}

#[test]
fn f02b_a_repair_can_be_opened_without_the_unavailable_letter() {
    let mut f = Family::new();
    let next = f.list.with_new_main(&f.checked()).unwrap();
    let (_, first) = f.plan(next, None);
    f.server.apply(&first.to_bytes()).unwrap();
    let checked = f.list.check_members(f.server.view(&[])).unwrap();
    let mut repair = f.list.go_on(&checked, None, None).unwrap();
    let second = Change::new(&mut repair, &checked, &f.owner.signing, None).unwrap();
    f.server.apply(&second.to_bytes()).unwrap();
    let confirmed = f
        .list
        .check_members(f.server.view(&[first.members()]))
        .unwrap();
    let (read, diff) = f
        .list
        .open_next(&f.owner, &confirmed, second.list_for(&f.owner_id).unwrap())
        .unwrap();
    assert_eq!(read, repair);
    assert!(diff.history_gap);
}

#[test]
fn f02c_repeated_admissions_do_not_cancel_a_pending_device_change() {
    let mut f = Family::new();
    let (_, change) = f.remove_phone();
    for _ in 0..10 {
        let admitted = f
            .checked()
            .with_words(&f.words, person("Guest").1.member())
            .unwrap();
        f.server.let_in(&admitted).unwrap();
        assert_eq!(change.crash_status(&f.checked()), CrashStatus::Pending);
    }
    assert!(f.server.apply(&change.to_bytes()).is_ok());
}

#[test]
fn f08b_an_old_key_is_in_the_same_authenticated_view_as_the_new_one() {
    let f = Family::new();
    let (next, change) = f.remove_phone();
    let checked = f
        .list
        .check_members(ServerView::new(&[change.members()], None))
        .unwrap();
    let (opened, _) = f
        .list
        .open_next(&f.owner, &checked, change.list_for(&f.owner_id).unwrap())
        .unwrap();
    assert_eq!(
        opened.main_for(f.list.main().name()),
        f.list.main_key().ok()
    );
    assert_eq!(opened.main_for(next.main().name()), next.main_key().ok());
}

#[test]
fn h01_confirmations_distinguish_same_behind_and_different() {
    let f = Family::new();
    let (removed, _) = f.remove_phone();
    let (branch, _) = f.plan(f.list.with_new_main(&f.checked()).unwrap(), None);
    let for_owner = |list: &DeviceList| list.confirm(&f.owner_id, &f.owner.signing);
    assert_eq!(
        removed.check_confirmation(&for_owner(&removed)).unwrap().1,
        Agreement::Same
    );
    assert_eq!(
        removed.check_confirmation(&for_owner(&f.list)).unwrap().1,
        Agreement::Behind
    );
    assert_eq!(
        removed.check_confirmation(&for_owner(&branch)).unwrap().1,
        Agreement::Different
    );
}

#[test]
fn h02_old_membership_cannot_continue_a_reset_chain() {
    let f = Family::new();
    let old = f.server.recovery().unwrap().restore(&f.words).unwrap();
    let (keys, known) = person("New owner");
    let mut restarted = old.start_again(known, &f.words).unwrap();
    Change::start(&mut restarted, &keys.signing, &f.words).unwrap();
    let (_, removed) = f.remove_phone();
    assert!(
        restarted
            .check_members(ServerView::new(&[removed.members()], None))
            .is_err()
    );
}

#[test]
fn h03_a_new_device_receives_the_signer_of_a_former_machine() {
    let f = Family::new();
    let (retired, _) = f.plan(
        f.list
            .without(&f.machine.id().signer, &f.checked())
            .unwrap(),
        None,
    );
    let (keys, new) = person("Tablet");
    let offer = Offer {
        id: new.id.clone(),
        device: new.device,
        kind: Kind::Device,
        name: new.name.clone(),
    };
    let checked = retired.check_members(ServerView::new(&[], None)).unwrap();
    let mut list = retired.with(Kind::Device, new, &checked).unwrap();
    Change::new(&mut list, &checked, &f.owner.signing, None).unwrap();
    let code = PairingCode::random();
    let letter = Welcome::lock(&f.owner.id().signer, &list, &code, &offer).unwrap();
    let welcome = Welcome::open(&code, &offer, &keys.lock, &letter)
        .unwrap()
        .user_agreed();
    assert_eq!(
        welcome.list.history_signers(&f.machine_id).next(),
        Some(f.machine.id().signer)
    );
}

#[test]
fn h04_new_words_rotate_the_main_key_and_end_old_admissions() {
    let mut f = Family::new();
    let old = f
        .checked()
        .with_words(&f.words, person("Reader").1.member())
        .unwrap();
    f.server.let_in(&old).unwrap();
    let words = RecoveryKey::random();
    let (next, change) = f.plan(
        f.list.with_new_words(&words, &f.checked()).unwrap(),
        Some(&words),
    );
    assert_ne!(next.main(), f.list.main());
    f.server.apply(&change.to_bytes()).unwrap();
    let pair = f.server.recovery().unwrap();
    assert!(pair.restore(&f.words).is_err());
    assert!(pair.restore(&words).is_ok());
    assert!(f.server.let_in(&old).is_err());
}

#[test]
fn h05_a_welcome_requires_the_registered_receiver() {
    let f = Family::new();
    let key = DeviceKeys::random();
    let offer = Offer {
        id: f.phone_id.clone(),
        device: DeviceId {
            signer: f.phone.id().signer,
            receiver: key.id().receiver,
        },
        kind: Kind::Device,
        name: Name::new("Phone").unwrap(),
    };
    assert_eq!(
        Welcome::lock(
            &f.owner.id().signer,
            &f.list,
            &PairingCode::random(),
            &offer
        ),
        Err(CannotLock::NotInList)
    );
}

#[test]
fn h06_a_machine_can_catch_up_after_two_unavailable_letters() {
    let mut f = Family::new();
    let machine = f.paired_machine();
    let (first_list, first) = f.plan(
        f.list
            .with(Kind::Device, person("Watch").1, &f.checked())
            .unwrap(),
        None,
    );
    f.server.apply(&first.to_bytes()).unwrap();
    let checked = first_list.check_members(f.server.view(&[])).unwrap();
    let mut second_list = first_list.with_new_main(&checked).unwrap();
    let second = Change::new(&mut second_list, &checked, &f.owner.signing, None).unwrap();
    f.server.apply(&second.to_bytes()).unwrap();
    let checked = f
        .list
        .check_members(f.server.view(&[first.members()]))
        .unwrap();
    let mut next = f.list.go_on(&checked, None, None).unwrap();
    let latest = Change::new(&mut next, &checked, &f.owner.signing, None).unwrap();
    let checked = machine
        .check_members(ServerView::new(
            &[first.members(), second.members(), latest.members()],
            None,
        ))
        .unwrap();
    let (machine, _) = machine
        .open_next(
            &f.machine,
            &checked,
            latest.list_for(&f.machine_id).unwrap(),
        )
        .unwrap();
    assert_eq!(machine.main(), next.main());
}

#[test]
fn h07_a_saved_number_requires_the_daemons_signature_and_place() {
    let f = Family::new();
    let session = Id::random();
    let place = Context {
        session: session.clone(),
        number: 41,
        kind: Content::Entry,
    };
    let key = SessionKey::random(&f.list.main());
    let entry =
        SealedEntry::lock(&place, b"History", &key, &f.list.main(), &f.machine.signing).unwrap();
    assert_eq!(
        entry.own_number(&f.machine.id().signer, &session, Content::Entry),
        Ok(41)
    );
    assert_eq!(
        entry.own_number(&f.owner.id().signer, &session, Content::Entry),
        Err(Refused::BadSignature)
    );
    assert_eq!(
        entry.own_number(&f.machine.id().signer, &session, Content::Info),
        Err(Refused::OtherPlace)
    );
}

#[test]
fn h08_unknown_or_incomplete_requests_are_refused() {
    for json in [
        r#"{"status":{"x":1}}"#,
        r#"{"status":null,"projects":null}"#,
        r#"{"say":{"session":"0123456789abcdef","text":"a"}}"#,
    ] {
        assert!(serde_json::from_str::<Request>(json).is_err());
    }
}

#[test]
fn h09_removal_still_works_after_successive_rotations() {
    let mut f = Family::new();
    for _ in 0..8 {
        let (next, change) = f.plan(f.list.with_new_main(&f.checked()).unwrap(), None);
        f.server.apply(&change.to_bytes()).unwrap();
        f.list = next;
    }
    let (removed, change) = f.remove_phone();
    f.server.apply(&change.to_bytes()).unwrap();
    assert!(!removed.signers().contains(&f.phone.id().signer));
}

#[test]
fn h10_only_a_present_device_can_prepare_a_change() {
    let f = Family::new();
    let checked = f.checked();
    for key in [
        &f.machine.signing,
        &f.words.signing(),
        &DeviceKeys::random().signing,
    ] {
        let mut next = f.list.with_new_main(&checked).unwrap();
        assert_eq!(
            Change::new(&mut next, &checked, key, None),
            Err(CannotLock::OtherSigner)
        );
    }
}

#[test]
fn h11_other_receivers_letters_are_refused() {
    let f = Family::new();
    let next = f.list.with_new_main(&f.checked()).unwrap();
    let (_, change) = f.plan(next, None);
    let checked = f
        .list
        .check_members(ServerView::new(&[change.members()], None))
        .unwrap();
    let other = change.list_for(&f.phone_id).unwrap();
    assert!(matches!(
        f.list.open_next(&f.owner, &checked, other),
        Err(Refused::BadListFrom(_))
    ));
}

#[test]
fn h12_locally_authorized_server_start_can_use_a_later_checkpoint() {
    let f = Family::new();
    let (next, checkpoint) = f.plan(f.list.with_new_main(&f.checked()).unwrap(), Some(&f.words));
    let mut server = ServerState::start(&checkpoint.to_bytes()).unwrap();
    let checked = next.check_members(server.view(&[])).unwrap();
    let mut later = next.with_new_main(&checked).unwrap();
    let change = Change::new(&mut later, &checked, &f.owner.signing, None).unwrap();
    assert!(server.apply(&change.to_bytes()).is_ok());
}

#[test]
fn a_server_requires_recovery_data_even_for_a_later_checkpoint() {
    let f = Family::new();
    let (_, checkpoint) = f.remove_phone();
    assert_eq!(
        ServerState::start(&checkpoint.to_bytes()),
        Err(Refused::BadChange)
    );
}

#[test]
fn h13_pairing_words_cover_the_offer_and_welcome() {
    let f = Family::new();
    let code = PairingCode::random();
    let make = |name| Offer {
        id: f.machine_id.clone(),
        device: f.machine.id(),
        kind: Kind::Machine,
        name: Name::new(name).unwrap(),
    };
    let mine = make("Machine");
    let other = make("Another machine");
    let welcome = Welcome::lock(&f.owner.id().signer, &f.list, &code, &mine).unwrap();
    assert_ne!(
        Welcome::words(&mine, &welcome),
        Welcome::words(&other, &welcome)
    );
    assert_eq!(
        Welcome::open(&code, &other, &f.machine.lock, &welcome),
        Err(Refused::OtherOffer)
    );
}

#[test]
fn h14_a_machine_view_has_no_private_roster_or_main_key() {
    let f = Family::new();
    let machine = f.paired_machine();
    assert_eq!(machine.main_key(), Err(CannotLock::OtherKind));
    assert!(machine.machines().is_empty());
    assert!(machine.recovery().is_none());
    let signed = machine.confirm(&f.owner_id, &f.machine.signing);
    assert_eq!(
        f.list.check_confirmation(&signed),
        Err(Refused::BadSignature)
    );
}

#[test]
fn h15_changed_members_are_refused_without_panicking() {
    let f = Family::new();
    let (_, change) = f.remove_phone();
    for index in 0..change.members().len() {
        let mut signed = change.members().to_vec();
        signed[index] ^= 1 << (index % 8);
        assert!(
            f.list
                .check_members(ServerView::new(&[&signed], None))
                .is_err()
        );
    }
}

#[test]
fn h16_oversized_membership_messages_are_refused() {
    let f = Family::new();
    let mut oversized = vec![0; 32 * 1024 * 1024 + 1];
    oversized[0] = 1;
    assert_eq!(
        f.server.clone().apply(&oversized),
        Err(Refused::NotReadable)
    );
    assert_eq!(ServerState::start(&oversized), Err(Refused::NotReadable));
}

#[test]
fn h17_a_command_counts_once_and_only_while_the_sender_is_present() {
    let f = Family::new();
    let machine = f.paired_machine();
    let now = Moment(1_800_000_000_000);
    let command = Command {
        id: Id::random(),
        from: f.phone.id().signer,
        to: f.machine_id.clone(),
        sent: now,
        request: Request::Status,
    };
    let locked = command.lock(&f.phone.signing, &f.list).unwrap();
    let mut seen = SeenInMemory::default();
    assert!(
        locked
            .open(&f.machine, &f.machine_id, &machine, now, &mut seen)
            .is_ok()
    );
    assert!(matches!(
        locked.open(&f.machine, &f.machine_id, &machine, now, &mut seen),
        Err(Refused::Repeated(_))
    ));
    let (_, removed) = f.remove_phone();
    let checked = machine
        .check_members(ServerView::new(&[removed.members()], None))
        .unwrap();
    let (machine, _) = machine
        .open_next(
            &f.machine,
            &checked,
            removed.list_for(&f.machine_id).unwrap(),
        )
        .unwrap();
    assert_eq!(
        locked.open(&f.machine, &f.machine_id, &machine, now, &mut seen),
        Err(Refused::UnknownDevice)
    );
}

#[test]
fn a_seeded_world_keeps_revocations_and_backups() {
    fn pick(seed: &mut u64, limit: u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed % limit
    }

    for mut seed in [42, 0x8142_fd55, 0x94a9_6e11] {
        let mut f = Family::new();
        let (tablet, tablet_known) = person("Tablet");
        let (_, other_machine) = person("Other machine");
        for (kind, new) in [
            (Kind::Device, tablet_known.clone()),
            (Kind::Machine, other_machine),
        ] {
            let (next, change) = f.plan(f.list.with(kind, new, &f.checked()).unwrap(), None);
            f.server.apply(&change.to_bytes()).unwrap();
            f.list = next;
        }
        let mut machine = f.paired_machine();
        let mut tablet_list = f.saved_list();
        let mut machine_at = 0;
        let mut tablet_at = 0;
        let server_backup = f.server.clone();
        let mut log: Vec<Change> = Vec::new();
        let mut phone_removed = None;
        let mut guest = None;
        let now = Moment(1_800_000_000_000);
        let sent = Command {
            id: Id::random(),
            from: f.phone.id().signer,
            to: f.machine_id.clone(),
            sent: now,
            request: Request::Status,
        };
        let old_order = sent.lock(&f.phone.signing, &f.list).unwrap();
        let original_main = f.list.main().name();
        for step in 0..1_200 {
            match pick(&mut seed, 56) {
                0 if phone_removed.is_none() => {
                    let (next, change) = f.remove_phone();
                    f.server.apply(&change.to_bytes()).unwrap();
                    log.push(change);
                    phone_removed = Some(log.len());
                    f.list = next;
                }
                1 => {
                    let words = RecoveryKey::random();
                    let (next, change) = f.plan(
                        f.list.with_new_words(&words, &f.checked()).unwrap(),
                        Some(&words),
                    );
                    f.server.apply(&change.to_bytes()).unwrap();
                    log.push(change);
                    f.list = next;
                    f.words = words;
                }
                2 => {
                    let (next, change) = f.plan(f.list.with_new_main(&f.checked()).unwrap(), None);
                    f.server.apply(&change.to_bytes()).unwrap();
                    log.push(change);
                    f.list = next;
                }
                3 => {
                    let letter = f
                        .checked()
                        .with_words(&f.words, person("Reader").1.member())
                        .unwrap();
                    f.server.let_in(&letter).unwrap();
                    assert!(f.checked().recovered().is_some());
                }
                4 if tablet_at < log.len() => {
                    let links = log[tablet_at..]
                        .iter()
                        .map(Change::members)
                        .collect::<Vec<_>>();
                    let checked = tablet_list.check_members(f.server.view(&links)).unwrap();
                    let letter = log.last().unwrap().list_for(&tablet_known.id).unwrap();
                    (tablet_list, _) = tablet_list.open_next(&tablet, &checked, letter).unwrap();
                    tablet_at = log.len();
                }
                5 if machine_at < log.len() => {
                    let next_at =
                        machine_at + 1 + pick(&mut seed, (log.len() - machine_at) as u64) as usize;
                    let links = log[machine_at..next_at]
                        .iter()
                        .map(Change::members)
                        .collect::<Vec<_>>();
                    let checked = machine
                        .check_members(ServerView::new(&links, None))
                        .unwrap();
                    let letter = log[next_at - 1].list_for(&f.machine_id).unwrap();
                    (machine, _) = machine.open_next(&f.machine, &checked, letter).unwrap();
                    machine_at = next_at;
                }
                6 if machine_at > 0 => {
                    assert!(machine.check_members(server_backup.view(&[])).is_err());
                }
                7 if log.len() > machine_at + 1 => {
                    let latest = log.last().unwrap();
                    assert!(
                        machine
                            .check_members(ServerView::new(&[latest.members()], None))
                            .is_err()
                    );
                }
                8 if tablet_at > 1 => {
                    assert!(
                        tablet_list
                            .check_members(ServerView::new(&[log[0].members()], None))
                            .is_err()
                    );
                }
                9 => {
                    let draft = f.list.with_new_main(&f.checked()).unwrap();
                    let (_, plan) = f.plan(draft, None);
                    let restored = f.saved_list();
                    let checked = restored.check_members(f.server.view(&[])).unwrap();
                    assert_eq!(plan.crash_status(&checked), CrashStatus::Pending);
                }
                10 if phone_removed.is_some() && guest.is_none() => {
                    let (_, replacement) = person("Guest tablet");
                    guest = Some(replacement.device.signer);
                    let (next, change) = f.plan(
                        f.list
                            .with(Kind::Device, replacement, &f.checked())
                            .unwrap(),
                        None,
                    );
                    f.server.apply(&change.to_bytes()).unwrap();
                    log.push(change);
                    f.list = next;
                }
                11 if guest.is_some() => {
                    let (next, change) = f.plan(
                        f.list
                            .without(&guest.take().unwrap(), &f.checked())
                            .unwrap(),
                        None,
                    );
                    f.server.apply(&change.to_bytes()).unwrap();
                    log.push(change);
                    f.list = next;
                }
                _ => {}
            }
            if let Some(at) = phone_removed {
                assert!(!f.list.signers().contains(&f.phone.id().signer));
                if tablet_at >= at {
                    assert!(!tablet_list.signers().contains(&f.phone.id().signer));
                }
                if machine_at >= at {
                    assert!(!machine.signers().contains(&f.phone.id().signer));
                    if step % 7 == 0 {
                        let seen = &mut SeenInMemory::default();
                        assert_eq!(
                            old_order.open(&f.machine, &f.machine_id, &machine, now, seen),
                            Err(Refused::UnknownDevice)
                        );
                    }
                }
            }
            assert!(f.list.main_for(original_main).is_some());
            if step % 31 == 0 {
                let pairing = f.server.recovery().unwrap();
                let read = pairing.restore(&f.words).unwrap();
                assert!(read.main_for(original_main).is_some());
                assert_eq!(
                    read.history_signers(&f.machine_id).next(),
                    Some(f.machine.id().signer)
                );
            }
        }
        if let Some(last) = log.last() {
            for (list, at, keys, id) in [
                (&machine, machine_at, &f.machine, &f.machine_id),
                (&tablet_list, tablet_at, &tablet, &tablet_known.id),
            ] {
                let links = log[at..].iter().map(Change::members).collect::<Vec<_>>();
                let checked = list.check_members(f.server.view(&links)).unwrap();
                assert_eq!(checked.name(), f.checked().name());
                if !links.is_empty() {
                    let (next, _) = list
                        .open_next(keys, &checked, last.list_for(id).unwrap())
                        .unwrap();
                    assert_eq!(next.members(), f.list.members());
                }
            }
        }
    }
}

#[test]
fn f07_a_new_key_interval_cannot_silently_replace_an_entry_already_seen() {
    let f = Family::new();
    let machine = f.paired_machine();
    let session = Id::random();
    let place = Context {
        session: session.clone(),
        number: 5,
        kind: Content::Entry,
    };
    let (old_key, first) = SessionEnvelope::new_key(
        &machine,
        &session,
        &f.machine_id,
        &f.machine.signing,
        0,
        None,
    )
    .unwrap();
    let old = SealedEntry::lock(
        &place,
        b"First text",
        &old_key,
        &machine.main(),
        &f.machine.signing,
    )
    .unwrap();
    let (new_key, next) = SessionEnvelope::new_key(
        &machine,
        &session,
        &f.machine_id,
        &f.machine.signing,
        5,
        Some(first.key),
    )
    .unwrap();
    let new = SealedEntry::lock(
        &place,
        b"Later text",
        &new_key,
        &machine.main(),
        &f.machine.signing,
    )
    .unwrap();
    let mut seen = None;
    assert_eq!(
        old.open_history(
            &f.list,
            std::slice::from_ref(&first),
            &f.machine_id,
            &session,
            5,
            &mut seen
        ),
        Ok(b"First text".to_vec())
    );
    let original = seen;
    let resent = SealedEntry::lock(
        &place,
        b"First text",
        &new_key,
        &machine.main(),
        &f.machine.signing,
    )
    .unwrap();
    assert_eq!(
        resent.open_history(
            &f.list,
            &[first.clone(), next.clone()],
            &f.machine_id,
            &session,
            5,
            &mut seen
        ),
        Ok(b"First text".to_vec())
    );
    assert_eq!(seen, original);
    assert_eq!(
        new.open_history(
            &f.list,
            &[first, next],
            &f.machine_id,
            &session,
            5,
            &mut seen
        ),
        Err(Refused::EntryConflict(5))
    );
    assert_eq!(seen, original);
}
