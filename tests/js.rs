//! `aed run`: scripts that edit files, and what they cannot do.

mod common;

use common::Workspace;

const RUST: &[u8] = b"use std::io;\n\n/// Adds.\n#[inline]\nfn add(a: u8) -> u8 {\n    a + 1\n}\n\nfn main() {\n    add(1);\n}\n";

fn run(workspace: &Workspace, files: &[&str], script: &str) -> common::Output {
    let mut args = vec!["run"];
    args.extend(files);
    workspace.run(&args, script)
}

#[test]
fn moves_code_to_a_new_file() {
    let workspace = Workspace::with(&[("a.rs", RUST)]);
    let output = run(
        &workspace,
        &["a.rs", "b.rs"],
        "file('b.rs').append(file('a.rs').cut('add').replace('\\nfn', '\\npub fn'))",
    );
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(
        workspace.text("a.rs"),
        "use std::io;\n\nfn main() {\n    add(1);\n}\n"
    );
    assert_eq!(
        workspace.text("b.rs"),
        "/// Adds.\n#[inline]\npub fn add(a: u8) -> u8 {\n    a + 1\n}\n"
    );
}

#[test]
fn a_replacement_has_to_match_as_often_as_expected() {
    let workspace = Workspace::with(&[("a", b"x y x\n")]);
    for (script, exit, message) in [
        (
            "file().replace('x', 'z')",
            3,
            "found 2 times, not 1: lines 1, 1",
        ),
        ("file().replace('X', 'z')", 1, "text not found: X"),
        ("file().replace(/z/g, '')", 1, "/z/g matches nothing"),
        ("file().replace('y', undefined)", 2, "has to be a string"),
    ] {
        let output = run(&workspace, &["a"], script);
        assert_eq!(output.exit, exit, "{script}: {}", output.text());
        assert!(output.error.contains(message), "{}", output.error);
        assert_eq!(workspace.text("a"), "x y x\n");
    }
    for (script, expected) in [
        ("file().replace('x', '$&', 2)", "$& y $&\n"),
        ("file().replace(/(x) y/, '$1$1')", "xx x\n"),
        ("file().replace(/z/g, '', 'any'); file().text = 'x'", "x\n"),
        (
            "file().before('y', 'a'); file().after('y', 'b')",
            "a\nx y x\nb\n",
        ),
    ] {
        workspace.put("a", "x y x\n");
        let output = run(&workspace, &["a"], script);
        assert_eq!(output.exit, 0, "{script}: {}", output.text());
        assert_eq!(workspace.text("a"), expected, "{script}");
    }
}

#[test]
fn nothing_is_written_if_the_script_fails() {
    let workspace = Workspace::with(&[("a", b"1\n"), ("b", b"2\n")]);
    for script in [
        "file('a').text = 'x'; throw new Error('stop')",
        "file('a').text = 'x'; file('b').replace('3', '')",
        "file('a').text = 'x'; (async () => { await 1; throw new Error('late') })()",
        "file('a').text = 'x'; const y = ;",
        "file('a').text = 'x'; import('std')",
        "file('a').text = 'x'; (function f() { f() })()",
        "file('a').text = 'x'; const all = []; while (true) all.push(new Array(1e5).fill(1))",
    ] {
        let output = run(&workspace, &["a", "b"], script);
        assert_ne!(output.exit, 0, "{script}");
        assert_eq!(
            (workspace.text("a"), workspace.text("b")),
            ("1\n".into(), "2\n".into())
        );
    }
}

#[test]
fn a_script_that_does_not_end_is_stopped() {
    let workspace = Workspace::with(&[("a", b"1\n")]);
    let script = "file().text = 'x'; /(a+)+$/.test('a'.repeat(40) + 'b'); while (true) {}";
    let output = run(&workspace, &["a"], script);
    assert_eq!(output.exit, 2);
    assert!(
        output.error.contains("more than 10 seconds"),
        "{}",
        output.error
    );
    assert_eq!(workspace.text("a"), "1\n");
}

#[test]
fn only_what_was_named_can_be_reached() {
    let workspace = Workspace::with(&[
        ("src/a", b"1\n"),
        ("src/.env", b"SECRET\n"),
        ("other/b", b"2\n"),
        ("src/skip.lock", b"3\n"),
    ]);
    for path in [
        "other/b",
        "src/../other/b",
        ".env",
        "src/.env",
        "/etc/passwd",
        "src/skip.lock",
    ] {
        for files in ["src", "src/a", "src/*"] {
            let script = format!("print(file('{path}').text)");
            let output = run(&workspace, &[files], &script);
            assert_eq!(output.exit, 2, "{files} {path}: {}", output.text());
            assert!(!output.text().contains("SECRET"));
        }
    }
    let output = run(
        &workspace,
        &["src"],
        "print(files); file('src/new/c').text = 'x\\n'",
    );
    assert!(output.out.starts_with("[\"src/a\"]\n"), "{}", output.out);
    assert_eq!(workspace.text("src/new/c"), "x\n");
}

#[cfg(unix)]
#[test]
fn links_do_not_lead_out() {
    let workspace = Workspace::with(&[("src/a", b"1\n"), ("other/b", b"2\n")]);
    std::os::unix::fs::symlink("../other/b", workspace.path("src/link")).unwrap();
    std::os::unix::fs::symlink("../other", workspace.path("src/dir")).unwrap();
    let script = "print(files); for (const p of ['src/link', 'src/dir/b', 'src/dir/new'])
        try { file(p).text = 'x'; print('changed') } catch (e) { print(e.message) }";
    for files in ["src", "src/**"] {
        let output = run(&workspace, &[files], script);
        assert!(output.out.starts_with("[\"src/a\"]\n"), "{}", output.out);
        assert!(!output.out.contains("changed\n"), "{}", output.out);
        assert_eq!(workspace.text("other/b"), "2\n");
    }
}

#[test]
fn values_are_set_in_json_yaml_and_toml() {
    let workspace = Workspace::with(&[
        ("a.json", b"{\n  // one\n  \"x\": {\"y\": [1]}\n}\n"),
        ("a.yml", b"x: 1 # one\n"),
        ("a.toml", b"x = 1 # one\n"),
    ]);
    let script = "
        file('a.json').set('/x/y/-', 2); file('a.json').set('/p/q', 'r')
        file('a.yml').set('/x', file('a.json').get('/x/y/1')); file('a.yml').set('/p/q', ['yes'])
        file('a.toml').set('/x', 2); file('a.toml').set('/p/q', true)
        print(file('a.toml').get('/none'), file('a.yml').get('/p'))";
    let output = run(&workspace, &["a.json", "a.yml", "a.toml"], script);
    assert_eq!(output.exit, 0, "{}", output.text());
    assert!(
        output.out.starts_with("undefined {\"q\":[\"yes\"]}\n"),
        "{}",
        output.out
    );
    assert_eq!(
        workspace.text("a.yml"),
        "x: 2 # one\np:\n  q:\n    - \"yes\"\n"
    );
    assert_eq!(workspace.text("a.toml"), "x = 2 # one\n\n[p]\nq = true\n");
    let json = workspace.text("a.json");
    assert!(
        json.contains("// one") && json.contains("[1, 2]") && json.contains("\"q\": \"r\""),
        "{json}"
    );
}

#[test]
fn line_breaks_and_a_missing_last_one_stay() {
    let workspace = Workspace::with(&[("a", b"1\r\n2\r\n3")]);
    let output = run(&workspace, &["a"], "file().replace('2\\n', 'x\\ny\\n')");
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(workspace.get("a"), b"1\r\nx\r\ny\r\n3");
}

#[test]
fn a_dry_run_writes_nothing() {
    let workspace = Workspace::with(&[("a", b"1\n")]);
    let output = run(&workspace, &["--dry-run", "a"], "file().text = '2\\n'");
    assert!(
        output.out.starts_with("would change 1 file, +1 -1\n"),
        "{}",
        output.out
    );
    assert_eq!(workspace.text("a"), "1\n");
}
