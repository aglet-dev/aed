//! Mistakes that agents make, and what they need to go on.

mod common;

use std::collections::BTreeMap;

use common::{Output, Workspace};

const LIMITS: &str = "use std::io;

/// Limits of a budget.
#[derive(Debug)]
pub struct Limits {
    lines: usize,
}

impl Limits {
    /// Whether so many lines fit.
    #[inline]
    pub fn admits(&self, lines: usize) -> bool {
        if lines == 0 {
            return true;
        }
        lines < self.lines
    }

    pub fn new() -> Self {
        Self { lines: 1 }
    }
}
";
const NAME: &str = "limits.rs";

fn limits() -> Workspace {
    Workspace::with(&[(NAME, LIMITS.as_bytes()), ("b.txt", b"one\ntwo\n")])
}

#[track_caller]
fn retry(workspace: &Workspace, failed: &Output, input: &str) -> Output {
    workspace.run(&workspace.retry_args(failed), input)
}

#[track_caller]
fn undo(workspace: &Workspace, change: &Output, files: &[&str]) -> Output {
    let id = workspace.undo_id(change);
    let args: Vec<&str> = ["undo", &id]
        .into_iter()
        .chain(files.iter().copied())
        .collect();
    workspace.run(&args, "")
}

/// One edit of `limits.rs`.
#[track_caller]
fn check(input: &str, old: &str, new: &str, note: &str) {
    check_in(NAME, LIMITS, input, &LIMITS.replacen(old, new, 1), note);
    assert!(LIMITS.contains(old), "{old}");
}

#[track_caller]
fn check_in(name: &str, before: &str, input: &str, after: &str, note: &str) {
    let workspace = Workspace::with(&[(name, before.as_bytes())]);
    let output = workspace.apply(&[name], input);
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(workspace.text(name), after, "{}", output.text());
    assert!(output.out.contains(note), "{}", output.out);
}

#[track_caller]
fn refuse_in(name: &str, before: &str, input: &str, exit: i32, message: &str) {
    let workspace = Workspace::with(&[(name, before.as_bytes())]);
    let output = workspace.apply(&[name], input);
    assert_eq!(output.exit, exit, "{}", output.text());
    assert!(output.error.contains(message), "{}", output.error);
    assert_eq!(workspace.text(name), before);
}

// Corrections.

const THREE: &str = "@@ file limits.rs\n@@ replace\nSelf { lines: 1 }\n@@ with\nSelf { lines: 2 }\n@@ replace\n    pub fn admits(&self, rows: usize) -> bool {\n        if lines == 0 {\n@@ with\n    pub fn admits(&self, lines: usize) -> bool {\n        if lines <= 1 {\n@@ file b.txt\n@@ append\nthree\n";

#[test]
fn the_file_is_shown_and_only_the_wrong_edit_is_given_again() {
    let workspace = limits();
    let before = workspace.files();
    let output = workspace.apply(&[NAME, "b.txt"], THREE);
    assert_eq!(output.exit, 1);
    assert_eq!(workspace.files(), before);
    let error = &output.error;
    let shown = "\n  12 |     pub fn admits(&self, lines: usize) -> bool {\n  13 |         if lines == 0 {\n";
    assert!(error.contains(shown), "{error}");
    assert!(
        error.contains("all 3 edits are kept; correct only edit 2,"),
        "{error}"
    );
    assert!(
        error.contains(" limits.rs b.txt <<'AED'\n@@ edit 2\n@@ replace\n...\nAED\n"),
        "{error}"
    );
    // Only the old text. The new one was right.
    let input = "@@ edit 2\n@@ replace\n    pub fn admits(&self, lines: usize) -> bool {\n        if lines == 0 {\n";
    let done = retry(&workspace, &output, input);
    assert_eq!(done.exit, 0, "{}", done.text());
    assert!(
        done.out.starts_with("applied 3 edits in 2 files, +3 -2"),
        "{}",
        done.out
    );
    let expected = LIMITS
        .replace("lines: 1", "lines: 2")
        .replace("lines == 0", "lines <= 1");
    assert_eq!(workspace.text(NAME), expected);
    assert_eq!(workspace.text("b.txt"), "one\ntwo\nthree\n");
    // They are gone now.
    let again = retry(&workspace, &output, input);
    assert_eq!(again.exit, 2);
    assert!(
        again.error.contains("no edits are kept as"),
        "{}",
        again.error
    );
}

#[test]
fn a_correction_can_fail_again() {
    let workspace = limits();
    let output = workspace.apply(&[NAME, "b.txt"], THREE);
    let args = workspace.retry_args(&output);
    // Mistakes in the correction leave the edits as they are.
    let wrong = workspace.run(&args, "@@ edit 2\n@@ replace nonsense\n");
    assert_eq!(wrong.exit, 2);
    assert_eq!(workspace.retry_args(&wrong), args);
    // A place that is not there, and then another file that has changed.
    let wrong = workspace.run(
        &args,
        "@@ edit 2\n@@ replace\nnowhere to be found\n@@ with\nx\n",
    );
    assert_eq!(wrong.exit, 1);
    assert_eq!(workspace.retry_args(&wrong), args);
    workspace.put("b.txt", "other\n");
    let done = workspace.run(&args, "@@ edit 2\n@@ replace\nif lines == 0 {\n");
    assert_eq!(done.exit, 0, "{}", done.text());
    // What was kept from the correction, and the file as it is now.
    assert!(
        workspace.text(NAME).contains("\n        x\n"),
        "{}",
        workspace.text(NAME)
    );
    assert_eq!(workspace.text("b.txt"), "other\nthree\n");
}

#[test]
fn a_place_can_be_given_later() {
    let workspace = Workspace::with(&[(
        "a.rs",
        b"fn a() {\n    go();\n}\n\nfn b() {\n    go();\n}\n",
    )]);
    let output = workspace.apply(&["a.rs"], "@@ replace\ngo();\n@@ with\nstop();\n");
    assert_eq!(output.exit, 3);
    let done = retry(&workspace, &output, "@@ replace in b\n");
    assert_eq!(done.exit, 0, "{}", done.text());
    assert_eq!(
        workspace.text("a.rs"),
        "fn a() {\n    go();\n}\n\nfn b() {\n    stop();\n}\n"
    );
}

/// The place and the kind of match are part of what was meant.
#[test]
fn a_correction_stays_in_its_place() {
    let text = "def f():\n    x = 1\ndef g():\n    x = 1\n    y = 20\n";
    let workspace = Workspace::with(&[("a.py", text.as_bytes())]);
    for (input, template) in [
        (
            "@@ replace in f\n    y = 3\n@@ with\n    y = 9\n",
            "@@ edit 1\n@@ replace in f\n",
        ),
        (
            "*** Begin Patch\n*** Update File: a.py\n@@ def f():\n-    y = 3\n+    y = 9\n*** End Patch\n",
            "@@ edit 1\n@@ replace\n",
        ),
    ] {
        let output = workspace.apply(&["a.py"], input);
        assert!(output.error.contains(template), "{}", output.error);
        assert!(
            output
                .error
                .contains("\n   1 | def f():\n   2 |     x = 1\n"),
            "{}",
            output.error
        );
        let refused = retry(&workspace, &output, "@@ edit 1\n@@ replace\n    y = 20\n");
        assert_eq!(refused.exit, 1, "{}", refused.text());
        assert_eq!(workspace.text("a.py"), text);
        // Unless it is given up.
        let done = retry(&workspace, &refused, "@@ edit 1\n@@ replace in *\n");
        assert_eq!(done.exit, 0, "{}", done.text());
        assert_eq!(workspace.text("a.py"), text.replace("y = 20", "y = 9"));
        workspace.put("a.py", text);
    }
    // Whole lines, as the block says.
    let output = workspace.apply(
        &["a.py"],
        "<<<<<<< SEARCH\n    y = 3\n=======\n    y = 4\n>>>>>>> REPLACE\n",
    );
    let refused = retry(&workspace, &output, "@@ edit 1\n@@ replace\n    y = 2\n");
    assert!(
        refused.error.contains("not found as whole lines"),
        "{}",
        refused.error
    );
}

/// The advice for a text that is there twice is to add the lines around it.
#[test]
fn lines_around_the_old_text_are_not_deleted() {
    let workspace = Workspace::with(&[("a.py", b"a\nx = 1\nb\nx = 1\nc\n")]);
    let failed = workspace.apply(&["a.py"], "@@ replace\nx = 1\n@@ with\nx = 2\n");
    assert_eq!(failed.exit, 3);
    let done = retry(&workspace, &failed, "@@ edit 1\n@@ replace\nb\nx = 1\n");
    assert_eq!(done.exit, 0, "{}", done.text());
    assert_eq!(workspace.text("a.py"), "a\nx = 1\nb\nx = 2\nc\n");
    // With `delete` there is no other text, so all that is given goes.
    let failed = workspace.apply(&["a.py"], "@@ delete\n = \n");
    let done = retry(&workspace, &failed, "@@ edit 1\n@@ delete\nb\nx = 2\n");
    assert_eq!(done.exit, 0, "{}", done.text());
    assert_eq!(workspace.text("a.py"), "a\nx = 1\nc\n");
}

/// Two programs can have the same command.
#[test]
fn kept_edits_are_made_once() {
    let workspace = Workspace::with(&[("a.txt", b"one\n")]);
    let failed = workspace.apply(
        &["a.txt"],
        "@@ append\ntwo\n@@ replace\nnowhere\n@@ with\nx\n",
    );
    let args = workspace.retry_args(&failed);
    let outputs: Vec<Output> = std::thread::scope(|scope| {
        let run = || workspace.run(&args, "@@ drop 2\n");
        let running: Vec<_> = (0..6).map(|_| scope.spawn(run)).collect();
        let outputs = running.into_iter().map(|one| one.join().unwrap());
        outputs.collect()
    });
    let done = outputs.iter().filter(|output| output.exit == 0).count();
    assert_eq!(done, 1, "{outputs:?}");
    assert_eq!(workspace.text("a.txt"), "one\ntwo\n");
}

#[test]
fn a_mistake_in_the_input_costs_only_that_edit() {
    let workspace = limits();
    let input = "@@ file b.txt\n@@ replace\none\n@@ wiht\n1\n@@ append\nthree\n";
    let output = workspace.apply(&["b.txt"], input);
    assert_eq!(output.exit, 2);
    assert!(
        output
            .error
            .contains("both edits are kept; correct only edit 1"),
        "{}",
        output.error
    );
    let left = retry(&workspace, &output, "");
    assert!(
        left.error.contains("edit 1: could not be read"),
        "{}",
        left.error
    );
    let done = retry(&workspace, &output, "@@ replace\none\n@@ with\n1\n");
    assert_eq!(done.exit, 0, "{}", done.text());
    assert_eq!(workspace.text("b.txt"), "1\ntwo\nthree\n");
}

#[test]
fn a_file_that_was_not_named_is_only_added() {
    let workspace = limits();
    let output = workspace.apply(&[NAME], THREE.replace("rows", "lines"));
    assert_eq!(output.exit, 2);
    assert!(
        output.error.contains("b.txt: is not among the files"),
        "{}",
        output.error
    );
    let args = workspace.retry_args(&output);
    assert_eq!(args[2..], [NAME, "b.txt"]);
    let done = workspace.run(&args, "");
    assert_eq!(done.exit, 0, "{}", done.text());
    assert_eq!(workspace.text("b.txt"), "one\ntwo\nthree\n");
}

/// Some programs give their commands a standard input that never ends.
#[test]
fn corrections_are_not_waited_for_without_end() {
    let workspace = limits();
    let output = workspace.apply(&["b.txt"], "@@ delete\nthree\n");
    let mut command = workspace.command();
    command
        .args(workspace.retry_args(&output))
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    let open = child.stdin.take();
    let output = child.wait_with_output().unwrap();
    drop(open);
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("add </dev/null"), "{error}");
}

#[test]
fn only_files_that_the_command_names_are_changed() {
    let workspace = limits();
    let output = workspace.apply(&[NAME, "b.txt"], THREE.replace("rows", "nothing"));
    let mut args = workspace.retry_args(&output);
    assert_eq!(args.pop().as_deref(), Some("b.txt"));
    let refused = workspace.run(&args, "@@ drop 2\n");
    assert_eq!(refused.exit, 2);
    assert!(
        refused.error.contains("b.txt: is not among the files"),
        "{}",
        refused.error
    );
    assert_eq!(workspace.text("b.txt"), "one\ntwo\n");
    args.pop();
    assert_eq!(workspace.run(&args, "").exit, 2);
    // Edits belong to the directory where they were made.
    let mut command = workspace.command();
    std::fs::create_dir(workspace.path("sub")).unwrap();
    command
        .current_dir(workspace.path("sub"))
        .args(&args)
        .arg("x");
    let elsewhere = common::run(&mut command, b"");
    assert!(
        elsewhere.error.contains("these edits are for"),
        "{}",
        elsewhere.error
    );
}

#[test]
fn the_options_are_in_the_command_again() {
    let workspace = limits();
    let args = [
        "apply",
        "b.txt",
        "--mark",
        "%%",
        "--root",
        ".",
        "--allow-generated",
    ];
    let output = workspace.run(&args, "%% replace\n@@ x\n%% with\ny\n");
    let args = workspace.retry_args(&output);
    assert_eq!(
        args[2..],
        ["b.txt", "--root", ".", "--allow-generated", "--mark", "%%"]
    );
    assert!(
        output.error.contains("%% edit 1\n%% replace\n"),
        "{}",
        output.error
    );
    let done = workspace.run(&args, "%% replace\none\n");
    assert_eq!(done.exit, 0, "{}", done.text());
    assert_eq!(workspace.text("b.txt"), "y\ntwo\n");
}

#[test]
fn json_has_the_commands() {
    let workspace = limits();
    let args = ["apply", NAME, "b.txt", "--json"];
    let json = workspace.run(&args, THREE).json();
    let data = &json["data"];
    let excerpt = &data["problems"][0]["excerpt"];
    assert_eq!(
        (&excerpt["start"], &excerpt["end"]),
        (&12.into(), &13.into())
    );
    assert!(
        excerpt["text"]
            .as_str()
            .unwrap()
            .ends_with("\n        if lines == 0 {")
    );
    assert_eq!(excerpt["truncated"], false);
    assert!(data["undo"].is_null());
    let words = |value: &serde_json::Value| -> Vec<String> {
        let words = value.as_array().unwrap().iter().skip(1);
        words
            .map(|word| word.as_str().unwrap().to_owned())
            .collect()
    };
    let mut args = words(&data["retry"]);
    assert_eq!(args[2..], [NAME, "b.txt"]);
    args.push("--json".to_owned());
    let json = workspace.run(&args, "@@ drop 2\n").json();
    assert_eq!(json["command"], "retry");
    let args = words(&json["data"]["undo"]);
    assert_eq!(
        (args[0].as_str(), &args[2..]),
        ("undo", &[NAME.to_owned(), "b.txt".to_owned()][..])
    );
    let json = workspace
        .run(&[&args[..], &["--json".to_owned()]].concat(), "")
        .json();
    assert_eq!(
        (&json["ok"], &json["command"]),
        (&true.into(), &"undo".into())
    );
    assert_eq!(workspace.text(NAME), LIMITS);
}

#[test]
fn a_long_place_is_shown_in_part() {
    let text: String = (1..=200).map(|n| format!("line number {n}\n")).collect();
    let workspace = Workspace::with(&[("a.txt", text.as_bytes())]);
    let old: String = (50..=150).map(|n| format!("line number {n}\n")).collect();
    let old = old.replace("number 100\n", "number one hundred\n");
    let output = workspace.apply(&["a.txt"], format!("@@ delete\n{old}"));
    assert_eq!(output.exit, 1);
    let shown = output
        .error
        .lines()
        .filter(|line| line.contains(" | line number"));
    assert_eq!(shown.count(), 30, "{}", output.error);
    assert!(
        output.error.contains(" 100 | line number 100\n"),
        "{}",
        output.error
    );
    let output = workspace.run(
        &["apply", "a.txt", "--max-chars", "100"],
        format!("@@ delete\n{old}"),
    );
    assert!(!output.error.contains(" | line number"), "{}", output.error);
}

/// Nothing is kept of a file that aed must not read, not even what the input
/// says of it.
#[test]
fn nothing_of_a_protected_file_is_kept() {
    let workspace = Workspace::with(&[
        ("a.txt", b"a\n"),
        (".env", b"API_KEY=sk-live-1\n"),
        (
            "gen.rs",
            concat!("// @", "generated\nfn a() {}\n").as_bytes(),
        ),
        ("Cargo.lock", b"a\n"),
    ]);
    for (files, input) in [
        (
            vec!["a.txt"],
            "@@ file .env\n@@ replace\nAPI_KEY=sk-live-1\n@@ with\nx\n",
        ),
        (vec!["a.txt"], "@@ file ../out.txt\n@@ append\nx\n"),
        (vec!["a.txt", ".env"], "@@ file .env\n@@ append\nx\n"),
        (vec!["gen.rs"], "@@ replace\nfn b\n@@ with\nx\n"),
        (vec!["Cargo.lock"], "@@ append\nx\n"),
        (
            vec!["a.txt"],
            "*** Begin Patch\n*** Update File: .env\n@@\n-API_KEY=sk-live-1\n+x\n*** End Patch\n",
        ),
        (
            vec!["a.txt"],
            ".env\n<<<<<<< SEARCH\nAPI_KEY=sk-live-1\n=======\n>>>>>>> REPLACE\n",
        ),
    ] {
        let output = workspace.apply(&files, input);
        assert_eq!(output.exit, 2, "{}", output.text());
        assert!(!output.error.contains("aed retry"), "{}", output.error);
        assert!(!output.error.contains("sk-live"), "{}", output.error);
        let left = std::fs::read_dir(workspace.temporary()).unwrap();
        let left = left.flat_map(|entry| std::fs::read_dir(entry.unwrap().path()).unwrap());
        assert_eq!(left.count(), 0, "{input}");
    }
    // A command that is allowed cannot lead to one that is not.
    let output = workspace.apply(&["a.txt"], "@@ delete\nx\n");
    let args = workspace.retry_args(&output);
    let refused = workspace.run(&[args[0].as_str(), &args[1], ".env"], "");
    assert!(
        refused.error.contains("can hold secrets"),
        "{}",
        refused.error
    );
}

#[cfg(unix)]
#[test]
fn what_is_kept_is_private_and_expires() {
    use std::os::unix::fs::PermissionsExt;
    let workspace = limits();
    let failed = workspace.apply(&["b.txt"], "@@ delete\nthree\n");
    let done = workspace.apply(&["b.txt"], "@@ append\nthree\n");
    let directory = std::fs::read_dir(workspace.temporary())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&directory), 0o700);
    let kept: Vec<_> = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    // With an empty file that says when the old ones were removed.
    assert_eq!(kept.len(), 3, "{kept:?}");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 60 * 60);
    for path in &kept {
        assert!(path.ends_with("cleaned") || mode(path) == 0o600, "{path:?}");
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    assert_eq!(undo(&workspace, &done, &["b.txt"]).exit, 2);
    assert_eq!(retry(&workspace, &failed, "").exit, 2);
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
    // Where others can write, nothing is kept or read.
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o777)).unwrap();
    let output = workspace.apply(&["b.txt"], "@@ append\nfour\n");
    assert_eq!(output.exit, 0);
    assert!(
        output.out.contains("warning: 'aed undo' will not work"),
        "{}",
        output.out
    );
}

// Indentation.

const ADJUSTED: &str = "edit 1: only the indentation of the old text was different";

#[test]
fn the_indentation_is_that_of_the_file() {
    // Left out.
    check(
        "@@ replace\nif lines == 0 {\n    return true;\n}\n@@ with\nif lines == 0 {\n    log();\n\n    return true;\n}\n",
        "{\n            return true;",
        "{\n            log();\n\n            return true;",
        ADJUSTED,
    );
    // Another depth.
    check(
        "@@ after\n    Self { lines: 1 }\n}\n@@ insert\n\nfn a() {}\n",
        "1 }\n    }\n",
        "1 }\n    }\n\n    fn a() {}\n",
        "applied",
    );
    check(
        "@@ delete\n    if lines == 0 {\n        return true;\n    }\n",
        "        if lines == 0 {\n            return true;\n        }\n",
        "",
        ADJUSTED,
    );
    check(
        "@@ block\npub fn new() -> Self {\n@@ to\n}\n@@ with\npub fn new() -> Self {\n    todo!()\n}\n",
        "Self { lines: 1 }",
        "todo!()",
        "edit 1 replaced lines 19-21",
    );
    check(
        "@@ lines 13-15\nif lines == 0 {\n@@ to\n}\n@@ with\nif lines < 2 {\n    return true;\n}\n",
        "lines == 0",
        "lines < 2",
        ADJUSTED,
    );
    // Tabs in the file, spaces in the edit.
    check_in(
        "a.go",
        "func a() {\n\tif b {\n\t\tc()\n\t}\n}\n",
        "@@ replace\n    if b {\n        c()\n    }\n@@ with\n    if b {\n        c()\n        d()\n    }\n",
        "func a() {\n\tif b {\n\t\tc()\n\t\td()\n\t}\n}\n",
        ADJUSTED,
    );
}

/// One line without its indentation is a part of that line, as it always was.
#[test]
fn new_lines_that_are_not_moved() {
    let before = "class A:\n    def f(self):\n        c()\n";
    let note = "warning: edit 1: line 3 was given without its indentation";
    for (input, after) in [
        (
            "@@ replace\nc()\n@@ with\nif k:\n    c()\n",
            "        if k:\n    c()\n",
        ),
        ("@@ after\nc()\n@@ insert\nd()\n", "        c()\nd()\n"),
    ] {
        check_in(
            "a.py",
            before,
            input,
            &before.replace("        c()\n", after),
            note,
        );
    }
    let workspace = Workspace::with(&[("a.py", before.as_bytes())]);
    let output = workspace.apply(
        &["a.py"],
        "@@ replace\nc()\n@@ with\nif k:\n            c()\n",
    );
    assert!(!output.out.contains("warning"), "{}", output.out);
    // Nothing is left of a line that goes.
    check_in(
        "a.txt",
        "a\n    b\nc\n",
        "@@ delete\nb\n",
        "a\nc\n",
        "applied",
    );
    check_in(
        "a.txt",
        "a\n    b, c\n",
        "@@ delete\nb, \n",
        "a\n    c\n",
        "applied",
    );
}

/// The rest of the text still has to be the same, and there can be no doubt.
#[test]
fn only_the_indentation_can_differ() {
    for (before, input, message) in [
        (
            "  a = 1\n  b\n",
            "@@ replace\na  = 1\nb\n@@ with\nx\n",
            "not found",
        ),
        (
            "  a = 1 \n  b\n",
            "@@ replace\na = 1\nb\n@@ with\nx\n",
            "not found",
        ),
        // Part of a line.
        (
            "  a = 10\n  bcd\n",
            "@@ replace\na = 1\nb\n@@ with\nx\n",
            "not found",
        ),
        (
            "  aa\n  bb\n",
            "@@ replace\na\n b\n@@ with\nx\n",
            "not found",
        ),
        // Two places.
        (
            "  a\n  b\n    a\n    b\n",
            "@@ replace\na\nb\n@@ with\nx\n",
            "", // The second line starts within a line, so this is one place.
        ),
        (
            "  aa\n  bb\n    aa\n    bb\n",
            "@@ delete\n      aa\n      bb\n",
            "with another indentation it is there 2 times: lines 1, 3",
        ),
        // Not moved as a whole, so it is not clear where new lines belong.
        (
            "  a\n    b\n",
            "@@ replace\n a\n b\n@@ with\n a\n c\n",
            "not found",
        ),
        // More than one was expected.
        ("  aa\n  bb\n", "@@ delete all\naa\nbb\n", "not found"),
        ("  aa\n  bb\n", "@@ regex\n^aa\n@@ with\nx\n", "not found"),
        // The edit is about the indentation, and was made before.
        (
            "    aa\n    bb\n",
            "@@ replace\n  aa\n  bb\n@@ with\n    aa\n    bb\n",
            "not found",
        ),
        (
            "  new_aa\n  new_bb\n",
            "@@ replace\naa\nbb\n@@ with\nnew_aa\n  new_bb\n",
            "not found",
        ),
    ] {
        if !message.is_empty() {
            refuse_in("a.txt", before, input, 1, message);
        }
    }
}

// Syntax.

#[test]
fn a_new_syntax_error_is_named() {
    let workspace = limits();
    let input =
        "@@ replace\n            return true;\n        }\n@@ with\n            return true;\n";
    for command in ["diff", "apply"] {
        let output = workspace.run(&[command, NAME], input);
        assert_eq!(output.exit, 0, "{}", output.text());
        assert!(
            output
                .out
                .contains("warning: limits.rs has a new syntax error, noticed at line"),
            "{}",
            output.out
        );
        assert!(
            output.out.contains("the change leaves 1 '}' too few"),
            "{}",
            output.out
        );
    }
    // It was there before this change, wherever it is now.
    for input in [
        "@@ before\nuse std::io;\n@@ insert\n// a\n// b\n",
        "@@ replace\nlines: 1\n@@ with\nlines: 2\n",
        "@@ append\nfn last() {}\n",
    ] {
        let output = workspace.apply(&[NAME], input);
        assert!(!output.out.contains("warning"), "{}", output.out);
    }
    let json = workspace.run(
        &["apply", NAME, "--json"],
        "@@ replace\nuse std::io;\n@@ with\nuse std::{io;\n",
    );
    let json = json.json();
    let errors = json["data"]["syntax_errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{json}");
    assert_eq!(errors[0]["path"], NAME);
    assert_eq!(errors[0]["lines"][0]["start"], 3);
}

#[test]
fn every_language_with_a_parser_is_checked() {
    for (name, good, broken) in [
        (
            "a.py",
            "def a():\n    return (1)\n",
            "def a():\n    return (1\n",
        ),
        (
            "a.ts",
            "function a(): void {\n  b();\n}\n",
            "function a(): void {\n  b();\n",
        ),
        ("a.tsx", "const a = <b>x</b>;\n", "const a = <b>x;\n"),
        (
            "a.go",
            "package a\n\nfunc a() {\n}\n",
            "package a\n\nfunc a() {\n",
        ),
        ("a.swift", "func a() {\n}\n", "func a() {\n"),
        ("a.kt", "fun a() {\n}\n", "fun a() {\n"),
        ("a.java", "class A {\n}\n", "class A {\n"),
        ("a.json", "{\"a\": 1}\n", "{\"a\": 1,, }\n"),
        ("b.xcstrings", "{\"a\": 1}\n", "{\"a\": 1\n"),
        ("a.xml", "<a><b/></a>\n", "<a><b></a>\n"),
    ] {
        for (before, after, expected) in [
            (good, broken, true),
            (broken, good, false),
            (good, good, false),
        ] {
            let workspace = Workspace::with(&[(name, before.as_bytes())]);
            let input = format!("@@ replace\n{before}@@ with\n{after}");
            let output = workspace.apply(&[name], input);
            assert_eq!(output.exit, 0, "{}", output.text());
            assert_eq!(
                output.out.contains("warning: "),
                expected,
                "{name}: {}",
                output.out
            );
        }
        let workspace = Workspace::new();
        let output = workspace.apply(&[name], format!("@@ create\n{broken}"));
        assert!(output.out.contains("warning: "), "{name}: {}", output.out);
    }
}

// Whole functions.

#[test]
fn a_function_is_replaced_by_name() {
    let old = "    pub fn admits(&self, lines: usize) -> bool {\n        if lines == 0 {\n            return true;\n        }\n        lines < self.lines\n    }\n";
    // The comment and the attribute stay, whatever the indentation.
    for code in [
        "pub fn admits(&self, lines: usize) -> bool {\n    lines <= self.lines\n}\n",
        "    pub fn admits(&self, lines: usize) -> bool {\n        lines <= self.lines\n    }\n\n",
    ] {
        check(
            &format!("@@ symbol Limits::admits\n{code}"),
            old,
            "    pub fn admits(&self, lines: usize) -> bool {\n        lines <= self.lines\n    }\n",
            "applied 1 edit",
        );
    }
    // Unless the new code has its own.
    check(
        "@@ symbol admits\n/// Always.\npub fn all(&self) -> bool {\n    true\n}\n",
        &format!("    /// Whether so many lines fit.\n    #[inline]\n{old}"),
        "    /// Always.\n    #[inline]\n    pub fn all(&self) -> bool {\n        true\n    }\n",
        "moved to the indentation",
    );
    check(
        "@@ symbol Limits\npub struct Limits;\n",
        "pub struct Limits {\n    lines: usize,\n}\n",
        "pub struct Limits;\n",
        "applied 1 edit",
    );
}

#[test]
fn functions_of_other_languages() {
    for (name, before, symbol, code, after) in [
        (
            "a.py",
            "class A:\n    @cached\n    def one(self):\n        return 1\n\n    def two(self):\n        return 2\n",
            "A.one",
            "def one(self):\n    x = 1\n    return x",
            "class A:\n    @cached\n    def one(self):\n        x = 1\n        return x\n\n    def two(self):\n        return 2\n",
        ),
        (
            "a.py",
            "@app.get('/')\nasync def one():\n    pass\n",
            "one",
            "@app.post('/')\nasync def one():\n    return 1",
            "@app.post('/')\nasync def one():\n    return 1\n",
        ),
        (
            "a.ts",
            "export class A {\n  constructor() {}\n\n  /** Runs. */\n  async run(): Promise<void> {\n    old();\n  }\n}\n",
            "A.run",
            "async run(): Promise<void> {\n  now();\n}",
            "export class A {\n  constructor() {}\n\n  /** Runs. */\n  async run(): Promise<void> {\n    now();\n  }\n}\n",
        ),
        (
            "a.ts",
            "// Adds.\nexport const add = (a: number) => {\n  return a;\n};\nconst b = 1;\n",
            "add",
            "export const add = (a: number) => {\n  return a + 1;\n}",
            "// Adds.\nexport const add = (a: number) => {\n  return a + 1;\n};\nconst b = 1;\n",
        ),
        (
            "a.go",
            "package a\n\n// Open opens.\nfunc (r *Reader) Open() error {\n\treturn nil\n}\n",
            "Reader.Open",
            "func (r *Reader) Open() error {\n\treturn err\n}",
            "package a\n\n// Open opens.\nfunc (r *Reader) Open() error {\n\treturn err\n}\n",
        ),
        (
            "A.java",
            "class A {\n    @Override public String toString() {\n        return \"\";\n    }\n}\n",
            "toString",
            "public String toString() {\n    return \"a\";\n}",
            "class A {\n    @Override public String toString() {\n        return \"a\";\n    }\n}\n",
        ),
        (
            "a.swift",
            "struct A {\n    /// Doc.\n    @discardableResult\n    func run() -> Int { 1 }\n}\n",
            "A.run",
            "func run() -> Int {\n    2\n}",
            "struct A {\n    /// Doc.\n    @discardableResult\n    func run() -> Int {\n        2\n    }\n}\n",
        ),
    ] {
        check_in(
            name,
            before,
            &format!("@@ symbol {symbol}\n{code}\n"),
            after,
            "applied",
        );
    }
}

#[test]
fn a_name_that_is_not_clear() {
    let twice = "impl A {\n    fn go() {}\n}\nimpl B {\n    fn go() {}\n}\n";
    for (before, input, exit, message) in [
        (
            twice,
            "@@ symbol go\nfn go() {}\n",
            3,
            "Take one, as in '@@ symbol go@2'",
        ),
        (
            twice,
            "@@ symbol gone\nfn go() {}\n",
            1,
            "has no function or type 'gone'",
        ),
        (twice, "@@ symbol A::go\n1 + 1\n", 2, "with its signature"),
        (twice, "@@ symbol A::go\n", 2, "no new code"),
        (twice, "@@ symbol\nfn go() {}\n", 2, "needs the name"),
        (
            "static A: u8 = 1; static B: u8 = 2;\n",
            "@@ symbol A\nstatic A: u8 = 3;\n",
            2,
            "shares a line with 'B'",
        ),
    ] {
        refuse_in("a.rs", before, input, exit, message);
    }
    refuse_in("a.txt", "a\n", "@@ symbol a\nb\n", 2, "use '@@ block'");
    let workspace = Workspace::with(&[("a.rs", twice.as_bytes())]);
    let output = workspace.apply(&["a.rs"], "@@ symbol go\nfn go() {\n    1;\n}\n");
    let done = retry(&workspace, &output, "@@ symbol go@5\n");
    assert_eq!(done.exit, 0, "{}", done.text());
    assert!(
        workspace
            .text("a.rs")
            .ends_with("impl B {\n    fn go() {\n        1;\n    }\n}\n")
    );
}

/// Comments and attributes each stay unless the new code has its own.
#[test]
fn nothing_above_a_function_is_lost() {
    for (name, before, symbol, code, after) in [
        (
            "a.rs",
            "#[test]\nfn t() {}\n",
            "t",
            "use a::b;\n\n/// Doc.\nfn t() {\n    1;\n}",
            "use a::b;\n\n/// Doc.\n#[test]\nfn t() {\n    1;\n}\n",
        ),
        (
            "a.py",
            "# Old.\n@app.route('/')\n@login\ndef f(a):\n    return a\n",
            "f",
            "def helper():\n    return 1\n\ndef f(a):\n    return helper()",
            "def helper():\n    return 1\n\n# Old.\n@app.route('/')\n@login\ndef f(a):\n    return helper()\n",
        ),
        (
            "a.ts",
            "class A {\n  @Input()\n  go(): void {\n    a();\n  } // end\n}\n",
            "A.go",
            "/** New. */\ngo(): void {\n  b();\n}",
            "class A {\n  /** New. */\n  @Input()\n  go(): void {\n    b();\n  } // end\n}\n",
        ),
        (
            "a.go",
            "package a\n\nfunc a() {\n\ttype T struct {\n\t}\n}\n",
            "a",
            "func a() {\n\tb()\n}",
            "package a\n\nfunc a() {\n\tb()\n}\n",
        ),
        (
            "a.java",
            "class A {\n\tvoid a() {\n\t}\n}\n",
            "a",
            "void a() {\n  if (b) {\n    c();\n  }\n}",
            "class A {\n\tvoid a() {\n\t\tif (b) {\n\t\t\tc();\n\t\t}\n\t}\n}\n",
        ),
    ] {
        check_in(
            name,
            before,
            &format!("@@ symbol {symbol}\n{code}\n"),
            after,
            "applied",
        );
    }
    // Of several signatures, the line says which.
    check_in(
        "a.ts",
        "function o(a: string): string;\nfunction o(a: number): number;\nfunction o(a: any) {\n  return a;\n}\n",
        "@@ symbol o@2\nfunction o(a: bigint): bigint;\n",
        "function o(a: string): string;\nfunction o(a: bigint): bigint;\nfunction o(a: any) {\n  return a;\n}\n",
        "applied",
    );
    // The arguments behind it are part of it.
    check_in(
        "a.js",
        "const f = debounce(() => {\n  a();\n}, 100);\n",
        "@@ symbol f\nconst f = debounce(() => {\n  b();\n}, 200);\n",
        "const f = debounce(() => {\n  b();\n}, 200);\n",
        "applied",
    );
    // Spaces in a file that goes by tabs, and a comment in both.
    check_in(
        "a.go",
        "package a\n\nfunc a() {\n\tb()\n}\n",
        "@@ symbol a\nfunc a() {\n    if b {\n        c()\n    }\n}\n",
        "package a\n\nfunc a() {\n\tif b {\n\t\tc()\n\t}\n}\n",
        "applied",
    );
    check_in(
        "A.java",
        "class A {\n\tvoid a() {\n\t}\n}\n",
        "@@ symbol a\n/**\n * New.\n */\nvoid a() {\n\tb();\n}\n",
        "class A {\n\t/**\n\t * New.\n\t */\n\tvoid a() {\n\t\tb();\n\t}\n}\n",
        "applied",
    );
    // This is no comment in C.
    check_in(
        "a.c",
        "// Old.\nint a() {\n  return 1;\n}\n",
        "@@ symbol a\n#include <b.h>\nint a() {\n  return 2;\n}\n",
        "#include <b.h>\n// Old.\nint a() {\n  return 2;\n}\n",
        "applied",
    );
    check_in(
        "a.ts",
        "export function a() {}\n",
        "@@ symbol a\nfunction a() {\n}\n",
        "function a() {\n}\n",
        "had an 'export' before it",
    );
}

#[test]
fn code_that_cannot_take_the_place() {
    for (name, before, symbol, code, message) in [
        (
            "a.py",
            "class A:\n    def m(self):\n        return 1\n",
            "A.m",
            "class A:\n    def m(self):\n        return 2",
            "without the type around it",
        ),
        (
            "a.rs",
            "impl S {\n    fn m() {}\n}\n",
            "S::m",
            "impl S {\n    fn m() {\n        1\n    }\n}",
            "without the type around it",
        ),
        (
            "a.rs",
            "#[derive(Debug)]\nstruct S {\n    a: u8,\n}\n",
            "S",
            "impl S {}",
            "nothing in it that could take the place",
        ),
        (
            "a.rs",
            "fn a() {}\n",
            "a",
            "fn b() {}\nfn c() {}",
            "none is called 'a'",
        ),
        (
            "a.ts",
            "function o(a: string): string;\nfunction o(a: number): number;\nfunction o(a: any) {\n  return a;\n}\n",
            "o",
            "function o(a: string): string;\nfunction o(a: any) {\n  return b;\n}",
            "is declared at line 1 as well",
        ),
        (
            "a.ts",
            "class A {\n  m() {\n    return 1;\n  }\n}\n",
            "A.m",
            "class A {\n  m() {\n    return 2;\n  }\n}",
            "without the type around it",
        ),
        (
            "a.js",
            "function h() {\n  return 1;\n} init();\n",
            "h",
            "function h() {\n  return 2;\n}",
            "shares its last line with 'init();'",
        ),
        (
            "a.js",
            "class A {\n  m() {\n    return 1; } }\n",
            "A.m",
            "m() {\n  return 2;\n}",
            "shares a line with 'A'",
        ),
        (
            "a.py",
            "class A:\n    def q(self):\n        s = \"\"\"\nSELECT 1\n\"\"\"\n",
            "A.q",
            "def q(self):\n    s = \"\"\"\nSELECT 2\n\"\"\"",
            "a string of several lines would change",
        ),
    ] {
        refuse_in(
            name,
            before,
            &format!("@@ symbol {symbol}\n{code}\n"),
            2,
            message,
        );
    }
    // A comment that goes with the code is moved with it.
    check_in(
        "a.py",
        "class A:\n    def q(self):\n        pass\n",
        "@@ symbol A.q\ndef q(self):\n    \"\"\"Doc.\n\n    More.\n    \"\"\"\n    return 1\n",
        "class A:\n    def q(self):\n        \"\"\"Doc.\n\n        More.\n        \"\"\"\n        return 1\n",
        "moved to the indentation",
    );
}

// Other formats.

#[test]
fn search_and_replace_blocks() {
    let workspace = limits();
    let input = "limits.rs\n```rust\n<<<<<<< SEARCH\n        lines < self.lines\n=======\n        lines <= self.lines\n>>>>>>> REPLACE\n```\n\n<<<<<<< SEARCH\nif lines == 0 {\n    return true;\n}\n=======\n>>>>>>> REPLACE\n\n### `b.txt`:\n<<<<<<< SEARCH\ntwo\n=======\n@@ with\n2\n>>>>>>> REPLACE\nc.txt\n<<<<<<< SEARCH\n=======\nnew\n>>>>>>> REPLACE\n";
    let output = workspace.apply(&[NAME, "b.txt", "c.txt"], input);
    assert_eq!(output.exit, 0, "{}", output.text());
    let expected = LIMITS.replace("lines < self", "lines <= self").replace(
        "        if lines == 0 {\n            return true;\n        }\n",
        "",
    );
    assert_eq!(workspace.text(NAME), expected);
    assert_eq!(workspace.text("b.txt"), "one\n@@ with\n2\n");
    assert_eq!(workspace.text("c.txt"), "new\n");
    // Together with the other form.
    let input = "@@ file b.txt\n<<<<<<< SEARCH\none\n=======\n1\n>>>>>>> REPLACE\n@@ append\nend\n";
    let output = workspace.apply(&["b.txt"], input);
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(workspace.text("b.txt"), "1\n@@ with\n2\nend\n");
    // In the text of an edit, it is text.
    let output = workspace.apply(
        &["d.txt"],
        "@@ create\n<<<<<<< SEARCH\na\n=======\nb\n>>>>>>> REPLACE\n",
    );
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(workspace.text("d.txt").lines().count(), 5);
    assert!(output.out.contains("warning: edit 1: "), "{}", output.out);
}

#[test]
fn mistakes_in_blocks() {
    for (input, exit, message) in [
        (
            "<<<<<<< SEARCH\none\n=======\n1\n",
            2,
            "has no '>>>>>>> REPLACE'",
        ),
        (
            "<<<<<<< SEARCH\none\n>>>>>>> REPLACE\n",
            2,
            "has no '======='",
        ),
        (
            "<<<<<<< SEARCH\none\n=======\n1\n=======\n>>>>>>> REPLACE\n",
            2,
            "another line of '='",
        ),
        (
            "some words\nb.txt\n<<<<<<< SEARCH\none\n=======\n1\n>>>>>>> REPLACE\n",
            2,
            "content before the first edit",
        ),
        (
            "a.txt\n<<<<<<< SEARCH\none\n=======\n1\n>>>>>>> REPLACE\n",
            2,
            "a.txt: is not among the files",
        ),
        // Whole lines, and once.
        (
            "<<<<<<< SEARCH\non\n=======\n1\n>>>>>>> REPLACE\n",
            1,
            "not found as whole lines; line 1 is",
        ),
        (
            "<<<<<<< SEARCH\nx\n=======\n1\n>>>>>>> REPLACE\n",
            3,
            "expected 1 match, found 2",
        ),
        (
            "*** Begin Patch\n*** Update File: b.txt\n@@\n-one\n+1\n",
            2,
            "can be cut off",
        ),
        (
            "*** Begin Patch\n*** Update File: b.txt\n@@\n-one\n+1\n*** End of File\n*** End Patch\n",
            1,
            "not found at the end of the file, but it is at line 1",
        ),
        // One after the other.
        (
            "<<<<<<< SEARCH\none\n=======\nsomething new\n>>>>>>> REPLACE\n<<<<<<< SEARCH\nsomething new\n=======\n1\n>>>>>>> REPLACE\n",
            1,
            "'something new' is only in the new text of edit 1. All edits are matched against the file as it was",
        ),
    ] {
        refuse_in("b.txt", "one\nx\nx\n", input, exit, message);
    }
}

#[test]
fn patches() {
    let workspace = limits();
    let input = "*** Begin Patch\n*** Update File: limits.rs\n@@ impl Limits {\n@@     pub fn admits(&self, lines: usize) -> bool {\n             return true;\n         }\n-        lines < self.lines\n+        // Not one more.\n+        lines <= self.lines\n     }\n@@ -20,1 +21,1 @@ impl Limits {\n-        Self { lines: 1 }\n+        Self { lines: 2 }\n*** Update File: b.txt\n@@\n one\n+1.5\n two\n*** End of File\n*** Add File: dir/c.txt\n+new\n+\n+end\n*** End Patch\n";
    let output = workspace.apply(&[NAME, "b.txt", "dir/c.txt"], input);
    assert_eq!(output.exit, 0, "{}", output.text());
    let expected = LIMITS
        .replace(
            "        lines < self.lines",
            "        // Not one more.\n        lines <= self.lines",
        )
        .replace("lines: 1", "lines: 2");
    assert_eq!(workspace.text(NAME), expected);
    assert_eq!(workspace.text("b.txt"), "one\n1.5\ntwo\n");
    assert_eq!(workspace.text("dir/c.txt"), "new\n\nend\n");
}

/// The line after `@@` says which of several places is meant.
#[test]
fn the_header_of_a_hunk() {
    let before = "class A:\n    def go(self):\n        return 1\n\nclass B:\n    def go(self):\n        return 1\n\n    def stop(self):\n        return 1\n";
    let patch = |headers: &str| {
        format!(
            "*** Begin Patch\n*** Update File: a.py\n{headers}\n-        return 1\n+        return 2\n*** End Patch\n"
        )
    };
    let changed = |line: usize| {
        let lines = before.lines().enumerate();
        let lines = lines.map(|(index, text)| {
            if index + 1 == line {
                text.replace('1', "2")
            } else {
                text.to_owned()
            }
        });
        lines.map(|line| line + "\n").collect::<String>()
    };
    for (headers, line) in [
        ("@@ class A:", 3),
        ("@@ class B:\n@@     def go(self):", 7),
        ("@@ def stop", 10),
    ] {
        check_in("a.py", before, &patch(headers), &changed(line), "applied");
    }
    for (headers, exit, message) in [
        ("@@", 3, "found 3"),
        ("@@ class B:", 3, "found 2"),
        ("@@ def go(self):", 3, "found 2"),
        (
            "@@ class C:",
            1,
            "the line 'class C:' after '@@' was not found",
        ),
    ] {
        refuse_in("a.py", before, &patch(headers), exit, message);
    }
}

#[test]
fn a_patch_cannot_delete_or_move_files() {
    let workspace = limits();
    let input = "*** Begin Patch\n*** Delete File: old name.txt\n*** Update File: b.txt\n*** Move to: c.txt\n@@\n-one\n+1\n*** End Patch\n";
    let before = workspace.files();
    let output = workspace.apply(&["b.txt"], input);
    assert_eq!(output.exit, 2);
    assert_eq!(workspace.files(), before);
    let error = &output.error;
    assert!(
        error.contains("aed does not delete files: leave this out, and run: rm "),
        "{error}"
    );
    assert!(
        error.contains("afterwards run: git mv b.txt c.txt"),
        "{error}"
    );
    assert!(error.contains("@@ drop 1\n@@ drop 2\nAED\n"), "{error}");
    let done = retry(&workspace, &output, "@@ drop 1\n@@ drop 2\n");
    assert_eq!(done.exit, 0, "{}", done.text());
    assert_eq!(workspace.text("b.txt"), "1\ntwo\n");
}

// Undo.

#[test]
fn a_change_is_taken_back() {
    let files: BTreeMap<&str, Vec<u8>> = BTreeMap::from([
        ("a.txt", b"\xEF\xBB\xBFa\r\nb\xFF\nc".to_vec()),
        ("b.txt", b"b\n".to_vec()),
        ("utf16.txt", b"\xFF\xFEa\0\r\0\n\0".to_vec()),
        ("gbk.txt", b"\xC4\xE3\xBA\xC3\n".to_vec()),
        ("empty.txt", Vec::new()),
    ]);
    let workspace = Workspace::new();
    for (name, content) in &files {
        workspace.put(name, content);
    }
    let before = workspace.files();
    let mut names: Vec<&str> = files.keys().copied().collect();
    names.push("new/deep/c.txt");
    let input = "@@ file *\n@@ regex all\n[ab]\n@@ with\nx\n@@ file empty.txt\n@@ append\ne\n@@ file new/deep/c.txt\n@@ create\nnew\n";
    let input = input.replace("@@ file *\n", "@@ file a.txt\n")
        + "@@ file b.txt\n@@ delete\nb\n@@ file utf16.txt\n@@ append\nu\n@@ file gbk.txt\n@@ append\ng\n";
    let output = workspace.apply(&names, input);
    assert_eq!(output.exit, 0, "{}", output.text());
    let after = workspace.files();
    assert_ne!(after, before);
    let undone = undo(&workspace, &output, &names);
    assert_eq!(undone.exit, 0, "{}", undone.text());
    assert!(undone.out.starts_with("undid "), "{}", undone.out);
    assert!(
        undone.out.contains("c.txt | deleted, -1\n"),
        "{}",
        undone.out
    );
    assert_eq!(workspace.files(), before);
    assert!(
        !workspace.path("new").exists(),
        "the directories are gone, too"
    );
    // Once is enough, and it can be taken back itself.
    let again = undo(&workspace, &output, &names);
    assert_eq!(again.exit, 0, "{}", again.text());
    assert!(again.out.contains("already"), "{}", again.out);
    assert_eq!(workspace.files(), before);
    let redone = undo(&workspace, &undone, &names);
    assert_eq!(redone.exit, 0, "{}", redone.text());
    assert_eq!(workspace.files(), after);
}

#[test]
fn newer_work_is_never_overwritten() {
    let workspace = Workspace::with(&[("a.txt", b"a\n"), ("b.txt", b"b\n")]);
    let files = ["a.txt", "b.txt"];
    let first = workspace.apply(&files, "@@ file *\n@@ append\n1\n");
    let second = workspace.apply(&files[1..], "@@ append\n2\n");
    let before = workspace.files();
    let refused = undo(&workspace, &first, &files);
    assert_eq!(refused.exit, 4, "{}", refused.text());
    let id = workspace.undo_id(&second);
    let way = format!(
        "b.txt: was changed after that by aed; to take that back first: aed undo {id} b.txt"
    );
    assert!(refused.error.contains(&way), "{}", refused.error);
    assert!(!refused.error.contains("a.txt:"), "{}", refused.error);
    assert_eq!(workspace.files(), before, "not even the other file");
    // The last one first.
    assert_eq!(undo(&workspace, &second, &files[1..]).exit, 0);
    assert_eq!(undo(&workspace, &first, &files).exit, 0);
    assert_eq!(
        (workspace.text("a.txt"), workspace.text("b.txt")),
        ("a\n".into(), "b\n".into())
    );
    // A new file that was written again, or is gone.
    let made = workspace.apply(&["c.txt"], "@@ create\nc\n");
    workspace.put("c.txt", "mine\n");
    assert_eq!(undo(&workspace, &made, &["c.txt"]).exit, 4);
    assert_eq!(workspace.text("c.txt"), "mine\n");
    let changed = workspace.apply(&["c.txt"], "@@ append\nd\n");
    std::fs::remove_file(workspace.path("c.txt")).unwrap();
    assert_eq!(undo(&workspace, &changed, &["c.txt"]).exit, 4);
    assert!(!workspace.path("c.txt").exists());
}

/// The new element goes where the deleted one was, also by way of `retry`.
#[test]
fn xml_that_is_added_and_deleted_can_be_corrected_and_undone() {
    let xml = "<r>\n  <a/>\n  <b/>\n</r>\n";
    let workspace = Workspace::with(&[("a.xml", xml.as_bytes())]);
    let input = "@@ xml add /r\n<c/>\n@@ xml delete /r/x\n";
    let failed = workspace.apply(&["a.xml"], input);
    let args = workspace.retry_args(&failed);
    let done = workspace.run(&args, "@@ edit 2\n@@ xml delete /r/b\n");
    assert_eq!(done.exit, 0, "{}", done.text());
    assert_eq!(workspace.text("a.xml"), "<r>\n  <a/>\n  <c/>\n</r>\n");
    let undone = undo(&workspace, &done, &["a.xml"]);
    assert_eq!(undone.exit, 0, "{}", undone.text());
    assert_eq!(workspace.text("a.xml"), xml);
}

#[test]
fn undo_names_all_its_files() {
    let workspace = Workspace::with(&[("a.txt", b"a\n"), ("b.txt", b"b\n"), ("c.txt", b"c\n")]);
    let output = workspace.apply(&["a.txt", "b.txt"], "@@ file *\n@@ append\n1\n");
    let id = workspace.undo_id(&output);
    let before = workspace.files();
    let command = format!("aed undo {id} a.txt b.txt");
    for args in [
        vec!["undo", &id],
        vec!["undo", &id, "a.txt"],
        vec!["undo", &id, "a.txt", "b.txt", "c.txt"],
        // Without the id, the last changes are listed.
        vec!["undo", "a.txt"],
        vec!["undo", "b.txt", "a.txt"],
        vec!["undo", "last"],
    ] {
        let output = workspace.run(&args, "");
        assert_eq!(output.exit, 2, "{args:?}: {}", output.text());
        assert!(
            output.error.contains(&command),
            "{args:?}: {}",
            output.error
        );
        assert_eq!(workspace.files(), before);
    }
    let output = workspace.run(&["undo", "c.txt"], "");
    assert!(
        output.error.contains("there is none that can be undone"),
        "{}",
        output.error
    );
    // Of replace as well, but diff changes nothing.
    let output = workspace.run(&["replace", "c", "d", "c.txt"], "");
    let undone = undo(&workspace, &output, &["c.txt"]);
    assert_eq!(undone.exit, 0, "{}", undone.text());
    let output = workspace.run(&["diff", "c.txt"], "@@ append\nx\n");
    assert!(!output.out.contains("undo"), "{}", output.out);
}

#[test]
fn the_commands_for_another_directory_are_whole() {
    let workspace = Workspace::with(&[("a/x.txt", b"one\n"), ("b/y.txt", b"one\n")]);
    let here = workspace.path("b");
    let run = |args: &[&str]| {
        let mut command = workspace.command();
        let output = command.current_dir(&here).args(args).output().unwrap();
        String::from_utf8(output.stderr).unwrap()
    };
    let done = workspace.apply(&["a/x.txt"], "@@ append\ntwo\n");
    let id = workspace.undo_id(&done);
    let error = run(&["undo", &id, "../a/x.txt"]);
    assert!(
        error.contains(&format!("to allow it: aed undo {id} ../a/x.txt --root ")),
        "{error}"
    );
    assert!(!error.contains("<<"), "{error}");
    let error = run(&["retry", "k3f9m", "../a/x.txt"]);
    assert!(
        error.contains("to allow it: aed retry k3f9m ../a/x.txt --root "),
        "{error}"
    );
}

/// The new text says that the file is generated. The command to undo has to
/// work all the same.
#[test]
fn a_generated_file_can_be_undone() {
    let workspace = Workspace::with(&[("a.txt", b"one\n")]);
    let mark = concat!("@", "generated");
    let input = format!("@@ before\none\n@@ insert\n// {mark}\n");
    let output = workspace.run(&["apply", "a.txt", "--json"], &input);
    let output = output.json();
    let args = output["data"]["undo"].as_array().unwrap();
    let args: Vec<&str> = args
        .iter()
        .skip(1)
        .map(|arg| arg.as_str().unwrap())
        .collect();
    assert_eq!(args.last(), Some(&"--allow-generated"));
    let undone = workspace.run(&args, "");
    assert_eq!(undone.exit, 0, "{}", undone.text());
    assert_eq!(workspace.text("a.txt"), "one\n");
}

#[test]
fn undo_keeps_away_from_protected_files() {
    let workspace = Workspace::with(&[("Cargo.lock", b"a\n")]);
    let output = workspace.run(
        &["apply", "Cargo.lock", "--allow-generated"],
        "@@ append\nb\n",
    );
    let refused = undo(&workspace, &output, &["Cargo.lock"]);
    assert_eq!(refused.exit, 2);
    assert!(
        refused.error.contains("--allow-generated"),
        "{}",
        refused.error
    );
    assert_eq!(
        undo(&workspace, &output, &["Cargo.lock", "--allow-generated"]).exit,
        0
    );
    assert_eq!(workspace.text("Cargo.lock"), "a\n");
    let id = workspace.undo_id(&output);
    let refused = workspace.run(&["undo", &id, ".env"], "");
    assert!(
        refused.error.contains("can hold secrets"),
        "{}",
        refused.error
    );
}
