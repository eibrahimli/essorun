//! Faults of the pull requests that a review found. A test with "FAULT" in its
//! comment fails until the fault is repaired.

mod common;

use common::{folder, sh};
use essorun_workspace::{Project, PullRequest};

/// Git's own manual shows how to shorten an address, such as `gh:owner/name`.
///
/// FAULT: the address goes to `gh` as the user wrote it. So the job is accepted, and
/// every night it fails with "gh is not signed in".
#[tokio::test]
async fn a_short_address_leads_to_the_right_repository() {
    let (_temp, folder) = folder();
    sh(
        &folder,
        "git init -q -b main . && git config user.name Ada && git config user.email a@example.org &&
         git commit -q --allow-empty -m first && git remote add origin gh:ada/my-app &&
         git config url.https://github.com/.insteadOf gh:",
    );
    let project = Project::open(&folder, None, &[]).await.unwrap();
    let remote = project.remote().await.unwrap().unwrap();
    let request = PullRequest::new(&remote.address, "a", &remote.main_branch).await;
    let request = format!("{request:?}");
    assert!(request.contains("\"github.com/ada/my-app\""), "{request}");
}
