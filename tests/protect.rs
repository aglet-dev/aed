//! Files that are never read or written.

mod common;

use common::{Output, Workspace};

const SECRET: &str = "sk-live-0123456789";

fn env_file() -> String {
    format!("API_KEY={SECRET}\n")
}

/// Every edit that could show something of the file.
const INPUTS: [&str; 5] = [
    "@@ replace\nAPI_KEY=sk-live-012345678X\n@@ with\nx\n",
    "@@ delete all\nAPI_KEY\n",
    "@@ regex\n(.*)\n@@ with\n$1$1\n",
    "@@ append\nx\n",
    "@@ json set /a\n1\n",
];

/// Nothing of the secret is in the output or in the temporary files.
#[track_caller]
fn assert_silent(workspace: &Workspace, output: &Output) {
    assert_eq!(output.exit, 2, "{}", output.text());
    assert!(
        output.text().contains("can hold secrets"),
        "{}",
        output.text()
    );
    assert!(!output.text().contains("sk-live"), "{}", output.text());
    let left = std::fs::read_dir(workspace.temporary()).unwrap().count();
    assert_eq!(left, 0, "nothing is written to the temporary directory");
}

#[test]
fn files_with_secrets_are_refused() {
    let workspace = Workspace::with(&[("a.txt", b"a\n")]);
    // `.ENV` is the same file as `.env` on some systems.
    let names = [
        ".env",
        ".env.local",
        "config/prod.env",
        ".envrc",
        ".env~",
        "Upper/.ENV",
    ];
    for name in names {
        workspace.put(name, env_file());
    }
    for name in names {
        for input in INPUTS {
            for command in ["apply", "diff"] {
                for args in [
                    vec![command, name],
                    vec![command, name, "--json", "--allow-generated"],
                    vec![command, "a.txt", name, "--root", "."],
                ] {
                    assert_silent(&workspace, &workspace.run(&args, input));
                }
            }
        }
        let args = ["replace", "API", "x", name, "--all"];
        assert_silent(&workspace, &workspace.run(&args, ""));
        assert_eq!(workspace.text(name), env_file());
    }
    // It is not among the files, so it is not looked at.
    let output = workspace.apply(&["a.txt"], "@@ file .env\n@@ delete\nAPI\n");
    assert_eq!(output.exit, 2);
    assert!(output.error.contains(".env: is not among the files"));
    assert_eq!(workspace.text("a.txt"), "a\n");
    let output = workspace.apply(&[".env.example"], "@@ create\nAPI_KEY=\n");
    assert_eq!(output.exit, 0, "{}", output.text());
}

#[cfg(unix)]
#[test]
fn links_to_secrets_are_refused() {
    use std::os::unix::fs::symlink;
    let workspace = Workspace::new();
    workspace.put(".env", env_file());
    workspace.put("dir/.env.local", env_file());
    symlink(".env", workspace.path("settings.txt")).unwrap();
    symlink("settings.txt", workspace.path("twice.txt")).unwrap();
    symlink("dir", workspace.path("linked")).unwrap();
    for name in [
        "settings.txt",
        "twice.txt",
        "linked/.env.local",
        "dir/../.env",
    ] {
        for input in INPUTS {
            assert_silent(&workspace, &workspace.apply(&[name], input));
        }
    }
}

/// Watches the calls to the system: the file is never opened, nor is standard
/// input read.
#[cfg(target_os = "linux")]
#[test]
fn files_with_secrets_are_never_opened() {
    use std::os::unix::fs::symlink;
    if !common::has_program("strace") {
        return;
    }
    let workspace = Workspace::with(&[("a.txt", b"a\n")]);
    workspace.put(".env", env_file());
    symlink(".env", workspace.path("link.txt")).unwrap();
    let trace = workspace.path("trace");
    let run = |name: &str, input: &str| {
        let mut command = std::process::Command::new("strace");
        command.args([
            "-f",
            "-e",
            // With a `?`, those that ARM64 does not have are left out there.
            "trace=?open,openat,openat2,?creat,?link,linkat,?rename,?renameat,renameat2,read",
        ]);
        command
            .arg("-o")
            .arg(&trace)
            .args([common::AED, "apply", name]);
        command.current_dir(workspace.root());
        command.env("TMPDIR", workspace.temporary());
        let output = common::run(&mut command, input.as_bytes());
        (output, std::fs::read_to_string(&trace).unwrap())
    };
    let input = "@@ delete all\nAPI_KEY\n";
    for name in [".env", "link.txt", "./.env"] {
        let (output, calls) = run(name, input);
        assert_eq!(output.exit, 2, "{}", output.text());
        assert!(
            !calls.contains(".env") && !calls.contains("link.txt"),
            "{calls}"
        );
        assert!(!calls.contains("read(0,"), "{calls}");
    }
    // The same way of watching sees a file that is opened.
    let (output, calls) = run("a.txt", "@@ append\nb\n");
    assert_eq!(output.exit, 0, "{}", output.text());
    assert!(
        calls.contains("a.txt\", O_RDONLY") && calls.contains("read(0,"),
        "{calls}"
    );
}

#[test]
fn repository_data_is_refused() {
    let workspace = Workspace::with(&[(".git/config", b"a\n"), ("sub/.jj/x", b"a\n")]);
    for name in [
        ".git/config",
        "sub/.jj/x",
        ".GIT/config",
        "sub/../.git/config",
    ] {
        let output = workspace.run(&["apply", name, "--allow-generated"], "@@ delete\na\n");
        assert_eq!(output.exit, 2, "{}", output.text());
        assert!(
            output.error.contains("part of the repository data"),
            "{}",
            output.error
        );
    }
    assert_eq!(workspace.text(".git/config"), "a\n");
    let output = workspace.apply(&[".gitignore"], "@@ create\nx\n");
    assert_eq!(output.exit, 0, "{}", output.text());
}

#[test]
fn files_outside_are_refused_with_the_way_to_allow_them() {
    let workspace = Workspace::with(&[("inner/a.txt", b"a\n"), ("b c.txt", b"a\n")]);
    let run = |args: &[&str]| {
        let mut command = workspace.command();
        command.current_dir(workspace.path("inner")).args(args);
        common::run(&mut command, b"@@ file *\n@@ append\nx\n")
    };
    let output = run(&["apply", "a.txt", "../b c.txt"]);
    assert_eq!(output.exit, 2);
    let error = &output.error;
    assert!(error.contains("../b c.txt: is outside of"), "{error}");
    assert!(error.contains("to allow it: aed apply --root "), "{error}");
    assert_eq!(workspace.text("inner/a.txt"), "a\n");
    let output = run(&["apply", "a.txt", "../b c.txt", "--root", ".."]);
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(workspace.text("b c.txt"), "a\nx\n");
    let output = run(&["replace", "a", "b", "../b c.txt"]);
    assert!(
        output.error.contains("to allow it, add --root "),
        "{}",
        output.error
    );
    let output = run(&["apply", "a.txt", "--root", "a.txt"]);
    assert!(
        output.error.contains("--root needs a directory"),
        "{}",
        output.error
    );
}

#[cfg(unix)]
#[test]
fn a_link_out_of_the_directory_is_refused() {
    let workspace = Workspace::with(&[("inner/x", b""), ("out.txt", b"a\n")]);
    std::os::unix::fs::symlink("../out.txt", workspace.path("inner/link")).unwrap();
    let mut command = workspace.command();
    command
        .current_dir(workspace.path("inner"))
        .args(["apply", "link"]);
    let output = common::run(&mut command, b"@@ append\nx\n");
    assert_eq!(output.exit, 2);
    assert!(output.error.contains("is outside of"), "{}", output.error);
}

#[test]
fn lock_files_and_generated_files_need_an_option() {
    let marked = concat!("// @", "generated by a tool\na\n");
    let workspace = Workspace::with(&[
        (".git/HEAD", b"ref: refs/heads/main\n"),
        ("Cargo.lock", b"a\n"),
        ("web/package-lock.json", b"a\n"),
        ("marked.rs", marked.as_bytes()),
        ("go.pb.go", b"// Code generated by protoc-gen-go. DO NOT EDIT.\na\n"),
        (".gitattributes", b"*.gen.ts linguist-generated=true\nkeep.gen.ts -linguist-generated\n/api/** linguist-generated\n"),
        ("src/x.gen.ts", b"a\n"),
        ("src/keep.gen.ts", b"a\n"),
        ("api/deep/x.ts", b"a\n"),
        (".gitignore", b"node_modules/\n/build\n"),
        ("node_modules/x/index.js", b"a\n"),
        ("build/out.txt", b"a\n"),
        // A directory of that name that belongs to the source.
        ("src/build/rules.txt", b"a\n"),
        ("src/target.txt", b"a\n"),
    ]);
    let refused = [
        ("Cargo.lock", "is a lock file"),
        ("web/package-lock.json", "is a lock file"),
        ("marked.rs", "line 1 says that it is generated"),
        ("go.pb.go", "line 1 says that it is generated"),
        ("src/x.gen.ts", "linguist-generated"),
        ("api/deep/x.ts", "linguist-generated"),
        (
            "node_modules/x/index.js",
            "in 'node_modules', which git ignores",
        ),
        ("build/out.txt", "in 'build', which git ignores"),
    ];
    for (name, message) in refused {
        let before = workspace.get(name);
        let output = workspace.apply(&[name], "@@ append\nb\n");
        assert_eq!(output.exit, 2, "{name}: {}", output.text());
        assert!(output.error.contains(message), "{}", output.error);
        assert!(
            output.error.contains("--allow-generated"),
            "{}",
            output.error
        );
        assert_eq!(workspace.get(name), before);
        let args = ["apply", name, "--allow-generated"];
        assert_eq!(workspace.run(&args, "@@ append\nb\n").exit, 0, "{name}");
    }
    for name in ["src/keep.gen.ts", "src/build/rules.txt", "src/target.txt"] {
        let output = workspace.apply(&[name], "@@ append\nb\n");
        assert_eq!(output.exit, 0, "{name}: {}", output.text());
    }
}
