//! What reaches the program through the heredocs of the common shells.

mod common;

use std::process::Command;

use common::Workspace;

/// Everything that a shell could be tempted to change.
const HARD: &str = "a\\b \\\\ \\n \\\nEOF\n$HOME ${x} $(date) `date` $((1+1))\n'single' \"double\" !! !x ~ * ? [a]\n\ttab  two  spaces  \n漢字 é 🦀 ，\n%s %d %% \\t\n#include <x> && || ; & |\n\nlast";

fn shells() -> Vec<String> {
    if cfg!(windows) {
        // `bash` alone can be the one of WSL.
        return vec![r"C:\Program Files\Git\bin\bash.exe".to_owned()];
    }
    let shells = ["bash", "zsh", "dash"].into_iter();
    let shells = shells.filter(|shell| {
        // dash knows no `--version`, and fails, but it is there.
        common::has_program(shell)
    });
    shells.map(str::to_owned).collect()
}

#[test]
fn text_in_a_quoted_heredoc_arrives_unchanged() {
    let shells = shells();
    assert!(!shells.is_empty());
    for shell in shells {
        let workspace = Workspace::with(&[("a.txt", b"old\nend\n")]);
        let program = common::AED.replace('\\', "/");
        let script = format!(
            "'{program}' apply a.txt b.txt <<'AED'\n@@ file a.txt\n@@ replace\nold\n@@ with\n{HARD}\n@@ file b.txt\n@@ create\n{HARD}\nAED\n"
        );
        // From a file, and as another program would pass it.
        workspace.put("script", &script);
        let mut ways = vec![vec!["script"]];
        // The programs of Git Bash read `\\\\` in an argument as `\\`. So what
        // they get is another script.
        if cfg!(unix) {
            ways.push(vec!["-c", &script]);
        }
        for args in ways {
            workspace.put("a.txt", "old\nend\n");
            let _ = std::fs::remove_file(workspace.path("b.txt"));
            let mut command = Command::new(&shell);
            command.args(&args).current_dir(workspace.root());
            let output = common::run(&mut command, b"");
            assert_eq!(output.exit, 0, "{shell}: {}", output.text());
            assert_eq!(workspace.text("a.txt"), format!("{HARD}\nend\n"), "{shell}");
            assert_eq!(workspace.text("b.txt"), format!("{HARD}\n"), "{shell}");
        }
    }
}

#[test]
fn text_in_single_quotes_arrives_unchanged() {
    for shell in shells() {
        let workspace = Workspace::with(&[("a.txt", b"x \"$a\" \\n `b` !y\n")]);
        let program = common::AED.replace('\\', "/");
        let script =
            format!("'{program}' replace '\"$a\" \\n `b` !y' '\\\\ $(c) \\t \"漢\"' a.txt");
        let mut command = Command::new(&shell);
        workspace.put("script", &script);
        command.arg("script").current_dir(workspace.root());
        let output = common::run(&mut command, b"");
        assert_eq!(output.exit, 0, "{shell}: {}", output.text());
        assert_eq!(
            workspace.text("a.txt"),
            "x \\\\ $(c) \\t \"漢\"\n",
            "{shell}"
        );
    }
}
