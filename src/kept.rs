//! Files that aed keeps for a while, where only the user can read them: whole
//! diffs, edits that did not fit, and what undoes a change.

use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const KEEP: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Tries to find a name that is not taken.
const TRIES: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Diff,
    /// Edits that can be corrected with `aed retry`.
    Batch,
    /// What `aed undo` needs.
    Undo,
}

impl Kind {
    const ALL: [Self; 3] = [Self::Diff, Self::Batch, Self::Undo];

    fn ending(self) -> &'static str {
        match self {
            Self::Diff => "diff",
            Self::Batch => "batch",
            Self::Undo => "undo",
        }
    }
}

/// Such as `k3f9m`: short, and unlike a path or a number.
fn new_id() -> String {
    // Without characters that look alike.
    const LETTERS: &[u8] = b"abcdefghjkmnpqrstuvwxyz";
    const DIGITS: &[u8] = b"23456789";
    // The state is random for each process and call.
    let mut number = RandomState::new().hash_one(SystemTime::now());
    let mut pick = |from: &[u8]| {
        let count = from.len() as u64;
        let picked = from[(number % count) as usize];
        number /= count;
        char::from(picked)
    };
    [LETTERS, DIGITS, LETTERS, DIGITS, LETTERS]
        .map(&mut pick)
        .iter()
        .collect()
}

pub fn is_id(text: &str) -> bool {
    text.len() == 5
        && text.bytes().enumerate().all(|(index, byte)| match index {
            0 | 2 | 4 => byte.is_ascii_lowercase(),
            _ => byte.is_ascii_digit(),
        })
}

/// Writes a new file. Returns its id and where it is.
pub fn save(kind: Kind, content: &[u8]) -> io::Result<(String, PathBuf)> {
    let directory = private_directory()?;
    clean_up(&directory);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    for _ in 0..TRIES {
        let id = new_id();
        let path = directory.join(format!("{id}.{}", kind.ending()));
        let mut file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = file.write_all(content) {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        return Ok((id, path));
    }
    Err(io::Error::other("no name is free"))
}

/// Puts other content in place of what an id stands for, or stood for.
pub fn update(kind: Kind, id: &str, content: &[u8]) -> io::Result<()> {
    let path = private_directory()?.join(format!("{id}.{}", kind.ending()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(content)
}

/// `None` if there is nothing with this id, or not any more.
pub fn load(kind: Kind, id: &str) -> io::Result<Option<Vec<u8>>> {
    if !is_id(id) {
        return Ok(None);
    }
    let directory = private_directory()?;
    clean_up(&directory);
    let path = directory.join(format!("{id}.{}", kind.ending()));
    if age(&path).is_some_and(|age| age > KEEP) {
        return Ok(None);
    }
    match fs::read(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Says whether it was still there. Of several programs, one is told so.
pub fn remove(kind: Kind, id: &str) -> io::Result<bool> {
    let path = private_directory()?.join(format!("{id}.{}", kind.ending()));
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// All of one kind with their age, the newest first.
pub fn all(kind: Kind) -> Vec<(String, Duration, Vec<u8>)> {
    let Ok(directory) = private_directory() else {
        return Vec::new();
    };
    clean_up(&directory);
    let entries = fs::read_dir(directory).into_iter().flatten();
    let mut found: Vec<(String, Duration, Vec<u8>)> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let is_wanted = path.extension()? == kind.ending();
            let id = path.file_stem()?.to_str().filter(|_| is_wanted)?;
            let age = age(&path).filter(|age| *age <= KEEP)?;
            Some((id.to_owned(), age, fs::read(&path).ok()?))
        })
        .collect();
    found.sort_by_key(|(_, age, _)| *age);
    found
}

fn age(path: &Path) -> Option<Duration> {
    let time = fs::metadata(path).ok()?.modified().ok()?;
    // The clock can have been set back.
    Some(time.elapsed().unwrap_or_default())
}

#[cfg(unix)]
fn private_directory() -> io::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    // SAFETY: the call cannot fail.
    let user = unsafe { libc::getuid() };
    let path = std::env::temp_dir().join(format!("aed-{user}"));
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    // Someone else could have made it, to read or change what is there.
    let found = fs::symlink_metadata(&path)?;
    if !found.is_dir() || found.uid() != user || found.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} does not belong to this user alone",
            path.display()
        )));
    }
    Ok(path)
}

/// The directory for temporary files belongs to the user on Windows.
#[cfg(windows)]
fn private_directory() -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join("aed");
    fs::create_dir_all(&path)?;
    Ok(path)
}

/// Removes what is too old, but does not look every time.
fn clean_up(directory: &Path) {
    const MARKER: &str = "cleaned";
    const PAUSE: Duration = Duration::from_secs(60 * 60);
    let marker = directory.join(MARKER);
    if age(&marker).is_some_and(|age| age < PAUSE) {
        return;
    }
    let _ = fs::write(&marker, "");
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let ending = path.extension().and_then(|ending| ending.to_str());
        let is_ours = Kind::ALL.iter().any(|kind| Some(kind.ending()) == ending);
        if is_ours && age(&path).is_some_and(|age| age > KEEP) {
            let _ = fs::remove_file(path);
        }
    }
}

/// `just now`, `5 minutes ago`, `2 days ago`.
pub fn ago(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    let (count, unit) = match minutes {
        0 => return "just now".to_owned(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    format!("{} ago", crate::plan::plural(count as usize, unit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_told_from_paths() {
        for _ in 0..100 {
            assert!(is_id(&new_id()));
        }
        for text in ["", "a.rs", "../k3f9m", "K3F9M", "abcde", "12345", "k3f9m1"] {
            assert!(!is_id(text), "{text}");
        }
    }

    #[test]
    fn ages() {
        let seconds = |seconds| ago(Duration::from_secs(seconds));
        assert_eq!(seconds(59), "just now");
        assert_eq!(seconds(60), "1 minute ago");
        assert_eq!(seconds(7200), "2 hours ago");
        assert_eq!(seconds(200_000), "2 days ago");
    }
}
