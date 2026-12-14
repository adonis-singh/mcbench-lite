//! The updater's one test that starts a process, in a test file of its own
//! so that no child of it holds another test's install lock (see
//! `tests/updater.rs`). Linux only.

#![cfg(target_os = "linux")]

mod common;

use std::path::Path;

use common::linux_install;

/// F2: a program loaded from the payload a swap moved aside (here a renamed
/// folder) is not an install of its own: a headless start prints the
/// sentence and exits with status 2. Linux, whose `current_exe()` follows
/// the rename (and whose install layout this test builds).
#[test]
fn a_program_in_a_moved_payload_is_not_its_install() {
    let dir = tempfile::tempdir().unwrap();
    let (installed, _logs) = linux_install(dir.path());
    let old = dir.path().join("lib/mcbench-lite.old");
    std::fs::create_dir(&old).unwrap();
    for name in ["mcbench-lite", "install-source", "version"] {
        std::fs::copy(installed.path.join(name), old.join(name)).unwrap();
    }
    assert_eq!(
        mcbench_updater::moved_from(&old.join("mcbench-lite")),
        Some(installed.program.clone())
    );
    // The child that would print the sentence and exit with status 2.
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "headless_hold_from_a_moved_payload",
            "--ignored",
            "--nocapture",
        ])
        .env("UPDATER_TEST_EXE", old.join("mcbench-lite"))
        .output()
        .unwrap();
    assert_eq!(status.status.code(), Some(2), "{status:?}");
    assert!(
        String::from_utf8_lossy(&status.stderr).contains(mcbench_updater::CHANGED_WHILE_STARTING),
        "{status:?}"
    );
}

/// Run by `a_program_in_a_moved_payload_is_not_its_install` in a child
/// process: the headless hold of the program it names exits.
#[test]
#[ignore = "run as a child of a_program_in_a_moved_payload_is_not_its_install"]
fn headless_hold_from_a_moved_payload() {
    let exe = std::env::var_os("UPDATER_TEST_EXE").expect("run by its parent test");
    mcbench_updater::hold_install_for(Path::new(&exe), None, "1.0.0");
    unreachable!("the hold exits for a moved payload");
}
