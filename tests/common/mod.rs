//! Runs the program in a directory of its own.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

pub const AED: &str = env!("CARGO_BIN_EXE_aed");

/// A directory that is removed at the end.
#[derive(Debug)]
pub struct Workspace {
    path: PathBuf,
}

#[derive(Debug)]
pub struct Output {
    pub exit: i32,
    pub out: String,
    pub error: String,
}

impl Output {
    pub fn json(&self) -> serde_json::Value {
        assert_eq!(self.error, "", "JSON goes to standard output");
        serde_json::from_str(&self.out).unwrap_or_else(|error| panic!("{error}: {}", self.out))
    }

    /// All that was printed.
    pub fn text(&self) -> String {
        format!("{}{}", self.out, self.error)
    }
}

impl Workspace {
    pub fn new() -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!("aed-test-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir_all(&path).unwrap();
        // The directory for temporary files is a link on macOS.
        let path = aed::guard::plain(&fs::canonicalize(path).unwrap());
        Self { path }
    }

    pub fn with(files: &[(&str, &[u8])]) -> Self {
        let workspace = Self::new();
        for (name, content) in files {
            workspace.put(name, content);
        }
        workspace
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    pub fn root(&self) -> &Path {
        &self.path
    }

    pub fn put(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    pub fn get(&self, name: &str) -> Vec<u8> {
        fs::read(self.path(name)).unwrap()
    }

    pub fn text(&self, name: &str) -> String {
        String::from_utf8(self.get(name)).unwrap()
    }

    /// Every file, with its content.
    pub fn files(&self) -> BTreeMap<String, Vec<u8>> {
        fn collect(root: &Path, directory: &Path, found: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    collect(root, &path, found);
                } else {
                    let name = path.strip_prefix(root).unwrap().to_string_lossy();
                    let content = fs::read(&path).unwrap_or_default();
                    found.insert(name.replace('\\', "/"), content);
                }
            }
        }
        let mut found = BTreeMap::new();
        collect(&self.path, &self.path, &mut found);
        found
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(AED);
        command
            .current_dir(&self.path)
            .env_remove("AED_MAX_CHARS")
            // The full diffs go where the test can look at them.
            .env("TMPDIR", self.temporary())
            .env("TMP", self.temporary())
            .env("TEMP", self.temporary());
        command
    }

    /// The id that a change has printed.
    #[track_caller]
    pub fn undo_id(&self, output: &Output) -> String {
        let line = output.out.lines().next().unwrap_or_default();
        let id = line
            .split_once("(undo: ")
            .and_then(|(_, id)| id.strip_suffix(')'));
        id.unwrap_or_else(|| panic!("no id: {}", output.text()))
            .to_owned()
    }

    /// The command to correct the edits with, as arguments.
    #[track_caller]
    pub fn retry_args(&self, output: &Output) -> Vec<String> {
        let mut lines = output.error.lines();
        let start = lines.find_map(|line| Some(line.split_once("aed retry ")?.1));
        let line = start.unwrap_or_else(|| panic!("no command: {}", output.text()));
        let line = line
            .trim_end_matches(" <<'AED'")
            .trim_end_matches(" </dev/null");
        // Some words are quoted on Windows.
        let words = line
            .split(' ')
            .map(|word| word.trim_matches('"').to_owned());
        std::iter::once("retry".to_owned()).chain(words).collect()
    }

    /// For the temporary files of the program, next to the workspace.
    pub fn temporary(&self) -> PathBuf {
        let path = self.path.with_extension("tmp");
        fs::create_dir_all(&path).unwrap();
        path
    }

    pub fn run<S: AsRef<OsStr>>(&self, args: &[S], input: impl AsRef<[u8]>) -> Output {
        let mut command = self.command();
        command.args(args);
        run(&mut command, input.as_ref())
    }

    pub fn apply(&self, files: &[&str], input: impl AsRef<[u8]>) -> Output {
        let args: Vec<&str> = std::iter::once("apply")
            .chain(files.iter().copied())
            .collect();
        self.run(&args, input)
    }
}

pub fn run(command: &mut Command, input: &[u8]) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The program can end without reading all of it.
    let _ = child.stdin.take().unwrap().write_all(input);
    let output = child.wait_with_output().unwrap();
    Output {
        exit: output.status.code().unwrap_or(-1),
        out: String::from_utf8(output.stdout).unwrap(),
        error: String::from_utf8(output.stderr).unwrap(),
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        // A test may have taken away the right to change something.
        let _ = fs::remove_dir_all(&self.path);
        let _ = fs::remove_dir_all(self.path.with_extension("tmp"));
    }
}

/// Whether a program that a test needs is there. Where all tests have to run, a
/// missing one is an error.
pub fn has_program(name: &str) -> bool {
    let is_there = Command::new(name)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut child| child.wait())
        .is_ok();
    if !is_there {
        assert!(
            std::env::var_os("AED_TEST_NEEDS_ALL").is_none(),
            "{name} is not installed"
        );
        eprintln!("left out: {name} is not installed");
    }
    is_there
}
