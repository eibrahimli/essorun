use essorun_core::{
    Refused,
    envelope::SessionEnvelope,
    id::Id,
    keys::{MainKey, SessionKey, SigningKey},
};

fn fixture() -> (SigningKey, Id, Id, MainKey) {
    let mut saved = vec![1];
    saved.extend(1u64.to_be_bytes());
    saved.extend([42; 32]);
    (
        SigningKey::random(),
        Id::random(),
        Id::random(),
        MainKey::from_secret_bytes(&saved).unwrap(),
    )
}

#[test]
fn f07_two_successors_of_the_same_key_are_reported() {
    let (signing, machine, session, main) = fixture();
    let make = |number, before| {
        let key = SessionKey::random(&main.public());
        SessionEnvelope::lock_after(&key, &session, &machine, &signing, number, before).unwrap()
    };
    let first = make(0, None);
    let a = make(5, Some(first.key));
    let b = make(7, Some(first.key));
    let fork = Some(first.key);
    let envelopes = [a, first, b];
    assert_eq!(
        SessionEnvelope::key_at(&envelopes, &session, &machine, &[signing.signer()], 4),
        Ok(&envelopes[1])
    );
    assert_eq!(
        SessionEnvelope::key_at(&envelopes, &session, &machine, &[signing.signer()], 5),
        Err(Refused::TwoKeys(fork))
    );
}

#[test]
fn f07b_entries_follow_the_signed_boundary_and_parent() {
    let (signing, machine, session, main) = fixture();
    let make = |number, before| {
        let key = SessionKey::random(&main.public());
        SessionEnvelope::lock_after(&key, &session, &machine, &signing, number, before).unwrap()
    };
    let first = make(0, None);
    let next = make(5, Some(first.key));
    let last = make(10, Some(next.key));
    let expected = [first.key, next.key, last.key];
    let reread = SessionEnvelope::from_bytes(&last.to_bytes()).unwrap();
    let envelopes = [last, first, next, reread];
    let at = |number| {
        SessionEnvelope::key_at(&envelopes, &session, &machine, &[signing.signer()], number)
            .map(|envelope| envelope.key)
    };
    assert_eq!(at(4), Ok(expected[0]));
    assert_eq!(at(5), Ok(expected[1]));
    assert_eq!(at(15), Ok(expected[2]));
    assert_eq!(
        SessionEnvelope::key_at(&envelopes[..2], &session, &machine, &[signing.signer()], 15),
        Err(Refused::KeyMissing)
    );
}
