//! What each kind of edit does, byte by byte.

mod common;

use common::Workspace;

/// One file, called `name`, before and after.
#[track_caller]
fn check(name: &str, before: &str, input: &str, after: &str) {
    check_bytes(name, before.as_bytes(), input.as_bytes(), after.as_bytes());
}

#[track_caller]
fn check_bytes(name: &str, before: &[u8], input: &[u8], after: &[u8]) {
    let workspace = Workspace::with(&[(name, before)]);
    let output = workspace.apply(&[name], input);
    assert_eq!(output.exit, 0, "{}", output.text());
    let found = workspace.get(name);
    assert_eq!(
        String::from_utf8_lossy(&found),
        String::from_utf8_lossy(after),
        "{}",
        output.text()
    );
    assert_eq!(found, after);
    assert_eq!(workspace.files().len(), 1, "nothing is left behind");
}

/// The file stays as it is, and the message says why.
#[track_caller]
fn refuse(name: &str, before: &str, input: &str, exit: i32, message: &str) {
    let workspace = Workspace::with(&[(name, before.as_bytes())]);
    let output = workspace.apply(&[name], input);
    assert_eq!(output.exit, exit, "{}", output.text());
    assert!(output.error.contains(message), "{}", output.error);
    assert_eq!(output.out, "");
    assert_eq!(workspace.text(name), before);
    assert_eq!(workspace.files().len(), 1, "nothing is left behind");
}

const A: &str = "a.txt";

#[test]
fn replace() {
    check(
        A,
        "x\nfoo(1)\ny\n",
        "@@ replace\nfoo(1)\n@@ with\nbar\\n$1 `c` \"q\" 's' !! $(x)\n",
        "x\nbar\\n$1 `c` \"q\" 's' !! $(x)\ny\n",
    );
    check(
        A,
        "let a = old_name(b);\n",
        "@@ replace\nold_name\n@@ with\nnew_name\n",
        "let a = new_name(b);\n",
    );
    check(A, "a\nb\n", "@@ replace\nb\n@@ with\nc", "a\nc\n");
    // From within one line to within another.
    check(
        A,
        "if (a) {\n  b();\n} else {\n",
        "@@ replace\n(a) {\n  b();\n} el\n@@ with\n(c) { d(); } el\n",
        "if (c) { d(); } else {\n",
    );
}

#[test]
fn edits_are_matched_against_the_old_text() {
    check(
        A,
        "1\n2\n3\n",
        "@@ replace\n3\n@@ with\nc\n@@ replace\n1\n@@ with\na\n",
        "a\n2\nc\n",
    );
    refuse(
        A,
        "a\n",
        "@@ replace\na\n@@ with\nfoo\n@@ replace\nfoo\n@@ with\nbar\n",
        1,
        "edit 2 (input line 5) replace: a.txt: not found",
    );
}

#[test]
fn delete_takes_whole_lines_with_their_line_break() {
    check(A, "a\nb\nc\n", "@@ delete\nb\n", "a\nc\n");
    check(A, "a\nb\nc\n", "@@ replace\nb\n@@ with\n", "a\nc\n");
    check(A, "a\nb\nc\n", "@@ replace\nb\n@@ with\n\n", "a\n\nc\n");
    check(A, "a, b, c\n", "@@ delete\n, b\n", "a, c\n");
    check(A, "a\nb", "@@ delete\nb\n", "a");
    check(A, "a\n", "@@ delete\na\n", "");
    check(A, "a\nb\nc", "@@ delete\nb\n@@ delete\nc\n", "a");
    // An empty line at the end of the text is a line, too.
    check(A, "a\n\nb\n", "@@ delete\na\n\n", "b\n");
    refuse(
        A,
        "a\nb\n",
        "@@ delete\na\n\n",
        1,
        "without the empty lines",
    );
    refuse(
        A,
        "x\na\nb\n",
        "@@ delete\n\na\n",
        1,
        "without the empty lines",
    );
}

#[test]
fn insert_puts_whole_lines() {
    check(
        A,
        "fn a(x) {\n}\n",
        "@@ after\nfn a(\n@@ insert\n    1;\n@@ before\nfn a(\n@@ insert\n// d\n\n",
        "// d\n\nfn a(x) {\n    1;\n}\n",
    );
    check(A, "a", "@@ after\na\n@@ insert\nb\n", "a\nb");
    check(
        A,
        "a\nb\nc\n",
        "@@ after\na\nb\n@@ insert\n1\n2\n",
        "a\nb\n1\n2\nc\n",
    );
    // A line is a place, however often the text is in it.
    check(A, "a a\nb\n", "@@ before\na\n@@ insert\nx\n", "x\na a\nb\n");
    check(
        A,
        "a\nb\na\n",
        "@@ after all\na\n@@ insert\nx\n",
        "a\nx\nb\na\nx\n",
    );
    // At the same place, in the order of the input.
    check(
        A,
        "a\nb\n",
        "@@ after\na\n@@ insert\n1\n@@ before\nb\n@@ insert\n2\n",
        "a\n1\n2\nb\n",
    );
    // Around a line that is changed.
    check(
        A,
        "a\nb\nc\n",
        "@@ replace\nb\n@@ with\nB\n@@ after\nb\n@@ insert\n2\n@@ before\nb\n@@ insert\n1\n",
        "a\n1\nB\n2\nc\n",
    );
    refuse(
        A,
        "a\n",
        "@@ after\na\n@@ insert\n",
        2,
        "no lines to insert",
    );
}

#[test]
fn append_and_create() {
    check(A, "a\n", "@@ append\nb\n", "a\nb\n");
    check(A, "a", "@@ append\nb\n", "a\nb");
    check(A, "", "@@ append\nb\n", "b\n");
    check(A, "a\n", "@@ append\n\nb\n@@ append\nc\n", "a\n\nb\nc\n");
    refuse(A, "a\n", "@@ create\nb\n", 2, "exists already");

    let workspace = Workspace::with(&[(A, b"a\n")]);
    let input = "@@ file new/dir/n.txt\n@@ create\nhi\n\nyo\n@@ file empty\n@@ create\n";
    let output = workspace.apply(&["new/dir/n.txt", "empty"], input);
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(workspace.text("new/dir/n.txt"), "hi\n\nyo\n");
    assert_eq!(workspace.text("empty"), "");
    let output = workspace.apply(&["nothing"], "@@ append\nx\n");
    assert_eq!(output.exit, 2);
    assert!(output.error.contains("'@@ create' makes a new one"));
}

#[test]
fn counts() {
    check(
        A,
        "k k k k k\n",
        "@@ replace 5\nk\n@@ with\nj\n",
        "j j j j j\n",
    );
    check(
        A,
        "k k k\n",
        "@@ replace all\nk\n@@ with\nkk\n",
        "kk kk kk\n",
    );
    refuse(
        A,
        "k\nk\nk\n",
        "@@ replace 5\nk\n@@ with\nj\n",
        3,
        "expected 5 matches, found 3: lines 1, 2, 3",
    );
    refuse(
        A,
        "k k\n",
        "@@ replace\nk\n@@ with\nj\n",
        3,
        "expected 1 match, found 2: line 1;",
    );
    // Overlapping places count when only one is expected.
    refuse(A, "aaa\n", "@@ replace\naa\n@@ with\nb\n", 3, "found 2");
    refuse(A, "b\n", "@@ replace all\na\n@@ with\nb\n", 1, "not found");
}

#[test]
fn the_mark_in_the_content() {
    refuse(A, "a\n", "@@ append\n@@ -1,2 +1,2 @@\n", 2, "--mark");
    check(
        A,
        "a\n",
        "@@ append\n@@count = 1\n  @@ indented\n@@@ x\n",
        "a\n@@count = 1\n  @@ indented\n@@@ x\n",
    );
    let workspace = Workspace::with(&[(A, b"a\n")]);
    let input = "%% append\n@@ replace\nx\n@@ with\n@@ -1,2 +1,2 @@\n";
    let output = workspace.run(&["apply", A, "--mark", "%%"], input);
    assert_eq!(output.exit, 0, "{}", output.text());
    let after = "a\n@@ replace\nx\n@@ with\n@@ -1,2 +1,2 @@\n";
    assert_eq!(workspace.text(A), after);
}

#[test]
fn files_have_to_be_declared() {
    let files: [(&str, &[u8]); 2] = [(A, b"a x\n"), ("b.txt", b"a a\n")];
    let input = "@@ file b.txt\n@@ replace\na x\n@@ with\nb\n";
    let workspace = Workspace::with(&files);
    let output = workspace.apply(&[A], input);
    assert_eq!(output.exit, 2);
    assert!(
        output
            .error
            .contains("b.txt: is not among the files of the command line")
    );
    let output = workspace.apply(&[A, "b.txt"], "@@ replace\na\n@@ with\nb\n");
    assert_eq!(output.exit, 2);
    assert!(output.error.contains("which file is it for?"));

    let input = "@@ file *\n@@ replace 3\na\n@@ with\nz\n@@ file ./b.txt\n@@ append\nend\n";
    let output = workspace.apply(&[A, "b.txt"], input);
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(workspace.text(A), "z x\n");
    assert_eq!(workspace.text("b.txt"), "z z\nend\n");
    // The same file named twice is one.
    let output = workspace.apply(&[A, "./a.txt"], "@@ append\nq\n");
    assert_eq!((output.exit, workspace.text(A).as_str()), (0, "z x\nq\n"));
}

#[test]
fn overlaps_are_refused_and_neighbours_are_not() {
    refuse(
        A,
        "abc\n",
        "@@ replace\nab\n@@ with\n1\n@@ replace\nbc\n@@ with\n2\n",
        2,
        "edit 2 (input line 5) replace: a.txt: changes the same text as edit 1, at line 1",
    );
    refuse(
        A,
        "a\nb\nc\n",
        "@@ delete\na\nb\n@@ after\na\n@@ insert\nx\n",
        2,
        "changes the same text as edit 1",
    );
    check(
        A,
        "abcd\n",
        "@@ replace\nab\n@@ with\n1\n@@ replace\ncd\n@@ with\n2\n",
        "12\n",
    );
}

#[test]
fn nothing_is_written_if_one_edit_fails_and_all_problems_are_listed() {
    let files: [(&str, &[u8]); 2] = [(A, b"a\n"), ("b.txt", b"b b\n")];
    let workspace = Workspace::with(&files);
    let input = "@@ file a.txt\n@@ replace\na\n@@ with\n1\n@@ replace\nzzzz\n@@ with\n1\n@@ file b.txt\n@@ replace\nb\n@@ with\n2\n";
    let output = workspace.apply(&[A, "b.txt"], input);
    assert_eq!(output.exit, 3);
    let lines: Vec<&str> = output.error.lines().collect();
    assert_eq!(lines[0], "nothing written, exit 3");
    assert!(lines[1].starts_with("edit 2 (input line 6) replace: a.txt: not found"));
    assert!(lines[2].starts_with("edit 3 (input line 11) replace: b.txt: expected 1 match"));
    assert!(lines[3].starts_with("all 3 edits are kept; correct only edits 2 and 3"));
    assert_eq!(workspace.text(A), "a\n");
    assert_eq!(workspace.text("b.txt"), "b b\n");
}

#[test]
fn text_that_is_there_already() {
    refuse(
        A,
        "new content here\n",
        "@@ replace\nold content\n@@ with\nnew content here\n",
        1,
        "the new text is at line 1 already",
    );
    let workspace = Workspace::with(&[(A, b"a\n")]);
    let output = workspace.apply(&[A], "@@ replace\na\n@@ with\na\n");
    assert_eq!(output.exit, 0);
    assert!(output.out.contains("the same as the old") && output.out.contains("unchanged"));
}

#[test]
fn regular_expressions() {
    check(
        A,
        "log(\"a\", x)\nlog(\"b\", y)\n",
        "@@ regex all\nlog\\((\"\\w\"), (\\w)\\)\n@@ with\nlog($2, ${1}_$1a, $$1, ${name}, $x)\n",
        "log(x, \"a\"_\"a\"a, $1, ${name}, $x)\nlog(y, \"b\"_\"b\"a, $1, ${name}, $x)\n",
    );
    // `^` and `$` are the ends of lines, and a pattern can span lines.
    check(A, "a\nb\nc\n", "@@ regex\n^b$\n@@ with\nB\n", "a\nB\nc\n");
    check(A, "a\nb\nc\n", "@@ regex\na\nb\n@@ with\nx\n", "x\nc\n");
    check(
        A,
        "a {\n 1\n}\nb\n",
        "@@ regex\n(?s)a \\{.*\\}\n@@ with\n",
        "b\n",
    );
    check(A, "x1\ny\nx2\n", "@@ regex all\n^x\\d\n@@ with\n", "y\n");
    // Whatever the pattern takes, the end of the file stays as it was.
    check(A, "a\nb", "@@ regex\nb\\n\n@@ with\nc\n", "a\nc");
    check(A, "a\n\n\n", "@@ regex\n\\n+\\z\n@@ with\n", "a\n");
    refuse(
        A,
        "ab\n",
        "@@ regex\na(b)\n@@ with\n$2\n",
        2,
        "only 1 group",
    );
    refuse(A, "ab\n", "@@ regex\na(b)\n@@ with\n\\1\n", 2, "write $1");
    refuse(
        A,
        "ab\n",
        "@@ regex all\nx*\n@@ with\n-\n",
        2,
        "can match nothing",
    );
    refuse(A, "ab\n", "@@ regex\na(\n@@ with\n-\n", 2, "unclosed group");
    refuse(
        A,
        "ab\n",
        "@@ regex\nx\\|b\\+\n@@ with\n-\n",
        1,
        "written for grep",
    );
}

const SOURCE: &str = "impl A {\n    fn run(&self) {\n        if x {\n        }\n        old();\n    }\n    fn b() {\n        old();\n    }\n}\n\nfn b() {\n    1\n}\n";

#[test]
fn blocks() {
    check(
        "a.rs",
        SOURCE,
        "@@ block\n    fn run(&self) {\n@@ to\n    }\n@@ with\n    fn run(&self) {}\n",
        &SOURCE.replace(
            "run(&self) {\n        if x {\n        }\n        old();\n    }",
            "run(&self) {}",
        ),
    );
    check(
        "a.rs",
        SOURCE,
        "@@ block in run\n        if x {\n@@ to\n        }\n@@ with\n",
        &SOURCE.replace("        if x {\n        }\n", ""),
    );
    refuse(
        "a.rs",
        SOURCE,
        "@@ block\nfn run(\n@@ to\n    }\n@@ with\nx\n",
        1,
        "line 2 is, with its indentation:     fn run(&self) {",
    );
    refuse(
        "a.rs",
        SOURCE,
        "@@ block\n        old();\n@@ to\n    }\n@@ with\nx\n",
        3,
        "there 2 times: lines 5, 8",
    );
    refuse(
        "a.rs",
        SOURCE,
        "@@ block\n    fn run(&self) {\n@@ to\n    ]\n@@ with\nx\n",
        1,
        "the last lines were not found below line 2",
    );
    let workspace = Workspace::with(&[("a.rs", SOURCE.as_bytes())]);
    let input = "@@ block\n    fn run(&self) {\n@@ to\n    }\n@@ with\n    x\n";
    let output = workspace.apply(&["a.rs"], input);
    assert!(
        output.out.contains("edit 1 replaced lines 2-6 of a.rs"),
        "{}",
        output.out
    );
}

#[test]
fn scopes() {
    let changed = SOURCE.replace("b() {\n        old();", "b() {\n        new();");
    for scope in ["A::b", "A.b", "7-9", "8", "b@8"] {
        let input = format!("@@ replace in {scope}\nold();\n@@ with\nnew();\n");
        check("a.rs", SOURCE, &input, &changed);
    }
    for (scope, exit, message) in [
        (
            "b",
            3,
            "'b' is the name of 2 symbols: A::b@7 (lines 7-9), b@12 (lines 12-14). Take one, as in 'in b@7'",
        ),
        ("runn", 1, "has no function or type 'runn'; similar: A::run"),
        ("b@3", 1, "no 'b' holds line 3"),
        ("40-50", 2, "has 14 lines, so there are no lines 40-50"),
        ("run", 0, ""),
    ] {
        let input = format!("@@ replace in {scope}\nold();\n@@ with\nnew();\n");
        if exit > 0 {
            refuse("a.rs", SOURCE, &input, exit, message);
        }
    }
    refuse(
        "a.rs",
        SOURCE,
        "@@ replace in b@12\nif x {\n@@ with\ny\n",
        1,
        "not found in 'b@12', but it is at line 3",
    );
    refuse(
        A,
        "x\n",
        "@@ delete in f\nx\n",
        2,
        "cannot find 'f' in '.txt' files; give lines",
    );
    // The end of a scope is the end of a line for a pattern.
    check(
        A,
        "a\na\na\n",
        "@@ regex all in 1-2\na$\n@@ with\nb\n",
        "b\nb\na\n",
    );
}

#[test]
fn line_numbers_are_checked() {
    check(
        "a.rs",
        SOURCE,
        "@@ lines 7-9\n    fn b() {\n@@ to\n    }\n@@ with\n    fn c() {}\n",
        &SOURCE.replace("    fn b() {\n        old();\n    }\n", "    fn c() {}\n"),
    );
    check(A, "a\nb\nc\n", "@@ lines 2\nb\n@@ with\n", "a\nc\n");
    refuse(
        "a.rs",
        SOURCE,
        "@@ lines 6-8\n    fn b() {\n        old();\n    }\n@@ with\n    x\n",
        1,
        "lines 6-8 are other text; what you gave starts at line 7",
    );
    refuse(
        A,
        "a\nb\n",
        "@@ lines 2\nc\n@@ with\nd\n",
        1,
        "line 2 is other text",
    );
    refuse(
        A,
        "a\nb\n",
        "@@ lines 1-2\na\n@@ with\nd\n",
        1,
        "are 2 lines, but you gave 1 line",
    );
    refuse(A, "a\nb\n", "@@ lines 3\na\n@@ with\nd\n", 2, "has 2 lines");
}

const JSON: &str = "{\n  // c\n  \"name\" : \"x\",\n  \"deps\": {\n    \"a\": \"1\",\n    \"c\": [1, 2],\n  },\n  \"n\": 1.0,\n  \"e\": {},\n}\n";

#[test]
fn json() {
    check(
        "t.json",
        JSON,
        "@@ json text /name\ny \"z\"\n@@ json set /deps/b\n{\n  \"k\": 1\n}\n@@ json add /deps/c\n3\n@@ json delete /n\n@@ json set /e/z\ntrue\n@@ json set /e/y\nnull\n",
        "{\n  // c\n  \"name\" : \"y \\\"z\\\"\",\n  \"deps\": {\n    \"a\": \"1\",\n    \"b\": {\n      \"k\": 1\n    },\n    \"c\": [1, 2, 3],\n  },\n  \"e\": {\n    \"z\" : true,\n    \"y\" : null\n  },\n}\n",
    );
    for (input, exit, message) in [
        ("json set /q/r\n1", 1, "no key 'q' in the top level"),
        ("json set /depz/r\n1", 1, "similar: deps"),
        (
            "json set /name/r\n1",
            1,
            "'/name' is a string, so there is no 'r'",
        ),
        (
            "json delete /deps/c/5",
            1,
            "'/deps/c' is an array of 2 values, so there is no '5'",
        ),
        (
            "json add /deps\n1",
            2,
            "is an object, and 'json add' is for arrays",
        ),
        (
            "json text /deps\n1",
            2,
            "to put other JSON there, use 'json set'",
        ),
        (
            "json set /name\nhello",
            2,
            "for a plain string, use 'json text'",
        ),
        ("json set name\n1", 2, "a path starts with '/'"),
        (
            "json set /deps/x\n1\n@@ json set /deps/x\n2",
            2,
            "edit 1 changes '/deps/x' as well",
        ),
        (
            "json delete /deps\n@@ json set /deps/a\n2",
            2,
            "changes the same text as edit 1",
        ),
    ] {
        refuse("t.json", JSON, &format!("@@ {input}\n"), exit, message);
    }
    refuse(
        "t.json",
        "{\"a\" 1}",
        "@@ json delete /a\n",
        2,
        "is no valid JSON: no ':'",
    );
    refuse(
        "t.json",
        "{\"a\":1,\"a\":2}",
        "@@ json delete /a\n",
        3,
        "more than once",
    );
    refuse(
        "t.json",
        "{\"a\":1}",
        "@@ json set /a\n[1,]\n",
        2,
        "comments or trailing commas",
    );
}

const CATALOG: &str = "{\n  \"sourceLanguage\" : \"en\",\n  \"strings\" : {\n    \"Hello/%@\" : {\n      \"localizations\" : {\n        \"ja\" : {\n          \"stringUnit\" : {\n            \"state\" : \"needs_review\",\n            \"value\" : \"x\"\n          }\n        }\n      }\n    },\n    \"Quit\" : {\n\n    }\n  },\n  \"version\" : \"1.0\"\n}";

#[test]
fn xcstrings() {
    let unit = |language: &str, value: &str| {
        format!(
            "        \"{language}\" : {{\n          \"stringUnit\" : {{\n            \"state\" : \"translated\",\n            \"value\" : \"{value}\"\n          }}\n        }}"
        )
    };
    let after = CATALOG
        .replace("needs_review", "translated")
        .replace("\"x\"", "\"こんにちは \\\"%@\\\"\"")
        .replace(
            "\"Quit\" : {\n\n    }",
            &format!(
                "\"Quit\" : {{\n      \"localizations\" : {{\n{},\n{}\n      }}\n    }},\n    \"Save\" : {{\n      \"localizations\" : {{\n{}\n      }}\n    }}",
                unit("zh-Hans", "退出"),
                unit("ja", "終了"),
                unit("ja", "保存")
            ),
        );
    check(
        "L.xcstrings",
        CATALOG,
        "@@ xcstrings ja Hello/%@\nこんにちは \"%@\"\n@@ xcstrings zh-Hans Quit\n退出\n@@ xcstrings ja Quit\n終了\n@@ xcstrings ja Save\n保存\n",
        &after,
    );
    let plural = CATALOG.replace("\"stringUnit\"", "\"variations\"");
    refuse(
        "L.xcstrings",
        &plural,
        "@@ xcstrings ja Hello/%@\nx\n",
        2,
        "'/strings/Hello~1%@/localizations/ja/variations'",
    );
    refuse(
        "L.xcstrings",
        "{}",
        "@@ xcstrings ja a\nx\n",
        2,
        "no string catalog",
    );
}

const XML: &str = "<?xml version=\"1.0\"?>\n<!-- <string name=\"a\"> -->\n<resources>\n    <string name=\"a\">A &amp; B</string>\n    <string\n        name=\"b\" >B<b>x</b></string>\n    <item name=\"z\"/>\n</resources>\n";

#[test]
fn xml() {
    check(
        "s.xml",
        XML,
        "@@ xml text /resources/string[@name=\"a\"]\nC < D & E\n@@ xml delete string[@name=\"b\"]\n@@ xml add /resources\n<string name=\"n\">N</string>\n@@ xml add /resources\n    <a>\n      <b/>\n    </a>\n@@ xml text item/@name\nq\"r\n",
        "<?xml version=\"1.0\"?>\n<!-- <string name=\"a\"> -->\n<resources>\n    <string name=\"a\">C &lt; D &amp; E</string>\n    <item name=\"q&quot;r\"/>\n    <string name=\"n\">N</string>\n    <a>\n      <b/>\n    </a>\n</resources>\n",
    );
    check(
        "s.xml",
        XML,
        "@@ xml text item\nx\n@@ xml set string[2]\n<string name=\"c\">\n    <i/>\n</string>\n@@ xml set item/@new\n1\n",
        &XML.replace("<item name=\"z\"/>", "<item name=\"z\" new=\"1\">x</item>")
            .replace(
                "<string\n        name=\"b\" >B<b>x</b></string>",
                "<string name=\"c\">\n        <i/>\n    </string>",
            ),
    );
    check(
        "s.xml",
        "<a>\n  <b/>\n</a>\n",
        "@@ xml add b\n<c/>\n",
        "<a>\n  <b>\n    <c/>\n  </b>\n</a>\n",
    );
    check(
        "s.xml",
        "<a><b/></a>\n",
        "@@ xml add a\n<c/>\n",
        "<a><b/><c/></a>\n",
    );
    check(
        "s.xml",
        "<a><b x=\"1\" y='2'/></a>\n",
        "@@ xml delete b/@x\n",
        "<a><b y='2'/></a>\n",
    );
    for (input, exit, message) in [
        ("xml text string\nx", 3, "is there 2 times: lines 4, 5"),
        ("xml text /resources\nx", 2, "has other elements in it"),
        ("xml text nothing\nx", 1, "'xml add' makes a new element"),
        ("xml set item\nx", 2, "has to be one <item>...</item>"),
        ("xml add /resources\n<x>", 2, "<x> of line 1 is not closed"),
        ("xml delete item/@x", 1, "has no 'x'"),
        ("xml text item[\nx", 2, "in the path"),
    ] {
        refuse("s.xml", XML, &format!("@@ {input}\n"), exit, message);
    }
    refuse(
        "s.xml",
        "<a><b></a>",
        "@@ xml delete b\n",
        2,
        "is no well-formed XML",
    );
}

/// New elements take the place of the last ones.
#[test]
fn xml_is_added_where_the_last_element_goes() {
    let xml = "<r>\n  <s n=\"a\">1</s>\n  <s n=\"b\">2</s>\n</r>\n";
    let add = "@@ xml add /r\n<s n=\"c\">3</s>\n";
    let delete = |name: &str| format!("@@ xml delete /r/s[@n=\"{name}\"]\n");
    let after = "<r>\n  <s n=\"a\">1</s>\n  <s n=\"c\">3</s>\n</r>\n";
    for input in [
        format!("{add}{}", delete("b")),
        format!("{}{add}", delete("b")),
        // The same with text.
        format!("{add}@@ delete\n  <s n=\"b\">2</s>\n"),
        format!("@@ regex\n *<s n=\"b\">.*\\n\n@@ with\n{add}"),
    ] {
        check("a.xml", xml, &input, after);
        let (xml, after) = (xml.replace('\n', "\r\n"), after.replace('\n', "\r\n"));
        check("a.xml", &xml, &input, &after);
    }
    let all = format!("{}{add}{}{add}", delete("a"), delete("b"));
    check(
        "a.xml",
        xml,
        &all,
        "<r>\n  <s n=\"c\">3</s>\n  <s n=\"c\">3</s>\n</r>\n",
    );
    check(
        "a.xml",
        "<r><s n=\"a\"/><s n=\"b\"/></r>\n",
        &all,
        "<r><s n=\"c\">3</s><s n=\"c\">3</s></r>\n",
    );
    for change in [
        "@@ xml set /r/s[2]\n<s n=\"b\">9</s>\n",
        "@@ xml text /r/s[2]\n9\n",
    ] {
        let after = xml.replace("2</s>\n", "9</s>\n  <s n=\"c\">3</s>\n");
        check("a.xml", xml, &format!("{change}{add}"), &after);
        check("a.xml", xml, &format!("{add}{change}"), &after);
    }
}

#[test]
fn xml_in_a_deleted_element_is_a_conflict() {
    let xml = "<r>\n  <a/>\n  <p>\n    <s/>\n  </p>\n</r>\n";
    for (add, delete) in [
        ("xml add /r/p", "xml delete /r/p"),
        ("xml add /r/p/s", "xml delete /r/p/s"),
        ("xml add /r/p/s", "xml delete /r/p"),
        ("xml add /r/a", "xml delete /r/a"),
        ("xml add /r/p", "xml set /r/p\n<p/>"),
        ("xml add /r", "delete\n    <s/>\n  </p>\n</r>"),
    ] {
        let (add, delete) = (format!("@@ {add}\n<n/>\n"), format!("@@ {delete}\n"));
        for input in [format!("{add}{delete}"), format!("{delete}{add}")] {
            refuse("a.xml", xml, &input, 2, "changes the same text as edit 1");
        }
    }
    // Several at once, with one that goes into the element before them.
    check(
        "a.xml",
        xml,
        "@@ xml add /r\n<n/>\n@@ xml delete /r/p\n@@ xml add /r/a\n<m/>\n",
        "<r>\n  <a>\n    <m/>\n  </a>\n  <n/>\n</r>\n",
    );
}

#[test]
fn android_apostrophes_get_a_warning() {
    let name = "res/values/strings.xml";
    for (text, warns) in [("Tom's", true), ("Tom\\'s", false), ("\"Tom's\"", false)] {
        let workspace = Workspace::with(&[(name, XML.as_bytes())]);
        let input = format!("@@ xml text string[@name='a']\n{text}\n");
        let output = workspace.apply(&[name], input);
        assert_eq!(output.exit, 0, "{}", output.text());
        assert_eq!(output.out.contains("warning: "), warns, "{}", output.out);
    }
}

const MARKDOWN: &str = "# T\n\nintro\n\n## A\n\nold\n\n```sh\n# not a heading\n```\n\n### Sub\n\ns\n\n## B\n\nb\n\n## B\n\nc\n";

#[test]
fn sections() {
    check(
        "r.md",
        MARKDOWN,
        "@@ section ## A\n## A2\n\nnew\n",
        "# T\n\nintro\n\n## A2\n\nnew\n\n## B\n\nb\n\n## B\n\nc\n",
    );
    // An empty line at the end of the new text is one too many.
    check(
        "r.md",
        MARKDOWN,
        "@@ section ### Sub\n### Sub\nx\n\n@@ section in 21 ## B\n",
        &MARKDOWN
            .replace("### Sub\n\ns\n", "### Sub\nx\n")
            .replace("## B\n\nc\n", ""),
    );
    for (input, exit, message) in [
        ("section ## A\nnew", 2, "has to start with its heading"),
        ("section ## A\n# A\nnew", 2, "has to start with its heading"),
        (
            "section ## Z\n## Z",
            1,
            "no heading '## Z'; there are: A | B | B",
        ),
        ("section # Sub\n# Sub", 1, "it has another level: ###"),
        (
            "section ## B\n## B",
            3,
            "2 headings '## B': lines 17, 21. Take one, as in 'section in 17 ## B'",
        ),
        ("section in 3 ## B\n## B", 1, "it is at 17, 21"),
    ] {
        refuse("r.md", MARKDOWN, &format!("@@ {input}\n"), exit, message);
    }
}

#[test]
fn hints_for_text_that_is_not_found() {
    for (before, old, message) in [
        (
            "x\nlet s = \"你好，世界\";\n",
            "let s = \"你好,世界\";",
            "the file has '，' U+FF0C, the input has ','",
        ),
        (
            "a\n\tfoo();\n\tbar();\nb\n",
            "foo();\n        bar();",
            "(indentation)",
        ),
        (
            "cp \"$HOME/x\" /tmp/y\n",
            "cp \"/root/x\" /tmp/y",
            "if the heredoc was not quoted",
        ),
        ("foo();\n", "  12 | foo();", "leave out the line numbers"),
        ("foo\n", "something else", "nor anything close to it"),
    ] {
        let input = format!("@@ replace\n{old}\n@@ with\n1\n");
        refuse(A, before, &input, 1, message);
    }
    let workspace = Workspace::with(&[(A, b"a\n"), ("b.txt", b"x\nwanted\n")]);
    let output = workspace.apply(&[A, "b.txt"], "@@ file a.txt\n@@ delete\nwanted\n");
    assert!(
        output.error.contains("but it is in b.txt at line 2"),
        "{}",
        output.error
    );
}

#[test]
fn replace_on_the_command_line() {
    let workspace = Workspace::with(&[
        (A, b"k(1) k(2)\n"),
        ("b.txt", b"-k\n"),
        ("spaces.txt", b"a b\n   \nc \n"),
    ]);
    let run = |args: &[&str]| workspace.run(args, "").exit;
    assert_eq!(run(&["replace", "k", "j", A]), 3);
    assert_eq!(run(&["replace", "--count", "3", "k", "j", A, "b.txt"]), 0);
    assert_eq!(workspace.text(A), "j(1) j(2)\n");
    assert_eq!(run(&["replace", "-E", r"j\((\d)\)", "$1", A, "--all"]), 0);
    assert_eq!(workspace.text(A), "1 2\n");
    assert_eq!(run(&["replace", "--", "-j", "-l", "b.txt"]), 0);
    assert_eq!(workspace.text("b.txt"), "-l\n");
    // Without it, if all else is clear.
    assert_eq!(run(&["replace", "-l", "- j", "b.txt"]), 0);
    assert_eq!(run(&["replace", "- j", "--all", "-j k", "b.txt"]), 0);
    assert_eq!(run(&["replace", "--al", "-j", "-l", "b.txt"]), 2);
    assert_eq!(run(&["replace", "-j k", "-l", "--file", "b.txt"]), 0);
    // Only spaces.
    assert_eq!(run(&["replace", "--all", " ", "", "spaces.txt"]), 0);
    assert_eq!(workspace.text("spaces.txt"), "ab\n\nc\n");
    assert_eq!(run(&["replace", " 2", "", A]), 0);
    assert_eq!(workspace.text(A), "1\n");
    assert_eq!(run(&["replace", "", "x", A]), 2);
}

/// The cases that a review of the first version has found.
#[test]
fn an_empty_line_at_the_end_of_a_file_without_a_line_break() {
    check(A, "a\nb", "@@ append\nc\n\n", "a\nb\nc\n");
    check(A, "a\nb", "@@ append\n\n", "a\nb\n");
    check(A, "a\nb", "@@ replace\nb\n@@ with\nx\n\n", "a\nx\n");
    check(A, "a\n\nb", "@@ delete\nb\n", "a\n");
    let workspace = Workspace::with(&[(A, b"a\nb")]);
    let output = workspace.run(&["apply", A, "--json"], "@@ append\nc\n\n");
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(output.json()["data"]["added"], 1);
}

#[test]
fn a_pattern_takes_no_more_than_it_matches() {
    check(A, "foo\n\nbar\n", "@@ regex\n^foo\\n\n@@ with\n", "\nbar\n");
    check(
        A,
        "def a():  \n    x\n    \ndef b():\n",
        "@@ regex all\n[ \\t]+$\n@@ with\n",
        "def a():\n    x\n\ndef b():\n",
    );
    check(A, "a\nx1\nb\n", "@@ regex\nx\\d\n@@ with\n", "a\nb\n");
    // It sees nothing below the lines that it is for.
    check(
        A,
        "a: 1\n\nb: 1\n\n\nc: 1\n",
        "@@ regex all in 1-3\n: 1\\s*\\n\n@@ with\n: 2\n\n",
        "a: 2\nb: 2\n\n\nc: 1\n",
    );
    check(
        A,
        "x foo\n\n\ny\n",
        "@@ regex in 1\nfoo\\s*\n@@ with\nbar\n",
        "x bar\n\ny\n",
    );
}

#[test]
fn json_comments_stay_when_nothing_else_does() {
    check(
        "a.jsonc",
        "{\n  \"a\": {\n    // keep me\n  },\n  \"l\": [\n    // todo\n  ]\n}\n",
        "@@ json set /a/x\n1\n@@ json add /l\n2\n",
        "{\n  \"a\": {\n    // keep me\n    \"x\": 1\n  },\n  \"l\": [\n    // todo\n    2\n  ]\n}\n",
    );
    let both = "{\n  // header\n\n  // about a\n  \"a\": 1, // one\n  \"b\": 2\n  // footer\n}\n";
    check(
        "a.jsonc",
        both,
        "@@ json delete /a\n@@ json delete /b\n",
        "{\n  // header\n  // footer\n}\n",
    );
    check(
        "a.jsonc",
        both,
        "@@ json delete /a\n",
        "{\n  // header\n  \"b\": 2\n  // footer\n}\n",
    );
    check(
        "a.jsonc",
        both,
        "@@ json delete /a\n@@ json delete /b\n@@ json set /c\n3\n",
        "{\n  // header\n  \"c\": 3\n  // footer\n}\n",
    );
}

#[test]
fn xml_that_would_be_malformed_is_refused() {
    let xml = "<r>\n    <s>A</s>\n    <e></e>\n</r>\n";
    for (input, message) in [
        ("@@ xml set /r/s\n<s>A & B</s>\n", "written &amp;"),
        ("@@ xml add /r\n<t a=1/>\n", "name=\"value\""),
        ("@@ xml add /r\n<t a=\"1\" a=\"2\"/>\n", "'a' twice"),
        ("@@ xml add /r\n<t a=\"1\"b=\"2\"/>\n", "name=\"value\""),
        ("@@ xml add /r\n<t>&bogus</t>\n", "written &amp;"),
        ("@@ xml add /r\ntext\n", "adds an element"),
        ("@@ xml text /r/@\nv\n", "no name of an attribute"),
        ("@@ xml text /r/@a b\nv\n", "no name of an attribute"),
        ("@@ xml delete /r\n", "outermost"),
        ("@@ xml text /r/s\na\u{1}b\n", "U+0001"),
        (
            "@@ xml text /r/@k\n1\n@@ xml text /r/@k\n2\n",
            "changes the same as edit 1",
        ),
        (
            "@@ xml text /r/e\n1\n@@ xml text /r/e\n2\n",
            "changes the same as edit 1",
        ),
    ] {
        refuse("a.xml", xml, input, 2, message);
    }
    check(
        "a.xml",
        xml,
        "@@ xml set /r/s\n<s a='x \"y\"' b = \"&#xA9;\">A &amp; B &nbsp;</s>\n",
        "<r>\n    <s a='x \"y\"' b = \"&#xA9;\">A &amp; B &nbsp;</s>\n    <e></e>\n</r>\n",
    );
    refuse(
        "a.xml",
        "<r>\n<p>t<!-- c --></p>\n</r>\n",
        "@@ xml text /r/p\nx\n",
        2,
        "would be lost",
    );
    // A quote in a comment is none.
    check(
        "a.xml",
        "<!DOCTYPE r [ <!-- don't --> <!ENTITY a \"b>\"> ]>\n<r>x</r>\n",
        "@@ xml text /r\ny\n",
        "<!DOCTYPE r [ <!-- don't --> <!ENTITY a \"b>\"> ]>\n<r>y</r>\n",
    );
}

#[test]
fn xml_text_of_several_lines_keeps_its_spaces() {
    check(
        "a.xml",
        "<r>\n    <a/>\n</r>\n",
        "@@ xml add /r\n<b>line 1\nline 2</b>\n@@ xml add /r\n<c>\n  <d\n    e=\"x\n y\"/>\n</c>\n",
        "<r>\n    <a/>\n    <b>line 1\nline 2</b>\n    <c>\n      <d\n        e=\"x\n y\"/>\n    </c>\n</r>\n",
    );
    check(
        "a.xml",
        "<r>\n    <b>x</b>\n</r>\n",
        "@@ xml set /r/b\n<b>\n  <i>1\n2</i>\n</b>\n",
        "<r>\n    <b>\n      <i>1\n2</i>\n    </b>\n</r>\n",
    );
}

#[test]
fn a_new_file_is_created_once() {
    let workspace = Workspace::new();
    let output = workspace.apply(&[A], "@@ create\na\n@@ create\nb\n");
    assert_eq!(output.exit, 2, "{}", output.text());
    assert!(output.error.contains("as edit 1"), "{}", output.error);
    assert!(workspace.files().is_empty());
}

#[test]
fn a_catalogue_needs_a_language() {
    for input in ["@@ xcstrings Hello, %@\nx\n", "@@ xcstrings  Hello\nx\n"] {
        refuse("L.xcstrings", CATALOG, input, 2, "no language code");
    }
}

#[test]
fn the_next_heading_stays_one() {
    let markdown = "# A\n\n```\nx\n```\nB\n===\n\nb\n";
    check(
        "a.md",
        markdown,
        "@@ section # A\n# A\n\ntext\n",
        "# A\n\ntext\n\nB\n===\n\nb\n",
    );
    refuse(
        "a.md",
        markdown,
        "@@ section # A\n# A\n\n```\ntext\n",
        2,
        "code block left open",
    );
}
