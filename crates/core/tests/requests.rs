//! A daemon never carries out only a part of a request.

use essorun_core::api::Request;

const JOB: &str = r#"{"add-job":{"id":"0123456789abcdef","name":"a","project":"b","agent":"codex","message":"c","schedule":{"repeat":{"daily":{"time":"07:15"}},"zone":"Europe/Berlin"},"result":"commit","check":true}}"#;

/// A newer device sends something that an older daemon does not know.
#[test]
fn a_request_is_never_understood_only_in_part() {
    for newer in [
        r#"{"delete":{"session":"0123456789abcdef","anyway":true,"keep-branch":true}}"#,
        r#"{"start":{"id":"0123456789abcdef","project":"a","agent":"codex","message":"b","ask":true}}"#,
        r#"{"add-project":{"name":"a","folder":"/a","main_branch":null,"setup":null,"check":null,"hidden":true}}"#,
        r#"{"sessions":{"archived":false,"machine":"b"}}"#,
        r#"{"fly":{}}"#,
    ] {
        let read = serde_json::from_str::<Request>(newer);
        assert!(read.is_err(), "the daemon runs {read:?}");
    }
    // A job in every part of which there could be something new.
    for (old, new) in [
        (r#""check":true"#, r#""check":true,"longest":5"#),
        (r#""zone":"#, r#""except":"holidays","zone":"#),
        (
            r#""time":"07:15""#,
            r#""time":"07:15","until":"2027-01-01""#,
        ),
    ] {
        let newer = JOB.replacen(old, new, 1);
        assert_ne!(newer, JOB);
        let read = serde_json::from_str::<Request>(&newer);
        assert!(read.is_err(), "the daemon runs {read:?}");
    }
    for good in [
        r#"{"delete":{"session":"0123456789abcdef","anyway":true}}"#,
        r#"{"start":{"id":"0123456789abcdef","project":"a","agent":"codex","message":"b"}}"#,
        r#"{"add-project":{"name":"a","folder":"/a","main_branch":null,"setup":null,"check":null}}"#,
        r#""status""#,
        JOB,
    ] {
        let read = serde_json::from_str::<Request>(good);
        assert!(read.is_ok(), "{read:?}");
    }
}
