//! `@@ move`: functions and types that go to another place.

mod common;

use common::{Output, Workspace};

/// Moves within one file, and returns what is in it then.
#[track_caller]
fn within(name: &str, text: &str, input: &str) -> String {
    let workspace = Workspace::with(&[(name, text.as_bytes())]);
    let output = workspace.apply(&[name], input);
    assert_eq!(output.exit, 0, "{input}: {}", output.text());
    workspace.text(name)
}

/// Moves from one file to another. Without a second one, that is new.
#[track_caller]
fn between(
    (from, old): (&str, &str),
    (to, other): (&str, Option<&str>),
    input: &str,
) -> (String, String, Output) {
    let workspace = Workspace::with(&[(from, old.as_bytes())]);
    if let Some(other) = other {
        workspace.put(to, other);
    }
    let output = workspace.apply(&[from, to], input);
    assert_eq!(output.exit, 0, "{input}: {}", output.text());
    (workspace.text(from), workspace.text(to), output)
}

#[track_caller]
fn refused(files: &[(&str, &str)], input: &str, exit: i32, part: &str) {
    let content: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, text)| (*name, text.as_bytes()))
        .collect();
    let workspace = Workspace::with(&content);
    let before = workspace.files();
    let names: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
    let output = workspace.apply(&names, input);
    assert_eq!(output.exit, exit, "{input}: {}", output.text());
    assert!(output.error.contains(part), "{input}: {}", output.error);
    assert_eq!(workspace.files(), before);
}

const THREE: &str = "fn a() {\n    1;\n}\n\nfn b() {\n    2;\n}\n\nfn c() {\n    3;\n}\n";

#[test]
fn within_a_file() {
    let (a, b, c) = (
        "fn a() {\n    1;\n}\n",
        "fn b() {\n    2;\n}\n",
        "fn c() {\n    3;\n}\n",
    );
    let all = |parts: [&str; 3]| parts.join("\n");
    for (input, expected) in [
        ("@@ move a after c", all([b, c, a])),
        ("@@ move a to a.rs", all([b, c, a])),
        ("@@ move a after b", all([b, a, c])),
        ("@@ move c before a", all([c, a, b])),
        ("@@ move c before b", all([a, c, b])),
        ("@@ move b before a", all([b, a, c])),
        // In the order of the edits where several go to one place.
        ("@@ move a after c\n@@ move b after c", all([c, a, b])),
        ("@@ move c before a\n@@ move b before a", all([c, b, a])),
        ("@@ move a after b\n@@ move c before a", all([c, b, a])),
        // Nothing changes.
        ("@@ move b after a", all([a, b, c])),
        ("@@ move b before c", all([a, b, c])),
        ("@@ move c after b", all([a, b, c])),
        ("@@ move a before b", all([a, b, c])),
    ] {
        assert_eq!(within("a.rs", THREE, input), expected, "{input}");
    }
    let text = THREE.replace('\n', "\r\n");
    let expected = all([b, c, a]).replace('\n', "\r\n");
    assert_eq!(within("a.rs", &text, "@@ move a after c"), expected);
    // Without a line break at the end.
    let text = THREE.trim_end();
    let expected = all([b, c, a]);
    assert_eq!(
        within("a.rs", text, "@@ move a after c"),
        expected.trim_end()
    );
}

#[test]
fn what_belongs_to_it_comes_along() {
    for (name, text, input, expected) in [
        (
            "a.rs",
            "fn a() {}\n\n// Plain.\n/// Doc.\n#[inline]\n#[must_use]\npub fn b() {}\n\nfn c() {}\n",
            "@@ move b after c",
            "fn a() {}\n\nfn c() {}\n\n// Plain.\n/// Doc.\n#[inline]\n#[must_use]\npub fn b() {}\n",
        ),
        (
            "a.py",
            "import x\n\n\n# About a.\n@x.y(\n    1,\n)\ndef a():\n    pass\n\n\ndef b():\n    pass\n",
            "@@ move a after b",
            "import x\n\n\ndef b():\n    pass\n\n\n# About a.\n@x.y(\n    1,\n)\ndef a():\n    pass\n",
        ),
        (
            "A.java",
            "class A {\n    /** Doc. */\n    @Override\n    public void a() {\n    }\n\n    void b() {\n    }\n}\n",
            "@@ move a after b",
            "class A {\n    void b() {\n    }\n\n    /** Doc. */\n    @Override\n    public void a() {\n    }\n}\n",
        ),
        (
            "a.ts",
            "// Adds.\nexport function a(x: string): void;\nexport function a(x: number): void;\nexport function a(x: any) {\n}\n\nfunction b() {\n}\n",
            "@@ move a after b",
            "function b() {\n}\n\n// Adds.\nexport function a(x: string): void;\nexport function a(x: number): void;\nexport function a(x: any) {\n}\n",
        ),
        // A comment of its own, or one behind code, stays.
        (
            "a.js",
            "const x = 1; // One.\nfunction a() {\n}\n\n// Part two.\n\nfunction b() {\n}\n\nfunction c() {\n}\n",
            "@@ move a after c\n@@ move b after c",
            "const x = 1; // One.\n\n// Part two.\n\nfunction c() {\n}\n\nfunction a() {\n}\n\nfunction b() {\n}\n",
        ),
    ] {
        assert_eq!(within(name, text, input), expected, "{name} {input}");
    }
}

#[test]
fn a_type_takes_its_parts_along() {
    let text = "struct A;\n\nimpl A {\n    fn a() {}\n}\n\nstruct B;\n\n/// Shows.\nimpl fmt::Display for A {\n    fn fmt(&self) {}\n}\n\nimpl From<A> for B {\n    fn from(a: A) -> B {}\n}\n";
    let (old, new, output) = between(
        ("a.rs", text),
        ("b.rs", Some("//! B.\n")),
        "@@ move A to b.rs",
    );
    assert_eq!(
        old,
        "struct B;\n\nimpl From<A> for B {\n    fn from(a: A) -> B {}\n}\n"
    );
    assert_eq!(
        new,
        "//! B.\n\nstruct A;\n\nimpl A {\n    fn a() {}\n}\n\n/// Shows.\nimpl fmt::Display for A {\n    fn fmt(&self) {}\n}\n"
    );
    let summary = "edit 1: moved A with impl A, impl fmt::Display for A from a.rs lines 1-5, 9-12 to b.rs lines 3-12\n";
    assert!(output.out.contains(summary), "{}", output.out);
    // With a line, only that one.
    let (old, _, _) = between(("a.rs", text), ("b.rs", None), "@@ move A@1 to b.rs");
    assert!(old.starts_with("impl A {\n"), "{old}");

    let text = "package a\n\n// R reads.\ntype R struct{}\n\n// Open opens.\nfunc (r *R) Open() {}\n\nfunc New() *R { return nil }\n";
    let (old, new, _) = between(
        ("a/a.go", text),
        ("a/b.go", Some("package a\n")),
        "@@ move R to a/b.go",
    );
    assert_eq!(old, "package a\n\nfunc New() *R { return nil }\n");
    assert_eq!(
        new,
        "package a\n\n// R reads.\ntype R struct{}\n\n// Open opens.\nfunc (r *R) Open() {}\n"
    );
}

#[test]
fn members_get_the_indentation_of_their_new_type() {
    let text = "class A:\n    def a(self):\n        \"\"\"Doc.\n\n        More.\n        \"\"\"\n        x = \"\"\"\nkept\n    as it is\"\"\"\n        return x\n\n    def b(self):\n        pass\n\n\nclass B:\n    class C:\n        def c(self):\n            pass\n";
    assert_eq!(
        within("a.py", text, "@@ move A.a after B.C.c"),
        "class A:\n    def b(self):\n        pass\n\n\nclass B:\n    class C:\n        def c(self):\n            pass\n\n        def a(self):\n            \"\"\"Doc.\n\n            More.\n            \"\"\"\n            x = \"\"\"\nkept\n    as it is\"\"\"\n            return x\n"
    );
    // Out of the type.
    assert_eq!(
        within("a.py", text, "@@ move b before A"),
        text.replace("\n    def b(self):\n        pass\n", "")
            .replacen("class A", "def b(self):\n    pass\n\n\nclass A", 1)
    );
    // From spaces to tabs.
    let (_, new, _) = between(
        (
            "a.js",
            "class A {\n  a() {\n    if (1) {\n      x(`\n    y`);\n    }\n  }\n}\n",
        ),
        ("b.js", Some("class B {\n\tb() {\n\t\treturn;\n\t}\n}\n")),
        "@@ move a to b.js into B",
    );
    assert_eq!(
        new,
        "class B {\n\tb() {\n\t\treturn;\n\t}\n\n\ta() {\n\t\tif (1) {\n\t\t\tx(`\n    y`);\n\t\t}\n\t}\n}\n"
    );
}

#[test]
fn into_a_type() {
    for (name, text, input, expected) in [
        (
            "a.rs",
            "struct A;\nstruct B;\n\nimpl A {\n    fn a() {}\n}\n\nimpl B {}\n",
            "@@ move a into B",
            "struct A;\nstruct B;\n\nimpl A {\n}\n\nimpl B {\n    fn a() {}\n}\n",
        ),
        (
            "a.rs",
            "fn a() {\n    1;\n}\n\nfn b() {\n    2;\n}\n\nmod m {\n}\n",
            "@@ move a into m\n@@ move b into m",
            "mod m {\n    fn a() {\n        1;\n    }\n\n    fn b() {\n        2;\n    }\n}\n",
        ),
        (
            "a.ts",
            "class A {\n  a() {\n  }\n  b() {\n  }\n}\nclass B {}\n",
            "@@ move a into B\n@@ move b into B",
            "class A {\n}\nclass B {\n  a() {\n  }\n\n  b() {\n  }\n}\n",
        ),
        (
            "a.py",
            "class A:\n    x = 1\n\n    def a(self):\n        pass\n\n\nclass B:\n    y = 1\n\n\nclass C:\n    pass\n",
            "@@ move a into B",
            "class A:\n    x = 1\n\n\nclass B:\n    y = 1\n\n    def a(self):\n        pass\n\n\nclass C:\n    pass\n",
        ),
        (
            "a.rb",
            "class A\n  def a\n    1\n  end\nend\n\nclass B\n  def b\n  end\nend\n",
            "@@ move a into B",
            "class A\nend\n\nclass B\n  def b\n  end\n\n  def a\n    1\n  end\nend\n",
        ),
    ] {
        assert_eq!(within(name, text, input), expected, "{name} {input}");
    }
}

#[test]
fn the_end_of_a_file_is_above_what_has_to_stay_last() {
    for (from, to, old, expected) in [
        (
            "a.rs",
            "b.rs",
            "fn b() {}\n\n#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n",
            "fn b() {}\n\nfn a() {\n}\n\n#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n",
        ),
        (
            "a.py",
            "b.py",
            "def b():\n    pass\n\n\n# Runs.\nif __name__ == \"__main__\":\n    b()\nelse:\n    c()\n",
            "def b():\n    pass\n\n\ndef a():\n    pass\n\n\n# Runs.\nif __name__ == \"__main__\":\n    b()\nelse:\n    c()\n",
        ),
        (
            "a.js",
            "b.js",
            "function b() {\n}\n\nmodule.exports = {\n  b,\n};\n",
            "function b() {\n}\n\nfunction a() {\n}\n\nmodule.exports = {\n  b,\n};\n",
        ),
        (
            "a.h",
            "b.h",
            "#ifndef B_H\n#define B_H\n\nvoid b(void) {\n}\n\n#endif\n",
            "#ifndef B_H\n#define B_H\n\nvoid b(void) {\n}\n\nvoid a(void) {\n}\n\n#endif\n",
        ),
        // This is not the last thing.
        (
            "a.py",
            "b.py",
            "if __name__ == \"__main__\":\n    b()\n\nx = 1\n",
            "if __name__ == \"__main__\":\n    b()\n\nx = 1\n\n\ndef a():\n    pass\n",
        ),
    ] {
        let code = match from {
            "a.rs" => "fn a() {\n}\n",
            "a.py" => "def a():\n    pass\n",
            "a.js" => "function a() {\n}\n",
            _ => "void a(void) {\n}\n",
        };
        let (rest, new, _) = between((from, code), (to, Some(old)), &format!("@@ move a to {to}"));
        assert_eq!((rest.as_str(), new.as_str()), ("", expected), "{to}");
    }
}

#[test]
fn a_member_goes_to_the_same_type_in_the_other_file() {
    let (_, new, _) = between(
        ("a.rs", "impl A {\n    fn a() {}\n    fn b() {}\n}\n"),
        ("b.rs", Some("impl A {\n    fn c() {}\n}\n\nfn d() {}\n")),
        "@@ move A::b to b.rs",
    );
    assert_eq!(
        new,
        "impl A {\n    fn c() {}\n    fn b() {}\n}\n\nfn d() {}\n"
    );
    let test = "mod tests {\n    fn a() {}\n}\n";
    let (old, new, _) = between(
        ("a.rs", test),
        ("b.rs", Some("mod tests {}\n")),
        "@@ move tests::a to b.rs",
    );
    assert_eq!((old.as_str(), new.as_str()), ("mod tests {\n}\n", test));
}

#[test]
fn to_a_new_file() {
    let (old, new, output) = between(("a.rs", THREE), ("src/b.rs", None), "@@ move b to src/b.rs");
    assert_eq!(old, "fn a() {\n    1;\n}\n\nfn c() {\n    3;\n}\n");
    assert_eq!(new, "fn b() {\n    2;\n}\n");
    assert!(
        output.out.contains("src/b.rs | new file, +3"),
        "{}",
        output.out
    );
    // Its first lines can be given along with the move, in any order.
    let (_, new, _) = between(
        ("a.py", "def a():\n    pass\n"),
        ("b.py", None),
        "@@ file a.py\n@@ move a to b.py\n@@ file b.py\n@@ create\n\"\"\"B.\"\"\"\nimport x\n",
    );
    assert_eq!(new, "\"\"\"B.\"\"\"\nimport x\n\n\ndef a():\n    pass\n");
}

#[test]
fn constants_of_one_line_stay_together() {
    let (old, new, _) = between(
        (
            "a.py",
            "import re\n\nA = 1\nB = 2\nC = 3\n\n\ndef a():\n    pass\n",
        ),
        ("b.py", Some("X = 1\nY = 2\n\n\ndef b():\n    pass\n")),
        "@@ move B to b.py after X\n@@ move C to b.py after Y",
    );
    assert_eq!(old, "import re\n\nA = 1\n\n\ndef a():\n    pass\n");
    assert_eq!(new, "X = 1\nB = 2\nY = 2\nC = 3\n\n\ndef b():\n    pass\n");
}

#[test]
fn edits_of_the_code_go_along_with_it() {
    let (old, new, output) = between(
        ("a.rs", THREE),
        ("b.rs", Some("fn x() {}\n")),
        "@@ file a.rs\n@@ replace in b\nfn b\n@@ with\npub fn b\n@@ move b to b.rs\n@@ after\n    2;\n@@ insert\n    4;\n@@ replace\n3;\n@@ with\n5;\n@@ before\nfn b() {\n@@ insert\n/// B.\n",
    );
    assert_eq!(old, "fn a() {\n    1;\n}\n\nfn c() {\n    5;\n}\n");
    assert_eq!(
        new,
        "fn x() {}\n\n/// B.\npub fn b() {\n    2;\n    4;\n}\n"
    );
    assert!(output.out.starts_with("applied 5 edits in 2 files"));
    // All of the code can be another one.
    let (_, new, _) = between(
        ("a.rs", THREE),
        ("b.rs", None),
        "@@ file a.rs\n@@ move b to b.rs\n@@ symbol b\npub fn b() {\n    6;\n}\n",
    );
    assert_eq!(new, "pub fn b() {\n    6;\n}\n");
}

#[test]
fn the_json_output_says_where_everything_is() {
    let workspace = Workspace::with(&[
        ("a.rs", THREE.as_bytes()),
        ("b.rs", b"use x::Y;\n\nfn x() {}\n"),
    ]);
    let output = workspace.run(
        &["apply", "a.rs", "b.rs", "--json"],
        "@@ file a.rs\n@@ move b to b.rs\n@@ replace\n2;\n@@ with\na();\n@@ delete\n3;\n",
    );
    let json = output.json();
    let edits = &json["data"]["edits"];
    let hit = &edits[0]["hits"][0];
    assert_eq!(
        [
            &hit["start"],
            &hit["end"],
            &hit["new_start"],
            &hit["new_end"]
        ],
        [5, 7, 5, 7]
    );
    assert_eq!(
        (&hit["path"], &hit["new_path"]),
        (&"a.rs".into(), &"b.rs".into())
    );
    let hit = &edits[1]["hits"][0];
    assert_eq!(
        [&hit["start"], &hit["new_start"], &hit["new_end"]],
        [6, 6, 6]
    );
    assert_eq!(hit["new_path"], "b.rs");
    assert!(edits[2]["hits"][0].get("new_path").is_none());
    assert!(edits[2].get("moved").is_none());
    let moved = &edits[0]["moved"];
    assert_eq!(moved["parts"][0]["start"], 5);
    assert_eq!(moved["left_behind"][0], "a");
}

#[test]
fn mistakes_are_refused() {
    let a = ("a.rs", THREE);
    for (input, exit, part) in [
        ("@@ move d after c", 1, "has no function or type 'd'"),
        ("@@ move a after d", 1, "has no function or type 'd'"),
        ("@@ move a to c.rs", 2, "c.rs: is not among the files"),
        ("@@ move a after a", 2, "'a' cannot go after itself"),
        (
            "@@ move a after b\n@@ move a after c",
            2,
            "edit 1 moves 'a' already",
        ),
        (
            "@@ move a into b",
            2,
            "'b' is a function, and 'into' is for types",
        ),
        (
            "@@ move a after b\n@@ delete\nfn a() {\n    1;\n}",
            2,
            "edit 2 deletes 'a'",
        ),
        (
            "@@ move a after b\n@@ delete\n}\n\nfn b() {",
            2,
            "changes the same text",
        ),
    ] {
        refused(&[a], input, exit, part);
    }
    let class = "class A {\n  a() {\n  }\n}\nclass B {\n  b() {\n  }\n}\n";
    for (input, exit, part) in [
        ("@@ move A after A::a", 2, "'A' cannot go into itself"),
        (
            "@@ move A into B\n@@ move A::a after b",
            2,
            "are one in the other",
        ),
        (
            "@@ move A into B\n@@ move B::b into A",
            2,
            "use two commands",
        ),
    ] {
        refused(&[("a.js", class)], input, exit, part);
    }
    let b = ("b.rs", "fn b() {}\n\nfn d() {}\n");
    for (input, exit, part) in [
        (
            "@@ file a.rs\n@@ move b to b.rs",
            2,
            "b.rs: has 'b' already, at line 1",
        ),
        (
            "@@ file b.rs\n@@ move c after d",
            1,
            "a.rs has it: put '@@ file a.rs' before the move",
        ),
        (
            "@@ file a.rs\n@@ move a to b.rs\n@@ move c to b.rs after a",
            1,
            "edit 1 only brings it there. Leave out 'after a'",
        ),
        ("@@ move b after d", 2, "which file is it for?"),
    ] {
        refused(&[a, b], input, exit, part);
    }
    refused(
        &[a, ("b.py", "x = 1\n")],
        "@@ file a.rs\n@@ move a to b.py",
        2,
        "b.py: is python, and the code to move is rust",
    );
    refused(
        &[("a.txt", "a\n")],
        "@@ move a after b",
        2,
        "cannot find 'a' in '.txt' files",
    );
}

#[test]
fn code_that_is_no_whole_lines_is_refused() {
    for (name, text, input, part) in [
        (
            "a.js",
            "x; function a() {\n}\nfunction b() {}\n",
            "@@ move a after b",
            "shares its first line with 'x;'",
        ),
        (
            "a.rs",
            "fn a() {} fn b() {}\nfn c() {}\n",
            "@@ move a after c",
            "shares a line with 'b'",
        ),
        (
            "a.go",
            "package a\n\ntype (\n\tA struct{}\n\tB struct{}\n)\n\nfunc c() {}\n",
            "@@ move A after c",
            "is in a group in parentheses",
        ),
        (
            "a.rs",
            "impl A { fn a() {} }\nfn c() {}\n",
            "@@ move c after a",
            "shares a line with what is around it",
        ),
        (
            "a.rs",
            "struct A;\nfn c() {}\n",
            "@@ move c into A",
            "has no 'impl A' block",
        ),
        (
            "a.go",
            "package a\n\ntype A struct{}\n\nfunc c() {}\n",
            "@@ move c into A",
            "stand beside their type in Go",
        ),
        (
            "A.java",
            "class A {\n    void a() {}\n}\n",
            "@@ move a after A",
            "has to be in a type",
        ),
        (
            "a.py",
            "class A: x = 1\ndef a(): pass\n",
            "@@ move a into A",
            "cannot tell where new lines would go",
        ),
    ] {
        let files = [(name, text)];
        let workspace = Workspace::with(&[(name, text.as_bytes())]);
        let output = workspace.apply(&[name], input);
        assert_ne!(output.exit, 0, "{name} {input}: {}", output.text());
        refused(&files, input, output.exit, part);
    }
    // Where a member belongs in another file is for the agent to say.
    refused(
        &[
            ("a.rs", "impl A {\n    fn a() {}\n}\n"),
            ("b.rs", "fn b() {}\n"),
        ],
        "@@ file a.rs\n@@ move a to b.rs",
        2,
        "has no 'impl A', which 'a' is a part of",
    );
}

#[test]
fn a_name_that_is_there_already_can_be_right() {
    // The other one is gone, or it is another overload.
    let (_, new, _) = between(
        ("a.rs", THREE),
        ("b.rs", Some("use x;\n\nfn b() {}\n")),
        "@@ file a.rs\n@@ move b to b.rs\n@@ file b.rs\n@@ delete\n\nfn b() {}\n",
    );
    assert_eq!(new, "use x;\n\nfn b() {\n    2;\n}\n");
    let (_, new, _) = between(
        ("A.java", "class A {\n    void a(int x) {}\n}\n"),
        ("B.java", Some("class B {\n    void a() {}\n}\n")),
        "@@ file A.java\n@@ move a to B.java into B",
    );
    assert_eq!(
        new,
        "class B {\n    void a() {}\n\n    void a(int x) {}\n}\n"
    );
    refused(
        &[
            ("A.java", "class A {\n    void a() { x(); }\n}\n"),
            ("B.java", "class B {\n    void a() {}\n}\n"),
        ],
        "@@ file A.java\n@@ move a to B.java into B",
        2,
        "has 'B::a' already",
    );
}

#[test]
fn what_is_left_to_do_is_said() {
    let (_, _, output) = between(
        (
            "src/a.rs",
            "use std::fmt::{self, Write};\nuse x::Y;\n\nconst MAX: u32 = 1;\n\nfn a(y: Y) -> fmt::Result {\n    MAX;\n}\n\nfn b() {\n    a();\n}\n",
        ),
        ("src/b.rs", Some("fn c() {}\n")),
        "@@ move a to src/b.rs",
    );
    let notes: Vec<&str> = output
        .out
        .lines()
        .filter_map(|line| line.strip_prefix("check: "))
        .collect();
    assert_eq!(
        notes,
        [
            "src/b.rs has no import for fmt; src/a.rs has: use std::fmt::{self, Write};",
            "src/b.rs has no import for Y; src/a.rs has: use x::Y;",
            "src/b.rs uses MAX, still in src/a.rs",
            "src/a.rs uses a at line 7, without an import",
            "a is private in src/b.rs, and src/a.rs uses it",
            "src/a.rs does not use fmt any more: use std::fmt::{self, Write};",
            "src/a.rs does not use Y any more: use x::Y;",
        ]
    );
    // Nothing is said if the same command has done it all.
    let (_, _, output) = between(
        (
            "a.py",
            "import re\nfrom x import y\n\nA = 1\n\n\ndef a():\n    return re.x(y, A)\n\n\ndef b():\n    return a(), y\n",
        ),
        ("b.py", None),
        "@@ file b.py\n@@ create\nimport re\nfrom x import y\nfrom a import A\n@@ file a.py\n@@ move a to b.py\n@@ replace\nimport re\n@@ with\nfrom b import a\n",
    );
    assert!(!output.out.contains("check:"), "{}", output.out);
    // Files of one package see each other.
    let (_, _, output) = between(
        (
            "p/a.go",
            "package p\n\nimport \"fmt\"\n\nfunc a() { fmt.Print(b()) }\n\nfunc b() { a() }\n",
        ),
        ("p/b.go", Some("package p\n")),
        "@@ move a to p/b.go",
    );
    let notes = output.out.matches("check:").count();
    assert_eq!(notes, 2, "{}", output.out);
    assert!(output.out.contains("p/b.go has no import for fmt"));
    // A method of another type now.
    let text = "class A {\n  a() {}\n  b() { this.a(); }\n}\nclass B {\n}\n";
    let workspace = Workspace::with(&[("a.js", text.as_bytes())]);
    let output = workspace.apply(&["a.js"], "@@ move a into B");
    let note = "check: a.js has the name a at line 2, perhaps a call of the old method\n";
    assert!(output.out.contains(note), "{}", output.out);
    // Below what uses it.
    let text = "static int a(void) {\n}\n\nint b(void) {\n    return a();\n}\n";
    let workspace = Workspace::with(&[("a.c", text.as_bytes())]);
    let output = workspace.apply(&["a.c"], "@@ move a after b");
    assert!(
        output
            .out
            .contains("a is used at line 2, above its new place")
    );
}

#[test]
fn python_needs_a_body() {
    let text = "class A:\n    def a(self):\n        pass\n\n\nclass B:\n    x = 1\n";
    let workspace = Workspace::with(&[("a.py", text.as_bytes())]);
    let output = workspace.apply(&["a.py"], "@@ move a into B");
    assert_eq!(output.exit, 0);
    assert!(
        output
            .out
            .contains("nothing is left in the class at line 1 of a.py")
    );
}

#[test]
fn undo_puts_both_files_back() {
    let workspace = Workspace::with(&[
        ("a.rs", THREE.replace('\n', "\r\n").as_bytes()),
        ("b.rs", b"fn x() {}"),
    ]);
    let before = workspace.files();
    let output = workspace.apply(
        &["a.rs", "b.rs", "c.rs"],
        "@@ file a.rs\n@@ move a to b.rs\n@@ move c to c.rs",
    );
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(workspace.text("b.rs"), "fn x() {}\n\nfn a() {\n    1;\n}");
    let id = workspace.undo_id(&output);
    let one = workspace.run(&["undo", &id, "a.rs"], "");
    assert_eq!(one.exit, 2);
    let output = workspace.run(&["undo", &id, "a.rs", "b.rs", "c.rs"], "");
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(workspace.files(), before);
}

#[test]
fn a_move_can_be_corrected() {
    let workspace = Workspace::with(&[("a.rs", THREE.as_bytes()), ("b.rs", b"fn x() {}\n")]);
    let output = workspace.apply(
        &["a.rs"],
        "@@ move b to b.rs after y\n@@ replace\n1;\n@@ with\n9;\n",
    );
    assert_eq!(output.exit, 2);
    // The file was missing on the command line, which the hint puts right.
    let args = workspace.retry_args(&output);
    assert_eq!(args[2..], ["a.rs", "b.rs"]);
    let output = workspace.run(&args, "");
    assert_eq!(output.exit, 1);
    let hint = "@@ edit 1\n@@ move b to b.rs after y\nAED\n";
    assert!(output.error.ends_with(hint), "{}", output.error);
    let output = workspace.run(&args, "@@ move b to b.rs after x");
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(workspace.text("b.rs"), "fn x() {}\n\nfn b() {\n    2;\n}\n");
    assert!(workspace.text("a.rs").contains("9;"));
}

#[test]
fn protected_files_are_no_goal() {
    let workspace = Workspace::with(&[("a.rs", THREE.as_bytes()), (".env", b"A=secret\n")]);
    let before = workspace.files();
    for input in ["@@ move a to .env", "@@ move a to ../b.rs"] {
        let output = workspace.apply(&["a.rs"], input);
        assert_eq!(output.exit, 2, "{}", output.text());
        assert!(!output.text().contains("secret"));
        // Nothing is kept of it.
        assert!(!output.text().contains("aed retry"), "{}", output.text());
    }
    let output = workspace.apply(&["a.rs", ".env"], "@@ file a.rs\n@@ move a to .env");
    assert_eq!(output.exit, 2);
    assert_eq!(workspace.files(), before);
}

/// Moves functions of this program to random places. No line may be lost or
/// changed, and the code has to stay valid.
#[test]
fn real_code_keeps_all_of_its_lines() {
    use aed::document::{Document, spliced};
    use aed::plan::{Source, plan};
    use ard::syntax::{Kind, Symbol, parse_text};

    let lines = |text: &str| -> Vec<String> {
        let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
        let mut lines: Vec<String> = lines.map(str::to_owned).collect();
        lines.sort();
        lines
    };
    let mut state = 7_u64;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % below as u64).unwrap()
    };
    let mut count = 0;
    for name in [
        "src/change.rs",
        "src/head.rs",
        "src/problem.rs",
        "src/undo.rs",
    ] {
        let text = std::fs::read_to_string(name).unwrap().replace("\r\n", "\n");
        let parsed = parse_text(name.as_ref(), &text).unwrap();
        let symbols = parsed.symbols.iter();
        let symbols: Vec<&Symbol> = symbols.filter(|one| one.kind != Kind::Block).collect();
        for _ in 0..20 {
            let (a, b) = (random(symbols.len()), random(symbols.len()));
            let place = ["after", "before"][random(2)];
            let (a, b) = (symbols[a], symbols[b]);
            let input = format!("@@ move {}@{} {place} {}@{}", a.name, a.end, b.name, b.end);
            let edits = aed::script::parse(&input, "@@").edits;
            let document = Document::new(text.clone().into_bytes(), None).unwrap();
            let source = Source::new(name.to_owned(), Some(document));
            // Such as a type into one of its own functions.
            let Ok(plan) = plan(&[source], &edits) else {
                continue;
            };
            let new = spliced(&text, &plan.patches[0]);
            assert_eq!(lines(&new), lines(&text), "{name}: {input}");
            let parsed = parse_text(name.as_ref(), &new).unwrap();
            assert!(!parsed.has_errors(), "{name}: {input}");
            count += 1;
        }
    }
    assert!(count > 50, "{count}");
}

#[test]
fn what_only_looks_alike_is_not_said() {
    let (_, _, output) = between(
        (
            "a.rs",
            "fn size(a: &str) -> usize {\n    a.len()\n}\n\nfn b(a: &A) {\n    let size = c::size(a);\n    d(size, a.size);\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n    use x::Y;\n}\n",
        ),
        ("b.rs", None),
        "@@ file a.rs\n@@ move size to b.rs\n",
    );
    assert!(!output.text().contains("check:"), "{}", output.text());

    // A call is one all the same, and the import of the tests is only theirs.
    let (_, _, output) = between(
        (
            "a.rs",
            "use x::Y;\n\nfn size(a: Y) -> usize {\n    a.len()\n}\n\nfn b(size: usize) {\n    size;\n}\n\nfn c() {\n    size(1);\n}\n",
        ),
        (
            "b.rs",
            Some("fn d() {}\n\n#[cfg(test)]\nmod tests {\n    use x::Y;\n}\n"),
        ),
        "@@ file a.rs\n@@ move size to b.rs\n",
    );
    let text = output.text();
    assert!(text.contains("uses size at line 8,"), "{text}");
    assert!(text.contains("use x::Y;"), "{text}");
}
