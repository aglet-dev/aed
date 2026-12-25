//! Writes the files, all or none.
//!
//! 1. Every file is locked before it is read (`open`).
//! 2. The new content goes to a temporary file next to each one, with the same
//!    permissions, and the old file gets a second name as a backup.
//! 3. All files are compared with what was read.
//! 4. Each temporary file takes the place of the old one in a single step.
//! 5. If one of these steps fails, those before it are taken back.
//!
//! So no file is ever half written. Only if the program is killed in step 4
//! can some files be new and others old.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use unix as system;
#[cfg(windows)]
use windows as system;

/// How long to wait for another program that has locked a file.
const MAX_WAIT: Duration = Duration::from_secs(10);
/// How long to wait for a file that is just being replaced.
const MAX_PASSING: Duration = Duration::from_secs(2);
/// Backups this old were left by a program that was killed.
const LEFT_OVER_AFTER: Duration = Duration::from_secs(60);
const PREFIX: &str = ".aed-";
const BACKUP: &str = "bak";

/// A file that no other aed can change until this is dropped.
#[derive(Debug)]
pub struct Locked {
    file: File,
}

/// Opens a file and locks it. Without `is_locking`, it is only opened.
pub fn open(path: &Path, is_locking: bool) -> io::Result<Locked> {
    let deadline = Instant::now() + MAX_WAIT;
    // Not counted from the start: the wait for the lock can have been long.
    let mut unopened_since = None;
    loop {
        let file = match system::open(path) {
            Err(error)
                if unopened_since.get_or_insert_with(Instant::now).elapsed() < MAX_PASSING
                    && system::is_passing(&error, path) =>
            {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            result => result?,
        };
        unopened_since = None;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("is not a regular file"));
        }
        if !is_locking {
            return Ok(Locked { file });
        }
        let mut pause = Duration::from_micros(200);
        while !system::lock(&file)? {
            if Instant::now() > deadline {
                return Err(io::Error::other("is locked by another program"));
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(20));
        }
        // Another aed may have put a new file here in the meantime.
        if system::is_same_file(&file, path)? {
            return Ok(Locked { file });
        }
    }
}

/// The path without symbolic links.
pub fn resolve(path: &Path) -> io::Result<PathBuf> {
    let start = Instant::now();
    let is_ours = |path: &Path| {
        let name = path.file_name().unwrap_or_default();
        name.to_string_lossy().starts_with(PREFIX)
    };
    loop {
        let result = fs::canonicalize(path);
        let is_passing = match &result {
            // Windows opens the file and then asks for its name. In between,
            // another aed can make it a backup.
            Ok(real) => is_ours(real) && !is_ours(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => system::is_passing(error, path),
        };
        if !is_passing || start.elapsed() > MAX_PASSING {
            return result;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether two paths lead to one file, which has several names.
pub fn is_same(a: &Path, b: &Path) -> bool {
    let is_shared = |file: &File| system::link_count(file) > 1;
    let file = system::open(a).ok().filter(is_shared);
    file.is_some_and(|file| system::is_same_file(&file, b).unwrap_or(false))
}

impl Locked {
    pub fn read(&mut self, max: u64) -> io::Result<Vec<u8>> {
        let length = self.file.metadata()?.len();
        if length > max {
            return Err(io::Error::other(format!(
                "is over {} MB, the limit",
                max / 1024 / 1024
            )));
        }
        let mut bytes = Vec::with_capacity(length as usize + 1);
        self.file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// Whether the user has no right to write, although replacing the file
    /// would work.
    pub fn is_read_only(&self, path: &Path) -> io::Result<bool> {
        system::is_read_only(&self.file, path)
    }

    /// Names that the file has.
    pub fn link_count(&self) -> u64 {
        system::link_count(&self.file)
    }
}

/// The new content of a file. `before` is `None` for a new file, and `after` for
/// one that is deleted.
#[derive(Debug, Clone, Copy)]
pub struct Change<'a> {
    pub path: &'a Path,
    pub before: Option<&'a [u8]>,
    pub after: Option<&'a [u8]>,
}

/// What became of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// As it was before.
    Untouched,
    /// Written, and then put back.
    Restored,
    /// Written, and could not be put back.
    NotRestored {
        backup: Option<PathBuf>,
        reason: String,
    },
}

#[derive(Debug)]
pub enum Failure {
    /// Changed by someone else after it was read. By index.
    Changed(Vec<usize>),
    /// Something could not be prepared. No file was touched.
    Prepare { index: usize, error: io::Error },
    /// A file could not be put in place. One outcome for each change.
    Write {
        index: usize,
        error: io::Error,
        outcomes: Vec<Outcome>,
    },
}

/// The points at which tests make the program fail or stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Create(usize),
    Fill(usize),
    CopyMetadata(usize),
    Backup(usize),
    Compare,
    Replace(usize),
    /// Right after a file was put in place.
    Replaced(usize),
    Restore(usize),
}

/// Called before each step. An error counts as an error of that step.
pub type Hook<'a> = &'a mut dyn FnMut(Step) -> io::Result<()>;

/// A temporary file, and the backup of the file that it will replace.
#[derive(Debug, Default)]
struct Prepared {
    new: Option<PathBuf>,
    backup: Option<PathBuf>,
}

impl Prepared {
    fn clean(&self) {
        for path in self.new.iter().chain(&self.backup) {
            let _ = fs::remove_file(path);
        }
    }
}

/// Writes all changes. `others` are files that were read as well and have to
/// be as they were.
pub fn write(changes: &[Change], others: &[(&Path, &[u8])], hook: Hook) -> Result<(), Failure> {
    let signals = system::Signals::hold();
    let mut directories = Vec::new();
    let mut prepared: Vec<Prepared> = Vec::new();
    let clean = |prepared: &[Prepared], directories: &[PathBuf]| {
        for one in prepared {
            one.clean();
        }
        for directory in directories.iter().rev() {
            // Fails if someone else has put something there.
            let _ = fs::remove_dir(directory);
        }
    };
    for (index, change) in changes.iter().enumerate() {
        let mut one = Prepared::default();
        let result = prepare(index, change, &mut one, &mut directories, hook);
        prepared.push(one);
        if let Err(error) = result {
            clean(&prepared, &directories);
            return Err(Failure::Prepare { index, error });
        }
    }
    let changed = match hook(Step::Compare) {
        Ok(()) => changed_since(changes, others),
        Err(_) => vec![0],
    };
    if !changed.is_empty() || signals.is_pending() {
        clean(&prepared, &directories);
        drop(signals);
        return Err(Failure::Changed(changed));
    }
    for (index, change) in changes.iter().enumerate() {
        let one = &prepared[index];
        let result = hook(Step::Replace(index)).and_then(|()| {
            match (one.new.as_deref(), change.before) {
                (Some(new), Some(_)) => system::replace(change.path, new, one.backup.as_deref()),
                (Some(new), None) => system::place_new(new, change.path),
                // The backup is the file itself from here on.
                (None, _) => {
                    let backup = one.backup.as_deref().expect("it was prepared");
                    system::move_away(change.path, backup)
                }
            }
        });
        let result = result.and_then(|()| match hook(Step::Replaced(index)) {
            Ok(()) => Ok(()),
            Err(error) => {
                // As if the step had failed after it was done.
                restore(index, change, one, hook);
                Err(error)
            }
        });
        if let Err(error) = result {
            let mut outcomes = vec![Outcome::Untouched; changes.len()];
            let is_as_before = match change.before {
                Some(before) => fs::read(change.path).is_ok_and(|now| now == before),
                None => true,
            };
            if !is_as_before {
                outcomes[index] = Outcome::NotRestored {
                    backup: one.backup.clone().filter(|backup| backup.exists()),
                    reason: "the step failed half way".to_owned(),
                };
            }
            for index in (0..index).rev() {
                outcomes[index] = restore(index, &changes[index], &prepared[index], hook);
            }
            for (one, outcome) in prepared.iter_mut().zip(&outcomes) {
                if matches!(outcome, Outcome::NotRestored { .. }) {
                    // Someone may need it.
                    one.backup = None;
                }
            }
            clean(&prepared, &directories);
            return Err(Failure::Write {
                index,
                error,
                outcomes,
            });
        }
    }
    clean(&prepared, &[]);
    Ok(())
}

fn prepare(
    index: usize,
    change: &Change,
    prepared: &mut Prepared,
    directories: &mut Vec<PathBuf>,
    hook: Hook,
) -> io::Result<()> {
    let Some(after) = change.after else {
        system::check_replaceable(change.path)?;
        prepared.backup = Some(beside(change.path, BACKUP));
        return Ok(());
    };
    let parent = change.path.parent().unwrap_or(Path::new("."));
    if change.before.is_none() {
        make_directories(parent, directories)?;
    } else {
        system::check_replaceable(change.path)?;
    }
    hook(Step::Create(index))?;
    let path = beside(change.path, "tmp");
    let mut file = system::create(&path, change.before.is_some())?;
    prepared.new = Some(path.clone());
    hook(Step::Fill(index))?;
    file.write_all(after)?;
    if change.before.is_some() {
        hook(Step::CopyMetadata(index))?;
        system::copy_metadata(change.path, &file)?;
    }
    system::sync(&file)?;
    drop(file);
    if change.before.is_some() {
        hook(Step::Backup(index))?;
        let backup = beside(change.path, BACKUP);
        if system::back_up(change.path, &backup)? {
            prepared.backup = Some(backup);
        }
    }
    Ok(())
}

fn make_directories(path: &Path, made: &mut Vec<PathBuf>) -> io::Result<()> {
    let missing: Vec<&Path> = path.ancestors().take_while(|path| !path.exists()).collect();
    for directory in missing.into_iter().rev() {
        match fs::create_dir(directory) {
            Ok(()) => made.push(directory.to_owned()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// `.aed-<time>-<process>-<number>-<name>.<ending>`, in the same directory.
fn beside(path: &Path, ending: &str) -> PathBuf {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    /// Bytes of the name, so that the whole stays below 255.
    const MAX_NAME: usize = 150;
    let time = SystemTime::now().duration_since(UNIX_EPOCH);
    let seconds = time.map_or(0, |time| time.as_secs());
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    let process = std::process::id();
    path.with_file_name(format!(
        "{PREFIX}{seconds}-{process}-{number}-{}.{ending}",
        &name[..end]
    ))
}

fn changed_since(changes: &[Change], others: &[(&Path, &[u8])]) -> Vec<usize> {
    let is_same = |path: &Path, before: Option<&[u8]>| match before {
        Some(before) => fs::read(path).is_ok_and(|now| now == before),
        None => fs::symlink_metadata(path).is_err(),
    };
    let of_changes = changes
        .iter()
        .map(|change| is_same(change.path, change.before));
    let of_others = others
        .iter()
        .map(|(path, before)| is_same(path, Some(before)));
    let all = of_changes.chain(of_others).enumerate();
    all.filter(|(_, is_same)| !is_same)
        .map(|(index, _)| index)
        .collect()
}

/// Takes back one file, unless someone else has changed it since.
fn restore(index: usize, change: &Change, prepared: &Prepared, hook: Hook) -> Outcome {
    let result = hook(Step::Restore(index)).and_then(|()| {
        let is_ours = match change.after {
            Some(after) => fs::read(change.path)? == after,
            None => fs::symlink_metadata(change.path).is_err(),
        };
        if !is_ours {
            return Err(io::Error::other(
                "another program has changed it in the meantime",
            ));
        }
        match (&prepared.backup, change.before) {
            (Some(backup), _) => system::rename_over(backup, change.path),
            (None, None) => fs::remove_file(change.path),
            (None, Some(before)) => fs::write(change.path, before),
        }
    });
    match result {
        Ok(()) => Outcome::Restored,
        Err(error) => Outcome::NotRestored {
            backup: prepared.backup.clone().filter(|backup| backup.exists()),
            reason: error.to_string(),
        },
    }
}

/// Backups in the directory that a killed aed has left.
pub fn left_over(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_secs());
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Some(rest) = name.strip_prefix(PREFIX) else {
                return false;
            };
            let time = rest.split('-').next().and_then(|time| time.parse().ok());
            name.ends_with(&format!(".{BACKUP}"))
                && time.is_some_and(|time: u64| time + LEFT_OVER_AFTER.as_secs() < now)
        })
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}
