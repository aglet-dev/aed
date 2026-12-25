//! `scripts/usage.py`, which counts changes of files in recorded sessions.

mod common;

use std::process::Command;

use common::Workspace;
use serde_json::{Value, json};

/// A command and its result, with exit code 1 unless `is_done`.
fn call(id: usize, command: &str, is_done: bool) -> [Value; 2] {
    let result = if is_done {
        "applied"
    } else {
        "Exit code 1\nnothing written, exit 1"
    };
    let used = json!({"type": "tool_use", "id": id.to_string(), "name": "Bash", "input": {"command": command}});
    let given = json!({"type": "tool_result", "tool_use_id": id.to_string(), "is_error": !is_done, "content": result});
    [used, given].map(
        |part| json!({"timestamp": "2026-01-02T03:04:05.678Z", "message": {"content": [part]}}),
    )
}

#[test]
fn sessions_are_counted() {
    if !common::has_program("python3") {
        return;
    }
    let commands = [
        // Python and sed in a text that aed writes are no commands.
        (
            "cd a && aed apply x.sh <<'AED'\n@@ append\nsed -i s/a/b/ x\npython -c 'open(1, \"w\")'\nAED",
            true,
        ),
        ("aed --root .. apply x <<'AED'\n@@ append\nx\nAED", false),
        ("aed retry k3f9m x <<'AED'\n@@ edit 1\n@@ append\nAED", true),
        ("aed replace a b x", false),
        (
            "python3 - <<'EOF'\np='x'; s=open(p).read()\nopen(p, 'w').write(s.replace('a', 'b'))\nEOF",
            true,
        ),
        (
            "python3 - <<'EOF'\nassert s.count('a') == 1\nPath(p).write_text(s)\nEOF",
            true,
        ),
        ("sed -n 1,5p x; sed -i 's/a/b/' x", true),
        ("aed diff x <<'AED'\n@@ append\ny\nAED", true),
        ("python3 -c 'print(1)'", true),
        ("sed -n 1,5p x", true),
        ("cat needed apply", true),
    ];
    let mut lines = vec!["no JSON".to_owned(), "[1]".to_owned()];
    for (id, (command, is_done)) in commands.iter().enumerate() {
        lines.extend(call(id, command, *is_done).map(|line| line.to_string()));
    }
    // A session that goes on from another one repeats it.
    let session = lines.join("\n");
    let workspace = Workspace::with(&[
        ("a/1.jsonl", session.as_bytes()),
        ("a/2.jsonl", session.as_bytes()),
    ]);
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/usage.py");
    let run = |days: &str| -> Value {
        let mut command = Command::new("python3");
        command.args([script, "--json", "--days", days]);
        let output = command.arg(workspace.root()).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let expected = json!({
        "sessions": 2, "aed": 4, "python": 2, "sed -i": 1, "unchecked": 1, "back": 1,
        "first": 3, "first done": 1, "exits": {"1": 2},
    });
    assert_eq!(run("0"), expected);
    assert_eq!(run("1"), json!({"sessions": 2, "exits": {}}));
}
