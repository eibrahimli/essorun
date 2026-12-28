//! Subprocess for Mac integration tests. Run the same CLI with a fixture keychain.

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    let mut args = std::env::args_os();
    let program = args.next().expect("program name");
    let path = args.next().expect("test keychain path");
    let _scope = essorun_client::computer::use_test_keychain(std::path::Path::new(&path));
    essorun_cli::run(std::iter::once(program).chain(args))
}

#[cfg(not(target_os = "macos"))]
fn main() {}
