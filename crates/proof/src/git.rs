//! The little that this program does with Git.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
};

use crate::Result;

/// Runs Git in a test project, without any settings of the user. A variable such
/// as `GIT_DIR` would even lead Git to a real project.
pub fn run(folder: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .current_dir(folder)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Git does not work in the test project: {}", error.trim()).into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// The Git folders of a project to which `workspace` belongs, when they are
/// outside of it. That is so in a worktree, and in a folder inside a project.
/// Claude Code would let its commands write there. This only reads files, because
/// Git itself could start programs that an agent has put into the workspace.
pub fn outside(workspace: &Path) -> Result<Vec<PathBuf>> {
    let mut places = workspace.ancestors().map(|folder| folder.join(".git"));
    let Some(git) = places.find(|place| place.symlink_metadata().is_ok()) else {
        return Ok(Vec::new());
    };
    let unclear = || {
        format!(
            "it is not clear to which project this belongs: {}",
            git.display()
        )
    };
    let mut found = Vec::new();
    if git.is_dir() {
        found.push(git.clone());
    } else {
        // In a worktree this is a file. It names a folder of its own, and that one
        // names the folder of the whole project.
        let text = fs::read_to_string(&git).map_err(|_| unclear())?;
        let own = text.strip_prefix("gitdir:").ok_or_else(unclear)?.trim();
        let own = git.parent().ok_or_else(unclear)?.join(own);
        match fs::read_to_string(own.join("commondir")) {
            Ok(whole) => found.push(own.join(whole.trim())),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(unclear().into()),
        }
        found.push(own);
    }
    let mut outside: Vec<PathBuf> = Vec::new();
    for folder in found {
        let folder = folder.canonicalize().map_err(|_| unclear())?;
        if !folder.starts_with(workspace) && !outside.iter().any(|one| folder.starts_with(one)) {
            outside.push(folder);
        }
    }
    Ok(outside)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(folder: &Path) {
        fs::create_dir_all(folder).unwrap();
        run(folder, &["init", "--quiet", "--initial-branch=main"]).unwrap();
        run(
            folder,
            &["commit", "--quiet", "--allow-empty", "--message", "Start"],
        )
        .unwrap();
    }

    #[test]
    fn the_git_folder_of_the_original_project_is_found() {
        let base = tempfile::tempdir().unwrap();
        let base = base.path().canonicalize().unwrap();
        let (real, tree) = (base.join("project"), base.join("tree"));
        project(&real);
        run(
            &real,
            &["worktree", "add", "--quiet", tree.to_str().unwrap()],
        )
        .unwrap();
        fs::create_dir_all(tree.join("a/b")).unwrap();
        fs::create_dir_all(real.join("inside")).unwrap();
        fs::create_dir(base.join("plain")).unwrap();
        let git = vec![real.join(".git")];
        assert_eq!(outside(&tree).unwrap(), git);
        assert_eq!(outside(&tree.join("a/b")).unwrap(), git);
        assert_eq!(outside(&real.join("inside")).unwrap(), git);
        assert_eq!(outside(&real).unwrap(), Vec::<PathBuf>::new());
        assert_eq!(outside(&base.join("plain")).unwrap(), Vec::<PathBuf>::new());

        // When nobody knows what to protect, nothing starts.
        fs::write(tree.join(".git"), "gitdir: /nowhere/at/all\n").unwrap();
        assert!(outside(&tree).is_err());
        fs::write(tree.join(".git"), "something else").unwrap();
        assert!(outside(&tree).is_err());
    }

    /// Git sets `GIT_DIR` for the programs that it starts itself. This test starts
    /// itself a second time with that variable.
    #[test]
    fn a_real_project_never_gets_our_test_commit() {
        const AGAIN: &str = "ESSORUN_TEST_FOLDER";
        if let Some(folder) = std::env::var_os(AGAIN) {
            return project(Path::new(&folder));
        }
        let base = tempfile::tempdir().unwrap();
        let (real, ours) = (base.path().join("real"), base.path().join("ours"));
        project(&real);
        let before = run(&real, &["rev-parse", "HEAD"]).unwrap();
        let name = "git::tests::a_real_project_never_gets_our_test_commit";
        let again = Command::new(std::env::current_exe().unwrap())
            .args([name, "--exact"])
            .env(AGAIN, &ours)
            .env("GIT_DIR", real.join(".git"))
            .env("GIT_WORK_TREE", &real)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&again.stdout);
        assert!(
            again.status.success() && said.contains("1 passed"),
            "{said}"
        );
        assert_eq!(run(&real, &["rev-parse", "HEAD"]).unwrap(), before);
        assert_eq!(run(&ours, &["rev-list", "--count", "HEAD"]).unwrap(), "1\n");
    }
}
