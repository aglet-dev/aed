//! What is left of the files when writing fails or is stopped at any step.

mod common;

use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;

use aed::store::{self, Change, Failure, Outcome, Step};
use common::Workspace;

const COUNT: usize = 4;
/// The last one is new.
const NAMES: [&str; COUNT] = ["a", "b", "c", "dir/new"];

fn old(index: usize) -> Vec<u8> {
    format!("old {index}\n").repeat(1000).into_bytes()
}

fn new(index: usize) -> Vec<u8> {
    format!("new content {index}\n").repeat(2000).into_bytes()
}

fn workspace() -> Workspace {
    let workspace = Workspace::new();
    for (index, name) in NAMES[..COUNT - 1].iter().enumerate() {
        workspace.put(name, old(index));
    }
    workspace
}

fn write(paths: &[PathBuf], hook: store::Hook) -> Result<(), Failure> {
    let before: Vec<Option<Vec<u8>>> = (0..COUNT)
        .map(|index| (index < COUNT - 1).then(|| old(index)))
        .collect();
    let after: Vec<Vec<u8>> = (0..COUNT).map(new).collect();
    let changes: Vec<Change> = (0..COUNT)
        .map(|index| Change {
            path: &paths[index],
            before: before[index].as_deref(),
            after: Some(&after[index]),
        })
        .collect();
    store::write(&changes, &[], hook)
}

fn paths(workspace: &Workspace) -> Vec<PathBuf> {
    NAMES.iter().map(|name| workspace.path(name)).collect()
}

fn assert_is_old(workspace: &Workspace, what: impl std::fmt::Debug) {
    let files = workspace.files();
    assert_eq!(files.len(), COUNT - 1, "{what:?}: {:?}", files.keys());
    for (index, name) in NAMES[..COUNT - 1].iter().enumerate() {
        assert_eq!(files[*name], old(index), "{what:?}: {name}");
    }
    assert!(!workspace.path("dir").exists(), "{what:?}");
}

/// Every step of a run in which nothing fails.
fn steps() -> Vec<Step> {
    let workspace = workspace();
    let mut steps = Vec::new();
    let result = write(&paths(&workspace), &mut |step| {
        steps.push(step);
        Ok(())
    });
    assert!(result.is_ok());
    let files = workspace.files();
    assert_eq!(files.len(), COUNT);
    for (index, name) in NAMES.iter().enumerate() {
        assert_eq!(files[*name], new(index));
    }
    steps
}

#[test]
fn a_failure_at_any_step_leaves_the_old_files() {
    let steps = steps();
    assert!(steps.len() > 4 * COUNT, "{steps:?}");
    for failing in steps {
        let workspace = workspace();
        let result = write(&paths(&workspace), &mut |step| {
            if step == failing {
                return Err(io::Error::other("injected"));
            }
            Ok(())
        });
        let failure = result.unwrap_err();
        if let Failure::Write { outcomes, .. } = &failure {
            let restored = outcomes.iter().filter(|one| **one == Outcome::Restored);
            let (Step::Replace(count) | Step::Replaced(count)) = failing else {
                panic!("{failing:?}");
            };
            assert_eq!(restored.count(), count);
        }
        assert_is_old(&workspace, failing);
    }
}

#[test]
fn what_cannot_be_put_back_is_reported_with_its_backup() {
    let workspace = workspace();
    let paths = paths(&workspace);
    let result = write(&paths, &mut |step| match step {
        Step::Replace(3) | Step::Restore(1) => Err(io::Error::other("injected")),
        _ => Ok(()),
    });
    let Err(Failure::Write {
        index, outcomes, ..
    }) = result
    else {
        panic!("{result:?}");
    };
    assert_eq!(index, 3);
    assert_eq!(outcomes[0], Outcome::Restored);
    assert_eq!(outcomes[2], Outcome::Restored);
    assert_eq!(outcomes[3], Outcome::Untouched);
    let Outcome::NotRestored {
        backup: Some(backup),
        ..
    } = &outcomes[1]
    else {
        panic!("{outcomes:?}");
    };
    assert_eq!(fs::read(backup).unwrap(), old(1));
    assert_eq!(fs::read(&paths[0]).unwrap(), old(0));
    assert_eq!(fs::read(&paths[1]).unwrap(), new(1));
    assert_eq!(fs::read(&paths[2]).unwrap(), old(2));
}

#[test]
fn changes_by_others_are_never_overwritten() {
    // Before the comparison: nothing is written.
    let workspace = workspace();
    let all = paths(&workspace);
    let result = write(&all, &mut |step| {
        if step == Step::Compare {
            fs::write(&all[1], "someone else")?;
        }
        Ok(())
    });
    assert!(matches!(result, Err(Failure::Changed(changed)) if changed == [1]));
    assert_eq!(fs::read(&all[1]).unwrap(), b"someone else");
    assert_eq!(fs::read(&all[0]).unwrap(), old(0));
    assert_eq!(workspace.files().len(), COUNT - 1);

    // A new file that someone else made first.
    let workspace = self::workspace();
    let all = paths(&workspace);
    let result = write(&all, &mut |step| {
        if step == Step::Replace(3) {
            fs::write(&all[3], "someone else")?;
        }
        Ok(())
    });
    assert!(matches!(result, Err(Failure::Write { index: 3, .. })));
    assert_eq!(fs::read(&all[3]).unwrap(), b"someone else");
    assert_eq!(fs::read(&all[0]).unwrap(), old(0));

    // After it was written, and before it would be put back.
    let workspace = self::workspace();
    let all = paths(&workspace);
    let result = write(&all, &mut |step| match step {
        Step::Replace(2) => {
            fs::write(&all[0], "someone else")?;
            Err(io::Error::other("injected"))
        }
        _ => Ok(()),
    });
    let Err(Failure::Write { outcomes, .. }) = result else {
        panic!("{result:?}");
    };
    assert!(matches!(
        &outcomes[0],
        Outcome::NotRestored {
            backup: Some(_),
            ..
        }
    ));
    assert_eq!(outcomes[1], Outcome::Restored);
    assert_eq!(fs::read(&all[0]).unwrap(), b"someone else");
}

const CHILD: &str = "AED_TEST_CHILD";

/// Not a test of its own: the tests below start this program again to run it,
/// and it ends in the middle.
#[test]
fn child() {
    let Ok(task) = std::env::var(CHILD) else {
        return;
    };
    let (what, rest) = task.split_once(' ').unwrap();
    let (at, root) = rest.split_once(' ').unwrap();
    let at: usize = at.parse().unwrap();
    let all: Vec<PathBuf> = NAMES
        .iter()
        .map(|name| PathBuf::from(root).join(name))
        .collect();
    let mut count = 0;
    let _ = write(&all, &mut |_| {
        if count == at {
            match what {
                "kill" => kill(),
                #[cfg(unix)]
                // To this thread, as the program itself has only one.
                // SAFETY: the call only sends a signal.
                "terminate" => unsafe {
                    libc::raise(libc::SIGTERM);
                },
                _ => unreachable!(),
            }
        }
        count += 1;
        Ok(())
    });
}

/// Ends the program at once, without any cleaning up.
fn kill() -> ! {
    #[cfg(unix)]
    // SAFETY: the call only sends a signal.
    unsafe {
        libc::kill(libc::getpid(), libc::SIGKILL);
        // It can take a moment to arrive.
        loop {
            libc::pause();
        }
    }
    #[cfg(windows)]
    std::process::abort();
}

fn run_child(what: &str, at: usize, workspace: &Workspace) -> std::process::ExitStatus {
    Command::new(std::env::current_exe().unwrap())
        .args(["child", "--exact"])
        .env(CHILD, format!("{what} {at} {}", workspace.root().display()))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
}

/// How many of the files are new. Each one has to be whole.
fn count_new(workspace: &Workspace, what: impl std::fmt::Debug) -> usize {
    let mut count = 0;
    for (index, name) in NAMES.iter().enumerate() {
        match fs::read(workspace.path(name)) {
            Ok(content) if content == new(index) => count += 1,
            Ok(content) => assert_eq!(content, old(index), "{what:?}: {name}"),
            Err(_) => assert_eq!(index, COUNT - 1, "{what:?}: {name} is gone"),
        }
    }
    count
}

#[test]
fn no_file_is_half_written_when_the_program_is_killed() {
    let steps = steps();
    for (at, step) in steps.iter().enumerate() {
        let workspace = workspace();
        assert!(!run_child("kill", at, &workspace).success());
        let count = count_new(&workspace, step);
        let expected = match step {
            Step::Replace(index) => *index,
            Step::Replaced(index) => index + 1,
            _ => 0,
        };
        assert_eq!(count, expected, "{step:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_signal_never_leaves_some_files_new_and_others_old() {
    let steps = steps();
    for (at, step) in steps.iter().enumerate() {
        let workspace = workspace();
        assert!(
            !run_child("terminate", at, &workspace).success(),
            "{step:?}"
        );
        match step {
            Step::Replace(_) | Step::Replaced(_) => {
                assert_eq!(count_new(&workspace, step), COUNT, "{step:?}");
                assert_eq!(workspace.files().len(), COUNT);
            }
            _ => assert_is_old(&workspace, step),
        }
    }
}
