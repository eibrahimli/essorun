//! Hides whole server keys in errors that can repeat user input.

use essorun_core::pairing::PairingCode;

/// Replace each word containing a whole key. A slash or equals sign can
/// separate a key from the endpoint or option that it came with.
pub fn hide(text: &str) -> Option<String> {
    let mut shown = None;
    let mut end = 0;
    for word in text.split_whitespace() {
        if !word
            .split(|letter: char| !letter.is_alphanumeric() && letter != '-')
            .any(|run| is_key(run.trim_start_matches('-')))
        {
            continue;
        }
        let start = word.as_ptr() as usize - text.as_ptr() as usize;
        let shown = shown.get_or_insert_with(|| String::with_capacity(text.len()));
        shown.push_str(&text[end..start]);
        shown.push_str("...");
        end = start + word.len();
    }
    shown.map(|mut shown| {
        shown.push_str(&text[end..]);
        shown
    })
}

fn is_key(run: &str) -> bool {
    let grouped = run.contains('-');
    if !grouped && run.bytes().all(|letter| letter.is_ascii_hexdigit()) {
        return false;
    }
    let letters = run.bytes().filter(|&letter| letter != b'-');
    if !(27..=29).contains(&letters.clone().count())
        || !letters.clone().any(|letter| letter.is_ascii_digit())
        || !letters.clone().all(|letter| {
            let letter = letter.to_ascii_lowercase();
            letter.is_ascii_alphanumeric()
                && letter != b'u'
                && (!grouped || !b"ilo".contains(&letter))
        })
    {
        return false;
    }
    if grouped {
        let groups = run.split('-');
        if groups.clone().count() != 7
            || !groups.clone().all(|group| (3..=5).contains(&group.len()))
            || groups.filter(|group| group.len() != 4).count() > 1
        {
            return false;
        }
    }
    PairingCode::from_text(run).is_err()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_words_in_errors_stay_whole() {
        for word in [
            "test-2026-next-base",
            "http://localhost:3000/test/app",
            "https://git.example:8443/team/app.git",
            "git@github.com:org/2026-data-sync.git",
            "feature/2026-data-sync",
            "/tmp/example/日報-2026-data-sync",
            "missing-2026-data-sync.invalid:7443",
            "602fcc5a-fb83-4d4a-9b01-549e9a828304",
            "c431b46be8169bca334259a2da158271639fb286",
            "0123456789abcdef",
            "c431b46be8169bca334259a2da1",
            "C431B46BE8169BCA334259A2DA15",
            "c431b46be8169bca334259a2da158",
            "2026-03-20",
            "relay.example:443/0w3g",
        ] {
            assert_eq!(hide(word), None, "{word}");
        }
        let pairing = PairingCode::random().to_secret_text();
        assert_eq!(hide(&pairing), None);
        assert_eq!(hide(&pairing.replace('-', "")), None);
    }

    #[test]
    fn a_whole_key_is_hidden_in_either_spelling() {
        let key = "04hm-asw9-nf6y-y3ry-5my4-ppk9-f1kf";
        let compact = "04HMasw9nf6yy3ry5my4ppk9f1kf";
        for word in [
            key,
            compact,
            &format!("--server=relay.example:443/{key}/{compact}"),
        ] {
            assert_eq!(
                hide(&format!("extra '{word}' here")).as_deref(),
                Some("extra ... here")
            );
        }
    }
}
