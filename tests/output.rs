//! What is printed, as text and as JSON.

mod common;

use common::Workspace;
use serde_json::Value;

/// All keys have to be there, and of the right kind.
#[track_caller]
fn check_envelope(json: &Value, is_ok: bool) {
    let keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "command",
            "data",
            "error",
            "next",
            "ok",
            "schema",
            "truncated"
        ]
    );
    assert_eq!(json["schema"], 1);
    assert_eq!(json["ok"], is_ok);
    assert!(json["truncated"].is_boolean() && json["next"].is_null());
    assert_eq!(json["error"].is_null(), is_ok);
    if !is_ok {
        assert!(json["error"]["code"].is_string() && json["error"]["message"].is_string());
    }
    let data = &json["data"];
    if data.is_null() {
        return;
    }
    for (key, passes) in [
        ("added", Value::is_u64 as fn(&Value) -> bool),
        ("removed", Value::is_u64),
        ("files", Value::is_array),
        ("edits", Value::is_array),
        ("problems", Value::is_array),
        ("warnings", Value::is_array),
        ("syntax_errors", Value::is_array),
    ] {
        assert!(passes(&data[key]), "{key}: {data}");
    }
    for key in ["diff_file", "undo", "retry"] {
        assert!(data.as_object().unwrap().contains_key(key), "{key}");
    }
    for file in data["files"].as_array().unwrap() {
        let keys: Vec<&str> = file
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "added",
                "backup",
                "diff",
                "diff_truncated",
                "encoding",
                "line_ending",
                "outcome",
                "path",
                "removed",
                "resolved_path",
                "status"
            ]
        );
    }
    for edit in data["edits"].as_array().unwrap() {
        let keys: Vec<&str> = edit
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "expected",
                "hits",
                "indentation_adjusted",
                "index",
                "input_line",
                "op",
                "total_hits"
            ]
        );
        for hit in edit["hits"].as_array().unwrap() {
            let keys: Vec<&str> = hit
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(
                keys,
                ["end", "new_end", "new_start", "path", "start", "symbol"]
            );
        }
    }
    for problem in data["problems"].as_array().unwrap() {
        assert!(problem["code"].is_string() && problem["message"].is_string());
        for key in ["edit", "input_line", "path"] {
            assert!(problem.as_object().unwrap().contains_key(key), "{problem}");
        }
    }
    assert_eq!(data["problems"].as_array().unwrap().is_empty(), is_ok);
}

const SOURCE: &str = "struct A;\n\nimpl A {\n    fn one(&self) {\n        first();\n    }\n\n    fn two(&self) {\n        second();\n    }\n}\n";

#[test]
fn text_is_a_summary_and_the_changed_lines() {
    let workspace = Workspace::with(&[("a.rs", SOURCE.as_bytes()), ("b.txt", b"x\n")]);
    let input = "@@ file a.rs\n@@ replace\nfirst();\n@@ with\n1;\n        2;\n@@ delete\n        second();\n@@ file b.txt\n@@ append\ny\n@@ file c.txt\n@@ create\nnew\n";
    for (command, verb) in [("diff", "would apply"), ("apply", "applied")] {
        let output = workspace.run(&[command, "a.rs", "b.txt", "c.txt"], input);
        assert_eq!(output.exit, 0, "{}", output.text());
        assert_eq!(output.error, "");
        let undo = match command {
            "apply" => format!(" (undo: {})", workspace.undo_id(&output)),
            _ => String::new(),
        };
        let expected = format!(
            "{verb} 4 edits in 3 files, +4 -2{undo}\n\
             a.rs | +2 -2\n\
             @@ method A::one\n\
             \x20  5 -         first();\n\
             \x20  5 +         1;\n\
             \x20  6 +         2;\n\
             @@ method A::two\n\
             \x20  9 -         second();\n\
             b.txt | +1 -0\n\
             \x20  2 + y\n\
             c.txt | new file, +1\n\
             \x20  1 + new\n"
        );
        assert_eq!(output.out, expected);
    }
}

#[test]
fn json_of_a_success() {
    let workspace = Workspace::with(&[("a.rs", SOURCE.as_bytes()), ("b.txt", b"x\r\n")]);
    let input = "@@ file a.rs\n@@ replace\nfirst();\n@@ with\n1;\n        2;\n@@ file c.txt\n@@ create\nnew\n";
    let args = ["apply", "a.rs", "b.txt", "c.txt", "--json"];
    let planned = workspace
        .run(&[&["diff"], &args[1..]].concat(), input)
        .json();
    check_envelope(&planned, true);
    assert_eq!(planned["command"], "diff");
    assert_eq!(planned["data"]["files"][0]["outcome"], "planned");
    let json = workspace.run(&args, input).json();
    check_envelope(&json, true);
    let data = &json["data"];
    assert_eq!((&data["added"], &data["removed"]), (&3.into(), &1.into()));
    let files = &data["files"];
    assert_eq!(files[0]["path"], "a.rs");
    assert_eq!(files[0]["status"], "modified");
    assert_eq!(files[0]["outcome"], "written");
    assert_eq!(files[0]["encoding"], "utf-8");
    assert_eq!(files[0]["line_ending"], "lf");
    assert!(
        files[0]["diff"]
            .as_str()
            .unwrap()
            .starts_with("diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -2,7 +2,8 @@\n")
    );
    assert_eq!(files[1]["status"], "unchanged");
    assert_eq!(files[1]["outcome"], "untouched");
    assert_eq!(files[1]["line_ending"], "crlf");
    assert_eq!(files[2]["status"], "created");
    assert_eq!(data["warnings"][0], "no edit is for b.txt");
    let edit = &data["edits"][0];
    assert_eq!(
        (&edit["op"], &edit["expected"]),
        (&"replace".into(), &1.into())
    );
    assert_eq!(
        (&edit["index"], &edit["input_line"]),
        (&1.into(), &2.into())
    );
    let hit = &edit["hits"][0];
    assert_eq!((&hit["start"], &hit["end"]), (&5.into(), &5.into()));
    assert_eq!((&hit["new_start"], &hit["new_end"]), (&5.into(), &6.into()));
    assert_eq!(hit["symbol"], "A::one");
}

#[test]
fn json_of_every_failure() {
    let workspace = Workspace::with(&[("a.txt", b"k k\nfoo\n"), ("bin", b"\0")]);
    for (args, input, exit, code) in [
        (vec!["apply", "a.txt"], "@@ delete\nx\n", 1, "not_found"),
        (vec!["apply", "a.txt"], "@@ delete\nk\n", 3, "count"),
        (vec!["apply", "a.txt"], "nonsense\n", 2, "usage"),
        (
            vec!["apply", "a.txt"],
            "@@ delete\nk k\n@@ delete\nk k\n",
            2,
            "overlap",
        ),
        (
            vec!["apply", "a.txt"],
            "@@ file b\n@@ delete\nk\n",
            2,
            "undeclared_file",
        ),
        (vec!["apply", ".env"], "", 2, "protected"),
        (vec!["apply", "../x"], "", 2, "outside_root"),
        (vec!["apply", "bin"], "@@ delete\nk\n", 2, "binary"),
        (vec!["apply", "none"], "@@ delete\nk\n", 2, "io"),
        (vec!["apply", "a.txt"], "@@ delete in 9\nk\n", 2, "usage"),
        (vec!["apply"], "", 2, "usage"),
        (vec!["apply", "a.txt", "--nonsense"], "", 2, "usage"),
        (vec!["nonsense"], "", 2, "usage"),
        (vec!["replace", "x", "y", "a.txt"], "", 1, "not_found"),
    ] {
        let args: Vec<&str> = args.into_iter().chain(["--json"]).collect();
        let output = workspace.run(&args, input);
        let json = output.json();
        assert_eq!(output.exit, exit, "{args:?}: {json}");
        check_envelope(&json, false);
        assert_eq!(json["error"]["code"], code, "{args:?}");
    }
    let json = workspace
        .run(
            &["apply", "a.txt", "--json"],
            "@@ replace\nfo0\n@@ with\nx\n@@ delete\nk\n",
        )
        .json();
    let problems = json["data"]["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 2);
    assert_eq!(problems[1]["candidates"][0]["start"], 1);
    let json = workspace
        .run(&["apply", "a.txt", "--json"], "@@ delete\nfoo \n")
        .json();
    let nearest = &json["data"]["problems"][0]["nearest"];
    assert_eq!(nearest["line"], 2);
    assert_eq!(
        (&nearest["in_file"], &nearest["in_input"]),
        (&Value::Null, &" ".into())
    );
}

#[test]
fn long_changes_are_cut_and_saved_whole() {
    let old: String = (0..400).map(|line| format!("line {line}\n")).collect();
    let new: String = (0..400).map(|line| format!("changed {line}\n")).collect();
    let workspace = Workspace::with(&[("a.txt", old.as_bytes())]);
    let input = "@@ regex all\n^line (\\d+)$\n@@ with\nchanged $1\n";
    for args in [
        vec!["diff", "a.txt"],
        vec!["diff", "a.txt", "--json"],
        vec!["apply", "a.txt"],
    ] {
        let output = workspace.run(&args, input);
        assert_eq!(output.exit, 0, "{}", output.text());
        assert!(output.out.chars().count() < 6000, "{}", output.out.len());
        let path = if args.len() == 3 {
            let json = output.json();
            check_envelope(&json, true);
            assert_eq!(json["truncated"], true);
            let edit = &json["data"]["edits"][0];
            assert_eq!(edit["total_hits"], 400);
            assert_eq!(edit["hits"].as_array().unwrap().len(), 20);
            assert_eq!(json["data"]["files"][0]["diff_truncated"], true);
            json["data"]["diff_file"].as_str().unwrap().to_owned()
        } else {
            assert!(
                output.out.contains("- ... 394 more lines"),
                "{}",
                output.out
            );
            let line = output
                .out
                .lines()
                .find_map(|line| line.strip_prefix("full diff: "));
            line.unwrap().to_owned()
        };
        let patch = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            patch
                .lines()
                .filter(|line| line.starts_with("-line"))
                .count(),
            400
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &std::path::Path| {
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777
            };
            let path = std::path::Path::new(&path);
            assert_eq!((mode(path), mode(path.parent().unwrap())), (0o600, 0o700));
        }
    }
    assert_eq!(workspace.text("a.txt"), new);
    // The limit can be given.
    let output = workspace.run(&["diff", "a.txt", "--max-chars", "0"], "@@ append\nx\n");
    assert!(output.out.contains("... 1 more change"), "{}", output.out);
}

/// The saved patch undoes the edits, whatever the line breaks.
#[test]
fn git_can_undo_with_the_patch() {
    if !common::has_program("git") {
        return;
    }
    let long = "x".repeat(400);
    let files: [(&str, Vec<u8>); 4] = [
        (
            "dir/a b.txt",
            format!("1\r\n2\n{long}\r\n4\n5\n6\n7\n8\n9\n10\n11").into_bytes(),
        ),
        ("é.txt", b"\xEF\xBB\xBFa\nb\xFF\n".to_vec()),
        ("c.txt", b"only\n".to_vec()),
        ("d.txt", "一二三四五六七八九十，足够长的文字。\n\n".into()),
    ];
    let workspace = Workspace::new();
    for (name, content) in &files {
        workspace.put(name, content);
    }
    let before = workspace.files();
    let input = "@@ file dir/a b.txt\n@@ regex\nx+\n@@ with\ny\n@@ delete\n11\n@@ before\n5\n@@ insert\n4.5\n@@ file é.txt\n@@ replace\na\n@@ with\nA\n@@ file c.txt\n@@ delete\nonly\n@@ file d.txt\n@@ append\nend\n@@ file new.txt\n@@ create\nx\n";
    let output = workspace.apply(
        &["dir/a b.txt", "é.txt", "c.txt", "d.txt", "new.txt"],
        input,
    );
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_ne!(workspace.files(), before);
    let path = output
        .out
        .lines()
        .find_map(|line| line.strip_prefix("full diff: "))
        .unwrap();
    let mut command = std::process::Command::new("git");
    command
        // On Windows, git may be set up to change line breaks.
        .args(["-c", "core.autocrlf=false"])
        .args(["apply", "-R", "--whitespace=nowarn", path])
        .current_dir(workspace.root());
    let result = common::run(&mut command, b"");
    assert_eq!(result.exit, 0, "{}", result.text());
    assert_eq!(workspace.files(), before);
}

#[test]
fn help_and_mistakes_in_the_arguments() {
    let workspace = Workspace::with(&[("a.txt", b"a\n")]);
    let output = workspace.run(&["--help"], "");
    assert_eq!(output.exit, 0);
    for part in [
        "<<'AED'",
        "@@ replace",
        "@@ xcstrings",
        "Exit codes",
        "--mark",
    ] {
        assert!(output.out.contains(part), "{part}");
    }
    for line in output.out.lines() {
        assert!(line.chars().count() <= 100, "{line}");
    }
    let output = workspace.run(&["--version"], "");
    assert_eq!(output.out, format!("aed {}\n", env!("CARGO_PKG_VERSION")));
    let none: [&str; 0] = [];
    assert_eq!(workspace.run(&none, "").exit, 2);
    let output = workspace.run(&["apply", "a.txt", "--mark", "a b"], "@@ append\nx\n");
    assert_eq!(output.exit, 2);
    let output = workspace.run(&["replace", "a.txt", "a", "b"], "");
    assert_eq!(output.exit, 2);
    let hint = "aed replace OLD NEW a.txt";
    assert!(output.error.contains(hint), "{}", output.error);
    let mut command = workspace.command();
    command.args(["diff", "a.txt"]).env("AED_MAX_CHARS", "many");
    assert_eq!(common::run(&mut command, b"@@ append\nx\n").exit, 2);
}
