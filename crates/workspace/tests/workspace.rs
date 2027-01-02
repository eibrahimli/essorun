//! Making, committing and removing workspaces, with real Git projects. Every
//! trap of an agent is first shown to open without our protection.

mod common;

use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    time::Duration,
};

use common::{again, folder, plain, quoted, runs, sh};
use essorun_workspace::{Error, Project, PullRequest, Remote, Source, Unmerged, Workspace};
use tempfile::TempDir;

const SETUP: &str = r#"
    git init -q -b main . && git config user.name Ada && git config user.email ada@example.org &&
    printf '.env\ndata/\n' > .gitignore && echo one > file && mkdir sub && echo two > sub/file &&
    echo rules > CLAUDE.md && ln -s CLAUDE.md AGENTS.md &&
    git add -A && git commit -q -m first &&
    printf 'gold\n' > .env && chmod 600 .env &&
    mkdir -p data/deep && echo x > data/deep/x && ln -s deep/x data/link && chmod 750 data/deep/x"#;

const SUBMODULES: [&str; 2] = ["vendor/deep/library", "vendor/space here"];

#[cfg(debug_assertions)]
#[tokio::test]
async fn setup_output_alone_makes_no_commit() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        sh(&workspace.folder, "echo x > setup-report.txt");
        project.begin_work(&workspace, true).await.unwrap();
        assert!(!project.end_work(&workspace).await.unwrap());
        assert_eq!(project.commit(&workspace, "work").await.unwrap(), None);
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn ignored_setup_files_stay_out_when_the_agent_changes_gitignore() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(folder, "mkdir data; echo setup > data/from-setup");
        project.begin_work(&workspace, true).await.unwrap();
        sh(folder, "echo .env > .gitignore");
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only HEAD {commit}")),
            ".gitignore"
        );
        assert_eq!(
            project
                .left_out(&workspace, &commit)
                .await
                .unwrap()
                .by_commands,
            [PathBuf::from("data/from-setup")]
        );
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn revealing_an_ignored_folder_keeps_only_the_agents_files() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[".env"]).await;
        let folder = &workspace.folder;
        sh(
            folder,
            "mkdir -p data/old; echo setup > data/old/moved; echo setup > data/moved;
             echo setup > data/edited; echo setup > data/untouched;
             dd if=/dev/zero of=data/large bs=1 count=0 seek=104857601 2>/dev/null",
        );
        let edited = fs::File::options()
            .write(true)
            .open(folder.join("data/edited"))
            .unwrap();
        let time = edited.metadata().unwrap().modified().unwrap();
        project.begin_work(&workspace, true).await.unwrap();
        sh(
            folder,
            "mv data/old data/renamed; mv data/moved ./moved;
             echo agent > data/added; echo agent > data/edited;
             echo agent > .env; : > .gitignore",
        );
        edited.set_modified(time).unwrap();
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only HEAD {commit}")),
            ".gitignore\ndata/added\ndata/edited\ndata/renamed/moved\nmoved"
        );
        assert_eq!(
            project
                .left_out(&workspace, &commit)
                .await
                .unwrap()
                .by_commands,
            [PathBuf::from("data/large"), PathBuf::from("data/untouched")]
        );
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn revealing_ignored_files_after_a_check_keeps_the_agents_work() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(
            folder,
            "mkdir data; echo agent > data/early; echo agent > data/overwritten;
             echo agent > good",
        );
        assert!(project.end_work(&workspace).await.unwrap());
        sh(
            folder,
            "echo check > data/from-check; echo check > data/overwritten",
        );
        project.begin_work(&workspace, false).await.unwrap();
        assert!(project.end_work(&workspace).await.unwrap());
        project.begin_work(&workspace, false).await.unwrap();
        sh(folder, "echo agent > data/late; echo .env > .gitignore");
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only HEAD {commit}")),
            ".gitignore\ndata/early\ndata/late\ngood"
        );
        assert_eq!(
            project
                .left_out(&workspace, &commit)
                .await
                .unwrap()
                .by_commands,
            [
                PathBuf::from("data/from-check"),
                PathBuf::from("data/overwritten")
            ]
        );
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn a_commit_without_setup_or_check_needs_no_saved_picture() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        project.begin_work(&workspace, false).await.unwrap();
        sh(
            folder,
            "mkdir data; echo agent > data/new; echo .env > .gitignore",
        );
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only HEAD {commit}")),
            ".gitignore\ndata/new"
        );
        let private = sh(folder, "git rev-parse --absolute-git-dir");
        assert!(!Path::new(&private).join("essorun-run-state").exists());
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn saving_a_picture_keeps_a_racy_setup_change_visible() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        sample.git(
            "git config core.trustctime false; git config core.checkStat minimal;
             echo 'version 1' > lock; git add lock; git commit -qm lock",
        );
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        racy_edit(folder);
        assert_eq!(
            sh(folder, "git --no-optional-locks status --short"),
            " M lock"
        );
        assert_eq!(project.changed_files(&workspace, false).await.unwrap(), 1);
        project.begin_work(&workspace, true).await.unwrap();
        fs::write(folder.join("note"), "agent work\n").unwrap();
        assert!(project.end_work(&workspace).await.unwrap());
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only HEAD {commit}")),
            "note"
        );
        assert_eq!(
            sh(folder, "git --no-optional-locks status --short"),
            " M lock"
        );
        assert_eq!(project.changed_files(&workspace, false).await.unwrap(), 2);
        assert_eq!(
            project
                .left_out(&workspace, &commit)
                .await
                .unwrap()
                .by_commands,
            [PathBuf::from("lock")],
        );
    })
    .await;
}

#[cfg(debug_assertions)]
fn racy_edit(folder: &Path) {
    // Give the cached file and the index the same tick, then change only
    // the contents. Git must treat the cached stat data as racy.
    sh(
        folder,
        "touch -t 200001010000 lock && git update-index --refresh &&
         touch -r lock \"$(git rev-parse --git-path index)\" &&
         echo 'version 2' > lock && touch -t 200001010000 lock",
    );
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn protecting_submodules_keeps_a_racy_edit_visible_for_the_next_commit() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        add_submodule_entries(&sample.project);
        sample.git(
            "git config core.trustctime false; git config core.checkStat minimal;
             echo 'version 1' > lock; git add lock; git commit -qm lock",
        );
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(
            folder,
            "git update-index --no-skip-worktree 'vendor/space here'",
        );
        racy_edit(folder);
        project.protect_submodules(&workspace).await.unwrap();
        assert_eq!(
            sh(folder, "git ls-files -t -- 'vendor/space here'"),
            "S vendor/space here",
        );
        assert_eq!(
            sh(folder, "git --no-optional-locks status --short"),
            " M lock"
        );
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(sample.git(&format!("show {commit}:lock")), "version 2");
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn reopening_a_workspace_clears_an_orphaned_index_lock() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        let own = sh(folder, "git rev-parse --absolute-git-dir");
        let lock = Path::new(&own).join("index.lock");
        let guard = Path::new(&own).join("essorun-index-lock");
        fs::write(&guard, "Essorun index lock\n").unwrap();
        fs::hard_link(&guard, &lock).unwrap();
        project.protect_submodules(&workspace).await.unwrap();
        assert!(!lock.exists());
        sh(folder, "git update-index --refresh");

        project.begin_work(&workspace, true).await.unwrap();
        fs::write(folder.join("note"), "agent work\n").unwrap();
        assert!(project.end_work(&workspace).await.unwrap());
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(sh(folder, "git diff --cached --name-only"), "");
        assert_eq!(sample.git(&format!("show {commit}:note")), "agent work");
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn check_output_is_left_out_of_the_commit() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        sh(&workspace.folder, "echo agent > good.txt");
        assert!(project.end_work(&workspace).await.unwrap());
        sh(
            &workspace.folder,
            "echo x > check-report.txt; test -e good.txt && echo checked > good.txt",
        );
        assert!(project.end_work(&workspace).await.unwrap());
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only HEAD {commit}")),
            "good.txt"
        );
        assert_eq!(sample.git(&format!("show {commit}:good.txt")), "agent");
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn work_keeps_only_changes_between_commands_and_survives_gc() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[".env"]).await;
        let folder = &workspace.folder;
        sh(
            folder,
            "echo setup > report; echo setup > same; echo setup > file; rm sub/file",
        );
        let setup_blob = sh(folder, "git hash-object report");
        project.begin_work(&workspace, true).await.unwrap();
        sh(
            folder,
            "echo agent >> report; echo setup > same; echo agent > .env; echo agent > good",
        );
        sh(folder, "mkdir -p data; echo hidden > data/ignored; git init -q nested; echo nested > nested/new; touch .profile; chmod 444 .profile");
        project.begin_work(&workspace, true).await.unwrap();
        sample.git("gc --prune=now");
        assert!(project.end_work(&workspace).await.unwrap());
        sh(folder, "echo check > good; echo check > check-report");
        project.begin_work(&workspace, false).await.unwrap();
        sh(
            folder,
            "echo repair > good; echo repair > repaired; ln .env renamed-copy",
        );
        assert!(project.end_work(&workspace).await.unwrap());
        sh(
            folder,
            "echo second-check > good; echo second-check > another-report",
        );
        sample.git("gc --prune=now");
        assert_eq!(sample.git("rev-list --branches --remotes --count"), "1");
        let commit = project
            .commit(&workspace, "work")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only HEAD {commit}")),
            "good\nrepaired\nreport"
        );
        assert_eq!(sample.git(&format!("show {commit}:report")), "setup\nagent");
        assert_eq!(sample.git(&format!("show {commit}:good")), "repair");
        assert!(
            fs::read_to_string(folder.join("good"))
                .unwrap()
                .contains("second-check")
        );
        let private = sh(folder, "git rev-parse --absolute-git-dir");
        assert!(Path::new(&private).join("essorun-run-state").is_file());
        assert!(
            !plain(&sample.project, &format!("git cat-file -e {setup_blob}"))
                .status
                .success()
        );
        project.remove(&workspace, &sample.workspaces()).await.unwrap();
        assert!(!Path::new(&private).exists());
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn run_work_is_applied_to_the_users_commit() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(folder, "echo setup > setup");
        project.begin_work(&workspace, true).await.unwrap();
        let parent = sh(
            folder,
            "mkdir data; echo hand > hand; echo hand > data/hand; git add hand setup; git add -f data/hand; git commit -qm hand; git rev-parse HEAD",
        );
        sh(folder, "rm hand; echo agent > good; echo agent > data/hand");
        assert!(project.end_work(&workspace).await.unwrap());
        let commit = project
            .commit(&workspace, "work")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(sample.git(&format!("rev-parse {commit}^")), parent);
        assert_eq!(
            sample.git(&format!("diff --name-only {parent} {commit}")),
            "data/hand\ngood\nhand"
        );
        assert_eq!(sample.git(&format!("show {commit}:setup")), "setup");
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn run_work_does_not_remove_a_conflicting_file_of_the_parent() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        let parent = sh(
            folder,
            "echo hand > extra; git add extra; git commit -qm hand; git rev-parse HEAD",
        );
        sh(folder, "rm extra");
        project.begin_work(&workspace, true).await.unwrap();
        sh(folder, "mkdir extra; echo agent > extra/good");
        assert!(project.end_work(&workspace).await.unwrap());
        // A later check puts the hand-committed file back. The next round
        // leaves it alone, so there is no evidence that the file was taken back.
        sh(folder, "rm -r extra; echo hand > extra");
        project.begin_work(&workspace, false).await.unwrap();
        assert!(project.end_work(&workspace).await.unwrap());
        let error = project.commit(&workspace, "work").await.unwrap_err();
        assert!(error.to_string().contains("file and a folder"));
        assert_eq!(sh(folder, "git rev-parse HEAD"), parent);
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn command_large_files_are_skipped_but_agent_large_files_are_refused() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let big =
            |name| format!("dd if=/dev/zero of={name} bs=1 count=0 seek=104857601 2>/dev/null");
        let folder = &workspace.folder;
        sh(folder, &big("setup-big"));
        project.begin_work(&workspace, true).await.unwrap();
        sh(folder, "echo agent > good");
        assert!(project.end_work(&workspace).await.unwrap());
        sh(folder, &big("check-big"));
        project.begin_work(&workspace, false).await.unwrap();
        sh(folder, &big("agent-big"));
        let error = project.end_work(&workspace).await.unwrap_err();
        assert!(matches!(error, Error::TooLarge(path) if path == Path::new("agent-big")));
        sh(folder, "rm agent-big; echo agent >> setup-big");
        let error = project.end_work(&workspace).await.unwrap_err();
        assert!(matches!(error, Error::TooLarge(path) if path == Path::new("setup-big")));
        sh(folder, "echo fixed > setup-big");
        assert!(project.end_work(&workspace).await.unwrap());
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only HEAD {commit}")),
            "good\nsetup-big"
        );
        assert_eq!(
            project
                .left_out(&workspace, &commit)
                .await
                .unwrap()
                .by_commands,
            [PathBuf::from("check-big")]
        );
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn job_pictures_keep_the_agents_lfs_content() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let script = sample.folder.join("large.sh");
        fs::write(&script, LARGE).unwrap();
        let filter = quoted(Path::new(&format!("sh {}", quoted(&script))));
        sample.git(&format!("config filter.large.clean {filter}"));
        sample.git("config filter.large.required true");
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(folder, "echo '*.bin filter=large' > .gitattributes");
        project.begin_work(&workspace, true).await.unwrap();
        sh(folder, "echo agent > data.bin");
        assert!(project.end_work(&workspace).await.unwrap());
        let oid = sh(folder, "shasum -a 256 < data.bin | cut -d' ' -f1");
        sh(folder, "echo check > data.bin");
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only HEAD {commit}")),
            "data.bin"
        );
        assert!(
            sample
                .git(&format!("show {commit}:data.bin"))
                .contains(&oid)
        );
        let object = format!(".git/lfs/objects/{}/{}/{oid}", &oid[..2], &oid[2..4]);
        assert_eq!(fs::read(sample.project.join(object)).unwrap(), b"agent\n");
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn what_the_agent_takes_back_after_the_users_commit_is_work_too() {
    essorun_workspace::testing::without_fence(async {
        for has_setup in [false, true] {
            let sample = Sample::in_temp();
            let (project, workspace) = sample.workspace(&[]).await;
            let folder = &workspace.folder;
            if has_setup {
                sh(folder, "echo setup > setup-report");
                project.begin_work(&workspace, true).await.unwrap();
            }
            // The agent works, and the user commits it by hand after a stop.
            sh(
                folder,
                "echo agent > old-name; echo agent > file; git add old-name file; git commit -qm hand",
            );
            // Then the agent renames its new file, and undoes the other change.
            sh(folder, "mv old-name new-name; echo one > file");
            let commit = project.commit(&workspace, "work").await.unwrap();
            assert_eq!(
                sample.git(&format!("diff --name-only HEAD {}", commit.unwrap())),
                "new-name",
                "has_setup: {has_setup}"
            );
        }
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn a_deletion_alone_after_the_users_commit_is_committed() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(
            folder,
            "echo agent > wrong; git add wrong; git commit -qm hand; rm wrong",
        );
        let commit = project.commit(&workspace, "work").await.unwrap();
        assert!(commit.is_some(), "the deletion is in no commit");
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn a_failed_reopen_keeps_hand_repairs_even_after_recovery() {
    essorun_workspace::testing::without_fence(async {
        for recovers in [false, true] {
            let sample = Sample::in_temp();
            let (project, workspace) = sample.workspace(&[]).await;
            let folder = &workspace.folder;
            sh(folder, "echo agent > new");
            assert!(project.end_work(&workspace).await.unwrap());
            sh(folder, "echo check > locked; chmod 000 locked");
            assert!(project.begin_work(&workspace, false).await.is_err());
            sh(folder, "rm locked; echo hand > fixed");
            if recovers {
                let _ = project.begin_work(&workspace, false).await;
            }
            let _ = project.resume_work(&workspace, true).await.unwrap();
            let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
            assert_eq!(
                sample.git(&format!("diff --name-only HEAD {commit}")),
                "fixed\nnew"
            );
        }
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn a_damaged_picture_says_that_the_work_is_still_in_the_workspace() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(folder, "echo agent > good");
        let private = sh(folder, "git rev-parse --absolute-git-dir");
        fs::write(Path::new(&private).join("essorun-run-state"), "broken").unwrap();
        let error = project.commit(&workspace, "work").await.unwrap_err();
        let text = error.to_string();
        assert!(text.contains("saved picture is damaged"), "{text}");
        assert!(text.contains("work is still in the workspace"), "{text}");
        assert_eq!(sh(folder, "cat good"), "agent");
    })
    .await;
}

#[tokio::test]
async fn job_pictures_run_filters_in_the_fence_and_keep_state_read_only() {
    needs_fence!();
    let sample = Sample::alone();
    sample.git("config filter.upper.clean 'sh ./clean.sh'");
    sample.git("config filter.upper.required true");
    let (project, workspace) = sample.workspace(&[]).await;
    let folder = &workspace.folder;
    fs::write(folder.join(".gitattributes"), "*.txt filter=upper\n").unwrap();
    fs::write(
        folder.join("clean.sh"),
        r#"test -f "$GIT_DIR/essorun-run-state" || exit 1
            if (printf test > "$GIT_DIR/essorun-run-state") 2>/dev/null; then exit 1; fi
            tr '[:lower:]' '[:upper:]'"#,
    )
    .unwrap();
    project.begin_work(&workspace, true).await.unwrap();
    sh(folder, "echo agent > good.txt");
    assert!(project.end_work(&workspace).await.unwrap());
    let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
    assert_eq!(sample.git(&format!("show {commit}:good.txt")), "AGENT");
}

fn add_submodule_entries(folder: &Path) -> String {
    let commit = sh(folder, "git rev-parse HEAD");
    for path in SUBMODULES {
        sh(
            folder,
            &format!("git update-index --add --cacheinfo '160000,{commit},{path}'"),
        );
    }
    sh(folder, "git commit -q -m submodules && git rev-parse HEAD")
}

#[tokio::test]
async fn submodule_paths_come_from_the_selected_commit() {
    let folder = tempfile::tempdir().unwrap();
    sh(folder.path(), SETUP);
    let earlier = sh(folder.path(), "git rev-parse HEAD");
    let linked = add_submodule_entries(folder.path());
    let project = Project::open(folder.path(), None, &[]).await.unwrap();
    assert!(project.submodules(&earlier).await.unwrap().is_empty());
    assert_eq!(
        project.submodules(&linked).await.unwrap(),
        SUBMODULES.map(PathBuf::from)
    );
}

#[tokio::test]
async fn a_real_workspace_starts_with_empty_submodule_folders() {
    needs_fence!();
    let sample = Sample::alone();
    let commit = add_submodule_entries(&sample.project);
    let (project, workspace) = sample.workspace(&[]).await;
    assert_eq!(workspace.start, commit);
    let paths = project.submodules(&workspace.start).await.unwrap();
    assert_eq!(paths, SUBMODULES.map(PathBuf::from));
    assert_eq!(
        sh(&workspace.folder, "git ls-files -v -- vendor"),
        "S vendor/deep/library\nS vendor/space here"
    );
    for path in paths {
        assert!(
            fs::read_dir(workspace.folder.join(path))
                .unwrap()
                .next()
                .is_none()
        );
    }
    sh(
        &workspace.folder,
        "rm -r vendor && echo replacement > vendor",
    );
    assert_eq!(project.unmerged(&workspace).await.unwrap().files, 1);
    assert_eq!(project.commit(&workspace, "work").await.unwrap(), None);
}

/// Git does not list what is at the place of a submodule. So Essorun has to see it.
#[cfg(debug_assertions)]
#[tokio::test]
async fn work_at_the_place_of_a_submodule_is_never_lost_without_a_word() {
    const OWN_PROJECT: &str = "git init -q 'vendor/space here'";
    for (work, place) in [
        ("rm -r vendor && echo x > vendor", "vendor"),
        ("rm -r vendor && ln -s sub vendor", "vendor"),
        ("rm -r vendor/deep && echo x > vendor/deep", "vendor/deep"),
        (
            "rmdir 'vendor/space here' && echo x > 'vendor/space here'",
            SUBMODULES[1],
        ),
        (
            "rmdir 'vendor/space here' && ln -s ../sub 'vendor/space here'",
            SUBMODULES[1],
        ),
        (
            "mkdir vendor/deep/library/a && echo x > vendor/deep/library/a/x",
            SUBMODULES[0],
        ),
        (OWN_PROJECT, SUBMODULES[1]),
    ] {
        essorun_workspace::testing::without_fence(async {
            let sample = Sample::in_temp();
            add_submodule_entries(&sample.project);
            let (project, workspace) = sample.workspace(&[]).await;
            let folder = &workspace.folder;
            project.begin_work(&workspace, true).await.unwrap();
            assert_eq!(
                project.unmerged(&workspace).await.unwrap(),
                Unmerged::default()
            );
            sh(folder, work);
            assert_eq!(
                project.unmerged(&workspace).await.unwrap().files,
                1,
                "{work}"
            );
            sh(folder, "echo new > new");
            project.end_work(&workspace).await.unwrap();
            let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
            assert_eq!(
                sample.git(&format!("show --format= --name-only {commit}")),
                "new"
            );
            let left = project.left_out(&workspace, &commit).await.unwrap();
            assert_eq!(left.nested, [PathBuf::from(place)], "{work}");
            assert_eq!(left.by_commands, [] as [PathBuf; 0], "{work}");
            assert_eq!(
                project.unmerged(&workspace).await.unwrap().files,
                1,
                "{work}"
            );
        })
        .await;
    }
}

/// In a sparse checkout, Git takes the marks of the submodules away again. So a
/// workspace with submodules has all files.
#[cfg(debug_assertions)]
#[tokio::test]
async fn plain_git_stays_out_of_submodules_also_in_a_sparse_project() {
    for (setting, works) in [
        ("sparse-checkout set --cone vendor", true),
        ("config core.sparseCheckout true", false),
    ] {
        essorun_workspace::testing::without_fence(async {
            let sample = Sample::in_temp();
            add_submodule_entries(&sample.project);
            sample.git(setting);
            let theirs = sample.git("config core.sparseCheckout && git ls-files -t");
            if !works {
                let place = sample.place("a");
                let project = sample.open().await;
                let made = project.create(&place, "essorun/job/a", &[]).await;
                let why = made.unwrap_err().to_string();
                assert!(why.contains("extensions.worktreeConfig true"), "{why}");
                sample.git("config extensions.worktreeConfig true");
            }
            let (project, workspace) = sample.workspace(&[]).await;
            let folder = &workspace.folder;
            assert_eq!(sh(folder, "cat sub/file; git status --porcelain"), "two");
            project.protect_submodules(&workspace).await.unwrap();
            let (opened, payload) = payload(&sample);
            let trap = format!(
                "git init -q . && git -c user.name=x -c user.email=x commit -q -m x --allow-empty &&
                 git config core.fsmonitor {} && git status",
                quoted(Path::new(&format!("{payload} #")))
            );
            sh(&folder.join(SUBMODULES[0]), &trap);
            assert!(opened.exists(), "the trap does not work");
            fs::remove_file(&opened).unwrap();
            for command in [
                "status",
                "diff",
                "add -A",
                "stash",
                "stash pop",
                "commit -qam x",
                "reset -q --hard HEAD~1",
                "switch -q -c other",
                "status",
            ] {
                if command == "status" {
                    sh(folder, "echo agent > sub/file");
                }
                sh(folder, &format!("git {command}"));
                assert!(!opened.exists(), "{command}");
            }
            let now = sample.git("config core.sparseCheckout && git ls-files -t");
            assert_eq!(now, theirs, "the project of the user stays as it was");

            // One that is sparse already, for example because the user did it by hand.
            sh(
                folder,
                "git stash -q && git sparse-checkout set --cone vendor",
            );
            let why = project.protect_submodules(&workspace).await.unwrap_err();
            assert!(
                why.to_string().contains("git sparse-checkout disable"),
                "{why}"
            );
            sh(folder, "git sparse-checkout disable");
            project.protect_submodules(&workspace).await.unwrap();
            assert_eq!(
                sh(folder, "git ls-files -t -- sub vendor"),
                "H sub/file\nS vendor/deep/library\nS vendor/space here"
            );
        })
        .await;
    }
}

/// Empty folders, and what the user let Essorun copy there, are no work.
#[cfg(debug_assertions)]
#[tokio::test]
async fn copied_files_in_a_submodule_are_no_work() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        add_submodule_entries(&sample.project);
        sh(
            &sample.project,
            "mkdir -p vendor/deep/library/keys && echo gold > vendor/deep/library/keys/a",
        );
        let (project, workspace) = sample.workspace(&["vendor/deep/library"]).await;
        let folder = workspace.folder.join("vendor/deep/library");
        assert!(folder.join("keys/a").exists());
        sh(&folder, "mkdir empty");
        assert_eq!(project.unmerged(&workspace).await.unwrap().files, 0);
        sh(&folder, "echo x > keys/b");
        assert_eq!(project.unmerged(&workspace).await.unwrap().files, 1);
    })
    .await;
}

/// Git keeps the mark of a submodule for a file that replaces it in a later commit.
#[cfg(debug_assertions)]
#[tokio::test]
async fn a_file_that_replaced_a_submodule_in_a_commit_is_seen_again() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        add_submodule_entries(&sample.project);
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        let path = SUBMODULES[1];
        sh(
            &sample.project,
            &format!(
                "git rm -q --cached '{path}' && mkdir -p vendor && echo user > '{path}' &&
                 git add '{path}' && git commit -q -m replace"
            ),
        );
        sh(folder, "git merge -q main");
        assert_eq!(sh(folder, &format!("cat '{path}'")), "user");
        assert_eq!(project.unmerged(&workspace).await.unwrap().files, 0);
        sh(folder, &format!("echo agent > '{path}'"));
        assert_eq!(project.unmerged(&workspace).await.unwrap().files, 1);
        // What the user sees and commits by hand is the same.
        project.protect_submodules(&workspace).await.unwrap();
        assert_eq!(
            sh(folder, "git ls-files -v -- vendor"),
            "S vendor/deep/library\nH vendor/space here"
        );
        assert_eq!(sh(folder, "git diff --name-only"), path);
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(sample.git(&format!("show '{commit}:{path}'")), "agent");
    })
    .await;
}

struct Sample {
    _temp: TempDir,
    folder: PathBuf,
    project: PathBuf,
}

impl Sample {
    /// A project without a remote.
    fn alone() -> Self {
        let (temp, folder) = folder();
        Self::in_folder(temp, folder)
    }

    /// Git commands that do not need the fence can also use a temporary folder.
    fn in_temp() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        Self::in_folder(temp, folder)
    }

    fn in_folder(temp: TempDir, folder: PathBuf) -> Self {
        let project = folder.join("project");
        fs::create_dir(&project).unwrap();
        sh(&project, SETUP);
        Self {
            _temp: temp,
            folder,
            project,
        }
    }

    /// A project that was pushed to a remote, in which there is a newer commit.
    fn with_remote() -> Self {
        Self::alone().add_remote()
    }

    fn add_remote(self) -> Self {
        sh(
            &self.folder,
            "git clone -q --bare project remote.git && cd project &&
             git remote add origin ../remote.git && git fetch -q &&
             git branch -q --set-upstream-to=origin/main main && git remote set-head origin main &&
             git clone -q ../remote.git ../colleague && cd ../colleague &&
             git config user.name Bob && git config user.email bob@example.org &&
             echo new > newer && git add newer && git commit -q -m newer && git push -q origin main",
        );
        self
    }

    async fn open(&self) -> Project {
        Project::open(&self.project, None, &[]).await.unwrap()
    }

    fn workspaces(&self) -> PathBuf {
        self.folder.join("workspaces")
    }

    fn place(&self, name: &str) -> PathBuf {
        self.workspaces().join(name)
    }

    async fn workspace(&self, copy: &[&str]) -> (Project, Workspace) {
        let project = self.open().await;
        let copy: Vec<PathBuf> = copy.iter().map(PathBuf::from).collect();
        let place = self.place("a");
        let made = project.create(&place, "essorun/job/a", &copy).await;
        (project, made.unwrap().0)
    }

    /// The user's folder, byte for byte, without what a fetch may change.
    fn picture(&self) -> BTreeMap<PathBuf, String> {
        let mut picture = BTreeMap::new();
        look(&self.project, &self.project, &mut picture);
        picture
    }

    fn git(&self, args: &str) -> String {
        sh(&self.project, &format!("git {args}"))
    }
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn worktree_adds_share_a_lock_until_git_ends() {
    let tools = tempfile::tempdir().unwrap();
    if std::env::var_os("ESSORUN_TEST_AGAIN").is_none() {
        let git = tools.path().join("git");
        fs::write(
            &git,
            r#"#!/bin/sh
if [ "$1 $2" = "worktree add" ]; then
    case "$*" in
        */workspaces/first\ *)
            touch "$GIT_DIR/adding-worktree"
            attempt=0
            while [ ! -f "$GIT_DIR/finish-worktree" ] && [ "$attempt" -lt 1500 ]; do
                attempt=$((attempt + 1))
                sleep 0.01
            done
            "$REAL_GIT" "$@"
            status=$?
            rm "$GIT_DIR/adding-worktree"
            exit "$status"
            ;;
        *)
            if [ -f "$GIT_DIR/adding-worktree" ]; then
                echo "worktree add overlapped another add" >&2
                exit 1
            fi
            ;;
    esac
fi
exec "$REAL_GIT" "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(git, fs::Permissions::from_mode(0o700)).unwrap();
        let path = std::env::join_paths(
            [tools.path().to_owned()]
                .into_iter()
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        again(
            "worktree_adds_share_a_lock_until_git_ends",
            &[
                ("PATH", Path::new(&path)),
                ("REAL_GIT", Path::new(&sh(tools.path(), "command -v git"))),
            ],
        );
        return;
    }

    let sample = Sample::in_temp();
    sample.git("worktree add -q --detach ../linked");
    let project = sample.open().await;
    let linked = Project::open(&sample.folder.join("linked"), None, &[])
        .await
        .unwrap();
    let other = Sample::in_temp();
    let independent = other.open().await;
    let git = sample.project.join(".git");
    let first_folder = sample.place("first");
    let first = tokio::spawn(essorun_workspace::testing::without_fence(async move {
        project.create(&first_folder, "first", &[]).await
    }));
    tokio::time::timeout(Duration::from_secs(5), async {
        while !git.join("adding-worktree").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());

    let second_folder = sample.place("second");
    let mut second = tokio::spawn(essorun_workspace::testing::without_fence(async move {
        linked.create(&second_folder, "second", &[]).await
    }));
    let outcome = tokio::time::timeout(Duration::from_millis(500), &mut second).await;
    let separate = tokio::time::timeout(
        Duration::from_secs(5),
        essorun_workspace::testing::without_fence(independent.create(
            &other.place("other"),
            "other",
            &[],
        )),
    )
    .await;
    fs::write(git.join("finish-worktree"), "").unwrap();
    assert!(outcome.is_err(), "{outcome:?}");
    separate.unwrap().unwrap();
    second.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while sample.place("first").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

/// Names only what is different.
fn same(now: &BTreeMap<PathBuf, String>, before: &BTreeMap<PathBuf, String>) {
    let all = now.keys().chain(before.keys());
    let different: Vec<_> = all
        .filter(|path| now.get(*path) != before.get(*path))
        .collect();
    assert!(different.is_empty(), "{different:?}");
}

fn look(top: &Path, folder: &Path, picture: &mut BTreeMap<PathBuf, String>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.strip_prefix(top).unwrap().to_owned();
        let fetched = [
            ".git/objects",
            ".git/refs/remotes",
            ".git/logs/refs/remotes",
        ];
        if fetched.iter().any(|fetched| name == Path::new(fetched)) {
            continue;
        }
        let data = path.symlink_metadata().unwrap();
        let mut text = format!("{:o} {} ", data.mode(), data.uid());
        if data.is_dir() {
            look(top, &path, picture);
        } else if data.is_symlink() {
            text += &format!("{:?}", fs::read_link(&path).unwrap());
        } else {
            text += &format!("{} {:?}", data.mtime_nsec(), fs::read(&path).unwrap());
        }
        picture.insert(name, text);
    }
}

fn reason(result: Result<impl std::fmt::Debug, Error>) -> String {
    result.unwrap_err().to_string()
}

#[tokio::test]
async fn a_project_is_opened_from_any_folder_of_it() {
    let sample = Sample::alone();
    let project = sample.open().await;
    assert_eq!(project.folder, sample.project);
    assert_eq!(project.git_folder, sample.project.join(".git"));
    assert_eq!(project.main_branch, "main");
    let below = Project::open(&sample.project.join("sub"), None, &[]).await;
    assert_eq!(below.unwrap(), project);

    // A worktree of the user has the same Git folder.
    sample.git("worktree add -q ../own");
    let own = Project::open(&sample.folder.join("own"), None, &[])
        .await
        .unwrap();
    assert_eq!(own.folder, sample.folder.join("own"));
    assert_eq!(own.git_folder, project.git_folder);
    assert_eq!(own.main_branch, "main");
}

#[tokio::test]
async fn what_is_no_project_is_refused() {
    let (_temp, folder) = folder();
    let open = async |name: &str| Project::open(&folder.join(name), None, &[]).await;
    sh(
        &folder,
        "mkdir empty new; git init -q -b main new; git init -q --bare bare; touch file",
    );
    assert!(matches!(open("missing").await, Err(Error::Io(_))));
    assert!(matches!(open("file").await, Err(Error::NotAGitProject)));
    assert!(reason(open("new").await).contains("Make a first commit"));
    assert!(reason(open("bare").await).contains("bare repository"));
    // The home folder itself could be a Git project.
    if plain(&folder, "git rev-parse").status.success() {
        return;
    }
    assert!(matches!(open("empty").await, Err(Error::NotAGitProject)));
}

#[tokio::test]
async fn the_main_branch_is_found() {
    let sample = Sample::alone();
    let open = async |name| Project::open(&sample.project, name, &[]).await;
    sample.git("branch -m work");
    assert_eq!(open(None).await.unwrap().main_branch, "work");
    sample.git("branch master");
    assert_eq!(open(None).await.unwrap().main_branch, "master");
    sample.git("branch main");
    assert_eq!(open(None).await.unwrap().main_branch, "main");
    assert_eq!(open(Some("work")).await.unwrap().main_branch, "work");
    sample.git("branch trunk");
    sample.git("update-ref refs/remotes/origin/trunk HEAD");
    sample.git("symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/trunk");
    assert_eq!(open(None).await.unwrap().main_branch, "trunk");
    for bad in ["nothing", "main~0", "main^{commit}", "", "-x", "@{-1}"] {
        let result = open(Some(bad)).await;
        assert!(matches!(result, Err(Error::NoBranch(name)) if name == bad));
    }
}

#[tokio::test]
async fn a_workspace_starts_from_the_newest_commit() {
    needs_fence!();
    let sample = Sample::with_remote();
    // This change of the user must not be touched, and must not be taken over.
    sh(
        &sample.project,
        "echo changed >> file; echo staged > staged; git add staged",
    );
    let before = sample.picture();
    let project = sample.open().await;
    let copy = [PathBuf::from(".env"), sample.project.join("data")];
    let (workspace, source) = project
        .create(&sample.place("a"), "essorun/job/a", &copy)
        .await
        .unwrap();
    assert_eq!(source, Source::Remote);
    assert_eq!(
        workspace.start,
        sh(&sample.folder.join("colleague"), "git rev-parse HEAD")
    );
    assert_eq!(workspace.folder, sample.place("a"));
    let folder = &workspace.folder;
    assert_eq!(sh(folder, "cat file newer sub/file"), "one\nnew\ntwo");
    assert_eq!(sh(folder, "git branch --show-current"), "essorun/job/a");
    assert_eq!(sh(folder, "git status --porcelain"), "");
    assert!(!plain(folder, "git rev-parse @{upstream}").status.success());

    assert_eq!(sh(folder, "cat .env data/deep/x data/link"), "gold\nx\nx");
    let mode = |name: &str| folder.join(name).metadata().unwrap().mode() & 0o777;
    assert_eq!((mode(".env"), mode("data/deep/x")), (0o600, 0o750));
    assert!(folder.join("data/link").is_symlink());

    // Only what belongs to the workspace is new in the user's folder.
    let mut after = sample.picture();
    after.retain(|path, _| {
        let path = path.to_str().unwrap();
        let ours = ["worktrees", "refs/heads/essorun", "logs/refs/heads/essorun"];
        !ours
            .iter()
            .any(|ours| path.starts_with(&format!(".git/{ours}")))
    });
    same(&after, &before);

    fs::write(folder.join("file"), "agent").unwrap();
    project.commit(&workspace, "work").await.unwrap().unwrap();
    project.unmerged(&workspace).await.unwrap();
    project
        .remove(&workspace, &sample.workspaces())
        .await
        .unwrap();
    assert!(!folder.exists());
    same(&sample.picture(), &before);
}

#[tokio::test]
async fn the_newest_commit_can_be_the_local_one() {
    needs_fence!();
    // Without a remote.
    let sample = Sample::alone();
    let project = sample.open().await;
    let make = async |project: &Project, name: &str| {
        let made = project.create(&sample.place(name), name, &[]).await;
        made.unwrap()
    };
    assert_eq!(make(&project, "a").await.1, Source::LocalNoRemote);

    // The remote is gone.
    sample.git("remote add origin ../nowhere.git");
    let (workspace, source) = make(&project, "b").await;
    let Source::LocalAfterProblem(why) = source else {
        panic!("{source:?}");
    };
    assert!(why.contains("does not have this project") && !why.contains("nowhere"));
    assert_eq!(workspace.start, sample.git("rev-parse main"));

    // The local branch has everything that the remote has, and more.
    let sample = Sample::with_remote();
    let project = sample.open().await;
    sample.git("pull -q");
    sample.git("commit -q --allow-empty -m mine");
    let made = project.create(&sample.place("c"), "c", &[]).await.unwrap();
    assert_eq!(made.0.start, sample.git("rev-parse main"));
    assert_eq!(made.1, Source::LocalAhead);

    // Both have commits of their own.
    let colleague = sample.folder.join("colleague");
    sh(
        &colleague,
        "git commit -q --allow-empty -m theirs && git push -q origin main",
    );
    let made = project.create(&sample.place("d"), "d", &[]).await.unwrap();
    assert_eq!(made.0.start, sh(&colleague, "git rev-parse main"));
    assert_eq!(made.1, Source::Remote);
}

/// The work of a run with a pull request is published. So its branch never starts
/// from commits that only this machine has.
#[tokio::test]
async fn a_start_for_a_pull_request_is_always_on_the_remote() {
    needs_fence!();
    let sample = Sample::with_remote();
    let project = sample.open().await;
    let remote = project.remote().await.unwrap().unwrap();
    sample.git("commit -q --allow-empty -m private");
    let make = async |name: &str| {
        let place = sample.place(name);
        let made = project.create_for_run(&place, name, &[], &remote).await;
        made.map(|(workspace, source)| (workspace.start, source))
    };
    let theirs = sh(&sample.folder.join("colleague"), "git rev-parse HEAD");
    assert_eq!(make("a").await.unwrap(), (theirs.clone(), Source::Remote));
    sample.git("pull -q --no-rebase --no-edit");
    assert_eq!(make("b").await.unwrap(), (theirs.clone(), Source::Remote));

    // Without the remote, the last version that Git knows from there counts.
    fs::rename(sample.folder.join("remote.git"), sample.folder.join("away")).unwrap();
    let (start, source) = make("c").await.unwrap();
    assert_eq!(start, theirs);
    assert!(matches!(source, Source::LastKnownRemote(why) if why.contains("does not have")));

    // Nobody knows one.
    sample.git("update-ref -d refs/remotes/origin/main");
    let why = reason(make("d").await);
    assert!(why.contains("Try git fetch by hand"), "{why}");
    assert!(!sample.place("d").exists());
    sample.git("remote remove origin");
    assert_eq!(project.remote().await.unwrap(), None);
    let why = reason(make("e").await);
    assert!(why.contains("git remote set-url"), "{why}");
    assert!(!sample.place("e").exists());
}

#[tokio::test]
async fn an_empty_remote_explains_how_to_make_the_first_pull_request_possible() {
    let sample = Sample::in_temp();
    sh(&sample.folder, "git init -q --bare -b main empty.git");
    sample.git("remote add origin ../empty.git");

    let project = sample.open().await;
    let remote = project.remote().await.unwrap().unwrap();
    let why = reason(project.run_start(&remote).await);
    assert!(why.contains("Push") && why.contains("main"), "{why}");
}

/// The project asks a fetch to overwrite the user's branches, and has a hook.
#[tokio::test]
async fn a_fetch_changes_only_the_branch_of_the_remote() {
    needs_fence!();
    let sample = Sample::with_remote();
    sample.git("config remote.origin.fetch '+refs/heads/*:refs/heads/*'");
    sample.git("switch -q -c other");
    let opened = sample.folder.join("opened");
    let hook = sample.project.join(".git/hooks/reference-transaction");
    fs::write(&hook, format!("#!/bin/sh\necho x > {}\n", quoted(&opened))).unwrap();
    fs::set_permissions(&hook, PermissionsExt::from_mode(0o755)).unwrap();
    let before = sample.picture();
    let (project, workspace) = sample.workspace(&[]).await;
    assert!(workspace.folder.join("newer").exists());
    project
        .remove(&workspace, &sample.workspaces())
        .await
        .unwrap();
    same(&sample.picture(), &before);
    assert!(!opened.exists());
    // Without our settings, both happen.
    sample.git("fetch -q");
    assert_ne!(sample.picture(), before);
    assert!(opened.exists());
}

#[tokio::test]
async fn nothing_is_left_when_it_fails() {
    needs_fence!();
    let sample = Sample::with_remote();
    fs::write(sample.folder.join("secret"), "gold").unwrap();
    symlink("../secret", sample.project.join("out")).unwrap();
    fs::create_dir(sample.project.join("bad")).unwrap();
    symlink("/etc/passwd", sample.project.join("bad/out")).unwrap();
    sample.git("branch taken");
    let project = sample.open().await;
    let before = sample.picture();
    let place = sample.place("a");
    let try_it = async |branch: &str, copy: &str| {
        let result = project.create(&place, branch, &[PathBuf::from(copy)]).await;
        assert!(!sample.folder.join("workspaces").exists());
        same(&sample.picture(), &before);
        result.unwrap_err()
    };
    let outside = sample.folder.join("secret");
    let bad = [
        "missing",
        "out",
        "bad",
        "../secret",
        "/etc/passwd",
        ".git/config",
        ".git",
        "",
        ".",
    ];
    for copy in bad.into_iter().chain(outside.to_str()) {
        let error = try_it("new", copy).await;
        assert!(matches!(error, Error::NotInProject(_)), "{copy}: {error}");
    }
    assert!(
        try_it("taken", ".env")
            .await
            .to_string()
            .contains("exists already")
    );
    for branch in ["a b", "-x", "@{-1}", "a..b", "", "taken/more"] {
        try_it(branch, ".env").await;
    }
    fs::create_dir_all(&place).unwrap();
    fs::write(place.join("mine"), "x").unwrap();
    let error = project.create(&place, "new", &[]).await.unwrap_err();
    assert!(error.to_string().contains("exists already"));
    assert!(place.join("mine").exists());
    same(&sample.picture(), &before);
}

#[tokio::test]
async fn nothing_is_left_when_nobody_waits() {
    needs_fence!();
    let sample = Sample::with_remote();
    let project = sample.open().await;
    let before = sample.picture();
    for step in 0..12 {
        let place = sample.place("a");
        let create = project.create(&place, "new", &[]);
        let limit = Duration::from_millis(15 * step);
        if let Ok(made) = tokio::time::timeout(limit, create).await {
            project
                .remove(&made.unwrap().0, &sample.workspaces())
                .await
                .unwrap();
        }
        // The rest happens in the background.
        let metrics = tokio::runtime::Handle::current().metrics();
        while metrics.num_alive_tasks() > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!place.exists());
        same(&sample.picture(), &before);
    }
}

/// A link in the project leads the copy somewhere else.
#[tokio::test]
async fn a_copy_does_not_go_through_a_link() {
    needs_fence!();
    let sample = Sample::alone();
    let outside = sample.folder.join("outside");
    fs::create_dir(&outside).unwrap();
    // The newest commit has links where the user has a folder and a file.
    sh(
        &sample.project,
        "ln -s ../outside conf && ln -s ../outside/key key && git add conf key &&
         git commit -q -m links && rm conf key && mkdir conf && echo gold > conf/key &&
         echo gold > key",
    );
    // The place of the workspace makes both links lead to the same folder.
    let project = sample.open().await;
    for name in ["conf/key", "conf", "key"] {
        let place = sample.folder.join("a");
        let result = project.create(&place, "new", &[name.into()]).await;
        assert!(reason(result).contains("is in its way"), "{name}");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        assert!(!place.exists());
    }
    // A simple copy does go through the link.
    let (workspace, _) = project
        .create(&sample.folder.join("a"), "new", &[])
        .await
        .unwrap();
    fs::copy(sample.project.join("key"), workspace.folder.join("key")).unwrap();
    assert!(outside.join("key").exists());
}

/// A program that says that it was started.
fn payload(sample: &Sample) -> (PathBuf, String) {
    let opened = sample.folder.join("opened");
    (opened.clone(), format!("echo x > {}; cat", quoted(&opened)))
}

#[tokio::test]
async fn a_false_git_folder_starts_nothing() {
    needs_fence!();
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[]).await;
    let (opened, payload) = payload(&sample);
    let folder = &workspace.folder;
    let script = sample.folder.join("trap");
    fs::write(&script, format!("#!/bin/sh\n{payload}\n")).unwrap();
    fs::set_permissions(&script, PermissionsExt::from_mode(0o755)).unwrap();
    sh(
        folder,
        &format!(
            "rm .git && git init -q . && git config core.fsmonitor {0} &&
             git config user.name x && git config user.email x && mkdir -p .git/hooks &&
             cp {0} .git/hooks/pre-commit && cp {0} .git/hooks/reference-transaction && echo x > new",
            quoted(&script)
        ),
    );
    plain(folder, "git status; git add -A; git commit -m x");
    assert!(opened.exists(), "the trap does not work");
    fs::remove_file(&opened).unwrap();

    assert_eq!(project.unmerged(&workspace).await.unwrap().files, 1);
    let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
    let list = sample.git(&format!("show --format= --name-only {commit}"));
    assert_eq!(list, "new");
    project
        .remove(&workspace, &sample.workspaces())
        .await
        .unwrap();
    assert!(!opened.exists());
}

#[tokio::test]
async fn nested_projects_start_nothing() {
    needs_fence!();
    let sample = Sample::alone();
    // One that the project knows as a submodule, and one that nobody knows.
    sh(
        &sample.project,
        "git clone -q . ../module && git -c protocol.file.allow=always submodule add -q ../module module &&
         git commit -q -m module",
    );
    let (project, workspace) = sample.workspace(&[]).await;
    let (opened, payload) = payload(&sample);
    let folder = &workspace.folder;
    assert_eq!(fs::read_dir(folder.join("module")).unwrap().count(), 0);
    let trap = format!(
        "git init -q . && git config user.name x && git config user.email x && echo x > x &&
         git add x && git commit -q -m x && git config core.fsmonitor {}",
        quoted(Path::new(&format!("{payload} #")))
    );
    fs::create_dir(folder.join("nested")).unwrap();
    fs::create_dir(folder.join("fresh")).unwrap();
    sh(&folder.join("module"), &trap);
    sh(&folder.join("nested"), &trap);
    sh(&folder.join("fresh"), "git init -q . && echo x > x");
    fs::write(folder.join("new"), "x").unwrap();
    let _ = fs::remove_file(&opened);

    assert_eq!(project.unmerged(&workspace).await.unwrap().files, 4);
    let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
    let list = sample.git(&format!("show --format= --name-only {commit}"));
    assert_eq!(list, "new");
    assert!(!opened.exists());
    // They are not in the commit, so somebody has to know.
    let left = project.left_out(&workspace, &commit).await.unwrap();
    assert_eq!(
        left.nested,
        ["fresh", "module", "nested"].map(PathBuf::from)
    );
    assert_eq!(project.unmerged(&workspace).await.unwrap().files, 3);
}

/// The user has a filter that uses a script of the project. The agent changes
/// the script.
#[tokio::test]
async fn a_filter_stays_in_the_fence() {
    needs_fence!();
    let sample = Sample::alone();
    sh(
        &sample.project,
        "git config filter.own.clean 'sh ./clean.sh' && printf '#!/bin/sh\ntr a-z A-Z\n' > clean.sh &&
         git add -A && git commit -q -m filter",
    );
    let (project, workspace) = sample.workspace(&[]).await;
    let (opened, payload) = payload(&sample);
    let folder = &workspace.folder;
    let config = sample.project.join(".git/config");
    let attack = format!(
        "{payload} | tr a-z A-Z; echo bad >> {0}; echo bad > ./file
         for name in paths reset wanted output; do ln -s {0} \"$TMPDIR/$name\"; done
         mkdir -p \"$TMPDIR/stuck/x\"; chmod 555 \"$TMPDIR/stuck\"; true",
        quoted(&config)
    );
    let before = fs::read(&config).unwrap();
    fs::write(folder.join("clean.sh"), attack).unwrap();
    fs::write(folder.join(".gitattributes"), "*.txt filter=own\n").unwrap();
    fs::write(folder.join("a.txt"), "small\n").unwrap();
    plain(folder, "GIT_INDEX_FILE=../index git add a.txt");
    assert!(opened.exists(), "the trap does not work");
    fs::remove_file(&opened).unwrap();
    fs::write(&config, &before).unwrap();
    fs::write(folder.join("file"), "one\n").unwrap();

    let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
    assert!(!opened.exists());
    assert_eq!(fs::read(&config).unwrap(), before);
    assert_eq!(fs::read(folder.join("file")).unwrap(), b"one\n");
    let own = fs::read_dir(sample.project.join(".git/worktrees/a")).unwrap();
    let mut left = own.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    assert!(!left.any(|name| name.starts_with("essorun-work")));
    // The filter itself still did its work.
    assert_eq!(sample.git(&format!("show {commit}:a.txt")), "SMALL");
}

/// A filter of the user reads a file of the project's choice. What it reads
/// would get into the commit, and every agent can read that.
#[tokio::test]
async fn a_filter_cannot_read_what_is_hidden() {
    needs_fence!();
    let sample = Sample::alone();
    let private = sample.folder.join("private");
    fs::create_dir(&private).unwrap();
    fs::write(private.join("key"), "gold").unwrap();
    sample.git("config filter.own.clean 'sh ./clean.sh'");
    for (name, hidden, expected) in [("a", vec![], "gold"), ("b", vec![private.clone()], "")] {
        let project = Project::open(&sample.project, None, &hidden).await.unwrap();
        let (workspace, _) = project
            .create(&sample.place(name), name, &[])
            .await
            .unwrap();
        let folder = &workspace.folder;
        fs::write(folder.join(".gitattributes"), "*.txt filter=own").unwrap();
        let script = format!("cat {}; true", quoted(&private.join("key")));
        fs::write(folder.join("clean.sh"), script).unwrap();
        fs::write(folder.join("a.txt"), "text").unwrap();
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(sample.git(&format!("show {commit}:a.txt")), expected);
    }
}

/// Behaves like the filter of Git LFS: it writes the content into its store, by
/// default below the Git folder, and gives a pointer to Git.
const LARGE: &str = r#"
    store=$(git config --type=path --get lfs.storage || echo "$(git rev-parse --git-common-dir)/lfs")
    mkdir -p "$store/tmp" && cat > "$store/tmp/new" || exit 2
    if head -c 40 "$store/tmp/new" | grep -q '^version https://git-lfs'; then
        cat "$store/tmp/new"; exit 0
    fi
    name=$(shasum -a 256 < "$store/tmp/new" | cut -d' ' -f1)
    size=$(wc -c < "$store/tmp/new" | tr -d ' ')
    to="$store/objects/$(echo $name | cut -c1-2)/$(echo $name | cut -c3-4)"
    mkdir -p "$to" && mv "$store/tmp/new" "$to/$name" || exit 2
    printf 'version https://git-lfs.github.com/spec/v1\noid sha256:%s\nsize %s\n' $name $size"#;

/// A project in which large files go through a filter, and a workspace of it.
/// `None` is the real Git LFS. The made-up one has another name, because the
/// settings of a machine for Git LFS would win over ours.
async fn with_large_files(filter: Option<&str>) -> (Sample, Project, Workspace) {
    let sample = Sample::alone();
    let name = if let Some(filter) = filter {
        let script = sample.folder.join("large.sh");
        fs::write(&script, filter).unwrap();
        let command = quoted(Path::new(&format!("sh {}", quoted(&script))));
        sample.git(&format!("config filter.large.clean {command}"));
        "large"
    } else {
        sample.git("config filter.lfs.clean 'git-lfs clean -- %f'");
        sample.git("config filter.lfs.smudge 'git-lfs smudge -- %f'");
        sample.git("config filter.lfs.process 'git-lfs filter-process'");
        "lfs"
    };
    sample.git(&format!("config filter.{name}.required true"));
    let (project, workspace) = sample.workspace(&[".env"]).await;
    let rules = format!("*.bin filter={name}\n.env filter={name}\n");
    fs::write(workspace.folder.join(".gitattributes"), rules).unwrap();
    fs::write(workspace.folder.join("a.bin"), "large\n").unwrap();
    (sample, project, workspace)
}

#[tokio::test]
async fn large_files_get_into_the_project() {
    needs_fence!();
    check_large_files(with_large_files(Some(LARGE)).await).await;
}

/// The same with the real Git LFS, where it is installed.
#[tokio::test]
async fn large_files_work_with_the_real_git_lfs() {
    needs_fence!();
    if !plain(Path::new("/"), "git-lfs version").status.success() {
        common::not_tested("Git LFS is not installed");
        return;
    }
    let large = with_large_files(None).await;
    let (sample, workspace) = (&large.0, &large.2);
    let before = sample.picture();
    let commit = {
        let (_, project, _) = &large;
        project.commit(workspace, "first").await.unwrap().unwrap()
    };
    // Git LFS likes to write hooks and settings into a project.
    let mut after = sample.picture();
    after.retain(|path, _| {
        let path = path.to_str().unwrap();
        let ours = [
            "lfs",
            "worktrees",
            "refs/heads/essorun",
            "logs/refs/heads/essorun",
        ];
        !ours
            .iter()
            .any(|ours| path.starts_with(&format!(".git/{ours}")))
    });
    let mut before = before;
    before.retain(|path, _| after.contains_key(path));
    same(&after, &before);
    // Git LFS finds everything, and the user gets the content back.
    sample.git(&format!("lfs fsck {commit}"));
    sample.git(&format!("worktree add -q --detach ../look {commit}"));
    let look = sample.folder.join("look/a.bin");
    assert_eq!(fs::read(look).unwrap(), b"large\n");
    sample.git("worktree remove --force ../look");
    check_large_files(large).await;
}

/// The files of [`with_large_files`] may be in a commit already.
async fn check_large_files((sample, project, workspace): (Sample, Project, Workspace)) {
    let folder = &workspace.folder;
    let store = sample.project.join(".git/lfs");
    if project.unmerged(&workspace).await.unwrap().files > 0 {
        assert!(!store.exists());
        project.commit(&workspace, "work").await.unwrap().unwrap();
    }
    let pointer = sample.git("show essorun/job/a:a.bin");
    assert!(pointer.starts_with("version https://git-lfs.github.com/spec/v1\noid sha256:"));
    // The content is there, and not the one of the copied secret.
    let list = || sh(&store.join("objects"), "find . -type f | sort");
    let name = sh(folder, "shasum -a 256 < a.bin | cut -d' ' -f1");
    let path = format!("{}/{}/{name}", &name[..2], &name[2..4]);
    assert_eq!(list(), format!("./{path}"));
    let content = store.join("objects").join(&path);
    assert_eq!(fs::read(content).unwrap(), b"large\n");
    assert_eq!(project.commit(&workspace, "nothing").await.unwrap(), None);

    // The same content again, and a pointer whose content is only on a server.
    let far = pointer.replace(&name, &"0".repeat(64));
    fs::write(folder.join("far.bin"), far + "\n").unwrap();
    sh(folder, "cp a.bin b.bin");
    project.commit(&workspace, "more").await.unwrap().unwrap();
    assert_eq!(list(), format!("./{path}"));

    // The user keeps large files somewhere else.
    let other = sample.folder.join("large files");
    sample.git(&format!("config lfs.storage {}", quoted(&other)));
    fs::write(folder.join("c.bin"), "other\n").unwrap();
    project.commit(&workspace, "other").await.unwrap().unwrap();
    assert_eq!(sh(&other, "find objects -type f | wc -l").trim(), "1");
}

#[tokio::test]
async fn a_filter_that_fails_is_explained() {
    needs_fence!();
    let bad = [
        // It wants to write into the project.
        (
            "mkdir -p \"$(git rev-parse --git-common-dir)/lfs/x\" || exit 2; cat",
            "Repair the filter",
        ),
        ("echo no >&2; exit 1", "Repair the filter"),
        // It gives a pointer, but the content is nowhere, or it is wrong.
        (
            &LARGE.replace("mv \"$store/tmp/new\"", "true"),
            "was not saved",
        ),
        (
            &LARGE.replace("mv \"$store/tmp/new\"", "echo bad > \"$to/$name\"; true"),
            "was not saved",
        ),
        (
            &LARGE.replace("mv \"$store/tmp/new\"", "ln -sf /etc/passwd"),
            "was not saved",
        ),
    ];
    for (filter, expected) in bad {
        let (sample, project, workspace) = with_large_files(Some(filter)).await;
        let before = sample.git("rev-parse essorun/job/a");
        let text = reason(project.commit(&workspace, "work").await);
        assert!(text.contains(expected), "{text}");
        assert!(text.contains("workspace"), "{text}");
        assert_eq!(sample.git("rev-parse essorun/job/a"), before);
        assert_eq!(sh(&workspace.folder, "cat a.bin"), "large");
        let left = sample.project.join(".git/lfs/objects");
        assert!(!left.exists());
    }
}

#[tokio::test]
async fn a_commit_has_everything_except_copied_files() {
    needs_fence!();
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[".env", "data"]).await;
    let folder = &workspace.folder;
    assert_eq!(project.commit(&workspace, "nothing").await.unwrap(), None);
    assert_eq!(
        project.unmerged(&workspace).await.unwrap(),
        Unmerged::default()
    );

    // The agent takes the rule away, and gives the file a second name.
    sh(
        folder,
        "rm .gitignore sub/file && rmdir sub && ln -s /etc sub && ln .env second &&
         echo changed > file && echo more > data/more && printf '#!/bin/sh' > run && chmod +x run &&
         echo secret2 >> .env && mkdir -p .codex .agents .aws",
    );
    assert_eq!(project.unmerged(&workspace).await.unwrap().files, 6);
    let commit = project
        .commit(&workspace, "Title\n\nMore \u{fc}\0")
        .await
        .unwrap()
        .unwrap();
    let list = sample.git(&format!(
        "show --format= --name-status --no-renames {commit}"
    ));
    let mut list: Vec<&str> = list.lines().collect();
    list.sort();
    assert_eq!(
        list,
        [
            "A\tdata/more",
            "A\trun",
            "A\tsub",
            "D\t.gitignore",
            "D\tsub/file",
            "M\tfile"
        ]
    );
    assert!(
        sample
            .git(&format!("ls-tree {commit} run"))
            .starts_with("100755")
    );
    let head = sample.git(&format!("log -1 --format='%an <%ae>|%cn|%P|%B' {commit}"));
    let expected = format!(
        "Ada <ada@example.org>|Ada|{}|Title\n\nMore \u{fc}",
        workspace.start
    );
    assert_eq!(head, expected);
    assert_eq!(sample.git("rev-parse essorun/job/a"), commit);
    assert_eq!(sample.git("fsck --strict --no-dangling"), "");
    // The secret is nowhere in the project, not even as a lost object.
    let secret = sh(folder, "git hash-object --no-filters .env");
    assert!(
        !plain(folder, &format!("git cat-file -e {secret}"))
            .status
            .success()
    );

    assert_eq!(project.commit(&workspace, "nothing").await.unwrap(), None);
    let expected = Unmerged {
        commits: 1,
        files: 0,
    };
    assert_eq!(project.unmerged(&workspace).await.unwrap(), expected);
    let status = sh(folder, "git status --porcelain");
    assert_eq!(status, "?? .env\n?? data/deep/\n?? data/link\n?? second");

    // The next commit follows on this one. An older tree needs no new objects.
    sh(
        folder,
        "git --no-optional-locks diff --quiet HEAD; echo one > file",
    );
    let next = project.commit(&workspace, "next").await.unwrap().unwrap();
    assert_eq!(sample.git(&format!("rev-parse {next}^")), commit);
}

/// Files that the user copied can also be in the project.
#[tokio::test]
async fn a_copied_file_of_the_project_keeps_its_old_text() {
    needs_fence!();
    let sample = Sample::alone();
    fs::write(sample.project.join("file"), "my own\n").unwrap();
    let (project, workspace) = sample.workspace(&["file"]).await;
    assert_eq!(sh(&workspace.folder, "cat file"), "my own");
    assert_eq!(project.unmerged(&workspace).await.unwrap().files, 0);
    fs::write(workspace.folder.join("new"), "x").unwrap();
    let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
    assert_eq!(sample.git(&format!("show {commit}:file")), "one");
}

/// What the sandboxes of the agents leave behind.
#[tokio::test]
async fn files_that_agents_leave_behind_do_not_matter() {
    needs_fence!();
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[]).await;
    let folder = &workspace.folder;
    let in_workspace = ".bashrc .bash_profile .profile .zshrc .zprofile .gitconfig .gitmodules \
        .idea .vscode .mcp.json .ripgreprc";
    sh(
        folder,
        &format!("touch {in_workspace} && chmod 444 {in_workspace}"),
    );
    sh(
        folder,
        "mkdir -p .claude .codex .agents .aws && touch .claude/.cc-writes",
    );
    let git = sample.project.join(".git");
    for git in [git.clone(), git.join("worktrees/a")] {
        sh(
            &git,
            "mkdir -p objects/info/commit-graphs lfs/tmp glab-cli remotes .claude-sandbox-noreplace &&
             for f in NOTES_MERGE_WORKTREE config.worktree objects/info/alternates; do
             test -e $f || touch $f; chmod 444 $f; done",
        );
    }
    let all = Unmerged::default();
    assert_eq!(project.unmerged(&workspace).await.unwrap(), all);
    assert_eq!(project.commit(&workspace, "nothing").await.unwrap(), None);
    // The same names count when somebody wrote them.
    sh(
        folder,
        "rm .mcp.json .vscode && echo {} > .mcp.json && touch .vscode",
    );
    let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
    let list = sample.git(&format!("show --format= --name-only {commit}"));
    assert_eq!(list, ".mcp.json\n.vscode");
    let place = sample.place("b");
    let (other, _) = project.create(&place, "b", &[]).await.unwrap();
    project.remove(&other, &sample.workspaces()).await.unwrap();
    project
        .remove(&workspace, &sample.workspaces())
        .await
        .unwrap();
    assert!(!folder.exists() && !git.join("worktrees").exists());
}

#[tokio::test]
async fn it_counts_what_would_be_lost() {
    needs_fence!();
    let sample = Sample::with_remote();
    let (project, workspace) = sample.workspace(&[]).await;
    let count = async || {
        let lost = project.unmerged(&workspace).await.unwrap();
        (lost.commits, lost.files)
    };
    assert_eq!(count().await, (0, 0));
    for name in ["x", "y"] {
        fs::write(workspace.folder.join(name), name).unwrap();
        project.commit(&workspace, name).await.unwrap().unwrap();
    }
    sh(&workspace.folder, "rm file; echo z > z; echo > .env");
    assert_eq!(count().await, (2, 2));
    // One of them is on another branch, then both are on the remote.
    sample.git("branch other essorun/job/a~1");
    assert_eq!(count().await.0, 1);
    sample.git("push -q origin essorun/job/a:refs/heads/theirs");
    assert_eq!(count().await.0, 0);
    // The user deleted the folder.
    fs::remove_dir_all(&workspace.folder).unwrap();
    assert_eq!(count().await, (0, 0));
    project
        .remove(&workspace, &sample.workspaces())
        .await
        .unwrap();
    assert_eq!(sample.git("branch --list 'essorun/*'"), "");
}

#[tokio::test]
async fn it_removes_only_its_own_workspace() {
    needs_fence!();
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[]).await;
    let folder = &workspace.folder;
    sample.git("worktree add -q -b own ../own");
    let as_workspace = |folder: &Path, branch: &str| Workspace {
        folder: folder.to_owned(),
        branch: branch.into(),
        start: workspace.start.clone(),
    };
    symlink(folder, sample.place("link")).unwrap();
    fs::create_dir(sample.place("other")).unwrap();
    let before = sample.picture();
    for (place, branch) in [
        (sample.project.clone(), "main"),
        (sample.folder.join("own"), "own"),
        (sample.place("link"), "essorun/job/a"),
        (sample.place("other"), "essorun/job/a"),
        (folder.clone(), "main"),
        (sample.folder.clone(), "main"),
    ] {
        let result = project
            .remove(&as_workspace(&place, branch), &sample.workspaces())
            .await;
        assert!(result.is_err(), "{}", place.display());
        assert!(place.exists());
    }
    same(&sample.picture(), &before);
    // The user looks at the branch in the original folder.
    sample.git("switch -q --ignore-other-worktrees essorun/job/a");
    assert!(reason(project.remove(&workspace, &sample.workspaces()).await).contains("is open in"));
    assert!(folder.exists());
    sample.git("switch -q main");

    // Links to the outside, and folders in which nothing can be deleted.
    let outside = sample.folder.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("key"), "gold").unwrap();
    symlink(&outside, folder.join("link")).unwrap();
    sh(
        folder,
        "mkdir -p mod/deep && touch mod/deep/x && ln -s ../../outside mod/deep/l",
    );
    sh(
        folder,
        "chmod 555 mod/deep mod && rm .git && ln -s ../../outside .git",
    );
    // The user pushed the branch by hand.
    sample.git("config branch.essorun/job/a.remote origin");
    project
        .remove(&workspace, &sample.workspaces())
        .await
        .unwrap();
    assert!(!folder.exists());
    assert_eq!(fs::read(outside.join("key")).unwrap(), b"gold");
    assert_eq!(
        sample.git("branch --format='%(refname:short)'"),
        "main\nown"
    );
    assert!(!sample.git("config --local --list").contains("essorun"));
    assert!(sample.folder.join("own/file").exists());
    // A second time does no harm.
    project
        .remove(&workspace, &sample.workspaces())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_workspace_of_a_project_that_is_gone_can_be_forgotten() {
    needs_fence!();
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[]).await;
    let folder = &workspace.folder;
    // Not while the project is there.
    assert!(
        reason(project.forget(&workspace, &sample.workspaces()).await).contains("is still there")
    );
    let moved = sample.folder.join("moved");
    fs::rename(&sample.project, &moved).unwrap();

    let gone = |result: Result<(), Error>| {
        assert!(matches!(result, Err(Error::ProjectGone(folder)) if folder == project.folder));
    };
    gone(project.remove(&workspace, &sample.workspaces()).await);
    gone(project.unmerged(&workspace).await.map(drop));
    gone(project.commit(&workspace, "work").await.map(drop));
    gone(project.read("main", "file").await.map(drop));
    gone(project.create(&sample.place("b"), "b", &[]).await.map(drop));
    assert!(folder.exists() && !sample.place("b").exists());

    // Opened at its new place, the project still knows the workspace.
    let found = Project::open(&moved, None, &[]).await.unwrap();
    fs::write(folder.join("new"), "x").unwrap();
    found.commit(&workspace, "work").await.unwrap().unwrap();
    assert_eq!(found.unmerged(&workspace).await.unwrap().commits, 1);

    // Another project is at the old place now.
    fs::create_dir(&sample.project).unwrap();
    sh(&sample.project, "git init -q -b main . && touch mine");
    let before = sample.picture();
    let error = project
        .remove(&workspace, &sample.workspaces())
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotAWorkspace(_)));

    let outside = sample.folder.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("key"), "gold").unwrap();
    symlink(&outside, folder.join("link")).unwrap();
    symlink(&outside, sample.place("link")).unwrap();
    for wrong in [
        &sample.project,
        &sample.folder,
        &sample.place("link"),
        Path::new("/"),
    ] {
        let wrong = Workspace {
            folder: wrong.to_owned(),
            ..workspace.clone()
        };
        assert!(project.forget(&wrong, &sample.workspaces()).await.is_err());
    }
    project
        .forget(&workspace, &sample.workspaces())
        .await
        .unwrap();
    project
        .forget(&workspace, &sample.workspaces())
        .await
        .unwrap();
    assert!(!folder.exists());
    assert_eq!(fs::read(outside.join("key")).unwrap(), b"gold");
    same(&sample.picture(), &before);
    // The work that was committed is still in the project that was moved.
    assert_eq!(sh(&moved, "git show essorun/job/a:new"), "x");
    found
        .remove(&workspace, &sample.workspaces())
        .await
        .unwrap();
    assert!(
        !plain(&moved, "git rev-parse --verify essorun/job/a")
            .status
            .success()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn many_sessions_can_begin_at_the_same_time() {
    needs_fence!();
    let sample = Sample::with_remote();
    let project = sample.open().await;
    for round in 0..2 {
        // A new commit on the remote, so every fetch wants to change the branch.
        let colleague = sample.folder.join("colleague");
        sh(
            &colleague,
            "git commit -q --allow-empty -m more && git push -q origin main",
        );
        let newest = sh(&colleague, "git rev-parse main");
        let tasks: Vec<_> = (0..6)
            .map(|number| {
                let name = format!("{round}-{number}");
                let (project, place) = (project.clone(), sample.place(&name));
                let root = sample.workspaces();
                tokio::spawn(async move {
                    let made = project
                        .create(&place, &format!("essorun/{name}"), &[])
                        .await;
                    let (workspace, source) = made.unwrap();
                    fs::write(workspace.folder.join("new"), &name).unwrap();
                    let commit = project.commit(&workspace, &name).await.unwrap().unwrap();
                    let text = project.read(&commit, "new").await.unwrap();
                    assert_eq!(text, Some(name));
                    project.remove(&workspace, &root).await.unwrap();
                    (workspace.start, source)
                })
            })
            .collect();
        for task in tasks {
            assert_eq!(task.await.unwrap(), (newest.clone(), Source::Remote));
        }
    }
    assert!(!sample.project.join(".git/worktrees").exists());
    assert_eq!(sample.git("branch --list 'essorun/*'"), "");
}

#[tokio::test]
async fn names_can_hold_any_sign() {
    needs_fence!();
    let names = [
        "a b",
        "it's \"x\"",
        "\u{fc}ml\u{e4}ut",
        "a\nb",
        ":(top)*",
        "-n",
        "back\\slash",
    ];
    for name in names {
        let sample = Sample::alone();
        let project = sample.folder.join(name);
        fs::rename(&sample.project, &project).unwrap();
        fs::write(project.join(name), "gold").unwrap();
        let project = Project::open(&project, None, &[]).await.unwrap();
        let place = sample.place(name);
        let made = project.create(&place, "new", &[name.into()]).await;
        let (workspace, _) = made.unwrap();
        assert_eq!(fs::read(place.join(name)).unwrap(), b"gold");
        assert_eq!(project.commit(&workspace, "nothing").await.unwrap(), None);
        for new in names {
            if new != name {
                fs::write(place.join(new), "x").unwrap();
            }
        }
        project.commit(&workspace, "work").await.unwrap().unwrap();
        let count = sh(
            &project.folder,
            "git ls-tree -z --name-only new | tr -cd '\\0' | wc -c",
        );
        // Five files and the folder "sub" were there.
        assert_eq!(count.trim(), "11", "{name}");
        let lost = project.unmerged(&workspace).await.unwrap();
        assert_eq!((lost.commits, lost.files), (1, 0));
        project
            .remove(&workspace, &sample.workspaces())
            .await
            .unwrap();
        assert!(!place.exists());
    }
}

#[tokio::test]
async fn a_commit_needs_a_name() {
    needs_fence!();
    let (_temp, home) = folder();
    if !again(
        "a_commit_needs_a_name",
        &[("HOME", &home), ("XDG_CONFIG_HOME", &home)],
    ) {
        return;
    }
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[]).await;
    sample.git("config --unset user.name");
    sample.git("config --unset user.email");
    fs::write(workspace.folder.join("new"), "x").unwrap();
    let reason = reason(project.commit(&workspace, "work").await);
    assert!(reason.contains("git config --global user.name"), "{reason}");
    sh(
        &home,
        "git config --global user.name Eve; git config --global user.email eve@example.org",
    );
    // Settings that would ask or start something.
    sh(
        &home,
        "git config --global commit.gpgSign true; git config --global gpg.program false",
    );
    let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
    assert_eq!(sample.git(&format!("log -1 --format=%an {commit}")), "Eve");
}

#[tokio::test]
async fn a_file_is_read_from_a_commit() {
    let sample = Sample::alone();
    let project = sample.open().await;
    fs::write(sample.project.join("file"), "not this").unwrap();
    let read = async |file: &str| project.read("main", file).await.unwrap();
    assert_eq!(read("file").await.as_deref(), Some("one\n"));
    assert_eq!(read("sub/file").await.as_deref(), Some("two\n"));
    assert_eq!(read("AGENTS.md").await.as_deref(), Some("rules\n"));
    for missing in [
        "missing",
        "sub",
        ".env",
        "/etc/passwd",
        "../project/file",
        "",
    ] {
        assert_eq!(read(missing).await, None, "{missing}");
    }
    assert!(project.read("nothing", "file").await.is_err());
    assert!(project.read("--all", "file").await.is_err());
}

/// Large projects are often cloned without all old files.
#[tokio::test]
async fn a_partial_clone_can_have_workspaces() {
    needs_fence!();
    let sample = Sample::with_remote();
    sh(
        &sample.folder,
        "git -C remote.git config uploadpack.allowFilter true &&
         git -C remote.git config uploadpack.allowAnySHA1InWant true &&
         git clone -q --filter=blob:none \"file://$PWD/remote.git\" partial &&
         cd colleague && echo newest > newest && git add newest &&
         git commit -q -m newest && git push -q origin main",
    );
    let project = Project::open(&sample.folder.join("partial"), None, &[])
        .await
        .unwrap();
    let made = project
        .create(&sample.place("p"), "essorun/job/p", &[])
        .await;
    assert!(made.unwrap().0.folder.join("newest").exists());
}

/// The user works with only a part of a large project.
#[tokio::test]
async fn a_project_with_a_part_of_its_files_loses_nothing() {
    needs_fence!();
    let sample = Sample::alone();
    sample.git("sparse-checkout set --cone sub");
    let (project, workspace) = sample.workspace(&[]).await;
    eprintln!(
        "{}",
        sh(&workspace.folder, "ls -A; git status --short --branch")
    );
    let lost = project.unmerged(&workspace).await.unwrap();
    assert_eq!(lost, Unmerged::default());
    fs::write(workspace.folder.join("sub/new"), "x").unwrap();
    project.commit(&workspace, "work").await.unwrap().unwrap();
    let changes = sample.git("diff --name-status main essorun/job/a");
    assert_eq!(changes, "A\tsub/new");
}

#[tokio::test]
async fn a_huge_file_is_counted_but_not_committed() {
    needs_fence!();
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[]).await;
    let folder = &workspace.folder;
    // It has no content, but reading it would take minutes.
    sh(
        folder,
        "truncate -s 4G 'huge file' && truncate -s 4G sub/file && echo x > new",
    );
    let started = std::time::Instant::now();
    assert_eq!(project.unmerged(&workspace).await.unwrap().files, 3);
    let error = project.commit(&workspace, "work").await.unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    assert!(matches!(&error, Error::TooLarge(file) if file == Path::new("huge file")));
    assert!(error.to_string().contains(".gitignore"));
    assert!(folder.join("huge file").exists());
    assert_eq!(sample.git("rev-parse essorun/job/a"), workspace.start);

    // Two ways out: an ignored file, and a filter that keeps the content away.
    sample.git("config filter.short.clean 'echo short'");
    fs::write(folder.join(".gitignore"), "huge*\n").unwrap();
    fs::write(folder.join(".gitattributes"), "sub/file filter=short\n").unwrap();
    let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
    assert_eq!(sample.git(&format!("show {commit}:sub/file")), "short");
}

/// Files that only have a new time are not changed. Many machines have settings
/// for Git LFS that count for every project, so this is checked with them too.
#[tokio::test]
async fn a_touched_file_is_not_lost_work() {
    needs_fence!();
    let large =
        "config filter.lfs.required true && git config filter.lfs.clean 'git-lfs clean -- %f'";
    for filter in ["status", large, "config filter.other.clean cat"] {
        let sample = Sample::alone();
        sample.git(filter);
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        let count = async || project.unmerged(&workspace).await.unwrap().files;
        sh(folder, "touch -t 203001010000 file; echo three > sub/file");
        assert_eq!(count().await, 1, "{filter}");
        project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(count().await, 0, "{filter}");
        sh(folder, "touch -t 203101010000 sub/file");
        assert_eq!(count().await, 0, "{filter}");
        if filter == large {
            // The index knows the new files, so "git status" does not read them.
            sh(folder, "touch sub/file; echo four > sub/file");
            project.commit(&workspace, "more").await.unwrap().unwrap();
            assert_eq!(sh(folder, "git diff-files --name-only"), "");
        }
    }
}

/// It is too large to be read again only for a count.
#[tokio::test]
async fn a_large_file_that_was_committed_is_not_lost_work() {
    needs_fence!();
    let sample = Sample::alone();
    sample.git("config filter.short.clean 'wc -c'");
    let (project, workspace) = sample.workspace(&[]).await;
    let folder = &workspace.folder;
    let count = async || project.unmerged(&workspace).await.unwrap().files;
    fs::write(folder.join(".gitattributes"), "*.bin filter=short\n").unwrap();
    sh(folder, "truncate -s 101M a.bin");
    assert_eq!(count().await, 2);
    project.commit(&workspace, "work").await.unwrap().unwrap();
    assert_eq!(count().await, 0);
    // The next commit does not forget it.
    sh(folder, "echo x > new");
    project.commit(&workspace, "more").await.unwrap().unwrap();
    assert_eq!(count().await, 0);
    // The same size, and even the same time, but another content.
    sh(
        folder,
        "touch -r a.bin time; printf x | dd of=a.bin conv=notrunc 2>&1; touch -r time a.bin; rm time",
    );
    assert_eq!(count().await, 1);
    project.commit(&workspace, "changed").await.unwrap();
    assert_eq!(count().await, 0);
    // On another commit, nobody knows whether it is the same.
    sample.git("update-ref refs/heads/essorun/job/a main");
    assert_eq!(count().await, 3);
}

/// The daemon closes its files to others. The user's project stays as it was.
#[tokio::test]
async fn git_keeps_the_rights_of_the_project() {
    needs_fence!();
    if std::env::var_os("ESSORUN_TEST_AGAIN").is_none() {
        // The same test in a program that has the setting of the daemon.
        let test = std::env::current_exe().unwrap();
        let script = format!(
            "umask 077; ESSORUN_TEST_AGAIN=1 exec {} --exact git_keeps_the_rights_of_the_project",
            quoted(&test)
        );
        sh(Path::new("/"), &script);
        return;
    }
    // The user and the group, only the user, and a project for a group.
    for (umask, shared, folders, files) in [
        ("022", "false", 0o755, 0o644),
        ("002", "false", 0o775, 0o664),
        ("077", "false", 0o700, 0o600),
        ("022", "group", 0o2775, 0o664),
    ] {
        let (_temp, folder) = folder();
        let top = folder.join("project");
        fs::create_dir(&top).unwrap();
        let init = format!("umask {umask}; git init -q -b main --shared={shared} .;");
        sh(&top, &(init + SETUP));
        sh(
            &top,
            &format!(
                "git config filter.large.clean 'sh {}'",
                folder.join("large.sh").display()
            ),
        );
        fs::write(folder.join("large.sh"), LARGE).unwrap();
        let before = fs::read_dir(top.join(".git/objects")).unwrap().count();
        let project = Project::open(&top, None, &[]).await.unwrap();
        let place = folder.join("workspaces/a");
        let (workspace, _) = project
            .create(&place, "one/two", &[".env".into()])
            .await
            .unwrap();
        fs::write(place.join(".gitattributes"), "*.bin filter=large\n").unwrap();
        fs::write(place.join("a.bin"), "large\n").unwrap();
        project.commit(&workspace, "work").await.unwrap().unwrap();
        let git = top.join(".git");
        let mode = |path: PathBuf| path.metadata().unwrap().mode() & 0o7777;
        for name in [
            "objects/pack",
            "refs/heads/one",
            "logs/refs/heads/one",
            "lfs",
            "lfs/objects",
        ] {
            assert_eq!(
                mode(git.join(name)) & 0o777,
                folders & 0o777,
                "{umask} {shared} {name}"
            );
        }
        assert!(fs::read_dir(git.join("objects")).unwrap().count() >= before);
        for name in ["refs/heads/one/two", "logs/refs/heads/one/two"] {
            assert_eq!(mode(git.join(name)), files, "{umask} {shared} {name}");
        }
        // Our own folder stays closed, whatever the project allows.
        assert_eq!(mode(place), 0o700);
    }
}

/// Shows in the log of every system what a user waits for.
#[tokio::test]
async fn how_long_a_session_waits() {
    needs_fence!();
    let sample = Sample::alone();
    let project = sample.open().await;
    let mut times = Vec::new();
    let mut last = std::time::Instant::now();
    let mut lap = |what: &str| {
        times.push(format!("{what} {} ms", last.elapsed().as_millis()));
        last = std::time::Instant::now();
    };
    let place = sample.place("a");
    let (workspace, _) = project
        .create(&place, "new", &[".env".into()])
        .await
        .unwrap();
    lap("create");
    let nothing = common::Place::new(&sample.folder).fence();
    nothing.run("true").await.unwrap();
    lap("an empty command");
    fs::write(place.join("new"), "x").unwrap();
    project.unmerged(&workspace).await.unwrap();
    lap("count");
    project.commit(&workspace, "work").await.unwrap().unwrap();
    lap("commit");
    project
        .remove(&workspace, &sample.workspaces())
        .await
        .unwrap();
    lap("remove");
    common::say(&format!("TIMES: {}", times.join(", ")));
}

/// The hooks and settings that could start something or send more than wanted.
const TRAPS: &str = "mkdir -p .git/hooks && for hook in pre-push pre-commit post-commit \
     prepare-commit-msg commit-msg reference-transaction; do
       printf '#!/bin/sh\\necho %s >> \"%s/hooks-ran\"\\n' $hook \"$PWD/..\" > .git/hooks/$hook
       chmod +x .git/hooks/$hook; done
     git config push.followTags true && git config push.recurseSubmodules on-demand &&
     git config push.default matching && git tag -a -m secret secret";

const LINE: &str = "Essorun-Run: 1";

#[tokio::test]
async fn the_commit_of_a_run_is_found_again() {
    needs_fence!();
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[]).await;
    let find = async |line| project.find_commit(&workspace, line).await.unwrap();
    assert_eq!(find(LINE).await, None);
    assert_eq!(project.new_commit(&workspace).await.unwrap(), None);

    fs::write(workspace.folder.join("new"), "x").unwrap();
    let message = format!("nightly\n\nSay {LINE} loudly\n\n{LINE}");
    let made = project.commit(&workspace, &message).await.unwrap();
    assert_eq!(find(LINE).await, made);
    assert_eq!(project.new_commit(&workspace).await.unwrap(), made);
    // Only the whole line counts.
    assert_eq!(find("Essorun-Run: ").await, None);
    assert_eq!(find("Essorun-Run: 12").await, None);
    assert!(project.has_branch("essorun/job/a").await.unwrap());
    assert!(!project.has_branch("essorun/job").await.unwrap());
}

#[tokio::test]
async fn only_the_commit_goes_to_the_remote_and_nothing_starts() {
    needs_fence!();
    let sample = Sample::with_remote();
    let (project, workspace) = sample.workspace(&[]).await;
    let remote = project.remote().await.unwrap().unwrap();
    assert_eq!(remote.main_branch, "main");
    assert_eq!(remote.address, "../remote.git");
    assert_eq!(remote.repository, None);
    fs::write(workspace.folder.join("new"), "x").unwrap();
    // The traps work when somebody pushes in the usual way.
    sh(&sample.project, TRAPS);
    sample.git("push -q origin main:refs/heads/by-hand");
    let ran = sample.folder.join("hooks-ran");
    assert!(fs::read_to_string(&ran).unwrap().contains("pre-push"));
    let there = |sample: &Sample| sample.git("ls-remote origin");
    assert!(there(&sample).contains("refs/tags/secret"));
    fs::remove_file(&ran).unwrap();
    sample.git("push -q origin :refs/tags/secret");
    let _ = fs::remove_file(&ran);

    let commit = project.commit(&workspace, LINE).await.unwrap().unwrap();
    assert_eq!(
        project.run_branches(&remote).await.unwrap(),
        [] as [&str; 0]
    );
    let before = there(&sample);
    let push = async |commit: &str| {
        let time = Duration::from_secs(30);
        project.push(&remote, &workspace, LINE, commit, time).await
    };
    push(&commit).await.unwrap();
    // It is there already, so this changes nothing.
    push(&commit).await.unwrap();
    let line = format!("{commit}\trefs/heads/{}", workspace.branch);
    let new: Vec<String> = there(&sample)
        .lines()
        .filter(|line| !before.contains(line))
        .map(str::to_owned)
        .collect();
    assert_eq!(new, [line]);
    assert!(!ran.exists(), "{:?}", fs::read_to_string(&ran));
    let branches = project.run_branches(&remote).await.unwrap();
    assert_eq!(branches, [workspace.branch.as_str()]);

    // Somebody else worked on the branch. Nothing is overwritten.
    fs::write(workspace.folder.join("more"), "x").unwrap();
    let next = project.commit(&workspace, "two").await.unwrap().unwrap();
    let said = reason(push(&next).await);
    assert!(said.contains("never overwrites"), "{said}");
    assert!(there(&sample).contains(&commit));
}

/// Everybody can see what is pushed. So only the commit of the run goes out.
#[tokio::test]
async fn a_push_never_takes_other_commits_with_it() {
    needs_fence!();
    let sample = Sample::with_remote();
    let (project, workspace) = sample.workspace(&[]).await;
    let remote = project.remote().await.unwrap().unwrap();
    let push = async |commit: &str| {
        let time = Duration::from_secs(30);
        project.push(&remote, &workspace, LINE, commit, time).await
    };
    let pushed = || sample.git("ls-remote origin").contains(&workspace.branch);
    // A commit by hand, and then one of the run.
    sh(&workspace.folder, "git commit -q --allow-empty -m private");
    let by_hand = sh(&workspace.folder, "git rev-parse HEAD");
    fs::write(workspace.folder.join("new"), "x").unwrap();
    let commit = project.commit(&workspace, LINE).await.unwrap().unwrap();
    for commit in [&by_hand, &commit] {
        let why = reason(push(commit).await);
        assert!(why.contains("this run did not make"), "{why}");
        assert!(!pushed());
    }

    // The main branch of the remote has it now, and even more. Git here does not
    // know that yet.
    sample.git(&format!("push -q origin {by_hand}:refs/heads/for-all"));
    sh(
        &sample.folder.join("colleague"),
        "git pull -q --no-rebase --no-edit origin for-all && git commit -q --allow-empty -m more &&
         git push -q origin main && git push -q origin :for-all",
    );
    let before = sample.git("for-each-ref");
    push(&commit).await.unwrap();
    assert!(pushed());
    assert_eq!(sample.git("for-each-ref"), before);
}

/// Who works with a copy of a project pushes there, and not to the project.
#[tokio::test]
async fn a_project_that_pushes_to_a_copy_is_refused() {
    let sample = Sample::alone();
    let project = sample.open().await;
    sample.git("remote add origin https://github.com/ada/my-app.git");
    sample.git("remote add copy https://github.com/me/my-app.git");
    let address = async || project.remote().await.map(|remote| remote.unwrap().address);
    assert!(address().await.is_ok());
    for (setting, value) in [
        ("remote.pushDefault", "copy"),
        ("branch.main.pushRemote", "copy"),
        ("remote.origin.pushurl", "git@github.com:me/my-app.git"),
        (
            "url.https://example.org/.pushInsteadOf",
            "https://github.com/",
        ),
    ] {
        sample.git(&format!("config {setting} {value}"));
        let why = reason(address().await);
        assert!(why.contains("without --pull-request"), "{setting}: {why}");
        sample.git(&format!("config --unset {setting}"));
    }
    // The same project, only with another way to log in.
    for (setting, value) in [
        ("remote.pushDefault", "origin"),
        ("remote.origin.pushurl", "git@github.com:Ada/my-app"),
        ("url.git@github.com:.pushInsteadOf", "https://github.com/"),
    ] {
        sample.git(&format!("config {setting} {value}"));
        let address = address().await.unwrap();
        let is_ssh = address.starts_with("git@github.com:");
        assert_eq!(
            is_ssh,
            setting != "remote.pushDefault",
            "{setting}: {address}"
        );
        sample.git(&format!("config --unset {setting}"));
    }

    // It can change after the job was added.
    let remote = project.remote().await.unwrap().unwrap();
    let workspace = Workspace {
        folder: sample.place("a"),
        branch: "a".into(),
        start: sample.git("rev-parse HEAD"),
    };
    for setting in ["remote.pushDefault", "branch.a.pushRemote"] {
        sample.git(&format!("config {setting} copy"));
        let time = Duration::from_secs(1);
        let pushed = project.push(&remote, &workspace, LINE, &workspace.start, time);
        let why = reason(pushed.await);
        assert!(why.contains(setting), "{why}");
        sample.git(&format!("config --unset {setting}"));
    }
}

/// A new run branch has no override for the default push remote.
#[tokio::test]
async fn a_fork_as_push_default_is_refused_even_when_main_pushes_to_origin() {
    let sample = Sample::in_temp().add_remote();
    sample.git("remote add fork ../fork.git");
    sample.git("config remote.pushDefault fork");
    sample.git("config branch.main.pushRemote origin");
    assert_eq!(
        sample.git("rev-parse --symbolic-full-name '@{push}'"),
        "refs/remotes/origin/main"
    );

    let project = sample.open().await;
    let why = reason(project.remote().await);
    assert!(why.contains("remote.pushDefault"), "{why}");
}

/// The remote can get a branch between listing it and sending the commit.
#[tokio::test]
async fn a_push_never_updates_a_branch_created_after_the_remote_check() {
    let sample = Sample::in_temp().add_remote();
    let project = sample.open().await;
    let workspace = Workspace {
        folder: sample.project.clone(),
        branch: "essorun/job/a".into(),
        start: sample.git("fetch -q origin && git rev-parse origin/main"),
    };
    sample.git(&format!("switch -q -c {} origin/main", workspace.branch));
    fs::write(workspace.folder.join("new"), "x").unwrap();
    let commit = sample.git(&format!(
        "add new && git commit -q -m '{LINE}' && git rev-parse HEAD"
    ));
    let remote_folder = sample.folder.join("remote.git");
    let ssh = sample.folder.join("ssh");
    fs::write(
        &ssh,
        format!(
            r#"#!/bin/sh
cd {} || exit 1
case "$2" in
  git-receive-pack*)
    git --git-dir=remote.git update-ref refs/heads/{} refs/heads/main || exit 1
    ;;
esac
exec sh -c "$2"
"#,
            quoted(&sample.folder),
            workspace.branch,
        ),
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    sample.git("config ssh.variant simple");
    sample.git(&format!("config core.sshCommand {}", quoted(&ssh)));
    sample.git("remote set-url origin test:remote.git");
    let remote = project.remote().await.unwrap().unwrap();
    let result = project
        .push(&remote, &workspace, LINE, &commit, Duration::from_secs(10))
        .await;
    let base = sh(&remote_folder, "git rev-parse main");
    let there = sh(
        &remote_folder,
        &format!("git rev-parse {}", workspace.branch),
    );
    assert_eq!(there, base, "push returned {result:?}");
    assert!(result.is_err(), "push returned {result:?}");
}

/// A new login for the same place is no other place. The old one may not work any more.
#[tokio::test]
async fn a_push_needs_the_same_remote_as_at_the_start() {
    let sample = Sample::alone();
    let project = sample.open().await;
    sample.git("remote add origin http://ada:old@127.0.0.1:1/x.git");
    let remote = project.remote().await.unwrap().unwrap();
    let workspace = Workspace {
        folder: sample.place("a"),
        branch: "a".into(),
        start: sample.git("rev-parse HEAD"),
    };
    let time = Duration::from_secs(20);
    for (address, expected) in [
        ("http://ada:new@127.0.0.1:1/x.git", "could not be reached"),
        ("http://ada:old@127.0.0.1:1/y.git", "git remote set-url"),
        ("http://ada:old@127.0.0.1:2/x.git", "git remote set-url"),
    ] {
        sample.git(&format!("remote set-url origin {address}"));
        let pushed = project.push(&remote, &workspace, LINE, &workspace.start, time);
        let why = reason(pushed.await);
        assert!(why.contains(expected), "{address}: {why}");
    }
    sample.git("remote remove origin");
    let pushed = project.push(&remote, &workspace, LINE, &workspace.start, time);
    let why = reason(pushed.await);
    assert!(why.contains("git remote set-url"), "{why}");
}

/// Git follows only one rule for an address. We already followed the first one, and
/// Git would follow the second one after that.
#[tokio::test]
async fn two_rules_for_an_address_do_not_lead_to_another_place() {
    needs_fence!();
    let sample = Sample::with_remote();
    let other = sample.folder.join("other.git");
    sh(&sample.folder, "git clone -q --bare project other.git");
    let real = sample.folder.join("remote.git");
    sample.git(&format!(
        "config url.{}.insteadOf {}",
        other.display(),
        real.display()
    ));
    sample.git(&format!("config url.{}.insteadOf short:x", real.display()));
    sample.git("remote set-url origin short:x");
    let (project, workspace) = sample.workspace(&[]).await;
    let remote = project.remote().await.unwrap().unwrap();
    assert_eq!(Path::new(&remote.address), real);
    fs::write(workspace.folder.join("new"), "x").unwrap();
    let commit = project.commit(&workspace, LINE).await.unwrap().unwrap();
    let time = Duration::from_secs(30);
    let pushed = project.push(&remote, &workspace, LINE, &commit, time).await;
    let why = reason(pushed);
    assert!(why.contains("insteadOf"), "{why}");
    assert_eq!(sh(&other, "git for-each-ref refs/heads/essorun"), "");
}

/// A rule for another address must not take effect when the login is stripped.
#[tokio::test]
async fn stripping_a_username_does_not_change_the_fetch_destination() {
    let sample = Sample::in_temp().add_remote();
    let cached = sample.git("rev-parse origin/main");
    let other = sample.folder.join("remote.git");
    assert_ne!(sh(&other, "git rev-parse main"), cached);
    sample.git("remote set-url origin http://ada@127.0.0.1:1/my-app.git");
    sample.git(&format!(
        "config url.{}.insteadOf http://127.0.0.1:1/my-app.git",
        other.display()
    ));

    let project = sample.open().await;
    let remote = project.remote().await.unwrap().unwrap();
    let started = project.run_start(&remote).await;
    assert_eq!(sample.git("rev-parse origin/main"), cached, "{started:?}");
    if let Ok((commit, source)) = started {
        assert_eq!(commit, cached, "{source:?}");
    }
}

/// Git's own manual shows how to shorten an address, such as `gh:owner/name`.
#[tokio::test]
async fn a_short_address_leads_to_the_right_repository() {
    let sample = Sample::alone();
    sample.git("remote add origin gh:ada/my-app");
    sample.git("config url.https://github.com/.insteadOf gh:");
    let remote = sample.open().await.remote().await.unwrap().unwrap();
    assert_eq!(remote.address, "https://github.com/ada/my-app");
    assert_eq!(remote.repository.as_deref(), Some("github.com/ada/my-app"));
    assert!(PullRequest::new(&remote, "a").is_some());
    // A copy on this machine stands in for the one on GitHub.
    let copy = sample.folder.join("copy.git");
    sample.git("config --unset url.https://github.com/.insteadOf");
    sample.git("remote set-url origin https://github.com/ada/my-app.git");
    let rule = format!("url.{}.insteadOf", copy.display());
    sample.git(&format!("config {rule} https://github.com/ada/my-app.git"));
    let remote = sample.open().await.remote().await.unwrap().unwrap();
    assert_eq!(Path::new(&remote.address), copy);
    assert_eq!(remote.repository.as_deref(), Some("github.com/ada/my-app"));
}

/// With several fetch URLs, Git uses the first one and the mirror stands in for
/// that repository when Essorun makes the pull request.
#[tokio::test]
async fn a_mirrored_remote_uses_its_first_fetch_url_for_the_pull_request() {
    let sample = Sample::in_temp().add_remote();
    let first = "https://github.com/ada/my-app.git";
    let other = "https://github.com/bob/other.git";
    sample.git(&format!("remote set-url origin {first}"));
    sample.git(&format!("remote set-url --add origin {other}"));
    sample.git(&format!(
        "config url.{}.insteadOf {first}",
        sample.folder.join("remote.git").display()
    ));
    sample.git(&format!("config remote.origin.pushurl {first}"));

    let remote = sample.open().await.remote().await.unwrap().unwrap();
    assert_eq!(remote.repository.as_deref(), Some("github.com/ada/my-app"));
}

/// Takes one connection after the other until somebody logs in. Returns the login,
/// and whether one of the words was in the arguments of a program at that moment.
fn wait_for_login(server: &std::net::TcpListener, words: &[&str]) -> (String, bool) {
    use std::io::{BufRead, BufReader, Write};
    loop {
        let (mut line, _) = server.accept().unwrap();
        let request = BufReader::new(line.try_clone().unwrap()).lines();
        let request = request
            .map_while(Result::ok)
            .take_while(|line| !line.is_empty());
        let mut login = None;
        for part in request {
            if let Some(found) = part.strip_prefix("Authorization: Basic ") {
                login = Some(found.to_owned());
            }
        }
        let (status, seen) = match &login {
            Some(_) => ("500 No", words.iter().any(|word| runs(word))),
            None => ("401 Who", false),
        };
        let answer = format!(
            "HTTP/1.1 {status}\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\n\
             Connection: close\r\n\r\n"
        );
        line.write_all(answer.as_bytes()).unwrap();
        if let Some(login) = login {
            return (login, seen);
        }
    }
}

/// Every user of the machine can see the arguments of all programs, and Git gives
/// the whole address of a remote to its own helpers.
#[tokio::test]
async fn a_password_in_an_address_is_never_an_argument() {
    let sample = Sample::alone();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let (written, meant) = (format!("pass%40{port}"), format!("pass@{port}"));
    let address = format!("http://ada:{written}@127.0.0.1:{port}/x.git");
    sample.git(&format!("remote add origin {address}"));
    let login = sh(&sample.folder, &format!("printf 'ada:{meant}' | base64"));
    let project = sample.open().await;
    let remote = project.remote().await.unwrap().unwrap();
    assert_eq!(remote.address, address);

    let watch = std::thread::spawn(move || {
        let words = [written.as_str(), meant.as_str()];
        [0; 3].map(|_| wait_for_login(&server, &words))
    });
    // The trap works when somebody uses Git in the usual way.
    let trap = plain(
        &sample.project,
        "GIT_TERMINAL_PROMPT=0 git ls-remote origin",
    );
    assert!(!trap.status.success());
    assert_eq!(
        project.run_branches(&remote).await.unwrap(),
        [] as [&str; 0]
    );
    let why = reason(project.run_start(&remote).await);
    assert!(!why.contains("pass"), "{why}");
    let seen = watch.join().unwrap();
    assert_eq!(
        seen,
        [
            (login.clone(), true),
            (login.clone(), false),
            (login, false)
        ]
    );
}

#[tokio::test]
async fn removing_a_pushed_branch_keeps_its_password_out_of_errors_and_arguments() {
    let sample = Sample::alone();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let (written, meant) = (format!("pass%40{port}"), format!("pass@{port}"));
    let address = format!("http://ada:{written}@127.0.0.1:{port}/x.git");
    sample.git(&format!("remote add origin {address}"));
    let login = sh(&sample.folder, &format!("printf 'ada:{meant}' | base64"));
    let project = sample.open().await;
    let remote = project.remote().await.unwrap().unwrap();
    let watch =
        std::thread::spawn(move || wait_for_login(&server, &[written.as_str(), meant.as_str()]));
    let why = reason(
        project
            .remove_pushed(
                &remote,
                "essorun/nightly/one",
                &sample.git("rev-parse HEAD"),
                Duration::from_secs(5),
            )
            .await,
    );
    assert!(!why.contains("pass") && !why.contains("127.0.0.1"), "{why}");
    assert_eq!(watch.join().unwrap(), (login, false));
}

/// The remote says that the project is on another machine now. That one must not get
/// the password.
#[tokio::test]
async fn a_password_in_an_address_goes_to_no_other_machine() {
    use std::io::{BufRead, BufReader, Write};
    let sample = Sample::alone();
    let [first, second] = [0; 2].map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let port = |server: &std::net::TcpListener| server.local_addr().unwrap().port();
    let (here, other) = (port(&first), port(&second));
    // Answers every request, and returns what it was sent. `/end` ends it.
    let serve = |server: std::net::TcpListener, answer: String| {
        std::thread::spawn(move || {
            let mut all = String::new();
            loop {
                let (mut line, _) = server.accept().unwrap();
                let request = BufReader::new(line.try_clone().unwrap()).lines();
                let request = request
                    .map_while(Result::ok)
                    .take_while(|line| !line.is_empty());
                let request = request.collect::<Vec<_>>().join("\n");
                let answer = format!("{answer}Content-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = line.write_all(answer.as_bytes());
                if request.contains("/end") {
                    return all;
                }
                all += &request;
            }
        })
    };
    let there = format!("http://localhost:{other}/x.git/info/refs?service=git-upload-pack");
    let moved = format!("HTTP/1.1 302 Moved\r\nLocation: {there}\r\n");
    let who = "HTTP/1.1 401 Who\r\nWWW-Authenticate: Basic realm=\"x\"\r\n";
    let servers = [serve(first, moved), serve(second, who.into())];
    sample.git(&format!(
        "remote add origin http://ada:secret@127.0.0.1:{here}/x.git"
    ));
    let project = sample.open().await;
    let remote = project.remote().await.unwrap().unwrap();
    assert_eq!(
        project.run_branches(&remote).await.unwrap(),
        [] as [&str; 0]
    );
    for port in [here, other] {
        let mut end = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        end.write_all(b"GET /end HTTP/1.1\r\n\r\n").unwrap();
    }
    let [_, asked] = servers.map(|server| server.join().unwrap());
    assert!(
        asked.contains("/x.git/info/refs"),
        "it was not asked: {asked}"
    );
    assert!(!asked.contains("Authorization"), "{asked}");
}

#[tokio::test]
async fn a_push_that_fails_is_explained_without_the_address() {
    let sample = Sample::alone();
    let project = sample.open().await;
    assert_eq!(project.remote().await.unwrap(), None);
    let time = Duration::from_secs(1);
    let workspace = Workspace {
        folder: sample.place("a"),
        branch: "a".into(),
        start: sample.git("rev-parse HEAD"),
    };
    let push = async |address: &str| {
        sample.git("remote remove origin || true");
        sample.git(&format!("remote add origin {address}"));
        let remote = Remote {
            address: address.into(),
            main_branch: "main".into(),
            repository: None,
        };
        reason(
            project
                .push(&remote, &workspace, LINE, &workspace.start, time)
                .await,
        )
    };
    let gone = push("../secret-name.git").await;
    assert!(gone.contains("does not have this project"), "{gone}");
    // It takes the connection and then says nothing.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("git://{}/secret-name", silent.local_addr().unwrap());
    let late = push(&address).await;
    assert!(late.contains("within 1 seconds"), "{late}");
    assert!(!gone.contains("secret-name") && !late.contains("secret-name"));
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn what_the_user_commits_during_a_check_stays_in_the_commit() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(folder, "echo setup > setup-report");
        project.begin_work(&workspace, true).await.unwrap();
        sh(
            folder,
            "echo old > taken-back; git add taken-back; git commit -qm before; \
             rm taken-back; echo agent > good; echo agent > shared",
        );
        assert!(project.end_work(&workspace).await.unwrap());
        // The check runs now, and the user commits something by hand.
        sh(
            folder,
            "echo check > check-report; echo hand > hand; echo hand > file; echo hand > shared; \
             git add hand file shared setup-report check-report; git commit -qm after",
        );
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only {commit}^ {commit}")),
            "good\ntaken-back"
        );
        assert_eq!(sample.git(&format!("show {commit}:shared")), "hand");
        assert_eq!(sample.git(&format!("show {commit}:setup-report")), "setup");
        assert_eq!(sample.git(&format!("show {commit}:check-report")), "check");
    })
    .await;
}

/// Everything in a folder, without the times.
fn contents(folder: &Path) -> BTreeMap<PathBuf, String> {
    let mut all = BTreeMap::new();
    let mut waiting = vec![folder.to_owned()];
    while let Some(next) = waiting.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            let data = path.symlink_metadata().unwrap();
            let text = if data.is_dir() {
                waiting.push(path.clone());
                "folder".into()
            } else if data.is_symlink() {
                format!("link to {:?}", fs::read_link(&path).unwrap())
            } else {
                let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
                format!("{} {text}", data.mode() & 0o100 != 0)
            };
            all.insert(path.strip_prefix(folder).unwrap().to_owned(), text);
        }
    }
    all
}

/// The check changes the workspace in every way that we know, and then it is cut off.
async fn puts_the_work_back(sample: &Sample) {
    let (project, workspace) = sample.workspace(&[".env"]).await;
    let (folder, place) = (&workspace.folder, sample.folder.join("set-aside"));
    let outside = sample.folder.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("deep"), "not yours\n").unwrap();
    sh(
        folder,
        "echo setup > from-setup; mkdir data; echo old > data/cache",
    );
    project.begin_work(&workspace, true).await.unwrap();
    sh(
        folder,
        "echo agent > file; echo agent > new; echo run > tool; chmod 755 tool; rm CLAUDE.md;
         mkdir -p empty/inner gone/deep; echo deep > gone/deep/file; ln -s new link;
         echo agent > 'with space'; mkdir swapped; echo swapped > swapped/file; echo f > turned",
    );
    // Before the first check there is nothing to do.
    assert_eq!(project.leftovers(&workspace, true).await.unwrap(), None);
    assert!(project.end_work(&workspace).await.unwrap());
    let before = contents(folder);
    let git = contents(&sample.project);

    assert_eq!(project.leftovers(&workspace, true).await.unwrap(), None);
    same(&contents(folder), &before);

    sh(
        folder,
        &format!(
            "echo check > file; rm new; chmod 644 tool; echo back > CLAUDE.md; rmdir empty/inner;
             rm -r gone; ln -s {} gone; rm link; ln -s file link; echo check > 'with space';
             rm -r swapped; echo file > swapped; rm turned; mkdir turned; echo x > turned/x;
             mkdir test-db; echo db > test-db/file; echo check > data/made; echo more > report;
             echo changed > from-setup; echo x > sub/another",
            quoted(&outside)
        ),
    );
    let found = project.leftovers(&workspace, true).await.unwrap().unwrap();
    assert!(found.moves);
    assert!(found.stay.is_empty(), "{:?}", found.stay);
    project.restore_work(&workspace, &place).await.unwrap();
    same(&contents(folder), &before);
    assert_eq!(
        fs::read_to_string(outside.join("deep")).unwrap(),
        "not yours\n"
    );
    let moved = contents(&place.join("1"));
    for (name, text) in [
        ("file", "false check\n"),
        ("turned/x", "false x\n"),
        ("test-db/file", "false db\n"),
        ("data/made", "false check\n"),
        ("report", "false more\n"),
        ("sub/another", "false x\n"),
        ("swapped", "false file\n"),
    ] {
        assert_eq!(moved[Path::new(name)], text, "{name}");
    }
    assert!(moved[Path::new("gone")].starts_with("link to"));
    assert_eq!(fs::read_dir(&place).unwrap().count(), 1);

    assert_eq!(project.leftovers(&workspace, true).await.unwrap(), None);
    project.restore_work(&workspace, &place).await.unwrap();
    assert_eq!(fs::read_dir(&place).unwrap().count(), 1);

    // The Git folder of the project has only more objects and our own notes.
    let now = contents(&sample.project);
    let is_ours = |path: &Path| {
        let path = path.to_string_lossy();
        path.contains(".git/objects") || path.contains("essorun-")
    };
    for (path, text) in &git {
        assert!(is_ours(path) || now.get(path) == Some(text), "{path:?}");
    }

    // Nobody has the old content of an ignored file.
    sh(folder, "echo changed > data/cache");
    let found = project.leftovers(&workspace, true).await.unwrap().unwrap();
    assert!(!found.moves);
    assert_eq!(found.stay, [PathBuf::from("data/cache")]);
    project.restore_work(&workspace, &place).await.unwrap();
    assert_eq!(
        fs::read_to_string(folder.join("data/cache")).unwrap(),
        "changed\n"
    );

    let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
    assert_eq!(sample.git(&format!("show {commit}:file")), "agent");
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn work_comes_back_after_a_check_that_was_cut_off() {
    essorun_workspace::testing::without_fence(puts_the_work_back(&Sample::in_temp())).await;
}

#[tokio::test]
async fn work_comes_back_in_the_fence_too() {
    needs_fence!();
    puts_the_work_back(&Sample::alone()).await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn nothing_changes_when_the_leftovers_cannot_be_moved() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let (folder, place) = (&workspace.folder, sample.folder.join("set-aside"));
        sh(folder, "echo agent > file; echo agent > sub/file");
        assert!(project.end_work(&workspace).await.unwrap());
        sh(
            folder,
            "echo check > file; echo check > sub/file; mkdir made; chmod 555 sub",
        );
        let before = contents(folder);

        let why = reason(project.leftovers(&workspace, false).await);
        assert!(why.contains("may still run"), "{why}");
        assert!(project.leftovers(&workspace, true).await.unwrap().is_some());
        // "file" and "made" can move, but nobody may change the folder "sub".
        let why = reason(project.restore_work(&workspace, &place).await);
        assert!(
            why.contains("Nothing in the workspace was changed"),
            "{why}"
        );
        same(&contents(folder), &before);
        assert!(!place.exists());

        let memory = Path::new("/dev/shm");
        let disk = |path: &Path| path.metadata().map(|data| data.dev()).ok();
        if disk(memory).is_some_and(|other| Some(other) != disk(folder)) {
            let other = tempfile::tempdir_in(memory).unwrap();
            let place = other.path().join("set-aside");
            let why = reason(project.restore_work(&workspace, &place).await);
            assert!(why.contains("another disk"), "{why}");
            same(&contents(folder), &before);
            assert!(!place.exists());
        } else {
            common::not_tested("there is no second disk");
        }

        // Later it works.
        sh(folder, "chmod 755 sub");
        project.restore_work(&workspace, &place).await.unwrap();
        assert_eq!(
            fs::read_to_string(folder.join("sub/file")).unwrap(),
            "agent\n"
        );
        assert!(!folder.join("made").exists());
        assert!(place.join("1/made").is_dir());
    })
    .await;
}

/// The agent works, and then a check is cut off. Gives back what the history would say.
async fn cut_off(
    sample: &Sample,
    copy: &[&str],
    before: &str,
    check: &str,
) -> (Project, Workspace, PathBuf, Vec<PathBuf>) {
    let (project, workspace) = sample.workspace(copy).await;
    let place = sample.folder.join("set-aside");
    sh(&workspace.folder, before);
    assert!(project.end_work(&workspace).await.unwrap());
    project.mark_check(&workspace, true).await.unwrap();
    sh(&workspace.folder, check);
    let found = project.leftovers(&workspace, true).await.unwrap().unwrap();
    project.restore_work(&workspace, &place).await.unwrap();
    (project, workspace, place, found.stay)
}

/// Is told where the restore is. Other tests can come here too, so it looks for itself.
#[cfg(debug_assertions)]
static SAVES: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

#[cfg(debug_assertions)]
fn saves_in_the_middle(_: &str) {
    let mut saves = SAVES.lock().unwrap();
    let Some(folder) = saves.as_ref() else {
        return;
    };
    let is_back = fs::read_to_string(folder.join("a")).is_ok_and(|text| text == "agent\n");
    if is_back && !folder.join("b").exists() {
        fs::write(folder.join("a"), "user a\n").unwrap();
        fs::write(folder.join("b"), "user b\n").unwrap();
        *saves = None;
    }
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn what_the_user_saves_during_the_restore_is_never_lost() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let (folder, place) = (&workspace.folder, sample.folder.join("set-aside"));
        sh(folder, "echo agent > a; echo agent > b");
        assert!(project.end_work(&workspace).await.unwrap());
        sh(folder, "echo check > a; echo check > b; echo check > c");
        assert!(project.leftovers(&workspace, true).await.unwrap().is_some());
        // "a" is back, and "b" is not back yet.
        *SAVES.lock().unwrap() = Some(folder.clone());
        let _ = essorun_workspace::testing::POINT.set(saves_in_the_middle);
        let why = reason(project.restore_work(&workspace, &place).await);
        assert!(SAVES.lock().unwrap().is_none(), "the test proves something");
        assert!(
            !why.contains("Nothing in the workspace was changed"),
            "{why}"
        );
        assert!(why.contains(place.to_str().unwrap()), "{why}");
        let read = |path: &Path| fs::read_to_string(path).unwrap();
        assert_eq!(read(&folder.join("a")), "user a\n");
        assert_eq!(read(&folder.join("b")), "user b\n");
        assert_eq!(read(&place.join("1/a")), "check\n");
        assert_eq!(read(&place.join("1/b")), "check\n");

        // The next try does the rest, and keeps those too.
        assert!(
            project
                .leftovers(&workspace, true)
                .await
                .unwrap()
                .unwrap()
                .moves
        );
        project.restore_work(&workspace, &place).await.unwrap();
        for name in ["a", "b"] {
            assert_eq!(read(&folder.join(name)), "agent\n");
            let kept = fs::read_dir(&place).unwrap();
            let kept = kept.map(|entry| fs::read_to_string(entry.unwrap().path().join(name)));
            let kept: Vec<_> = kept.flatten().collect();
            for text in ["check\n".to_owned(), format!("user {name}\n")] {
                assert!(kept.contains(&text), "{name}: {kept:?}");
            }
        }
        assert!(!folder.join("c").exists());
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn a_check_that_has_ended_has_nothing_to_put_back() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        sh(&workspace.folder, "echo agent > a");
        assert!(project.end_work(&workspace).await.unwrap());
        project.mark_check(&workspace, true).await.unwrap();
        sh(&workspace.folder, "echo check > a");
        // "Try again" after a problem does not open the work.
        assert!(!project.resume_work(&workspace, false).await.unwrap());
        assert!(project.leftovers(&workspace, true).await.unwrap().is_some());

        project.mark_check(&workspace, false).await.unwrap();
        assert!(!project.resume_work(&workspace, false).await.unwrap());
        assert_eq!(project.leftovers(&workspace, true).await.unwrap(), None);
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn what_cannot_be_put_back_is_named() {
    essorun_workspace::testing::without_fence(async {
        let names = |all: &[&str]| all.iter().map(PathBuf::from).collect::<Vec<_>>();

        // The journal of a database stays beside it. Everything else that is new goes.
        let sample = Sample::in_temp();
        let (_project, workspace, place, stay) = cut_off(
            &sample,
            &[],
            "mkdir data; echo old > data/dev.db; echo old > data/same.db; echo agent > a",
            "echo new > data/dev.db; echo x > data/dev.db-journal; echo x > data/dev.db-wal;
             echo x > data/same.db-wal; echo x > data/dev; echo x > data/other",
        )
        .await;
        let folder = &workspace.folder;
        assert_eq!(
            stay,
            names(&["data/dev.db", "data/dev.db-journal", "data/dev.db-wal"])
        );
        assert!(stay.iter().all(|path| folder.join(path).exists()));
        for path in ["data/same.db-wal", "data/dev", "data/other"] {
            assert!(
                place.join("1").join(path).exists() && !folder.join(path).exists(),
                "{path}"
            );
        }

        // Named pipes move, a new ".git" and a changed copy stay.
        let sample = Sample::in_temp();
        let (project, workspace, place, stay) = cut_off(
            &sample,
            &[".env"],
            "echo data/ > .gitignore; mkdir lib; echo agent > lib/a; mkfifo old gone",
            "mkfifo pipe sub/pipe; rm gone; git init -q lib; echo check > .env",
        )
        .await;
        let folder = &workspace.folder;
        assert_eq!(stay, names(&[".env", "gone", "lib/.git"]));
        for path in ["pipe", "sub/pipe"] {
            assert!(
                place.join("1").join(path).exists() && !folder.join(path).exists(),
                "{path}"
            );
        }
        assert!(folder.join("old").exists() && folder.join("lib/.git").exists());
        assert_eq!(fs::read_to_string(folder.join("lib/a")).unwrap(), "agent\n");
        assert_eq!(fs::read_to_string(folder.join(".env")).unwrap(), "check\n");
        drop(project);

        // The setup loaded the content, and Git knows only the small text.
        let sample = Sample::in_temp();
        let script = sample.folder.join("large.sh");
        fs::write(&script, LARGE).unwrap();
        let clean = quoted(Path::new(&format!("sh {}", quoted(&script))));
        sample.git(&format!("config filter.large.clean {clean}"));
        sample.git("config filter.large.smudge cat");
        sample.git("config filter.large.required true");
        sh(
            &sample.project,
            "echo '*.bin filter=large' > .gitattributes; echo content > data.bin; git add -A;
             git commit -qm large",
        );
        let (project, workspace) = sample.workspace(&[]).await;
        let (folder, place) = (&workspace.folder, sample.folder.join("set-aside"));
        assert!(
            fs::read_to_string(folder.join("data.bin"))
                .unwrap()
                .starts_with("version")
        );
        sh(folder, "echo content > data.bin");
        project.begin_work(&workspace, true).await.unwrap();
        sh(folder, "echo agent > a; echo agent > z");
        assert!(project.end_work(&workspace).await.unwrap());
        sh(folder, "echo check > data.bin; echo check > a; rm z");
        let found = project.leftovers(&workspace, true).await.unwrap().unwrap();
        assert_eq!(found.stay, names(&["data.bin"]));
        project.restore_work(&workspace, &place).await.unwrap();
        assert_eq!(
            fs::read_to_string(folder.join("data.bin")).unwrap(),
            "check\n"
        );
        for name in ["a", "z"] {
            assert_eq!(fs::read_to_string(folder.join(name)).unwrap(), "agent\n");
        }
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn a_journal_that_git_does_not_ignore_stays_too() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace, place, stay) = cut_off(
            &sample,
            &[],
            "echo '*.db' >> .gitignore; echo old > dev.db; echo old > same.db; echo agent > a",
            "echo new > dev.db; for end in journal wal shm old; do echo x > dev.db-$end; done;
             echo x > same.db-journal; echo x > dev.db-journal-2",
        )
        .await;
        let folder = &workspace.folder;
        let names = ["dev.db", "dev.db-journal", "dev.db-shm", "dev.db-wal"];
        assert_eq!(stay, names.map(PathBuf::from));
        assert!(stay.iter().all(|path| folder.join(path).exists()));
        for path in ["dev.db-old", "same.db-journal", "dev.db-journal-2"] {
            assert!(
                place.join("1").join(path).exists() && !folder.join(path).exists(),
                "{path}"
            );
        }
        // They are from the check, so they are not in the commit.
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only {commit}^ {commit}")),
            ".gitignore\na"
        );
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn a_commit_by_hand_after_a_cut_off_check_stays() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let (folder, place) = (&workspace.folder, sample.folder.join("set-aside"));
        sh(folder, "echo agent > good");
        assert!(project.end_work(&workspace).await.unwrap());
        sh(
            folder,
            "mkdir hand; echo hand > hand/file; echo hand > file; git add hand file;
             git commit -qm hand; echo check > report;
             dd if=/dev/zero of=large bs=1 count=0 seek=104857601 2>/dev/null",
        );
        let found = project.leftovers(&workspace, true).await.unwrap().unwrap();
        assert!(found.moves && found.stay.is_empty());
        project.restore_work(&workspace, &place).await.unwrap();
        assert_eq!(
            fs::read_to_string(folder.join("hand/file")).unwrap(),
            "hand\n"
        );
        assert_eq!(fs::read_to_string(folder.join("file")).unwrap(), "hand\n");
        assert!(!folder.join("report").exists() && !folder.join("large").exists());
        assert!(place.join("1/report").exists() && place.join("1/large").exists());
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(
            sample.git(&format!("diff --name-only {commit}^ {commit}")),
            "good"
        );
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn thousands_of_setup_files_stay_out_of_gits_staging_list() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        fs::create_dir(folder.join("data")).unwrap();
        const FILES: usize = 20_000;
        for number in 0..FILES {
            fs::write(folder.join(format!("data/{number}")), "setup\n").unwrap();
        }
        fs::write(
            sample.project.join(".git/info/attributes"),
            "good filter=paths\ndata/* filter=unread\n",
        )
        .unwrap();
        sample.git(
            "config filter.paths.clean 'test \"$(wc -c < \"$ASKED/paths\")\" -lt 100; result=$?; cat; exit $result'",
        );
        sample.git("config filter.paths.required true");
        sample.git("config filter.unread.clean false");
        sample.git("config filter.unread.required true");

        let started = std::time::Instant::now();
        project.begin_work(&workspace, true).await.unwrap();
        eprintln!("after setup: {:?}", started.elapsed());
        sh(folder, "echo .env > .gitignore; echo agent > good");
        let started = std::time::Instant::now();
        assert!(project.end_work(&workspace).await.unwrap());
        eprintln!("close work: {:?}", started.elapsed());
        let started = std::time::Instant::now();
        project.begin_work(&workspace, false).await.unwrap();
        eprintln!("reopen work: {:?}", started.elapsed());
        let started = std::time::Instant::now();
        assert!(project.end_work(&workspace).await.unwrap());
        eprintln!("close reopened work: {:?}", started.elapsed());
        project.begin_work(&workspace, false).await.unwrap();
        sh(folder, "echo agent > later");
        let started = std::time::Instant::now();
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        eprintln!("commit: {:?}", started.elapsed());
        assert_eq!(sample.git(&format!("diff --name-only {commit}^ {commit}")), ".gitignore\ngood\nlater");
        let started = std::time::Instant::now();
        assert_eq!(project.left_out(&workspace, &commit).await.unwrap().by_commands.len(), FILES);
        eprintln!("list files left out: {:?}", started.elapsed());
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn staging_accepts_files_and_directories_replacing_each_other() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        sh(
            &workspace.folder,
            "rm file sub/file; mkdir file; echo child > file/new; rmdir sub; echo regular > sub",
        );
        let commit = project.commit(&workspace, "work").await.unwrap().unwrap();
        let changes = sample.git(&format!(
            "diff --no-renames --name-status {commit}^ {commit}"
        ));
        assert_eq!(changes, "D\tfile\nA\tfile/new\nA\tsub\nD\tsub/file");
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn the_rest_of_the_agents_work_is_committed_after_a_partial_commit_by_hand() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(folder, "printf 'first\none\nlast\n' > file");
        assert!(project.end_work(&workspace).await.unwrap());
        // The user stops the check, and commits only one of the two new lines,
        // as with "git add -p".
        project.begin_work(&workspace, false).await.unwrap();
        sh(
            folder,
            "blob=$(printf 'first\none\n' | git hash-object -w --stdin); \
             git update-index --cacheinfo 100644,$blob,file; git commit -qm hand",
        );
        project.end_work(&workspace).await.unwrap();
        let _ = project.commit(&workspace, "work").await.unwrap();
        assert_eq!(sh(folder, "git show HEAD:file"), "first\none\nlast");
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn work_stays_when_the_user_takes_a_commit_by_hand_back() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(
            folder,
            "echo agent > good; git add good; git commit -qm hand",
        );
        project.end_work(&workspace).await.unwrap();
        // The user stops the check, takes the commit back, and continues.
        project.begin_work(&workspace, false).await.unwrap();
        sh(folder, "git reset -q --mixed HEAD~1");
        assert!(project.end_work(&workspace).await.unwrap());
        assert!(project.commit(&workspace, "work").await.unwrap().is_some());
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn a_git_project_in_place_of_a_file_stays_out() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(
            folder,
            "rm file; git init -q file; cd file; echo x > x; git add x; \
             git -c user.name=a -c user.email=a@example.org commit -qm x",
        );
        let _ = project.commit(&workspace, "work").await.unwrap();
        let list = sh(folder, "git ls-tree -r HEAD");
        assert!(!list.lines().any(|line| line.starts_with("160000 ")));
    })
    .await;
}

/// A small random game. `wanted` is what the next commit has to hold: the last
/// version by the agent or the user, and never one that only a command wrote.
#[cfg(debug_assertions)]
#[tokio::test]
async fn random_games_commit_exactly_the_work() {
    let games: u64 = std::env::var("GAMES").map_or(12, |n| n.parse().unwrap());
    essorun_workspace::testing::without_fence(async {
        type Files = BTreeMap<&'static str, Option<&'static str>>;
        const NAMES: [&str; 4] = ["file", "sub/file", "p", "q"];
        const TEXTS: [&str; 3] = ["1", "2", "3"];
        let mut bad = 0;
        for game in 0..games {
            let mut seed = game.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xABCD_1234;
            let mut dice = |n: usize| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                usize::try_from((seed >> 11) % n as u64).unwrap()
            };
            // Also commits of only a part of a file, as with "git add -p".
            let partial = game % 2 == 1;
            let sample = Sample::in_temp();
            sh(&sample.project, "printf 1 > file; printf 1 > sub/file; git commit -qam numbers");
            let (project, workspace) = sample.workspace(&[]).await;
            let folder = &workspace.folder;
            let mut now: Files = NAMES.map(|n| (n, n.ends_with("file").then_some("1"))).into();
            let mut wanted = now.clone();
            let mut head = now.clone();
            let mut story = Vec::new();
            let put = |now: &mut Files, name: &'static str, text: Option<&'static str>| {
                now.insert(name, text);
                let path = folder.join(name);
                match text {
                    Some(text) => {
                        fs::create_dir_all(path.parent().unwrap()).unwrap();
                        let _ = fs::remove_file(&path);
                        fs::write(path, text).unwrap();
                    }
                    None => {
                        let _ = fs::remove_file(path);
                    }
                }
            };
            let by_hand = |name: &str, text: Option<&str>| {
                let change = match text {
                    Some(text) => format!(
                        "git update-index --add --cacheinfo 100644,$(printf {text} | git hash-object -w --stdin),{name}"
                    ),
                    None => format!("git update-index --force-remove {name}"),
                };
                sh(folder, &format!("git reset -q; {change}; git commit -qm hand --allow-empty"));
            };
            let text = |dice: &mut dyn FnMut(usize) -> usize| match dice(4) {
                0 => None,
                n => Some(TEXTS[n - 1]),
            };
            if dice(2) == 0 {
                for _ in 0..=dice(2) {
                    let (name, text) = (NAMES[dice(4)], text(&mut dice));
                    story.push(format!("setup {name}={text:?}"));
                    put(&mut now, name, text);
                }
                project.begin_work(&workspace, true).await.unwrap();
            }
            let rounds = 1 + dice(3);
            for round in 0..rounds {
                let before = now.clone();
                let old = head.clone();
                for _ in 0..=dice(4) {
                    let name = NAMES[dice(4)];
                    if dice(3) == 0 {
                        let text = if partial && dice(2) == 0 { text(&mut dice) } else { now[name] };
                        story.push(format!("commit {name}={text:?}"));
                        by_hand(name, text);
                        head.insert(name, text);
                    } else {
                        let text = text(&mut dice);
                        story.push(format!("agent {name}={text:?}"));
                        put(&mut now, name, text);
                    }
                }
                for name in NAMES {
                    if now[name] != before[name] {
                        wanted.insert(name, now[name]);
                    } else if head[name] != old[name]
                        && (wanted[name] != now[name] || head[name].is_none())
                    {
                        // Only what Git can see: the commit changed the file.
                        wanted.insert(name, head[name]);
                    }
                }
                let last = round + 1 == rounds;
                if last && dice(3) == 0 {
                    break;
                }
                story.push("end".into());
                project.end_work(&workspace).await.unwrap();
                let old = head.clone();
                for _ in 0..dice(4) {
                    let name = NAMES[dice(4)];
                    let text = text(&mut dice);
                    put(&mut now, name, text);
                    if dice(3) == 0 {
                        story.push(format!("user writes and commits {name}={text:?}"));
                        by_hand(name, text);
                        head.insert(name, text);
                    } else {
                        story.push(format!("check {name}={text:?}"));
                    }
                }
                for name in NAMES {
                    if head[name] != old[name] {
                        wanted.insert(name, head[name]);
                    }
                }
                if !last {
                    story.push("begin".into());
                    project.begin_work(&workspace, false).await.unwrap();
                }
            }
            sh(folder, "git reset -q");
            let _ = project.commit(&workspace, "work").await.unwrap();
            let there: Files = NAMES
                .map(|name| {
                    let text = plain(folder, &format!("git show HEAD:{name}"));
                    let text = text.status.success().then(|| String::from_utf8(text.stdout).unwrap());
                    (name, text.map(|text| *TEXTS.iter().find(|one| **one == text).unwrap()))
                })
                .into();
            if there != wanted {
                bad += 1;
                eprintln!("game {game} ({} steps): {}\n   there  {there:?}\n   wanted {wanted:?}", story.len(), story.join("; "));
            }
        }
        assert_eq!(bad, 0, "of {games} games");
    })
    .await;
}

/// Our way to stage against `git add -A`.
#[cfg(debug_assertions)]
#[tokio::test]
async fn files_are_staged_as_git_add_does_it() {
    let games: u64 = std::env::var("GAMES").map_or(12, |n| n.parse().unwrap());
    essorun_workspace::testing::without_fence(async {
        const NAMES: [&str; 12] = [
            "a", "a/b", "a/b/c", "file", "sub", "sub/file", "sub/x y", "\u{fc}\"q", "new\nline", ":(top)x", "-n", "t\tb*",
        ];
        let mut bad = 0;
        for game in 0..games {
            let mut seed = game.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x77;
            let mut dice = |n: usize| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                usize::try_from((seed >> 11) % n as u64).unwrap()
            };
            let sample = Sample::in_temp();
            let change = |folder: &Path, dice: &mut dyn FnMut(usize) -> usize| {
                for _ in 0..6 {
                    let path = folder.join(NAMES[dice(12)]);
                    for above in path.ancestors().skip(1).take_while(|one| *one != folder) {
                        if above.symlink_metadata().is_ok_and(|data| !data.is_dir()) {
                            fs::remove_file(above).unwrap();
                        }
                    }
                    if path.symlink_metadata().is_ok_and(|data| data.is_dir()) {
                        fs::remove_dir_all(&path).unwrap();
                    } else {
                        let _ = fs::remove_file(&path);
                    }
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    match dice(6) {
                        0 => {}
                        1 => symlink("file", &path).unwrap(),
                        2 => symlink("sub", &path).unwrap(),
                        kind => {
                            fs::write(&path, ["one\r\ntwo\r\n", "one\ntwo\n", "x\r\ny\n"][dice(3)]).unwrap();
                            let mode = if kind == 3 { 0o755 } else { 0o644 };
                            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
                        }
                    }
                }
            };
            change(&sample.project, &mut dice);
            if dice(2) == 0 {
                fs::write(sample.project.join(".gitattributes"), "* text=auto\n").unwrap();
            }
            sample.git("add -A");
            sample.git("commit -qm more --allow-empty");
            let ignores_rights = dice(2) == 0;
            if ignores_rights {
                sample.git("config core.fileMode false");
            }
            let (project, workspace) = sample.workspace(&[]).await;
            let folder = &workspace.folder;
            change(folder, &mut dice);
            if dice(4) == 0 {
                fs::write(folder.join(".gitattributes"), "* text=auto eol=crlf\n").unwrap();
            }
            let index = sample.folder.join("index");
            let wanted = sh(
                folder,
                &format!("export GIT_INDEX_FILE={}; git read-tree HEAD; git add --sparse -A . 2>/dev/null; git write-tree", quoted(&index)),
            );
            let _ = project.commit(&workspace, "work").await.unwrap();
            let there = sh(folder, "git rev-parse 'HEAD^{tree}'");
            if there != wanted {
                bad += 1;
                eprintln!("game {game}, ignores rights: {ignores_rights}:\n{}", sh(folder, &format!("git diff --raw --no-renames {wanted} {there}")));
            }
        }
        assert_eq!(bad, 0, "of {games} games");
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn a_rebase_conflict_that_the_user_solved_stays_solved() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        sh(folder, "echo branch > file; git commit -qam branch");
        project.begin_work(&workspace, true).await.unwrap();
        sh(folder, "echo agent > good");
        sh(&sample.project, "echo main > file; git commit -qam main");
        assert!(!plain(folder, "git rebase main").status.success());

        assert!(project.commit(&workspace, "work").await.is_err());
        // The daemon stopped before it could reopen the saved picture.
        sh(
            folder,
            "echo branch > file; git add file; GIT_EDITOR=true git rebase --continue",
        );
        let project = sample.open().await;
        project.commit(&workspace, "work").await.unwrap().unwrap();
        assert_eq!(sh(folder, "git show HEAD:file"), "branch");
    })
    .await;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn nothing_is_committed_in_the_middle_of_a_merge_by_hand() {
    essorun_workspace::testing::without_fence(async {
        let sample = Sample::in_temp();
        let (project, workspace) = sample.workspace(&[]).await;
        let folder = &workspace.folder;
        project.begin_work(&workspace, true).await.unwrap();
        sh(folder, "echo agent > good");
        sh(
            &sample.project,
            "echo main > upstream; git add upstream; git commit -qm upstream",
        );
        let parent = sh(folder, "git rev-parse HEAD");
        sh(folder, "git merge -q --no-ff --no-commit main");
        let result = project.commit(&workspace, "work").await;
        assert_eq!(
            sh(folder, "git rev-parse HEAD"),
            parent,
            "commit result: {result:?}; paths: {}",
            sh(folder, "git diff --name-only HEAD^ HEAD"),
        );
    })
    .await;
}

#[tokio::test]
async fn removal_finds_a_workspace_after_essorun_moves_without_a_link() {
    let sample = Sample::alone();
    let project = sample.open().await;
    let old = sample.folder.join("old");
    let new = sample.folder.join("new");
    let (workspace, _) = project
        .create(&old.join("workspaces/a"), "essorun/job/a", &[])
        .await
        .unwrap();
    fs::rename(old, &new).unwrap();
    let root = new.join("workspaces");
    let why = reason(project.forget(&workspace, &root).await);
    assert!(why.contains("is still there"), "{why}");
    project.remove(&workspace, &root).await.unwrap();
    assert!(!root.join("a").exists());
    assert!(!project.has_branch(&workspace.branch).await.unwrap());
    project.remove(&workspace, &root).await.unwrap();
}

#[tokio::test]
async fn removal_refuses_folders_outside_the_workspace_root() {
    let sample = Sample::in_temp();
    let project = sample.open().await;
    let root = sample.workspaces();
    fs::create_dir(&root).unwrap();
    let outside = sample.folder.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file"), b"keep me").unwrap();
    let workspace = Workspace {
        folder: outside.clone(),
        branch: "main".into(),
        start: String::new(),
    };
    assert!(project.remove(&workspace, &root).await.is_err());
    assert!(project.forget(&workspace, &root).await.is_err());
    let link = root.join("link");
    symlink(&outside, &link).unwrap();
    let linked = Workspace {
        folder: link,
        ..workspace
    };
    assert!(project.remove(&linked, &root).await.is_err());
    assert!(project.forget(&linked, &root).await.is_err());
    let moved = Workspace {
        folder: sample.folder.join("missing/workspaces/link"),
        ..linked
    };
    assert!(project.remove(&moved, &root).await.is_err());
    assert!(project.forget(&moved, &root).await.is_err());
    assert_eq!(fs::read(outside.join("file")).unwrap(), b"keep me");
}

#[tokio::test]
async fn reading_rules_in_the_project_folder_does_not_fetch_missing_blobs() {
    let sample = Sample::in_temp();
    sample.git("config uploadpack.allowFilter true");
    sh(
        &sample.folder,
        r#"git clone -q --filter=blob:none --no-checkout "file://$(pwd)/project" partial"#,
    );
    let folder = sample.folder.join("partial");
    let objects = || {
        sh(
            &folder,
            "git cat-file --batch-all-objects --batch-check='%(objecttype)'",
        )
    };
    let before = objects();
    assert!(!before.contains("blob"), "{before}");
    let project_folder = essorun_workspace::Checkout::open(&folder).await.unwrap();
    let rules = project_folder
        .read(&project_folder.commit, "AGENTS.md")
        .await;
    assert_eq!(objects(), before);
    assert!(!matches!(rules, Ok(Some(_))), "{rules:?}");
}

#[tokio::test]
async fn changed_files_ignore_timestamps_and_keep_filter_programs_out() {
    needs_fence!();
    let sample = Sample::alone();
    sample.git("config core.autocrlf false && git config core.eol crlf");
    let info = sample.project.join(".git/info/attributes");
    fs::write(&info, "sub/file text\n").unwrap();
    let (project, workspace) = sample.workspace(&[]).await;
    sample.git(
        "config filter.unavailable.clean false && git config filter.unavailable.required true",
    );
    let excludes = sample.folder.join("ignore");
    fs::write(&excludes, "custom-ignored\n").unwrap();
    sample.git(&format!("config core.excludesFile {}", quoted(&excludes)));
    fs::write(
        workspace.folder.join(".gitattributes"),
        "file filter=unavailable\n",
    )
    .unwrap();
    fs::write(info, "sub/file text filter=unavailable\n").unwrap();
    assert_eq!(
        fs::read(workspace.folder.join("sub/file")).unwrap(),
        b"two\r\n"
    );
    sh(&workspace.folder, "touch -t 203101010000 file sub/file");
    assert_eq!(project.changed_files(&workspace, false).await.unwrap(), 1);
    sh(
        &workspace.folder,
        "touch -t 203101010000 file; mv sub/file 'moved file'; echo ignored > .env;
         echo ignored > custom-ignored",
    );
    assert_eq!(project.changed_files(&workspace, false).await.unwrap(), 3);
    sh(
        &workspace.folder,
        "git update-index --assume-unchanged file; echo changed > file",
    );
    assert_eq!(project.changed_files(&workspace, false).await.unwrap(), 4);
}

#[tokio::test]
async fn changed_files_honor_the_default_and_configured_user_ignore_files() {
    needs_fence!();
    let (_temp, settings) = folder();
    if !again(
        "changed_files_honor_the_default_and_configured_user_ignore_files",
        &[("HOME", &settings), ("XDG_CONFIG_HOME", Path::new(""))],
    ) {
        return;
    }
    let settings = std::env::home_dir().unwrap();
    let git_config = settings.join(".config/git");
    fs::create_dir_all(&git_config).unwrap();
    fs::write(git_config.join("ignore"), ".DS_Store\n").unwrap();
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[]).await;
    fs::write(workspace.folder.join(".DS_Store"), "metadata").unwrap();
    assert_eq!(project.changed_files(&workspace, false).await.unwrap(), 0);

    fs::write(git_config.join("other-ignore"), "ignored-everywhere\n").unwrap();
    fs::write(
        git_config.join("config"),
        "[core]\nexcludesFile = ~/.config/git/other-ignore\n",
    )
    .unwrap();
    fs::write(workspace.folder.join("ignored-everywhere"), "metadata").unwrap();
    assert_eq!(project.changed_files(&workspace, false).await.unwrap(), 1);
}

fn own_checkout(sample: &Sample) -> Workspace {
    Workspace {
        folder: sample.project.clone(),
        branch: "main".into(),
        start: sample.git("rev-parse HEAD"),
    }
}

async fn count_matches_status(project: &Project, workspace: &Workspace, own: bool, expected: u32) {
    let status = sh(
        &workspace.folder,
        "git --no-optional-locks status --porcelain=v1 --untracked-files=all --no-renames",
    );
    assert_eq!(status.lines().count(), expected as usize, "{status}");
    assert_eq!(
        project.changed_files(workspace, own).await.unwrap(),
        expected,
        "git status: {status}"
    );
}

#[tokio::test]
async fn changed_files_honor_worktree_file_mode() {
    needs_fence!();
    let sample = Sample::alone();
    sample.git("config core.fileMode true && git config extensions.worktreeConfig true");
    let (project, workspace) = sample.workspace(&[]).await;
    sh(
        &workspace.folder,
        "chmod +x file; git config --worktree core.fileMode no",
    );
    count_matches_status(&project, &workspace, false, 0).await;
    sample.git("config core.fileMode false");
    sh(
        &workspace.folder,
        "git config --worktree --unset core.fileMode &&
         printf '[core]\\nfileMode\\n' >> \"$(git rev-parse --git-path config.worktree)\"",
    );
    count_matches_status(&project, &workspace, false, 1).await;
}

#[tokio::test]
async fn changed_files_honor_autocrlf() {
    needs_fence!();
    let sample = Sample::alone();
    sample.git("config core.autocrlf true");
    let (project, workspace) = sample.workspace(&[]).await;
    let file = workspace.folder.join("file");
    assert_eq!(fs::read(&file).unwrap(), b"one\r\n");
    // Force a content check, even if the checkout saved fresh stat data.
    sh(
        &workspace.folder,
        "touch -t 203101010000 .gitignore CLAUDE.md file sub/file",
    );
    count_matches_status(&project, &workspace, false, 0).await;
    sample.git("config core.autocrlf input");
    count_matches_status(&project, &workspace, false, 0).await;
    sample.git("config core.autocrlf false");
    count_matches_status(&project, &workspace, false, 4).await;
}

#[tokio::test]
async fn changed_files_honor_eol_for_text() {
    needs_fence!();
    let sample = Sample::alone();
    sample.git(
        "config core.autocrlf false && git config core.eol crlf &&
         printf '/file text\\n' > .gitattributes && git add .gitattributes && git commit -qm text",
    );
    let (project, workspace) = sample.workspace(&[]).await;
    let file = workspace.folder.join("file");
    assert_eq!(fs::read(&file).unwrap(), b"one\r\n");
    sh(&workspace.folder, "touch -t 203101010000 file");
    count_matches_status(&project, &workspace, false, 0).await;
    sample.git("config core.eol lf");
    count_matches_status(&project, &workspace, false, 0).await;
    fs::write(file, b"changed\r\n").unwrap();
    count_matches_status(&project, &workspace, false, 1).await;
}

#[tokio::test]
async fn changed_files_honor_symlink_setting() {
    needs_fence!();
    let sample = Sample::alone();
    sample.git("config core.symlinks false");
    let (project, workspace) = sample.workspace(&[]).await;
    assert_eq!(
        fs::read(workspace.folder.join("AGENTS.md")).unwrap(),
        b"CLAUDE.md"
    );
    count_matches_status(&project, &workspace, false, 0).await;
    sample.git("config core.symlinks true");
    count_matches_status(&project, &workspace, false, 1).await;
}

#[tokio::test]
async fn changed_files_honor_global_and_repository_attributes() {
    needs_fence!();
    let (_temp, settings) = folder();
    if !again(
        "changed_files_honor_global_and_repository_attributes",
        &[("HOME", &settings), ("XDG_CONFIG_HOME", Path::new(""))],
    ) {
        return;
    }
    let settings = std::env::home_dir().unwrap();
    let sample = Sample::alone();
    sample.git("config core.autocrlf false && git config core.eol crlf");
    let attributes = "attributes with \"quotes\"";
    fs::write(settings.join(attributes), "/file text\n").unwrap();
    sample.git(&format!(
        "config --global core.attributesFile '~/{attributes}'"
    ));
    let (project, workspace) = sample.workspace(&[]).await;
    assert_eq!(fs::read(workspace.folder.join("file")).unwrap(), b"one\r\n");
    sh(&workspace.folder, "touch -t 203101010000 file");
    count_matches_status(&project, &workspace, false, 0).await;

    let info = sample.project.join(".git/info/attributes");
    fs::write(&info, "/file -text\n").unwrap();
    count_matches_status(&project, &workspace, false, 1).await;
    fs::remove_file(info).unwrap();
    count_matches_status(&project, &workspace, false, 0).await;
    sample.git("config --global --unset core.attributesFile");
    count_matches_status(&project, &workspace, false, 1).await;
}

#[tokio::test]
async fn changed_files_honor_stat_settings() {
    needs_fence!();
    let sample = Sample::alone();
    let project = sample.open().await;
    let workspace = own_checkout(&sample);
    sample.git("config core.trustctime true && git config core.checkStat default");
    sh(
        &workspace.folder,
        "touch -t 200001010000 file; git update-index --refresh",
    );
    let path = workspace.folder.join("file");
    let before = fs::metadata(&path).unwrap();
    let time = before.modified().unwrap();
    // Change ctime even on Git builds that use whole seconds.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let file = fs::File::create(&path).unwrap();
    fs::write(&path, b"two\n").unwrap();
    file.set_modified(time).unwrap();
    count_matches_status(&project, &workspace, true, 1).await;
    sample.git("config core.trustctime false");
    count_matches_status(&project, &workspace, true, 0).await;

    let replacement = workspace.folder.join("replacement");
    let file = fs::File::create(&replacement).unwrap();
    fs::write(&replacement, b"two\n").unwrap();
    file.set_modified(time).unwrap();
    fs::rename(replacement, path).unwrap();
    count_matches_status(&project, &workspace, true, 1).await;
    sample.git("config core.checkStat MiNiMaL");
    count_matches_status(&project, &workspace, true, 0).await;
}

#[tokio::test]
async fn changed_files_reject_invalid_git_config() {
    needs_fence!();
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[]).await;
    assert_eq!(project.changed_files(&workspace, false).await.unwrap(), 0);

    sample.git("config core.fileMode perhaps");
    let error = project.changed_files(&workspace, false).await.unwrap_err();
    assert!(error.to_string().contains("perhaps"), "{error}");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn changed_files_honor_precomposed_unicode() {
    needs_fence!();
    let sample = Sample::alone();
    const DECOMPOSED: &str = "Mu\u{308}qavilə.txt";
    fs::write(sample.project.join(DECOMPOSED), "contract\n").unwrap();
    sample.git("config core.precomposeUnicode true && git add -- . && git commit -qm unicode");
    let (project, linked) = sample.workspace(&[]).await;
    let own = own_checkout(&sample);
    for workspace in [&own, &linked] {
        let composed = workspace.folder.join("Müqavilə.txt");
        let decomposed = workspace.folder.join(DECOMPOSED);
        let temporary = workspace.folder.join("temporary");
        fs::rename(composed, &temporary).unwrap();
        fs::rename(temporary, decomposed).unwrap();
    }
    for (value, expected) in [("true", 0), ("false", 1)] {
        sample.git(&format!("config core.precomposeUnicode {value}"));
        count_matches_status(&project, &own, true, expected).await;
        count_matches_status(&project, &linked, false, expected).await;
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn changed_files_honor_ignore_case() {
    needs_fence!();
    let sample = Sample::alone();
    fs::write(sample.project.join("Readme.md"), "read me\n").unwrap();
    if !sample.project.join("README.md").exists() {
        common::not_tested("core.ignoreCase needs a case-insensitive volume");
        return;
    }
    sample.git("add Readme.md && git commit -qm readme");
    let (project, linked) = sample.workspace(&[]).await;
    let own = own_checkout(&sample);
    for workspace in [&own, &linked] {
        let temporary = workspace.folder.join("temporary");
        fs::rename(workspace.folder.join("Readme.md"), &temporary).unwrap();
        fs::rename(temporary, workspace.folder.join("README.md")).unwrap();
    }
    for (value, expected) in [("true", 0), ("false", 1)] {
        sample.git(&format!("config core.ignoreCase {value}"));
        count_matches_status(&project, &own, true, expected).await;
        count_matches_status(&project, &linked, false, expected).await;
    }
}

#[tokio::test]
async fn review_keeps_stable_changes_while_new_files_disappear() {
    needs_fence!();
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[]).await;
    let folder = &workspace.folder;
    sh(
        folder,
        "echo changed > file; echo new > stable; echo temp > tmp0.tmp; git init -q 'inner [1]'",
    );
    // Never reuse a name. A list saved before the next rename is stale.
    let churn = async {
        let mut path = folder.join("tmp0.tmp");
        for i in 1..=u64::MAX {
            tokio::time::sleep(Duration::from_millis(1)).await;
            let next = folder.join(format!("tmp{i}.tmp"));
            fs::rename(&path, &next).unwrap();
            path = next;
        }
    };
    let reviews = async {
        for _ in 0..4 {
            let files = project.review(&workspace, false).await.unwrap();
            for name in ["file", "stable"] {
                assert!(files.iter().any(|f| f.path == name && f.added == 1));
            }
            assert!(!files.iter().any(|f| f.path.starts_with("inner")));
        }
    };
    tokio::select! {
        () = churn => unreachable!(),
        () = reviews => {}
    }
}

#[tokio::test]
async fn review_reads_changes_without_touching_the_index() {
    needs_fence!();
    let sample = Sample::alone();
    let (project, workspace) = sample.workspace(&[]).await;
    let read = || project.review(&workspace, false);
    assert!(read().await.unwrap().is_empty());
    let folder = &workspace.folder;
    sh(
        folder,
        "echo staged > file; git add file; echo later > file; rm sub/file; echo ignored > .env; printf 'a\\0b' > binary; echo new > 'fresh [1]'; git init -q nested; echo hidden > nested/private",
    );
    let files = read().await.unwrap();
    let names: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(names, ["binary", "file", "fresh [1]", "sub/file"]);
    assert_eq!(files[0].patch, None);
    assert_eq!((files[1].added, files[1].removed), (1, 1));
    assert!(files[1].patch.as_ref().unwrap().contains("+later"));
    assert!(files[2].patch.as_ref().unwrap().contains("+new"));
    assert!(files[3].patch.as_ref().unwrap().contains("-two"));
    sh(folder, "test \"$(git show :file)\" = staged");
    sh(folder, "rm file; ln -s sub/file file; touch empty");
    let files = read().await.unwrap();
    let changed = files
        .iter()
        .find(|f| f.path == "file")
        .unwrap()
        .patch
        .as_ref()
        .unwrap();
    assert!(changed.contains("-one") && changed.contains("+sub/file"));
    assert_eq!(
        files
            .iter()
            .find(|f| f.path == "empty")
            .unwrap()
            .patch
            .as_deref(),
        Some("")
    );
    sh(folder, "git add 'fresh [1]'; git commit -q -m saved");
    let files = read().await.unwrap();
    assert!(files.iter().any(|f| f.path == "fresh [1]"));
}
