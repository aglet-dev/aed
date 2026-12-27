//! Short names for directories, as in `@lib/src/a.rs`.
//!
//! `ash bind` and `ard bind` give them, for one session. Here they are only
//! asked for, and only if a path starts with something that can be one. A name
//! that nobody knows is a mistake and never a new directory, since a file would
//! then be written to the wrong place.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;

use serde::Deserialize;

use crate::guard::plain;
use crate::problem::{Code, Problem};

/// Stands for every directory in `ash`.
const RESERVED: &str = "all";

type Dirs = BTreeMap<String, PathBuf>;

/// A path that starts with a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    /// What the name stands for, without symbolic links.
    pub directory: PathBuf,
    /// The path with the directory in place of the name.
    pub whole: PathBuf,
}

/// The rule of `ash` and `ard`.
fn is_name(text: &str) -> bool {
    let is_first = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    text.starts_with(is_first)
        && text.chars().all(|c| is_first(c) || c == '_' || c == '-')
        && text.contains(|c: char| c.is_ascii_lowercase())
        && text != RESERVED
}

/// The name that a path starts with, and what follows. `./@lib/a.rs` has none.
pub fn split(path: &Path) -> Option<(&str, &Path)> {
    let mut parts = path.components();
    let Some(Component::Normal(first)) = parts.next() else {
        return None;
    };
    let name = first.to_str()?.strip_prefix('@')?;
    is_name(name).then_some((name, parts.as_path()))
}

/// Whether the current directory has something of this name, with its `@`.
fn is_beside(first: &OsStr) -> bool {
    Path::new(first).symlink_metadata().is_ok()
}

/// What a path with a name stands for. `None` if it is a usual path, also one
/// into a directory such as `@types` that is here.
pub fn find(path: &Path) -> Result<Option<Named>, Problem> {
    let Some((name, rest)) = split(path) else {
        return no_name(path).map_or(Ok(None), Err);
    };
    let known = known();
    let is_beside = is_beside(format!("@{name}").as_ref());
    let Some(found) = known.directory(name)? else {
        return if is_beside {
            Ok(None)
        } else {
            Err(known.unknown(name))
        };
    };
    let shown = found.display();
    if is_beside {
        return Err(Problem::usage(format!(
            "'@{name}' is the name of {shown}, and there is something called that here, too; for the latter, write ./@{name}"
        )));
    }
    let failed = |why: &str| {
        Err(Problem::new(
            Code::Io,
            format!("'@{name}' is {shown}, {why}"),
        ))
    };
    if rest.as_os_str().is_empty() {
        return failed("which is a directory; name a file in it");
    }
    if rest.components().any(|part| part == Component::ParentDir) {
        return Err(Problem::usage(format!(
            "'..' cannot follow a name; '@{name}' is {shown}"
        )));
    }
    // `aed` would make it again, for a new file.
    if !found.is_absolute() || !found.is_dir() {
        return failed("which is gone");
    }
    let directory = match fs::canonicalize(found) {
        Ok(directory) => directory,
        Err(error) => return failed(&format!("which cannot be used: {error}")),
    };
    let mut whole = directory.clone();
    whole.extend(rest.components());
    Ok(Some(Named {
        name: name.to_owned(),
        directory,
        whole,
    }))
}

/// `@Lib/a.rs` can be no name. It is likely meant as one if there is no such
/// directory.
fn no_name(path: &Path) -> Option<Problem> {
    let mut parts = path.components();
    let Some(Component::Normal(first)) = parts.next() else {
        return None;
    };
    let is_meant = first.as_encoded_bytes().starts_with(b"@") && parts.next().is_some();
    if !is_meant || is_beside(first) {
        return None;
    }
    let first = first.to_string_lossy();
    Some(Problem::usage(format!(
        "there is no directory '{first}' here, and it cannot be a name of 'ash bind', which has only lowercase letters, digits, '-' and '_'; to make that directory, write ./{first}"
    )))
}

/// The names in these paths, with what they stand for now.
pub fn in_paths<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Dirs {
    let found = paths.into_iter().filter_map(|path| find(path).ok()?);
    found.map(|one| (one.name, one.directory)).collect()
}

/// What one program knows.
#[derive(Debug, Default)]
enum Answer {
    /// It is not installed, or too old to have names.
    #[default]
    Missing,
    Failed(String),
    Names(Dirs),
}

impl Answer {
    fn get(&self, name: &str) -> Option<&PathBuf> {
        match self {
            Self::Names(names) => names.get(name),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
struct Known {
    ash: Answer,
    /// `ard` has names of its own if `ash` is not installed.
    ard: Answer,
}

/// Asks once, however many paths there are.
fn known() -> &'static Known {
    static KNOWN: OnceLock<Known> = OnceLock::new();
    KNOWN.get_or_init(|| {
        thread::scope(|scope| {
            let ash = scope.spawn(ask_ash);
            let ard = ask("ard", &["bind", "--json"]);
            let ard = ard.map_or(Answer::Missing, |answer| names_of(&answer, "bind"));
            Known {
                ash: ash.join().unwrap_or_default(),
                ard,
            }
        })
    })
}

impl Known {
    fn directory(&self, name: &str) -> Result<Option<&Path>, Problem> {
        match (self.ash.get(name), self.ard.get(name)) {
            (Some(ash), Some(ard)) if ash != ard => Err(Problem::usage(format!(
                "'@{name}' is {} in ash and {} in ard; to decide, run 'ard bind --force {name} DIR'",
                ash.display(),
                ard.display()
            ))),
            (ash, ard) => Ok(ash.or(ard).map(PathBuf::as_path)),
        }
    }

    fn unknown(&self, name: &str) -> Problem {
        if let Answer::Failed(why) = &self.ash {
            return Problem::new(
                Code::Io,
                format!("'ash' cannot say what '@{name}' is: {why}"),
            );
        }
        let answers = [&self.ash, &self.ard].into_iter();
        let names: BTreeSet<&str> = answers
            .filter_map(|answer| match answer {
                Answer::Names(names) => Some(names.keys()),
                _ => None,
            })
            .flatten()
            .map(String::as_str)
            .collect();
        let there_is = match names.is_empty() {
            true => String::new(),
            false => {
                let names: Vec<String> = names.iter().map(|name| format!("@{name}")).collect();
                format!("; there is {}", names.join(", "))
            }
        };
        let program = match (&self.ash, &self.ard) {
            (Answer::Names(_), _) => Some("ash"),
            (_, Answer::Names(_)) => Some("ard"),
            _ => None,
        };
        let how = match program {
            Some(program) => format!("to give it to a directory, run '{program} bind {name} DIR'"),
            None => {
                "names need 'ash' or a newer 'ard', so give the path and '--root DIR'".to_owned()
            }
        };
        Problem::usage(format!(
            "no directory has the name '{name}'{there_is}; {how}. For a directory '@{name}' here, write ./@{name}"
        ))
    }
}

/// Some systems have a shell called `ash`. It would take `status` for a script,
/// but does not know the option.
fn ask_ash() -> Answer {
    let version = ask("ash", &["--version"]).unwrap_or_default();
    let version = version.strip_prefix("ash ");
    if !version.is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit())) {
        return Answer::Missing;
    }
    let answer = ask("ash", &["status", "--json"]);
    answer.map_or(Answer::Missing, |answer| names_of(&answer, "status"))
}

/// What the program prints. Both find the session by the current directory,
/// among others.
fn ask(program: &str, args: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    // The edits are on standard input.
    command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    String::from_utf8(command.output().ok()?.stdout).ok()
}

/// The names in the output of `ash status --json` or `ard bind --json`.
fn names_of(answer: &str, command: &str) -> Answer {
    #[derive(Deserialize)]
    struct Envelope {
        command: Option<String>,
        data: Option<Data>,
        error: Option<Error>,
    }
    #[derive(Deserialize)]
    struct Data {
        /// Of `ash`.
        slots: Option<Vec<Slot>>,
        /// Of `ard`.
        names: Option<Vec<Slot>>,
    }
    #[derive(Deserialize)]
    struct Slot {
        name: String,
        dir: PathBuf,
        #[serde(default)]
        in_ash: bool,
    }
    #[derive(Deserialize)]
    struct Error {
        message: String,
    }
    // An older `ard` takes `bind` for a file.
    let envelope = serde_json::from_str::<Envelope>(answer).ok();
    let Some(envelope) = envelope.filter(|one| one.command.as_deref() == Some(command)) else {
        return Answer::Missing;
    };
    if let Some(error) = envelope.error {
        return Answer::Failed(error.message);
    }
    let Some(slots) = envelope.data.and_then(|data| data.slots.or(data.names)) else {
        return Answer::Missing;
    };
    let mut names = Dirs::new();
    for slot in slots {
        // `ard` lists both if `ash` has another one. That is known already, so
        // its own is the one of interest.
        if !slot.in_ash || !names.contains_key(&slot.name) {
            names.insert(slot.name, plain(&slot.dir));
        }
    }
    Answer::Names(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_told_from_other_paths() {
        for (path, expected) in [
            ("@lib/src/a.rs", Some(("lib", "src/a.rs"))),
            ("@api-2/a", Some(("api-2", "a"))),
            ("@lib", Some(("lib", ""))),
            ("@lib//a", Some(("lib", "a"))),
            ("./@lib/a", None),
            ("x/@lib/a", None),
            ("../@lib/a", None),
            ("/@lib/a", None),
            ("@Lib/a", None),
            ("@12/a", None),
            ("@all/a", None),
            ("@/a", None),
            ("@-a/a", None),
            ("@lib.rs", None),
            ("lib/a", None),
            ("a@lib/a", None),
        ] {
            let expected = expected.map(|(name, rest)| (name, Path::new(rest)));
            assert_eq!(split(Path::new(path)), expected, "{path}");
        }
        #[cfg(windows)]
        assert_eq!(
            split(Path::new(r"@lib\src\a.rs")),
            Some(("lib", Path::new(r"src\a.rs")))
        );
    }
}
