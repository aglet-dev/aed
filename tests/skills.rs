//! The help is a set of Agent Skills: their form, and whether what they say
//! can be done.

mod common;

use std::collections::BTreeSet;

use aed::script::{KEYWORDS, PARTS};
use common::Workspace;

const COMMANDS: [&str; 5] = ["apply", "diff", "replace", "retry", "undo"];

fn printed(args: &[&str]) -> String {
    let output = Workspace::new().run(args, "");
    assert_eq!(output.error, "", "{args:?}");
    assert_eq!(output.exit, 0, "{args:?}");
    output.out
}

/// Every skill, with the name that it has to have.
fn skills() -> Vec<(String, String)> {
    let of_command = |command| (format!("aed-{command}"), printed(&["skills", command]));
    let mut skills = vec![("aed".to_owned(), printed(&["--help"]))];
    skills.extend(COMMANDS.map(of_command));
    skills
}

#[test]
fn every_skill_has_the_form_of_the_specification() {
    for (name, skill) in skills() {
        // Two plain values, which mean the same to every YAML parser.
        let rest = skill.strip_prefix("---\nname: ").unwrap();
        let (found, rest) = rest.split_once("\ndescription: ").unwrap();
        let (description, body) = rest.split_once("\n---\n\n# ").unwrap();
        assert_eq!(found, name);
        for part in ["\n", ": ", " #"] {
            assert!(!description.contains(part), "{name}: {part:?}");
        }
        assert!(description.starts_with(|first: char| first.is_ascii_uppercase()));
        assert!(description.ends_with('.'), "{name}");
        assert!(description.chars().count() <= 1024, "{name}");
        // What it does, and when to use it.
        assert!(description.contains("Use it "), "{name}");

        assert!(body.starts_with(&name.replace('-', " ")), "{name}");
        assert!(!skill.contains('\r') && !skill.contains("{{"), "{name}");
        assert!(skill.ends_with('\n') && !skill.ends_with("\n\n"), "{name}");
        // An agent should see it whole at once.
        assert!(skill.chars().count() < 8000, "{name}");
    }
}

#[test]
fn the_skill_of_the_program_is_short_and_leads_to_the_others() {
    let skill = printed(&["--help"]);
    assert!(skill.chars().count() < 4500, "{}", skill.chars().count());
    for part in [
        "\naed apply src/a.rs src/b.rs <<'AED'\n",
        "\n@@ replace\n",
        "\n@@ move parse_header to ",
        "`aed skills apply`",
        "`aed skills COMMAND`",
        "Exit codes: 0",
        "\n## With the other two, if they are installed\n",
        " @lib/src/a.rs ",
        "`--max-chars N`",
    ] {
        assert!(skill.contains(part), "{part}");
    }
    for command in COMMANDS {
        assert!(skill.contains(&format!("\naed {command} ")), "{command}");
    }
}

#[test]
fn all_ways_to_ask_for_help_print_the_same() {
    let whole = printed(&["--help"]);
    for args in [
        &["-h"][..],
        &["help"],
        &["skills"],
        &["skills", "aed"],
        &["skills", "skills"],
        &["skills", "--help"],
        &["--root", "apply", "--help"],
    ] {
        assert_eq!(printed(args), whole, "{args:?}");
    }
    for command in COMMANDS {
        let skill = printed(&["skills", command]);
        assert_ne!(skill, whole);
        for args in [[command, "--help"], [command, "-h"], ["help", command]] {
            assert_eq!(printed(&args), skill, "{args:?}");
        }
    }
    let none: [&str; 0] = [];
    let output = Workspace::new().run(&none, "");
    assert_eq!((output.exit, output.error), (2, whole));
}

#[test]
fn a_skill_can_be_had_as_json() {
    let output = Workspace::new().run(&["skills", "retry", "--json"], "");
    let json = output.json();
    assert_eq!(json["command"], "skills");
    assert_eq!(json["ok"], true);
    assert_eq!(json["data"]["topic"], "retry");
    assert_eq!(json["data"]["text"], printed(&["skills", "retry"]));
}

#[test]
fn an_unknown_command_has_no_skill() {
    for (name, expected) in [
        (
            "aply",
            "no command is called 'aply'; did you mean 'aed skills apply'?",
        ),
        (
            "main.rs",
            "there are skills for apply, diff, replace, retry, undo",
        ),
    ] {
        let output = Workspace::new().run(&["skills", name], "");
        assert_eq!(output.exit, 2);
        assert!(output.error.contains(expected), "{}", output.error);
        let output = Workspace::new().run(&["skills", name, "--json"], "");
        let message = &output.json()["error"]["message"];
        assert!(message.as_str().unwrap().contains(expected), "{message}");
    }
}

/// Options that a text names in backticks, such as `--mark`.
fn named_options(text: &str) -> BTreeSet<&str> {
    let code = text.split('`').skip(1).step_by(2);
    let words = code.flat_map(str::split_whitespace);
    words
        .filter(|word| word.starts_with('-') && !word.trim_start_matches('-').is_empty())
        .collect()
}

#[test]
fn every_option_is_listed_and_no_other_is_named() {
    for command in COMMANDS {
        let skill = printed(&["skills", command]);
        let blocks: Vec<&str> = skill.split("```").collect();
        let prose = blocks.into_iter().step_by(2).collect::<String>();
        let (prose, options) = prose.split_once("## Arguments and options").unwrap();
        let options = named_options(options);
        assert!(options.contains("--json"), "{command}");
        let unknown: Vec<_> = named_options(prose).difference(&options).copied().collect();
        assert_eq!(unknown, [""; 0], "{command}");
    }
    let replace = printed(&["skills", "replace"]);
    for line in [
        "\nUsage: `aed replace [OPTIONS] OLD NEW FILE...`\n",
        "\n- `OLD`: Text to replace\n",
        "\n- `--count N`: ",
        "\n- `-E`, `--regex`: ",
    ] {
        assert!(replace.contains(line), "{line}");
    }
}

/// Words after `@@ ` in a text, wherever they are.
fn directives(text: &str) -> BTreeSet<&str> {
    let ends = |c: char| c.is_whitespace() || c == '`';
    let words = text.split("@@ ").skip(1);
    words
        .map(|rest| rest.split(ends).next().unwrap())
        .filter(|word| word.chars().all(|c| c.is_ascii_lowercase()) && !word.is_empty())
        .collect()
}

#[test]
fn every_edit_is_explained_and_no_other_is_named() {
    let known: BTreeSet<&str> = KEYWORDS
        .into_iter()
        .chain(PARTS)
        .chain(["file", "edit", "drop"])
        .collect();
    for (name, skill) in skills() {
        let unknown: Vec<_> = directives(&skill).difference(&known).copied().collect();
        assert_eq!(unknown, [""; 0], "{name}");
    }
    let apply = printed(&["skills", "apply"]);
    let named = directives(&apply);
    for keyword in KEYWORDS.into_iter().chain(PARTS).chain(["file"]) {
        assert!(named.contains(keyword), "{keyword}");
    }
}

/// The commands of a skill, each with its input.
fn examples(skill: &str) -> Vec<(Vec<String>, String)> {
    let mut found = Vec::new();
    for block in skill.split("```sh\n").skip(1) {
        let mut lines = block.split("```").next().unwrap().lines();
        while let Some(line) = lines.next() {
            let line = line.split_once("  #").map_or(line, |(code, _)| code);
            let (command, has_input) = match line.split_once(" <<'AED'") {
                Some((command, _)) => (command, true),
                None => (line, false),
            };
            // The overview has only the first lines.
            if has_input && !lines.clone().any(|line| line == "AED") {
                continue;
            }
            let input = lines
                .by_ref()
                .take_while(|line| has_input && *line != "AED");
            let input: String = match has_input {
                true => input.map(|line| format!("{line}\n")).collect(),
                false => String::new(),
            };
            // Quotes hold spaces together.
            let mut words = vec![String::new()];
            for (index, part) in command.split('\'').enumerate() {
                if index % 2 == 1 {
                    words.last_mut().unwrap().push_str(part);
                    continue;
                }
                let mut parts = part.split(' ');
                words.last_mut().unwrap().push_str(parts.next().unwrap());
                words.extend(parts.map(str::to_owned));
            }
            words.retain(|word| !word.is_empty());
            found.push((words, input));
        }
    }
    found
}

/// Files that have everything the examples speak of.
fn project() -> Workspace {
    let a = "use std::io;\n\nfn parse_header() {\n    step(1);\n    step(2);\n}\n\nimpl Reader {\n    fn open() {\n        let limit = 200;\n    }\n}\n\nfn old_name() {\n    a.b(a.b);\n}\n";
    let b = "use std::io;\n\nimpl Reader {\n    fn open() {}\n\n    fn close() {}\n}\n\nfn b() {\n    old_name();\n}\n";
    Workspace::with(&[
        ("src/a.rs", a.as_bytes()),
        ("src/b.rs", b.as_bytes()),
        // A path that starts with a name can be a usual one, too.
        ("@lib/src/a.rs", b"old\n"),
    ])
}

#[test]
fn every_example_works() {
    let mut count = 0;
    for (name, skill) in skills() {
        for (words, input) in examples(&skill) {
            let shown = words.join(" ");
            assert_eq!(words[0], "aed", "{name}: {shown}");
            let workspace = project();
            let id = match words[1].as_str() {
                "retry" => {
                    let output = workspace.apply(
                        &["src/a.rs", "src/b.rs"],
                        "@@ file src/b.rs\n@@ append\n// End.\n@@ file src/a.rs\n@@ replace\nwrong\n@@ with\nright\n",
                    );
                    workspace.put(
                        "src/a.rs",
                        workspace.text("src/a.rs") + "the right old text\n",
                    );
                    workspace.retry_args(&output)[1].clone()
                }
                "undo" => {
                    let output = workspace
                        .apply(&["src/a.rs", "src/b.rs"], "@@ file *\n@@ append\n// End.\n");
                    workspace.undo_id(&output)
                }
                _ => String::new(),
            };
            let words = words[1..].iter();
            let args: Vec<&str> = words
                .map(|word| if word == "ID" { &id } else { word.as_str() })
                .collect();
            let output = workspace.run(&args, &input);
            assert_eq!(output.exit, 0, "{name}: {shown}: {}", output.text());
            assert!(!output.out.contains("warning"), "{name}: {}", output.out);
            count += 1;
        }
    }
    assert!(count >= 10, "{count}");
}

#[test]
fn a_command_to_create_files_says_what_to_use() {
    let workspace = Workspace::with(&[("old.rs", b"a\n")]);
    let before = workspace.files();
    let output = workspace.run(&["create", "src/new.rs"], "fn a() {}\n");
    assert_eq!(output.exit, 2);
    assert_eq!(
        output.error,
        "nothing written, exit 2\nthere is no 'aed create': 'aed apply' makes new files as well\naed apply src/new.rs <<'AED'\n@@ create\ncontent of the new file\nAED\n"
    );
    let output = workspace.run(&["--root", ".", "create", "--json"], "");
    let json = output.json();
    let message = json["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("\naed apply FILE <<'AED'\n@@ create\n"),
        "{message}"
    );
    let output = workspace.run(&["create", "a.rs", "old.rs"], "");
    for part in [
        "; old.rs is there already, so change it with other edits\n",
        "\naed apply a.rs old.rs <<'AED'\n",
        "\n@@ file a.rs\n@@ create\n",
    ] {
        assert!(output.error.contains(part), "{part}: {}", output.error);
    }
    assert_eq!(workspace.files(), before);
    // What it says works.
    let input = "@@ create\nfn a() {}\n";
    assert_eq!(workspace.apply(&["src/new.rs"], input).exit, 0);
    assert_eq!(workspace.text("src/new.rs"), "fn a() {}\n");
}
