//! Files in directories that have a name, as in `@lib/a.rs`, and the options in
//! the commands that are printed.

mod common;

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use common::{Output, Workspace};
use serde_json::{Value, json};

/// Stands for `ash` and `ard`: prints the file that is called like the command,
/// and notes that it was called.
const PROGRAM: &str = r#"
use std::{env, fs, io::Write, path::Path, process::exit};
fn main() {
    let mut args = env::args();
    let program = args.next().unwrap();
    let program = Path::new(&program).file_stem().unwrap().to_str().unwrap().to_owned();
    let call = format!("{program} {}", args.collect::<Vec<_>>().join(" "));
    let answers = env::var("TEST_ANSWERS").unwrap();
    let answers = Path::new(&answers);
    let log = fs::File::options().create(true).append(true).open(answers.join("calls"));
    writeln!(log.unwrap(), "{call}").unwrap();
    match fs::read_to_string(answers.join(call)) {
        Ok(text) => print!("{text}"),
        Err(_) => exit(2),
    }
}
"#;

/// Directories with `ash` and with `ard`. They stay for the next time.
static PROGRAMS: LazyLock<PathBuf> = LazyLock::new(|| {
    let mut hasher = DefaultHasher::new();
    PROGRAM.hash(&mut hasher);
    let name = format!("names-{:016x}", hasher.finish());
    let programs = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if programs.exists() {
        return programs;
    }
    let new = programs.with_extension(std::process::id().to_string());
    for name in ["ash", "ard"] {
        fs::create_dir_all(new.join(name)).unwrap();
        let source = new.join("program.rs");
        fs::write(&source, PROGRAM).unwrap();
        let path = new.join(name).join(name);
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let mut command = Command::new(rustc);
        command.arg("-o");
        command.arg(path.with_extension(std::env::consts::EXE_EXTENSION));
        assert!(command.arg(source).status().unwrap().success());
    }
    // Another run can have been faster.
    if fs::rename(&new, &programs).is_err() {
        fs::remove_dir_all(&new).unwrap();
    }
    programs
});

/// `here`, where `aed` runs, next to `lib` and `api`, which have names.
struct Session {
    all: Workspace,
    installed: Vec<PathBuf>,
}

impl Session {
    /// Nothing has a name yet, and neither program is installed.
    fn new() -> Self {
        let all = Workspace::with(&[
            ("here/a.txt", b"one\n"),
            ("lib/a.txt", b"one\ntwo\n"),
            ("lib/deep/b.txt", b"three\n"),
            ("api/a.txt", b"one\n"),
        ]);
        fs::create_dir_all(all.path("answers")).unwrap();
        let installed = Vec::new();
        Self { all, installed }
    }

    fn with_ash(names: &[(&str, &str)]) -> Self {
        let mut session = Self::new();
        session.install("ash");
        session.answer("ash --version", "ash 0.6.4\n");
        session.bind_in_ash(names);
        session
    }

    fn install(&mut self, program: &str) {
        self.installed.push(PROGRAMS.join(program));
    }

    fn answer(&self, call: &str, text: impl AsRef<[u8]>) {
        self.all.put(&format!("answers/{call}"), text);
    }

    fn whole(&self, name: &str) -> String {
        let path: PathBuf = self.all.path(name).components().collect();
        path.to_str().unwrap().to_owned()
    }

    fn bind_in_ash(&self, names: &[(&str, &str)]) {
        let slots = names.iter().map(|(name, dir)| {
            json!({"name": name, "dir": self.whole(dir), "env": ["PORT"], "env_files": []})
        });
        let data =
            json!({"session": "x", "cwd": null, "slots": slots.collect::<Vec<_>>(), "jobs": []});
        self.answer("ash status --json", success("status", &data));
    }

    fn bind_in_ard(&self, names: &[(&str, &str, bool)]) {
        let names = names.iter().map(
            |(name, dir, in_ash)| json!({"name": name, "dir": self.whole(dir), "in_ash": in_ash}),
        );
        let data = json!({"names": names.collect::<Vec<_>>()});
        self.answer("ard bind --json", success("bind", &data));
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.all.path("answers/calls")).unwrap_or_default()
    }

    fn run_in(&self, directory: &str, args: &[&str], input: &str) -> Output {
        let mut command = self.all.command();
        command
            .current_dir(self.all.path(directory))
            .env("PATH", std::env::join_paths(&self.installed).unwrap())
            .env("TEST_ANSWERS", self.all.path("answers"))
            .args(args);
        common::run(&mut command, input.as_bytes())
    }

    fn run(&self, args: &[&str], input: &str) -> Output {
        self.run_in("here", args, input)
    }

    #[track_caller]
    fn done(&self, args: &[&str], input: &str) -> Output {
        let output = self.run(args, input);
        assert_eq!(output.exit, 0, "{args:?}: {}", output.text());
        output
    }

    /// Runs a command that was refused, with nothing changed. Returns why.
    #[track_caller]
    fn refused(&self, args: &[&str], input: &str) -> String {
        let project = || {
            let mut files = self.all.files();
            files.retain(|name, _| !name.starts_with("answers/"));
            files
        };
        let before = project();
        let output = self.run(args, input);
        assert_eq!(output.exit, 2, "{args:?}: {}", output.text());
        assert_eq!(project(), before, "{args:?}");
        assert!(output.error.starts_with("nothing "), "{}", output.error);
        output.error
    }
}

fn success(command: &str, data: &Value) -> String {
    json!({"schema": 1, "ok": true, "command": command, "data": data, "error": null}).to_string()
}

/// The arguments of the command that follows `label` in a text.
#[track_caller]
fn command_after(text: &str, label: &str) -> Vec<String> {
    let rest = text
        .lines()
        .find_map(|line| Some(line.split_once(label)?.1));
    let line = rest.unwrap_or_else(|| panic!("no {label}: {text}"));
    let line = line.trim_end_matches(" <<'AED'");
    let words = line
        .split(' ')
        .map(|word| word.trim_matches('"').to_owned());
    let words: Vec<String> = words.collect();
    assert_eq!(words[0], "aed", "{line}");
    words[1..].to_vec()
}

fn borrowed(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

const ADD: &str = "@@ append\nnew\n";

#[test]
fn a_name_stands_for_its_directory() {
    let session = Session::with_ash(&[("lib", "lib"), ("api", "api")]);
    let lib = session.whole("lib");
    let output = session.done(&["replace", "two", "2", "@lib/a.txt"], "");
    let id = session.all.undo_id(&output);
    assert_eq!(
        output.out,
        format!(
            "applied 1 edit in 1 file, +1 -1 (undo: {id})\n@lib/a.txt | +1 -1 | @lib is {lib}\n   2 - two\n   2 + 2\n"
        )
    );
    assert_eq!(session.all.text("lib/a.txt"), "one\n2\n");
    session.done(&["undo", &id, "@lib/a.txt"], "");
    assert_eq!(session.all.text("lib/a.txt"), "one\ntwo\n");

    let before = session.all.files();
    let output = session.done(&["diff", "@lib/a.txt"], ADD);
    assert!(
        output.out.contains(&format!("| @lib is {lib}\n")),
        "{}",
        output.out
    );
    let after = session.all.files();
    assert_eq!(before.get("lib/a.txt"), after.get("lib/a.txt"));

    // Several repositories at once. What a name stands for is said once.
    let input = "@@ file a.txt\n@@ append\nx\n@@ file @lib/a.txt\n@@ append\ny\n@@ file @lib/./deep/b.txt\n@@ append\nz\n@@ file @api/new/c.txt\n@@ create\nw\n";
    let files = ["a.txt", "@lib/a.txt", "@lib/deep/b.txt", "@api/new/c.txt"];
    let args = [&["apply"], &files[..]].concat();
    let output = session.done(&args, input);
    assert_eq!(output.out.matches("@lib is ").count(), 1, "{}", output.out);
    assert_eq!(output.out.matches("@api is ").count(), 1, "{}", output.out);
    assert_eq!(session.all.text("lib/deep/b.txt"), "three\nz\n");
    assert_eq!(session.all.text("api/new/c.txt"), "w\n");
    assert_eq!(session.all.text("here/a.txt"), "one\nx\n");
    let id = session.all.undo_id(&output);
    session.done(&[&["undo", &id], &files[..]].concat(), "");
    assert_eq!(session.all.text("lib/deep/b.txt"), "three\n");
    assert!(!session.all.path("api/new").exists());
}

#[test]
fn json_has_the_whole_path() {
    let session = Session::with_ash(&[("lib", "lib")]);
    let output = session.done(&["apply", "@lib/a.txt", "--json"], ADD).json();
    let file = &output["data"]["files"][0];
    assert_eq!(file["path"], "@lib/a.txt");
    let real = file["resolved_path"].as_str().unwrap();
    assert_eq!(Path::new(real), session.all.path("lib").join("a.txt"));
    let undo = output["data"]["undo"].as_array().unwrap();
    let undo: Vec<&str> = undo.iter().map(|word| word.as_str().unwrap()).collect();
    assert_eq!(undo[3..], ["@lib/a.txt"]);
    session.done(&undo[1..], "");
    assert_eq!(session.all.text("lib/a.txt"), "one\ntwo\n");
}

#[test]
fn edits_with_names_can_be_corrected() {
    let session = Session::with_ash(&[("lib", "lib")]);
    let input = "@@ file a.txt\n@@ replace\none\n@@ with\n1\n@@ file @lib/a.txt\n@@ replace\nwrong\n@@ with\n2\n";
    let output = session.run(&["apply", "a.txt", "@lib/a.txt"], input);
    assert_eq!(output.exit, 1, "{}", output.text());
    let args = session.all.retry_args(&output);
    assert_eq!(args[2..], ["a.txt", "@lib/a.txt"]);
    session.done(&borrowed(&args), "@@ replace\ntwo\n");
    assert_eq!(session.all.text("lib/a.txt"), "one\n2\n");

    // The command that is printed names a file that was left out.
    let input = "@@ file @lib/deep/b.txt\n@@ append\nx\n";
    let output = session.run(&["apply", "a.txt"], input);
    assert!(
        output.error.contains("@lib/deep/b.txt: is not among"),
        "{}",
        output.error
    );
    let args = session.all.retry_args(&output);
    assert_eq!(args[2..], ["a.txt", "@lib/deep/b.txt"]);
    session.done(&borrowed(&args), "");
    assert_eq!(session.all.text("lib/deep/b.txt"), "three\nx\n");
}

#[test]
fn code_moves_to_a_directory_with_a_name() {
    let session = Session::with_ash(&[("lib", "lib")]);
    session.all.put("here/a.rs", "fn a() {}\n\nfn b() {}\n");
    let input = "@@ file a.rs\n@@ move b to @lib/b.rs\n";
    let output = session.done(&["apply", "a.rs", "@lib/b.rs"], input);
    assert_eq!(session.all.text("lib/b.rs"), "fn b() {}\n");
    assert_eq!(session.all.text("here/a.rs"), "fn a() {}\n");
    let id = session.all.undo_id(&output);
    session.done(&["undo", &id, "a.rs", "@lib/b.rs"], "");
    assert!(!session.all.path("lib/b.rs").exists());
    // The other two formats.
    let input = "*** Begin Patch\n*** Update File: @lib/a.txt\n@@\n-two\n+2\n*** End Patch\n";
    session.done(&["apply", "@lib/a.txt"], input);
    let input = "@lib/a.txt\n<<<<<<< SEARCH\n2\n=======\ntwo\n>>>>>>> REPLACE\n";
    session.done(&["apply", "a.txt", "@lib/a.txt"], input);
    assert_eq!(session.all.text("lib/a.txt"), "one\ntwo\n");
}

#[test]
fn a_name_that_nobody_knows_is_an_error() {
    let create = "@@ create\nx\n";
    let session = Session::with_ash(&[("lib", "lib"), ("api", "api")]);
    for (args, input) in [
        (&["apply", "@web/new.txt"][..], create),
        (&["replace", "a", "b", "@web/a.txt"], ""),
        (&["replace", "- a", "- b", "@web/a.txt"], ""),
        (&["apply", "@web"], create),
    ] {
        let error = session.refused(args, input);
        assert!(
            error.contains("no directory has the name 'web'; there is @api, @lib; to give it to a directory, run 'ash bind web DIR'"),
            "{error}"
        );
    }
    // Such a directory would be made for a new file. `@Lib` would also be `@lib`
    // on systems where case does not matter.
    let error = session.refused(&["apply", "@Other/new.txt"], create);
    assert!(
        error.contains("there is no directory '@Other' here"),
        "{error}"
    );
    session.done(&["apply", "./@Other/new.txt"], create);
    assert_eq!(session.all.text("here/@Other/new.txt"), "x\n");
    session.done(&["apply", "@new.txt"], create);

    let error = session.refused(&["apply", "@lib"], create);
    assert!(
        error.contains("which is a directory; name a file in it"),
        "{error}"
    );
    fs::remove_dir_all(session.all.path("api")).unwrap();
    let error = session.refused(&["apply", "@api/new.txt"], create);
    assert!(error.contains("which is gone"), "{error}");
    assert!(!session.all.path("api").exists());

    let session = Session::new();
    let error = session.refused(&["apply", "@lib/new.txt"], create);
    assert!(error.contains("give the path and '--root DIR'"), "{error}");
}

#[test]
fn names_of_ard_work_as_well() {
    let mut session = Session::new();
    session.install("ard");
    session.bind_in_ard(&[("lib", "lib", false)]);
    session.done(&["apply", "@lib/a.txt"], ADD);
    let error = session.refused(&["apply", "@web/a.txt"], ADD);
    assert!(error.contains("run 'ard bind web DIR'"), "{error}");
    // An older one takes the word for a file.
    let old = json!({"schema": 1, "ok": false, "command": "read", "data": null, "error": {"code": "io", "message": "bind"}});
    session.answer("ard bind --json", old.to_string());
    let error = session.refused(&["apply", "@lib/a.txt"], ADD);
    assert!(error.contains("a newer 'ard'"), "{error}");

    let mut session = Session::with_ash(&[("lib", "lib"), ("api", "api")]);
    session.install("ard");
    session.bind_in_ard(&[
        ("api", "api", true),
        ("lib", "lib", true),
        ("lib", "api", false),
    ]);
    session.done(&["apply", "@api/a.txt"], ADD);
    let error = session.refused(&["apply", "@lib/a.txt"], ADD);
    assert!(error.contains(" in ash and "), "{error}");
    assert!(error.contains("'ard bind --force lib DIR'"), "{error}");
}

#[test]
fn another_program_called_ash_is_left_alone() {
    let session = Session::with_ash(&[("lib", "lib")]);
    // Such as the shell of BusyBox.
    session.answer("ash --version", "BusyBox v1.37.0\n");
    session.refused(&["apply", "@lib/a.txt"], ADD);
    assert!(!session.calls().contains("status"), "{}", session.calls());

    session.answer("ash --version", "ash 0.6.4\n");
    let failure = json!({"schema": 1, "ok": false, "command": "status", "data": null, "error": {"code": "io", "message": "no space left"}});
    session.answer("ash status --json", failure.to_string());
    let error = session.refused(&["apply", "@lib/a.txt"], ADD);
    assert!(
        error.contains("'ash' cannot say what '@lib' is: no space left"),
        "{error}"
    );
}

#[test]
fn no_other_program_runs_without_a_name() {
    let session = Session::with_ash(&[("lib", "lib")]);
    session.done(&["apply", "a.txt"], ADD);
    // It is a text here.
    session.done(&["replace", "one", "@lib/x", "a.txt"], "");
    assert_eq!(session.calls(), "");
    // Nor twice for several.
    let input = "@@ file *\n@@ append\nx\n";
    session.done(&["apply", "@lib/a.txt", "@lib/deep/b.txt"], input);
    assert_eq!(session.calls(), "ash --version\nash status --json\n");
}

#[test]
fn a_directory_here_can_have_such_a_name() {
    let session = Session::with_ash(&[("lib", "lib")]);
    session.all.put("here/@types/a.txt", "one\n");
    session.done(&["apply", "@types/a.txt"], ADD);
    assert_eq!(session.all.text("here/@types/a.txt"), "one\nnew\n");

    // Now it could be both.
    session.all.put("here/@lib/a.txt", "one\n");
    let error = session.refused(&["apply", "@lib/a.txt"], ADD);
    assert!(error.contains("for the latter, write ./@lib"), "{error}");
    session.done(&["apply", "./@lib/a.txt"], ADD);
    assert_eq!(session.all.text("here/@lib/a.txt"), "one\nnew\n");
    assert_eq!(session.all.text("lib/a.txt"), "one\ntwo\n");
}

#[test]
fn a_name_opens_only_its_directory() {
    let session = Session::with_ash(&[("lib", "lib"), ("api", "api")]);
    let error = session.refused(&["apply", "@lib/../api/a.txt"], ADD);
    assert!(error.contains("'..' cannot follow a name"), "{error}");
    // Not for other ways to write the same path.
    let error = session.refused(&["apply", "@lib/a.txt", "../lib/deep/b.txt"], ADD);
    assert!(
        error.contains("../lib/deep/b.txt: is outside of"),
        "{error}"
    );
    let args = command_after(&error, "to allow it: ");
    session.done(&borrowed(&args), "@@ file *\n@@ append\nnew\n");

    // `--root` is the only directory, for names as well.
    let error = session.refused(&["apply", "@lib/a.txt", "--root", "../api"], ADD);
    assert!(error.contains("@lib/a.txt: is outside of"), "{error}");
    session.done(&["apply", "@api/a.txt", "--root", "../api"], ADD);
    let args = command_after(&error, "to allow it: ");
    session.done(&borrowed(&args), ADD);
}

#[cfg(unix)]
#[test]
fn a_link_does_not_lead_out_of_a_name() {
    use std::os::unix::fs::symlink;
    let session = Session::with_ash(&[("lib", "lib"), ("link", "link")]);
    symlink("../api", session.all.path("lib/out")).unwrap();
    let error = session.refused(&["apply", "@lib/out/a.txt"], ADD);
    let lib = session.whole("lib");
    assert!(
        error.contains(&format!("is outside of {lib}, where")),
        "{error}"
    );
    // Inside of it, one is followed, and so is one that has the name.
    symlink("deep/b.txt", session.all.path("lib/in.txt")).unwrap();
    symlink("lib", session.all.path("link")).unwrap();
    let output = session.done(&["apply", "@link/in.txt"], ADD);
    assert!(output.out.contains(" | link to "), "{}", output.out);
    assert_eq!(session.all.text("lib/deep/b.txt"), "three\nnew\n");
}

#[test]
fn what_is_protected_stays_so() {
    let session = Session::with_ash(&[("lib", "lib"), ("git", "lib/.git")]);
    for (name, content) in [
        ("lib/.env", "KEY=secret\n"),
        ("lib/.git/config", "secret\n"),
        ("lib/Cargo.lock", "secret\n"),
        ("lib/.gitignore", "/build\n"),
        ("lib/build/x.txt", "secret\n"),
    ] {
        session.all.put(name, content);
    }
    for (path, expected) in [
        ("@lib/.env", "can hold secrets"),
        ("@lib/.git/config", "repository data"),
        ("@git/config", "repository data"),
        ("@lib/Cargo.lock", "is a lock file"),
        ("@lib/build/x.txt", "which git ignores"),
    ] {
        let error = session.refused(&["apply", path], ADD);
        assert!(error.contains(expected), "{path}: {error}");
        assert!(!error.contains("secret\n"), "{error}");
    }
    session.done(&["apply", "@lib/Cargo.lock", "--allow-generated"], ADD);
    // Nothing is kept if an edit names such a file.
    let input = "@@ file @lib/.env\n@@ append\nKEY=mine\n";
    let error = session.refused(&["apply", "a.txt"], input);
    assert!(!error.contains("aed retry"), "{error}");
}

#[test]
fn a_name_can_get_another_directory() {
    let session = Session::with_ash(&[("lib", "lib")]);
    let done = session.done(&["apply", "@lib/a.txt"], ADD);
    let id = session.all.undo_id(&done);
    let failed = session.run(&["apply", "@lib/a.txt"], "@@ delete\nwrong\n");
    let args = session.all.retry_args(&failed);

    session.bind_in_ash(&[("lib", "api")]);
    let error = session.refused(&borrowed(&args), "@@ delete\none\n");
    assert!(error.contains("'@lib' was "), "{error}");
    let error = session.refused(&["undo", &id, "@lib/a.txt"], "");
    let undo = command_after(&error, "is one of 1 file: ");
    assert_eq!(undo[2], session.whole("lib/a.txt"));

    // The kept edits are still there when the name is back.
    session.bind_in_ash(&[("lib", "lib")]);
    let done = session.done(&borrowed(&args), "@@ delete\none\n");
    let second = session.all.undo_id(&done);
    session.done(&["undo", &second, "@lib/a.txt"], "");

    session.bind_in_ash(&[]);
    let error = session.refused(&["undo", &id, "@lib/a.txt"], "");
    assert!(error.contains("no directory has the name 'lib'"), "{error}");
    assert_eq!(command_after(&error, ", without names: "), undo);
    session.done(&borrowed(&undo), "");
    assert_eq!(session.all.text("lib/a.txt"), "one\ntwo\n");
}

#[test]
fn the_command_to_undo_has_the_root() {
    let session = Session::new();
    let change = |args: &[&str]| {
        let output = session.done(args, "@@ file *\n@@ append\nnew\n");
        (session.all.undo_id(&output), output)
    };
    let (id, output) = change(&["apply", "../lib/a.txt", "a.txt", "--root", ".."]);
    let undo = command_after(&output.out, "to undo: ");
    assert_eq!(undo, ["undo", &id, "../lib/a.txt", "a.txt", "--root", ".."]);
    let output = session.done(&borrowed(&undo), "");
    // An undo can be undone in the same way.
    let redo = command_after(&output.out, "to undo: ");
    assert_eq!(redo[2..], undo[2..]);
    session.done(&borrowed(&redo), "");
    assert_eq!(session.all.text("lib/a.txt"), "one\ntwo\nnew\n");

    // Without the option, the message has it, too.
    let whole = session.whole(".");
    for args in [
        &["undo", &redo[1]][..],
        &["undo", "../lib/a.txt"],
        &["undo", &redo[1], "a.txt"],
    ] {
        let error = session.refused(args, "");
        assert!(
            error.contains(&format!("aed undo {} ../lib/a.txt a.txt --root ", redo[1])),
            "{error}"
        );
        assert!(
            error.contains(whole.trim_end_matches(['/', '\\'])),
            "{error}"
        );
    }

    let output = session.done(&["apply", "a.txt"], ADD);
    assert!(!output.out.contains("to undo: "), "{}", output.out);
    session.all.put("here/x.lock", "one\n");
    let output = session.done(&["apply", "x.lock", "--allow-generated"], ADD);
    let undo = command_after(&output.out, "to undo: ");
    session.done(&borrowed(&undo), "");
    assert_eq!(session.all.text("here/x.lock"), "one\n");
}

#[test]
fn a_change_can_be_undone_from_another_directory() {
    let session = Session::with_ash(&[("lib", "lib")]);
    let output = session.done(&["apply", "@lib/a.txt"], ADD);
    let id = session.all.undo_id(&output);
    let output = session.run_in("api", &["undo", &id], "");
    let undo = command_after(&output.error, "as well: ");
    let output = session.run_in("api", &borrowed(&undo), "");
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(session.all.text("lib/a.txt"), "one\ntwo\n");
}
