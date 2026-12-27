//! Which files may be edited.
//!
//! Paths are checked before standard input and any file are read. So nothing of
//! a file with secrets can get into a message, a diff or a temporary file. This
//! keeps an agent from mistakes; it is no wall against bad intentions.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::names;
use crate::problem::{Code, Problem};
use crate::store;

const LOCK_FILES: [&str; 25] = [
    "bun.lock",
    "bun.lockb",
    "cargo.lock",
    "cartfile.resolved",
    "composer.lock",
    "conan.lock",
    "deno.lock",
    "flake.lock",
    "gemfile.lock",
    "go.sum",
    "go.work.sum",
    "gradle.lockfile",
    "mix.lock",
    "module.bazel.lock",
    "npm-shrinkwrap.json",
    "package-lock.json",
    "package.resolved",
    "packages.lock.json",
    "pdm.lock",
    "pipfile.lock",
    "pnpm-lock.yaml",
    "podfile.lock",
    "poetry.lock",
    "pubspec.lock",
    "yarn.lock",
];
/// Also a lock file, but `uv.lock` and the like are many.
const LOCK_ENDING: &str = ".lock";

/// Directories of generated files, if git ignores them.
const OUTPUT_DIRECTORIES: [&str; 14] = [
    ".gradle",
    ".next",
    ".nuxt",
    "build",
    "bower_components",
    "deriveddata",
    "dist",
    "generated",
    "node_modules",
    "obj",
    "out",
    "pods",
    "target",
    "vendor",
];

/// A file named on the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// As it was given.
    pub shown: String,
    /// Without symbolic links.
    pub real: PathBuf,
    /// The path goes through a symbolic link.
    pub is_linked: bool,
    /// Other paths of the same file that were given.
    pub other_names: Vec<String>,
    /// The name of a directory that the path starts with, and that directory.
    pub name: Option<(String, PathBuf)>,
}

#[derive(Debug)]
pub struct Guard {
    root: PathBuf,
    /// Someone has said which directory it is. Then names open no other one.
    is_root_given: bool,
    working_directory: PathBuf,
    allows_generated: bool,
}

impl Guard {
    /// `root` is the directory that all files have to be in.
    pub fn new(root: Option<&Path>, allows_generated: bool) -> Result<Self, Problem> {
        let failed = |path: &Path, error: io::Error| {
            Problem::new(Code::Io, format!("{}: {error}", path.display()))
        };
        let here = Path::new(".");
        let working_directory = fs::canonicalize(here).map_err(|error| failed(here, error))?;
        let is_root_given = root.is_some();
        let root = match root {
            Some(root) => {
                let found = fs::canonicalize(root).map_err(|error| failed(root, error))?;
                if !found.is_dir() {
                    return Err(Problem::usage(format!(
                        "--root needs a directory, not '{}'",
                        root.display()
                    )));
                }
                found
            }
            None => working_directory.clone(),
        };
        Ok(Self {
            root,
            is_root_given,
            working_directory,
            allows_generated,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Checks a path without opening the file.
    pub fn check(&self, path: &Path) -> Result<Target, Problem> {
        let shown = path.to_string_lossy().into_owned();
        self.check_shown(path)
            .map_err(|problem| problem.in_file(&shown))
    }

    fn check_shown(&self, path: &Path) -> Result<Target, Problem> {
        self.check_name(path)?;
        let named = names::find(path)?;
        let whole = named.as_ref().map_or(path, |named| &named.whole);
        let real = resolve(whole)?;
        self.check_name(&real)?;
        // Whoever gives a file by a name means that directory. This allows no
        // more than `--root` would, and only for this file.
        let of_name = named.as_ref().filter(|_| !self.is_root_given);
        let is_in_name = of_name.is_some_and(|named| real.starts_with(&named.directory));
        if !real.starts_with(&self.root) && !is_in_name {
            let root = plain(of_name.map_or(&self.root, |named| &named.directory));
            return Err(Problem::new(
                Code::OutsideRoot,
                format!("is outside of {}, where aed may write", root.display()),
            ));
        }
        let direct = self.working_directory.join(whole);
        let is_linked = normalized(&direct).is_none_or(|direct| direct != real);
        Ok(Target {
            shown: path.to_string_lossy().into_owned(),
            real,
            is_linked,
            other_names: Vec::new(),
            name: named.map(|named| (named.name, named.directory)),
        })
    }

    fn check_name(&self, path: &Path) -> Result<(), Problem> {
        let refuse = |what: &str| Err(Problem::new(Code::Protected, what));
        let lower = |part: &OsStr| part.to_string_lossy().to_lowercase();
        let is_repository = path.components().any(|part| match part {
            Component::Normal(part) => matches!(lower(part).as_str(), ".git" | ".jj"),
            _ => false,
        });
        if is_repository {
            return refuse("is part of the repository data, which aed never edits");
        }
        let name = path.file_name().map(lower).unwrap_or_default();
        if holds_secrets(&name) {
            return refuse("can hold secrets, so aed neither reads nor edits it");
        }
        let is_lock = LOCK_FILES.contains(&name.as_str()) || name.ends_with(LOCK_ENDING);
        if is_lock && !self.allows_generated {
            return refuse(
                "is a lock file: change it with its package manager, or add --allow-generated",
            );
        }
        Ok(())
    }

    /// Checks whether a file is generated. `head` is the start of its text.
    pub fn check_generated(&self, target: &Target, head: &str) -> Result<(), Problem> {
        if self.allows_generated {
            return Ok(());
        }
        let why = if let Some(line) = marked_line(head) {
            format!("line {line} says that it is generated")
        } else {
            let Some(why) = generated_by_place(&target.real) else {
                return Ok(());
            };
            why
        };
        Err(Problem::new(
            Code::Protected,
            format!("is a generated file ({why}): change its source, or add --allow-generated"),
        ))
    }
}

/// `.env` and its variants, but not the examples that are meant to be shared.
fn holds_secrets(name: &str) -> bool {
    const EXAMPLES: [&str; 5] = [".example", ".sample", ".template", ".dist", ".defaults"];
    // Some editors keep a copy with this ending.
    let name = name.trim_end_matches('~');
    let is_env = name == ".envrc" || name.ends_with(".env") || name.starts_with(".env.");
    is_env && !EXAMPLES.iter().any(|end| name.ends_with(end))
}

/// The file that a path means, whether it may be edited or not.
pub fn real(path: &Path) -> Option<PathBuf> {
    let named = names::find(path).ok()?;
    resolve(named.as_ref().map_or(path, |named| &named.whole)).ok()
}

/// The path without symbolic links. The file need not exist, nor the
/// directories that it would be in.
fn resolve(path: &Path) -> Result<PathBuf, Problem> {
    let failed = |error: io::Error| Problem::new(Code::Io, error.to_string());
    if path.as_os_str().is_empty() {
        return Err(Problem::usage("a path is empty"));
    }
    match store::resolve(path) {
        Ok(real) => return Ok(real),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(failed(error)),
    }
    if fs::symlink_metadata(path).is_ok_and(|found| found.is_symlink()) {
        return Err(Problem::new(
            Code::Io,
            "is a symbolic link to something that does not exist",
        ));
    }
    let name = match path.components().next_back() {
        Some(Component::Normal(name)) => name,
        _ => return Err(Problem::new(Code::Io, "no such directory")),
    };
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    Ok(resolve(parent)?.join(name))
}

/// Removes `.` and `..` without asking the file system.
fn normalized(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop().then_some(())?;
            }
            part => out.push(part),
        }
    }
    Some(out)
}

/// Whether two paths as they were written name the same file. `@lib/a.rs` can
/// be in another directory than `./@lib/a.rs`.
pub fn is_same_path(a: &Path, b: &Path) -> bool {
    let has_name = |path| names::split(path).is_some();
    let is_equal = || normalized(a).is_some_and(|a| normalized(b) == Some(a));
    a == b || has_name(a) == has_name(b) && is_equal()
}

/// Without the prefix that Windows gives to resolved paths.
pub fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path.to_owned(),
    }
}

/// The first line that says that the file is generated, within the first five.
pub fn marked_line(head: &str) -> Option<usize> {
    // Spelled in two parts, so that this file is not taken for one.
    let mark = concat!("@", "generated");
    let is_marked = |line: &str| {
        line.contains(mark)
            || line
                .split_once("Code generated")
                .is_some_and(|(_, rest)| rest.contains("DO NOT EDIT"))
    };
    head.lines()
        .take(5)
        .position(is_marked)
        .map(|index| index + 1)
}

/// Whether the repository says so, or the file is ignored build output.
fn generated_by_place(path: &Path) -> Option<String> {
    let parent = path.parent()?;
    let top = parent
        .ancestors()
        .find(|directory| directory.join(".git").exists() || directory.join(".jj").exists())?;
    // From the top to the directory of the file.
    let mut directories: Vec<&Path> = parent
        .ancestors()
        .take_while(|directory| directory.starts_with(top))
        .collect();
    directories.reverse();
    if is_marked_by_attributes(&directories, path) {
        return Some("linguist-generated in .gitattributes".to_owned());
    }
    let inside = path.strip_prefix(top).ok()?;
    let output = inside.parent()?.components().find_map(|part| {
        let name = part.as_os_str().to_string_lossy();
        let is_output = OUTPUT_DIRECTORIES.contains(&name.to_lowercase().as_str());
        is_output.then(|| name.into_owned())
    })?;
    is_ignored(top, &directories, path).then(|| format!("in '{output}', which git ignores"))
}

fn is_marked_by_attributes(directories: &[&Path], path: &Path) -> bool {
    const NAME: &str = "linguist-generated";
    let mut is_marked = false;
    for directory in directories {
        let Ok(text) = fs::read_to_string(directory.join(".gitattributes")) else {
            continue;
        };
        for line in text.lines().filter(|line| line.contains(NAME)) {
            let mut words = line.split_whitespace();
            let Some(pattern) = words.next().filter(|word| !word.starts_with('#')) else {
                continue;
            };
            let value = words.filter_map(|word| match word {
                NAME => Some(true),
                word => match word.strip_prefix(NAME) {
                    Some("=true") => Some(true),
                    Some("=false") => Some(false),
                    _ => (word.strip_prefix(['-', '!']) == Some(NAME)).then_some(false),
                },
            });
            let Some(value) = value.fold(None, |_, value| Some(value)) else {
                continue;
            };
            let mut builder = GitignoreBuilder::new(directory);
            let is_valid = builder.add_line(None, pattern).is_ok();
            if let Ok(matcher) = builder.build()
                && is_valid
                && matcher.matched(path, false).is_ignore()
            {
                is_marked = value;
            }
        }
    }
    is_marked
}

fn is_ignored(top: &Path, directories: &[&Path], path: &Path) -> bool {
    // The file that is closest decides.
    for directory in directories.iter().rev() {
        let (matcher, _) = Gitignore::new(directory.join(".gitignore"));
        let found = matcher.matched_path_or_any_parents(path, false);
        if !found.is_none() {
            return found.is_ignore();
        }
    }
    let mut builder = GitignoreBuilder::new(top);
    builder.add(top.join(".git/info/exclude"));
    let of_repository = builder.build();
    let (global, _) = GitignoreBuilder::new(top).build_global();
    of_repository.is_ok_and(|matcher| matcher.matched_path_or_any_parents(path, false).is_ignore())
        || global.matched_path_or_any_parents(path, false).is_ignore()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> Guard {
        Guard {
            root: "/w".into(),
            is_root_given: false,
            working_directory: "/w".into(),
            allows_generated: false,
        }
    }

    fn is_refused(path: &str) -> bool {
        guard().check_name(Path::new(path)).is_err()
    }

    #[test]
    fn protected_names() {
        for path in [
            ".env",
            "a/.ENV",
            ".env.local",
            "prod.env",
            ".envrc",
            ".Env.Production",
            ".git/config",
            "a/.GIT/x",
            ".jj/repo",
            "Cargo.lock",
            "ios/Podfile.lock",
            "uv.lock",
            "Package.resolved",
            "go.sum",
        ] {
            assert!(is_refused(path), "{path}");
        }
        for path in [
            ".env.example",
            ".env.sample",
            ".env.production.template",
            "env.rs",
            ".environment",
            ".gitignore",
            ".github/workflows/ci.yml",
            "lock.rs",
            "git/config",
            "package.json",
        ] {
            assert!(!is_refused(path), "{path}");
        }
    }

    #[test]
    fn marks_count_at_the_start_only() {
        let marked = concat!("// x\n// @", "generated by y\n");
        assert_eq!(marked_line(marked), Some(2));
        assert_eq!(
            marked_line("// Code generated by protoc-gen-go. DO NOT EDIT.\n"),
            Some(1)
        );
        assert_eq!(marked_line(&format!("1\n2\n3\n4\n5\n{marked}")), None);
        assert_eq!(marked_line("// Code generated on demand\n"), None);
    }

    #[test]
    fn paths_as_written() {
        assert!(is_same_path(Path::new("./a/b"), Path::new("a/c/../b")));
        assert!(!is_same_path(Path::new("a"), Path::new("b")));
        assert!(is_same_path(Path::new("@lib/./a"), Path::new("@lib/a")));
        assert!(!is_same_path(Path::new("./@lib/a"), Path::new("@lib/a")));
        assert!(!is_same_path(Path::new("a"), Path::new("@lib/../a")));
    }
}
