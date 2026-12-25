use essorun_core::{
    CannotLock, Refused,
    api::{Moment, Reply, Request},
    command::{Answer, Command, SeenInMemory},
    devices::{Agreement, DeviceList, Edit, Kind, Known},
    entry::{Context, Kind as Content, SealedEntry},
    envelope::{KeyFor, SessionEnvelope, SessionKeys},
    id::Id,
    keys::DeviceKeys,
    members::{Change, CrashStatus, Role, ServerState, ServerView},
    name::Name,
    pairing::{Offer, PairingCode, Welcome},
    recovery::RecoveryKey,
};

fn person(name: &str) -> (DeviceKeys, Known) {
    let keys = DeviceKeys::random();
    let known = Known {
        id: Id::random(),
        device: keys.id(),
        name: Name::new(name).unwrap(),
    };
    (keys, known)
}

struct World {
    owner: DeviceKeys,
    phone: DeviceKeys,
    tablet: DeviceKeys,
    vps: DeviceKeys,
    vps_id: Id,
    words: RecoveryKey,
    list: DeviceList,
    server: ServerState,
}

impl World {
    fn new() -> Self {
        let [
            (owner, first),
            (phone, mobile),
            (tablet, slate),
            (vps, machine),
        ] = ["owner", "phone", "tablet", "vps"].map(person);
        let words = RecoveryKey::random();
        let change = Change::start(first, &owner.signing, &words).unwrap();
        let mut server = ServerState::start(&change.to_bytes()).unwrap();
        let mut list = change.accepted(server.head().name()).unwrap();
        let vps_id = machine.id.clone();
        for (kind, member) in [
            (Kind::Device, mobile),
            (Kind::Device, slate),
            (Kind::Machine, machine),
        ] {
            let change = Change::new(&list, &owner.signing, Edit::Add(kind, member)).unwrap();
            let head = server.apply(&change.to_bytes()).unwrap();
            list = change.accepted(head).unwrap();
        }
        Self {
            owner,
            phone,
            tablet,
            vps,
            vps_id,
            words,
            list,
            server,
        }
    }

    fn remove_phone(&self) -> Change {
        Change::new(
            &self.list,
            &self.owner.signing,
            Edit::Remove {
                signers: &[self.phone.id().signer],
                words: None,
            },
        )
        .unwrap()
    }
}

#[test]
fn signed_members_bind_receivers_and_record_who_added_them() {
    let w = World::new();
    let present = w.list.members().devices();
    assert!(present.iter().any(|m| m.keys == w.tablet.id()));
    assert_eq!(w.list.added_by(w.owner.id().signer).count(), 3);
    assert_eq!(w.list.members().machines()[0].keys, w.vps.id());
}

#[test]
fn a_change_is_pending_until_its_signed_head_is_accepted() {
    let mut w = World::new();
    let change = w.remove_phone();
    let saved = change.to_secret_bytes();
    let restored = Change::from_own_database(&saved).unwrap();
    let name = w.server.head().name();
    assert_eq!(w.list.members().name(), name);
    assert_eq!(
        restored.crash_status(&w.list.check_members(w.server.view(0)).unwrap()),
        CrashStatus::Pending
    );
    let alternative = Change::new(&w.list, &w.owner.signing, Edit::Rotate).unwrap();
    let mut branch = w.server.clone();
    branch.apply(&alternative.to_bytes()).unwrap();
    assert_eq!(
        restored.crash_status(&w.list.check_members(branch.view(0)).unwrap()),
        CrashStatus::Different
    );
    assert!(restored.accepted(name).is_err());
    let head = w.server.apply(&change.to_bytes()).unwrap();
    assert_eq!(
        change.crash_status(&w.list.check_members(w.server.view(0)).unwrap()),
        CrashStatus::Accepted
    );
    assert_eq!(change.accepted(head).unwrap().members().name(), head);
}

#[test]
fn a_device_follows_without_a_letter_and_repairs_on_that_head() {
    let mut w = World::new();
    let change = w.remove_phone();
    w.server.apply(&change.to_bytes()).unwrap();
    let checked = w.list.check_members(w.server.view(0)).unwrap();
    let (mut next, reports) = w.list.follow(&w.tablet, &checked, None, None).unwrap();
    assert_eq!(reports[0].bad_part_by, Some(w.owner.id().signer));
    assert!(next.main_key().is_err());
    assert!(next.main_for(w.list.main().name()).is_some());
    let repair = Change::new(&next, &w.tablet.signing, Edit::Refresh).unwrap();
    let repaired = w.server.apply(&repair.to_bytes()).unwrap();
    next = repair.accepted(repaired).unwrap();
    assert_eq!(next.main().epoch, w.list.main().epoch + 2);
    assert!(next.main_key().is_ok());
}

#[test]
fn the_words_restore_both_sides_of_a_removal() {
    let mut w = World::new();
    let before = w.list.main().name();
    let change = w.remove_phone();
    let head = w.server.apply(&change.to_bytes()).unwrap();
    let list = change.accepted(head).unwrap();
    let restored = w.server.restore(&w.words).unwrap();
    for main in [before, list.main().name()] {
        assert_eq!(restored.main_for(main), list.main_for(main));
    }
    let saved = w.server.to_bytes();
    assert_eq!(
        ServerState::from_own_database(&saved).unwrap().to_bytes(),
        saved
    );
}

#[test]
fn a_machine_follows_consecutive_links_without_private_data() {
    let mut w = World::new();
    let machine = w.list.for_machine();
    assert!(machine.main_key().is_err());
    let first = Change::new(&w.list, &w.owner.signing, Edit::Rotate).unwrap();
    let head = w.server.apply(&first.to_bytes()).unwrap();
    let list = first.accepted(head).unwrap();
    let second = Change::new(&list, &w.owner.signing, Edit::Rotate).unwrap();
    let head = w.server.apply(&second.to_bytes()).unwrap();
    let checked = machine.check_members(w.server.view(0)).unwrap();
    let (machine, reports) = machine.follow(&w.vps, &checked, None, None).unwrap();
    assert_eq!(reports.len(), 2);
    assert_eq!(machine.members().name(), head);
    assert_eq!(machine.present_signer(&w.vps_id), Some(w.vps.id().signer));
    assert!(machine.main_key().is_err());
}

#[test]
fn a_removed_good_device_can_reset_with_its_own_history() {
    let mut w = World::new();
    let previous = w.list.main().name();
    let remove = Change::new(
        &w.list,
        &w.phone.signing,
        Edit::Remove {
            signers: &[w.owner.id().signer, w.tablet.id().signer],
            words: Some(&RecoveryKey::random()),
        },
    )
    .unwrap();
    w.server.apply(&remove.to_bytes()).unwrap();
    let checked = w.list.check_members(w.server.view(0)).unwrap();
    assert!(matches!(
        w.list.follow(&w.owner, &checked, None, None),
        Err(Refused::Removed)
    ));
    let (new, member) = person("new owner");
    let reset = w.list.start_again(member, &new.signing, &w.words).unwrap();
    let server = ServerState::start(&reset.to_bytes()).unwrap();
    let list = reset.accepted(server.head().name()).unwrap();
    assert!(list.main_for(previous).is_some());
    assert_eq!(list.members().devices().len(), 1);
    assert!(list.check_members(w.server.view(0)).is_err());
}

#[test]
fn words_setter_leaves_only_with_new_words() {
    let w = World::new();
    assert!(matches!(
        Change::new(
            &w.list,
            &w.phone.signing,
            Edit::Remove {
                signers: &[w.owner.id().signer],
                words: None
            }
        ),
        Err(CannotLock::WordsNeeded)
    ));
}

#[test]
fn a_checked_chain_attributes_each_change_to_its_signer() {
    let mut w = World::new();
    let words = RecoveryKey::random();
    let first = Change::new(&w.list, &w.phone.signing, Edit::Words(&words)).unwrap();
    let head = w.server.apply(&first.to_bytes()).unwrap();
    let list = first.accepted(head).unwrap();
    let second = Change::new(
        &list,
        &w.owner.signing,
        Edit::Add(Kind::Device, person("watch").1),
    )
    .unwrap();
    w.server.apply(&second.to_bytes()).unwrap();
    let checked = w.list.check_members(w.server.view(0)).unwrap();
    let (_, reports) = w
        .list
        .follow(
            &w.tablet,
            &checked,
            w.server.letter_for(w.tablet.id().signer),
            Some(w.server.copy()),
        )
        .unwrap();
    assert_eq!(reports[0].by, w.phone.id().signer);
    assert!(reports[0].new_words);
    assert_eq!(reports[1].by, w.owner.id().signer);
    assert!(!reports[1].new_words);
    assert_eq!(reports[1].added[0].name.as_str(), "watch");
}

#[test]
fn a_repair_keeps_the_key_on_a_device_that_got_it() {
    let mut w = World::new();
    let first = Change::new(&w.list, &w.tablet.signing, Edit::Rotate).unwrap();
    let head = w.server.apply(&first.to_bytes()).unwrap();
    let tablet = first.accepted(head).unwrap();
    let missed = tablet.main().name();
    let checked = w.list.check_members(w.server.view(0)).unwrap();
    let (owner, _) = w.list.follow(&w.owner, &checked, None, None).unwrap();
    let repair = Change::new(&owner, &w.owner.signing, Edit::Refresh).unwrap();
    w.server.apply(&repair.to_bytes()).unwrap();
    let checked = tablet.check_members(w.server.view(0)).unwrap();
    let (tablet, _) = tablet
        .follow(
            &w.tablet,
            &checked,
            w.server.letter_for(w.tablet.id().signer),
            Some(w.server.copy()),
        )
        .unwrap();
    assert!(tablet.main_for(missed).is_some());
    let refresh = Change::new(&tablet, &w.tablet.signing, Edit::Refresh).unwrap();
    w.server.apply(&refresh.to_bytes()).unwrap();
    let checked = owner.check_members(w.server.view(0)).unwrap();
    let (owner, _) = owner
        .follow(
            &w.owner,
            &checked,
            w.server.letter_for(w.owner.id().signer),
            Some(w.server.copy()),
        )
        .unwrap();
    assert!(owner.main_for(missed).is_some());
}

#[test]
fn a_removed_identity_cannot_rejoin_using_its_old_keys() {
    let mut w = World::new();
    let change = w.remove_phone();
    let head = w.server.apply(&change.to_bytes()).unwrap();
    let list = change.accepted(head).unwrap();
    let mut other = person("other").1;
    other.device = w.phone.id();
    assert!(Change::new(&list, &w.owner.signing, Edit::Add(Kind::Device, other)).is_err());
}

#[test]
fn a_rollback_and_a_branch_are_reported_differently() {
    let mut w = World::new();
    let before = w.server.clone();
    let mut branch = before.clone();
    let side = Change::new(&w.list, &w.tablet.signing, Edit::Rotate).unwrap();
    branch.apply(&side.to_bytes()).unwrap();
    let change = w.remove_phone();
    let head = w.server.apply(&change.to_bytes()).unwrap();
    let list = change.accepted(head).unwrap();
    assert_eq!(list.check_members(before.view(0)), Err(Refused::Older));
    assert_eq!(
        list.check_members(branch.view(0)),
        Err(Refused::OtherMembers)
    );
}

impl World {
    fn install(&mut self, change: Change) {
        let head = self.server.apply(&change.to_bytes()).unwrap();
        self.list = change.accepted(head).unwrap();
    }

    fn announce(&mut self, edit: Edit<'_>) {
        self.install(Change::new(&self.list, &self.owner.signing, edit).unwrap());
    }

    fn check(&self, list: &DeviceList) -> essorun_core::members::CheckedMembers {
        list.check_members(self.server.view(list.number())).unwrap()
    }

    fn sync(&self, list: &DeviceList, who: &DeviceKeys) -> DeviceList {
        let signer = who.id().signer;
        list.follow(
            who,
            &self.check(list),
            self.server.letter_for(signer),
            Some(self.server.copy()),
        )
        .unwrap()
        .0
    }

    fn command(&self, from: &DeviceKeys) -> Command {
        Command {
            id: Id::random(),
            from: from.id().signer,
            to: self.vps_id.clone(),
            sent: Moment(1_800_000_000_000),
            request: Request::Status,
        }
    }
}

#[test]
fn f02_f15_admission_is_read_only_for_one_head_and_survives_saving() {
    let mut w = World::new();
    let (keys, who) = person("guest");
    let change = w.remove_phone();
    let checked = w.check(&w.list);
    let grant = checked
        .with_words(&w.words, &who.id, keys.id().signer)
        .unwrap();
    w.server.let_in(&grant).unwrap();
    assert_eq!(
        w.server.role(&keys.id().signer),
        Some(Role::Recovered(&who.id))
    );
    assert_eq!(w.check(&w.list).admission.unwrap().id, who.id);
    assert!(matches!(
        Change::new(&w.list, &keys.signing, Edit::Rotate),
        Err(CannotLock::OtherSigner)
    ));
    w.server = ServerState::from_own_database(&w.server.to_bytes()).unwrap();
    assert_eq!(
        w.server.role(&keys.id().signer),
        Some(Role::Recovered(&who.id))
    );
    assert_eq!(change.crash_status(&w.check(&w.list)), CrashStatus::Pending);
    w.install(change);
    assert_eq!(w.server.role(&keys.id().signer), None);
    assert_eq!(w.server.let_in(&grant), Err(Refused::OtherMembers));
}

#[test]
fn f04_h11_mixed_letters_do_not_change_membership_or_prevent_repair() {
    let mut w = World::new();
    let branch = Change::new(&w.list, &w.tablet.signing, Edit::Rotate).unwrap();
    let mut other = w.server.clone();
    other.apply(&branch.to_bytes()).unwrap();
    w.install(w.remove_phone());
    let saved = w.server.to_bytes();
    let receiver = w.tablet.id().signer;
    let mixed = other.letter_for(receiver).unwrap();
    let (next, reports) = w
        .list
        .follow(
            &w.tablet,
            &w.check(&w.list),
            Some(mixed),
            Some(w.server.copy()),
        )
        .unwrap();
    assert_eq!(reports[0].bad_part_by, Some(w.owner.id().signer));
    assert!(next.main_key().is_err());
    let repair = Change::new(&next, &w.tablet.signing, Edit::Refresh).unwrap();
    w.install(repair);
    assert_ne!(saved, w.server.to_bytes());
    assert!(w.server.restore(&w.words).is_ok());
}

#[test]
fn f06_h01_confirmations_distinguish_branches_and_rollbacks() {
    let mut w = World::new();
    let old = w.list.for_machine();
    let side = Change::new(&w.list, &w.tablet.signing, Edit::Rotate).unwrap();
    let mut branch = w.server.clone();
    let branch_head = branch.apply(&side.to_bytes()).unwrap();
    let side = side.accepted(branch_head).unwrap().for_machine();
    w.install(w.remove_phone());
    let direct = w.list.for_machine();
    for (who, agreement) in [
        (&direct, Agreement::Same),
        (&old, Agreement::Behind),
        (&side, Agreement::Different),
    ] {
        let proof = who.confirm(&w.vps_id, &w.vps.signing);
        assert_eq!(
            w.list.check_confirmation(&proof),
            Ok((w.vps_id.clone(), agreement))
        );
    }
    let proof = direct.confirm(&w.vps_id, &w.vps.signing);
    assert_eq!(
        old.check_confirmation(&proof),
        Ok((w.vps_id.clone(), Agreement::Ahead))
    );
    assert_eq!(
        w.list
            .check_confirmation(&direct.confirm(&w.vps_id, &w.phone.signing)),
        Err(Refused::BadSignature)
    );
}

#[test]
fn f08_old_keys_survive_round_trip_and_recovery() {
    let mut w = World::new();
    let main = w.list.main().name();
    w.announce(Edit::Rotate);
    let saved = w.list.to_secret_bytes();
    let restored = DeviceList::from_own_database(&saved).unwrap();
    assert_eq!(restored.to_secret_bytes(), saved);
    assert_eq!(
        restored.main_for(main),
        w.server.restore(&w.words).unwrap().main_for(main)
    );
    assert!(restored.main_for(main).is_some());
}

#[test]
fn f09_h03_replacement_order_and_history_survive_a_reset_and_pairing() {
    let mut w = World::new();
    let id = w.vps_id.clone();
    let old = w.vps.id().signer;
    let saved = w.list.for_machine();
    let session = Id::random();
    let (key, first) =
        SessionEnvelope::new_key(&saved, &session, &id, &w.vps.signing, KeyFor::New).unwrap();
    let place = Context {
        session: session.clone(),
        number: 0,
        kind: Content::Entry,
    };
    let entry =
        SealedEntry::lock(&place, b"old history", &key, &saved.main(), &w.vps.signing).unwrap();
    let (new_keys, mut replacement) = person("replacement");
    replacement.id = id.clone();
    assert!(
        Change::new(
            &w.list,
            &w.owner.signing,
            Edit::Add(Kind::Machine, replacement.clone())
        )
        .is_err()
    );
    w.announce(Edit::Remove {
        signers: &[old],
        words: None,
    });
    w.announce(Edit::Add(Kind::Machine, replacement));
    assert_eq!(
        w.list.history_signers(&id).collect::<Vec<_>>(),
        [old, new_keys.id().signer]
    );
    let restored = w.server.restore(&w.words).unwrap();
    let (fresh, good) = person("fresh");
    let first_again = restored
        .start_again(good, &fresh.signing, &w.words)
        .unwrap();
    let mut server = ServerState::start(&first_again.to_bytes()).unwrap();
    let list = first_again.accepted(server.head().name()).unwrap();
    let (guest, known) = person("guest");
    let offer = Offer {
        id: known.id.clone(),
        device: guest.id(),
        kind: Kind::Device,
        name: known.name.clone(),
    };
    let added = Change::new(&list, &fresh.signing, Edit::Add(Kind::Device, known)).unwrap();
    let new_head = server.apply(&added.to_bytes()).unwrap();
    let list = added.accepted(new_head).unwrap();
    let code = PairingCode::random();
    let welcome = Welcome::lock(&fresh.id().signer, &list, &code, &offer).unwrap();
    let paired = Welcome::open(&code, &offer, &guest.lock, &welcome)
        .unwrap()
        .user_agreed()
        .list;
    let keys = SessionKeys::new(&paired, &id, &session, &[first]).unwrap();
    assert!(keys.from_removed_machine());
    assert_eq!(
        keys.open_entry(&entry, 0, &mut None),
        Ok(b"old history".to_vec())
    );
}

#[test]
fn f12_names_and_role_collisions_are_rejected() {
    let w = World::new();
    let mut known = person("bad").1;
    known.device = w.words.public();
    assert!(Change::new(&w.list, &w.owner.signing, Edit::Add(Kind::Device, known)).is_err());
    for name in ["a\u{115f}", "a\u{200d}", "a\u{1bca0}", "a  b", "\u{1b}a"] {
        assert!(Name::new(name).is_err());
    }
}

#[test]
fn f13_and_19_a_session_never_goes_back_to_a_former_signer() {
    let mut w = World::new();
    let id = w.vps_id.clone();
    let old_machine = w.list.for_machine();
    let session = Id::random();
    let (_, first) =
        SessionEnvelope::new_key(&old_machine, &session, &id, &w.vps.signing, KeyFor::New).unwrap();
    let (replacement, mut known) = person("replacement");
    known.id = id.clone();
    w.announce(Edit::Remove {
        signers: &[w.vps.id().signer],
        words: None,
    });
    assert!(
        SessionEnvelope::new_key(
            &w.list.for_machine(),
            &session,
            &id,
            &w.vps.signing,
            KeyFor::New
        )
        .is_err()
    );
    w.announce(Edit::Add(Kind::Machine, known));
    let (key, next) = SessionEnvelope::new_key(
        &w.list.for_machine(),
        &session,
        &id,
        &replacement.signing,
        KeyFor::Continue {
            last: &first,
            first_entry: 1,
        },
    )
    .unwrap();
    let place = Context {
        session: session.clone(),
        number: 1,
        kind: Content::Entry,
    };
    let good =
        SealedEntry::lock(&place, b"new", &key, &w.list.main(), &replacement.signing).unwrap();
    let keys = SessionKeys::new(&w.list, &id, &session, &[first, next]).unwrap();
    assert_eq!(keys.open_entry(&good, 1, &mut None), Ok(b"new".to_vec()));
}

#[test]
fn f16_h17_restart_commands_follow_the_installed_head_and_replies_use_it() {
    let mut w = World::new();
    let saved = w.list.for_machine().to_secret_bytes();
    let mut old = DeviceList::from_own_database(&saved).unwrap();
    let phone = w.command(&w.phone);
    let wire = phone.lock(&w.phone.signing, &w.list).unwrap();
    let mut seen = SeenInMemory::default();
    assert_eq!(
        wire.open(&w.vps, &w.vps_id, &old, phone.sent, &mut seen),
        Ok(phone.clone())
    );
    assert!(matches!(
        wire.open(&w.vps, &w.vps_id, &old, phone.sent, &mut seen),
        Err(Refused::Repeated(_))
    ));
    w.install(w.remove_phone());
    let command = w.command(&w.owner);
    let new = command.lock(&w.owner.signing, &w.list).unwrap();
    assert!(matches!(
        new.open(&w.vps, &w.vps_id, &old, command.sent, &mut seen),
        Err(Refused::OtherList(..))
    ));
    old = w.sync(&old, &w.vps);
    assert_eq!(
        wire.open(&w.vps, &w.vps_id, &old, phone.sent, &mut seen),
        Err(Refused::UnknownDevice)
    );
    assert!(matches!(
        new.open(&w.vps, &w.vps_id, &old, command.sent, &mut seen),
        Err(Refused::Repeated(_))
    ));
    let command = w.command(&w.owner);
    let new = command.lock(&w.owner.signing, &w.list).unwrap();
    assert_eq!(
        new.open(&w.vps, &w.vps_id, &old, command.sent, &mut seen),
        Ok(command.clone())
    );
    let answer = Answer {
        command: command.id.clone(),
        reply: Reply::Done,
    };
    assert_eq!(
        answer.lock(&w.vps.signing, &old, w.phone.id().signer),
        Err(CannotLock::NotInList)
    );
    let wire = answer
        .lock(&w.vps.signing, &old, w.owner.id().signer)
        .unwrap();
    assert_eq!(
        wire.open(&w.owner.lock, &w.list, &w.vps_id, &command.id),
        Ok(answer)
    );
}

#[test]
fn h02_a_reset_keeps_old_session_keys_but_refuses_the_old_chain() {
    let mut w = World::new();
    let session = Id::random();
    let old_head = w.list.for_machine();
    let (key, env) =
        SessionEnvelope::new_key(&old_head, &session, &w.vps_id, &w.vps.signing, KeyFor::New)
            .unwrap();
    let place = Context {
        session: session.clone(),
        number: 0,
        kind: Content::Entry,
    };
    let entry =
        SealedEntry::lock(&place, b"before", &key, &old_head.main(), &w.vps.signing).unwrap();
    w.install(w.remove_phone());
    let (new, known) = person("new");
    let reset = w.list.start_again(known, &new.signing, &w.words).unwrap();
    let server = ServerState::start(&reset.to_bytes()).unwrap();
    let list = reset.accepted(server.head().name()).unwrap();
    assert_eq!(
        list.check_members(w.server.view(0)),
        Err(Refused::OtherMembers)
    );
    let keys = SessionKeys::new(&list, &w.vps_id, &session, &[env]).unwrap();
    assert!(keys.from_removed_machine());
    assert_eq!(
        keys.open_entry(&entry, 0, &mut None),
        Ok(b"before".to_vec())
    );
}

#[test]
fn h04_rotating_words_also_rotates_main_and_ends_the_old_admission() {
    let mut w = World::new();
    let (keys, who) = person("guest");
    let grant = w
        .check(&w.list)
        .with_words(&w.words, &who.id, keys.id().signer)
        .unwrap();
    w.server.let_in(&grant).unwrap();
    let first = w.list.main();
    let words = RecoveryKey::random();
    w.announce(Edit::Words(&words));
    assert_eq!(w.list.main().epoch, first.epoch + 1);
    assert!(w.server.restore(&w.words).is_err());
    assert!(w.server.restore(&words).is_ok());
    assert!(w.server.let_in(&grant).is_err());
}

#[test]
fn h05_h13_h14_pairing_requires_the_current_identity_and_hides_private_names() {
    let w = World::new();
    let machine = w.list.members().machines().first().unwrap();
    let offer = Offer {
        id: machine.id.clone(),
        device: w.vps.id(),
        kind: Kind::Machine,
        name: Name::new("vps").unwrap(),
    };
    let code = PairingCode::random();
    let wire = offer.lock(&code).unwrap();
    let candidate = Offer::open(&code, Kind::Machine, &wire).unwrap();
    assert_eq!(candidate.words(), offer.words());
    let confirmed = candidate.user_agreed();
    let welcome = Welcome::lock(&w.owner.id().signer, &w.list, &code, &confirmed).unwrap();
    let accepted = Welcome::open(&code, &offer, &w.vps.lock, &welcome)
        .unwrap()
        .user_agreed()
        .list;
    assert!(accepted.main_key().is_err());
    for member in accepted.members().devices() {
        assert_eq!(accepted.name_of(member).as_str(), member.id.short());
    }
    let mut other = offer.clone();
    other.device.receiver = w.phone.id().receiver;
    assert_ne!(other.words(), offer.words());
    assert!(Welcome::lock(&w.owner.id().signer, &w.list, &code, &other).is_err());
    assert!(Welcome::open(&code, &other, &w.vps.lock, &welcome).is_err());
}

#[test]
fn h07_a_saved_number_requires_the_right_daemon_and_place() {
    let w = World::new();
    let session = Id::random();
    let (key, _) = SessionEnvelope::new_key(
        &w.list.for_machine(),
        &session,
        &w.vps_id,
        &w.vps.signing,
        KeyFor::New,
    )
    .unwrap();
    let place = Context {
        session: session.clone(),
        number: 31,
        kind: Content::Entry,
    };
    let entry = SealedEntry::lock(&place, b"hello", &key, &w.list.main(), &w.vps.signing).unwrap();
    assert_eq!(
        entry.own_number(&w.vps.id().signer, &session, Content::Entry),
        Ok(31)
    );
    assert_eq!(
        entry.own_number(&w.phone.id().signer, &session, Content::Entry),
        Err(Refused::BadSignature)
    );
    assert_eq!(
        entry.own_number(&w.vps.id().signer, &session, Content::Info),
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
fn h10_h12_only_a_current_device_can_change_a_live_head() {
    let w = World::new();
    for signing in [
        &w.vps.signing,
        &w.words.signing(),
        &DeviceKeys::random().signing,
    ] {
        assert!(Change::new(&w.list, signing, Edit::Rotate).is_err());
    }
    let rotate = Change::new(&w.list, &w.owner.signing, Edit::Rotate).unwrap();
    assert!(ServerState::start(&rotate.to_bytes()).is_err());
    assert!(
        ServerState::from_own_database(&w.server.to_bytes())
            .unwrap()
            .restore(&w.words)
            .is_ok()
    );
}

#[test]
fn h15_h16_invalid_and_oversized_membership_messages_are_refused() {
    let w = World::new();
    let change = w.remove_phone();
    let bytes = change.members().to_bytes();
    for at in 0..bytes.len() {
        let mut bad = bytes.to_vec();
        bad[at] ^= 1;
        assert!(
            w.list
                .check_members(ServerView::new(&[], &bad, None))
                .is_err()
        );
    }
    let oversized = vec![1; 17 * 1024 * 1024];
    assert!(
        w.list
            .check_members(ServerView::new(&[], &oversized, None))
            .is_err()
    );
}

#[test]
fn f07_same_text_keeps_its_seen_value_across_a_second_key() {
    let mut w = World::new();
    let machine = w.list.for_machine();
    let session = Id::random();
    let (key, first) =
        SessionEnvelope::new_key(&machine, &session, &w.vps_id, &w.vps.signing, KeyFor::New)
            .unwrap();
    let place = Context {
        session: session.clone(),
        number: 5,
        kind: Content::Entry,
    };
    let entry = SealedEntry::lock(&place, b"same", &key, &machine.main(), &w.vps.signing).unwrap();
    w.install(w.remove_phone());
    let mut seen = None;
    let initial =
        SessionKeys::new(&w.list, &w.vps_id, &session, std::slice::from_ref(&first)).unwrap();
    assert_eq!(
        initial.open_entry(&entry, 5, &mut seen),
        Ok(b"same".to_vec())
    );
    let (next_key, next) = SessionEnvelope::new_key(
        &w.list.for_machine(),
        &session,
        &w.vps_id,
        &w.vps.signing,
        KeyFor::Continue {
            last: &first,
            first_entry: 5,
        },
    )
    .unwrap();
    let both = SessionKeys::new(&w.list, &w.vps_id, &session, &[first, next]).unwrap();
    let new =
        |text| SealedEntry::lock(&place, text, &next_key, &w.list.main(), &w.vps.signing).unwrap();
    assert_eq!(
        both.open_entry(&new(b"same"), 5, &mut seen),
        Ok(b"same".to_vec())
    );
    assert_eq!(
        both.open_entry(&new(b"other"), 5, &mut seen),
        Err(Refused::EntryConflict(5))
    );
}
