//! How files are stored: encodings, line breaks, permissions and links.

mod common;

use common::Workspace;
use encoding_rs::{BIG5, EUC_KR, GBK, SHIFT_JIS, WINDOWS_1252};

const A: &str = "a.txt";

#[track_caller]
fn check(before: &[u8], args: &[&str], input: &str, after: &[u8]) {
    let workspace = Workspace::with(&[(A, before)]);
    let args: Vec<&str> = ["apply", A].iter().chain(args).copied().collect();
    let output = workspace.run(&args, input);
    assert_eq!(output.exit, 0, "{}", output.text());
    let found = workspace.get(A);
    assert_eq!(
        found,
        after,
        "\nfound    {}\nexpected {}",
        found.escape_ascii(),
        after.escape_ascii()
    );
}

#[track_caller]
fn refuse(before: &[u8], args: &[&str], input: &str, message: &str) {
    let workspace = Workspace::with(&[(A, before)]);
    let args: Vec<&str> = ["apply", A].iter().chain(args).copied().collect();
    let output = workspace.run(&args, input);
    assert_eq!(output.exit, 2, "{}", output.text());
    assert!(output.error.contains(message), "{}", output.error);
    assert_eq!(workspace.get(A), before);
}

#[test]
fn line_breaks_are_kept() {
    check(
        b"a\r\nb\r\nc\r\n",
        &[],
        "@@ replace\na\nb\n@@ with\n1\n2\n3\n@@ append\nz\n",
        b"1\r\n2\r\n3\r\nc\r\nz\r\n",
    );
    check(
        b"a\r\nb\nc\r\n",
        &[],
        "@@ replace\nb\n@@ with\n1\n2\n",
        b"a\r\n1\n2\nc\r\n",
    );
    // Lines that the new text repeats keep what they have.
    check(
        b"a\nb\r\nc\nd\r\n",
        &[],
        "@@ replace\na\nb\nc\nd\n@@ with\nA\nb\nc\nD\n",
        b"A\nb\r\nc\nD\r\n",
    );
    check(b"a\r\nb", &[], "@@ append\nc\n", b"a\r\nb\r\nc");
    check(b"a\r\nb", &[], "@@ delete\nb\n", b"a");
    check(
        b"a\nb\n",
        &[],
        "@@ replace\r\nb\r\n@@ with\r\nc\r\nd\r\n",
        b"a\nc\nd\n",
    );
    // A lone `\r` is no line break.
    check(b"a\rb\nc\r\n", &[], "@@ delete\nc\n", b"a\rb\n");
}

#[test]
fn unicode_encodings() {
    check(
        b"\xEF\xBB\xBFa\n",
        &[],
        "@@ replace\na\n@@ with\né\n",
        b"\xEF\xBB\xBF\xC3\xA9\n",
    );
    check(b"\xEF\xBB\xBFa\n", &[], "@@ delete\na\n", b"\xEF\xBB\xBF");
    let le = |text: &str| -> Vec<u8> {
        let units = text.encode_utf16().flat_map(u16::to_le_bytes);
        [0xFF, 0xFE].into_iter().chain(units).collect()
    };
    let be = |text: &str| -> Vec<u8> {
        let units = text.encode_utf16().flat_map(u16::to_be_bytes);
        [0xFE, 0xFF].into_iter().chain(units).collect()
    };
    let input = "@@ replace\n乙🦀\n@@ with\n丙🦀\n丁\n@@ append\n末\n";
    for encode in [&le as &dyn Fn(&str) -> Vec<u8>, &be] {
        check(
            &encode("甲\r\n乙🦀x\r\n"),
            &[],
            input,
            &encode("甲\r\n丙🦀\r\n丁x\r\n末\r\n"),
        );
        check(&encode("甲\n乙🦀"), &[], input, &encode("甲\n丙🦀\n丁\n末"));
    }
    // Without a mark, the encoding has to be given.
    let bare = le("a\nb\n")[2..].to_vec();
    refuse(&bare, &[], "@@ delete\na\n", "is a binary file");
    check(
        &bare,
        &["--encoding", "utf-16le"],
        "@@ delete\na\n",
        &bare[4..],
    );
}

#[test]
fn damaged_text_stays_damaged() {
    // Enough valid text to tell that it is UTF-8.
    let text = "这是一段足够长的正常文字，用来判断编码。\n".as_bytes();
    let with = |rest: &[u8]| [text, rest].concat();
    let damaged = with(b"\xFFx\xC3\nfoo \xE4\xBD bar\n\xFE\n");
    for (input, after) in [
        (
            "@@ replace\nfoo\n@@ with\nfeu\n",
            &b"\xFFx\xC3\nfeu \xE4\xBD bar\n\xFE\n"[..],
        ),
        (
            "@@ replace\nbar\n@@ with\n新\n",
            b"\xFFx\xC3\nfoo \xE4\xBD \xE6\x96\xB0\n\xFE\n",
        ),
        // It can be found as it is shown, with U+FFFD, and is kept.
        (
            "@@ replace\nfoo \u{FFFD} bar\n@@ with\nfoo \u{FFFD} baz\n",
            b"\xFFx\xC3\nfoo \xE4\xBD baz\n\xFE\n",
        ),
        ("@@ delete\nfoo \u{FFFD} bar\n", b"\xFFx\xC3\n\xFE\n"),
    ] {
        check(&damaged, &[], input, &with(after));
    }
    refuse(&damaged, &[], "@@ append\n\u{FFFD}\n", "not valid utf-8");
}

#[test]
fn legacy_encodings() {
    for (encoding, name, text) in [
        (
            GBK,
            "gbk",
            "设定从文件读取。\r\n中文内容，第二行\r\n第三行在这里\r\n",
        ),
        (
            SHIFT_JIS,
            "shift_jis",
            "設定を読み込みます。\n表示ソフト\n三行目です\n",
        ),
        (
            BIG5,
            "big5",
            "設定從檔案讀取。\n中文內容，第二行\n第三行在這裡\n",
        ),
        (
            EUC_KR,
            "euc-kr",
            "설정을 파일에서 읽습니다.\n둘째 줄\n셋째 줄입니다\n",
        ),
        (
            WINDOWS_1252,
            "windows-1252",
            "Données générales\nÀ côté\nFin de la note\n",
        ),
    ] {
        let (before, _, _) = encoding.encode(text);
        let second = text.lines().nth(1).unwrap();
        // ASCII needs no guess to be right.
        let new = text.replace(second, "plain");
        let (after, _, _) = encoding.encode(&new);
        let input = format!("@@ replace\n{second}\n@@ with\nplain\n");
        check(&before, &["--encoding", name], &input, &after);
        // Within a line, next to characters of two bytes.
        let part: String = second.chars().skip(1).take(1).collect();
        let third = text.lines().nth(2).unwrap();
        let new = text.replace(second, &second.replacen(&part, third, 1));
        let (after, _, _) = encoding.encode(&new);
        let input = format!(
            "@@ replace in 2\n{second}\n@@ with\n{}\n",
            second.replacen(&part, third, 1)
        );
        check(&before, &["--encoding", name], &input, &after);
        refuse(
            &before,
            &["--encoding", name],
            "@@ append\n🦀\n",
            &format!("{name} has no '🦀' (U+1F980)"),
        );
    }
}

#[test]
fn a_guessed_encoding_is_only_used_for_ascii() {
    let (before, _, _) =
        GBK.encode("设定从文件读取，然后写回去。\nold = 1\n这是一个比较长的说明，用来判断编码。\n");
    let workspace = Workspace::with(&[(A, &before)]);
    let output = workspace.apply(&[A], "@@ replace\nold\n@@ with\nnew\n");
    assert_eq!(output.exit, 0, "{}", output.text());
    let expected = before.to_vec();
    let at = expected.windows(3).position(|part| part == b"old").unwrap();
    let mut expected = expected;
    expected[at..at + 3].copy_from_slice(b"new");
    assert_eq!(workspace.get(A), expected);
    let output = workspace.apply(&[A], "@@ replace\nnew\n@@ with\n新\n");
    assert_eq!(output.exit, 2);
    assert!(output.error.contains("--encoding gb"), "{}", output.error);
    let output = workspace.run(
        &["apply", A, "--encoding", "gbk"],
        "@@ replace\nnew\n@@ with\n新\n",
    );
    assert_eq!(output.exit, 0, "{}", output.text());
}

#[test]
fn encodings_that_do_not_fit() {
    refuse(
        "é\n".as_bytes(),
        &["--encoding", "gbk"],
        "@@ delete\né\n",
        "is UTF-8, not gbk",
    );
    refuse(
        b"a\n",
        &["--encoding", "klingon"],
        "@@ delete\na\n",
        "unknown encoding",
    );
    refuse(
        b"a\n",
        &["--encoding", "iso-2022-jp"],
        "@@ delete\na\n",
        "cannot write",
    );
    refuse(b"a\0b\n", &[], "@@ delete\na\n", "is a binary file");
    check(
        b"a\n",
        &["--encoding", "gbk"],
        "@@ append\n中\n",
        b"a\n\xD6\xD0\n",
    );
    let workspace = Workspace::new();
    let output = workspace.run(&["apply", A, "--encoding", "gbk"], "@@ create\n中\n");
    assert_eq!((output.exit, workspace.get(A)), (0, b"\xD6\xD0\n".to_vec()));
    let workspace = Workspace::with(&[(A, b"a\n")]);
    let output = workspace.run(&["apply", A], b"@@ append\nx\n\xFF\n");
    assert_eq!(output.exit, 2);
    assert!(
        output
            .error
            .contains("input line 3: standard input is not UTF-8")
    );
}

#[test]
fn times_stay_when_nothing_is_written() {
    let workspace = Workspace::with(&[(A, b"a\n"), ("b.txt", b"b\n")]);
    let time = |name: &str| {
        let metadata = std::fs::metadata(workspace.path(name)).unwrap();
        metadata.modified().unwrap()
    };
    let before = (time(A), time("b.txt"));
    std::thread::sleep(std::time::Duration::from_millis(20));
    let input = "@@ file a.txt\n@@ append\nx\n@@ file b.txt\n@@ delete\nx\n";
    assert_eq!(workspace.apply(&[A, "b.txt"], input).exit, 1);
    let same = "@@ file *\n@@ regex all\n([ab])\n@@ with\n$1\n";
    assert_eq!(workspace.apply(&[A, "b.txt"], same).exit, 0);
    let args = ["diff", A];
    assert_eq!(workspace.run(&args, "@@ append\nx\n").exit, 0);
    assert_eq!(before, (time(A), time("b.txt")));
    let one = "@@ file a.txt\n@@ append\nx\n";
    assert_eq!(workspace.apply(&[A, "b.txt"], one).exit, 0);
    assert!(before.0 < time(A) && before.1 == time("b.txt"));
}

#[test]
fn a_file_that_must_not_be_written() {
    let workspace = Workspace::with(&[(A, b"a\n")]);
    let path = workspace.path(A);
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    let before = permissions.clone();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).unwrap();
    let output = workspace.apply(&[A], "@@ append\nb\n");
    assert_eq!(output.exit, 2);
    assert!(output.error.contains("is read-only"), "{}", output.error);
    assert_eq!(workspace.run(&["diff", A], "@@ append\nb\n").exit, 0);
    std::fs::set_permissions(&path, before).unwrap();
    let output = workspace.apply(&["."], "@@ append\nb\n");
    assert_eq!(output.exit, 2, "{}", output.text());
}

#[test]
fn many_at_once_lose_nothing() {
    // What goes wrong here goes wrong only at times.
    for _ in 0..5 {
        run_many_at_once();
    }
}

fn run_many_at_once() {
    const COUNT: usize = 24;
    let workspace = Workspace::with(&[(A, b"start\n"), ("b.txt", b"start\n")]);
    let outputs: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..COUNT)
            .map(|index| {
                let workspace = &workspace;
                scope.spawn(move || {
                    // In both orders, which would lock each other out if the
                    // program did not have one of its own.
                    let files = if index % 2 == 0 {
                        [A, "b.txt"]
                    } else {
                        ["b.txt", A]
                    };
                    let input = format!("@@ file *\n@@ append\nline {index}\n");
                    workspace.apply(&files, input)
                })
            })
            .collect();
        threads.into_iter().map(|one| one.join().unwrap()).collect()
    });
    for output in &outputs {
        assert_eq!(output.exit, 0, "{}", output.text());
    }
    for name in [A, "b.txt"] {
        let text = workspace.text(name);
        assert_eq!(text.lines().count(), COUNT + 1);
        assert!((0..COUNT).all(|index| text.contains(&format!("line {index}\n"))));
    }
    assert_eq!(workspace.files().len(), 2, "nothing is left behind");
}

#[test]
fn backups_that_were_left_are_named() {
    let workspace = Workspace::with(&[(A, b"a\n"), (".aed-1000-1-0-a.txt.bak", b"old\n")]);
    let output = workspace.apply(&[A], "@@ append\nb\n");
    assert_eq!(output.exit, 0);
    assert!(
        output.out.contains("warning: aed was stopped earlier"),
        "{}",
        output.out
    );
    assert!(output.out.contains(".aed-1000-1-0-a.txt.bak"));
    assert_eq!(workspace.files().len(), 2);
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    #[test]
    fn permissions_are_kept() {
        let workspace = Workspace::new();
        for mode in [0o755, 0o640, 0o600, 0o4755, 0o666] {
            let path = workspace.put(A, "a\n");
            fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
            assert_eq!(workspace.apply(&[A], "@@ append\nb\n").exit, 0);
            assert_eq!(
                fs::metadata(&path).unwrap().mode() & 0o7777,
                mode,
                "{mode:o}"
            );
            fs::remove_file(path).unwrap();
        }
        let output = workspace.apply(&["new"], "@@ create\nb\n");
        assert_eq!(output.exit, 0);
        let mode = fs::metadata(workspace.path("new")).unwrap().mode();
        let plain = fs::metadata(workspace.put("plain", "")).unwrap().mode();
        assert_eq!(mode, plain, "a new file has the usual permissions");
    }

    #[test]
    fn the_owner_is_kept_or_nothing_is_written() {
        let workspace = Workspace::new();
        let path = workspace.put(A, "a\n");
        // Only root can give a file away.
        if std::os::unix::fs::chown(&path, Some(12345), Some(12345)).is_err() {
            eprintln!("left out: not root");
            return;
        }
        assert_eq!(workspace.apply(&[A], "@@ append\nb\n").exit, 0);
        let metadata = fs::metadata(&path).unwrap();
        assert_eq!((metadata.uid(), metadata.gid()), (12345, 12345));
    }

    #[test]
    fn a_link_stays_and_its_target_is_edited() {
        let workspace = Workspace::with(&[("dir/real.txt", b"a\n")]);
        symlink("dir/real.txt", workspace.path("link")).unwrap();
        let output = workspace.apply(&["link", "dir/real.txt"], "@@ append\nb\n");
        assert_eq!(output.exit, 0, "{}", output.text());
        assert!(
            output.out.contains("link | +1 -0 | link to "),
            "{}",
            output.out
        );
        assert_eq!(workspace.text("dir/real.txt"), "a\nb\n");
        assert!(
            fs::symlink_metadata(workspace.path("link"))
                .unwrap()
                .is_symlink()
        );
        symlink("nowhere", workspace.path("broken")).unwrap();
        let output = workspace.apply(&["broken"], "@@ create\nb\n");
        assert_eq!(output.exit, 2);
        assert!(
            output
                .error
                .contains("symbolic link to something that does not exist")
        );
    }

    #[test]
    fn a_second_name_keeps_the_old_content() {
        let workspace = Workspace::with(&[(A, b"a\n")]);
        fs::hard_link(workspace.path(A), workspace.path("other")).unwrap();
        let output = workspace.apply(&[A], "@@ append\nb\n");
        assert!(
            output.out.contains("had 2 names, only this one is changed"),
            "{}",
            output.out
        );
        assert_eq!(workspace.text("other"), "a\n");
    }

    #[test]
    fn a_pipe_does_not_block() {
        let workspace = Workspace::new();
        let path = workspace.path("pipe");
        let status = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(status.unwrap().success());
        let output = workspace.apply(&["pipe"], "@@ append\nb\n");
        assert_eq!(output.exit, 2);
        assert!(
            output.error.contains("is not a regular file"),
            "{}",
            output.error
        );
    }

    #[test]
    fn attributes_are_kept() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let workspace = Workspace::with(&[(A, b"a\n")]);
        let path = CString::new(workspace.path(A).as_os_str().as_bytes()).unwrap();
        let (name, value) = (c"user.aed.test", b"value");
        #[cfg(target_vendor = "apple")]
        let result = unsafe {
            libc::setxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        #[cfg(not(target_vendor = "apple"))]
        let result = unsafe {
            libc::setxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
            )
        };
        if result != 0 {
            if cfg!(target_vendor = "apple") {
                panic!("attributes always work there");
            }
            eprintln!("left out: no attributes on this file system");
            return;
        }
        assert_eq!(workspace.apply(&[A], "@@ append\nb\n").exit, 0);
        let mut found = [0_u8; 16];
        #[cfg(target_vendor = "apple")]
        let length = unsafe {
            libc::getxattr(
                path.as_ptr(),
                name.as_ptr(),
                found.as_mut_ptr().cast(),
                16,
                0,
                0,
            )
        };
        #[cfg(not(target_vendor = "apple"))]
        let length =
            unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), found.as_mut_ptr().cast(), 16) };
        assert_eq!(length, 5);
        assert_eq!(&found[..5], value);
    }

    /// Access lists, as the tools of the system print them.
    #[test]
    fn access_lists_are_kept() {
        let workspace = Workspace::with(&[(A, b"a\n")]);
        let run = |program: &str, args: &[&str]| {
            let mut command = std::process::Command::new(program);
            let output = command
                .args(args)
                .current_dir(workspace.root())
                .output()
                .unwrap();
            assert!(output.status.success(), "{program}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let show = || {
            if cfg!(target_vendor = "apple") {
                let listing = run("ls", &["-le", A]);
                listing.lines().skip(1).collect::<Vec<_>>().join("\n")
            } else {
                run("getfacl", &["-cn", A])
            }
        };
        if cfg!(target_vendor = "apple") {
            run("chmod", &["+a", "everyone deny execute", A]);
            run("chmod", &["+a", "nobody allow read,write", A]);
        } else if common::has_program("setfacl") {
            run("setfacl", &["-m", "u:12345:rw,g:54321:r", A]);
        } else {
            return;
        }
        let before = show();
        assert!(
            before.contains("12345") || before.contains("nobody"),
            "{before}"
        );
        let output = workspace.apply(&[A], "@@ append\nb\n");
        assert_eq!(output.exit, 0, "{}", output.text());
        assert_eq!(show(), before);
        if cfg!(target_vendor = "apple") {
            // To replace a file is to delete the old one.
            run("chmod", &["+a", "everyone deny delete", A]);
            let output = workspace.apply(&[A], "@@ append\nc\n");
            assert_eq!(output.exit, 2, "{}", output.text());
            assert!(output.text().contains("access list"), "{}", output.text());
            assert_eq!(workspace.files().len(), 1, "nothing is left behind");
            assert_eq!(workspace.text(A), "a\nb\n");
            run("chmod", &["-N", A]);
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::*;

    fn run(workspace: &Workspace, program: &str, args: &[&str]) -> String {
        let mut command = std::process::Command::new(program);
        let output = command.args(args).current_dir(workspace.root()).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{program}: {output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[test]
    fn access_lists_and_attributes_are_kept() {
        let workspace = Workspace::with(&[(A, b"a\n")]);
        // Everyone, by its number: the name depends on the language.
        run(&workspace, "icacls", &[A, "/inheritance:d"]);
        run(&workspace, "icacls", &[A, "/grant", "*S-1-1-0:(R,X)"]);
        run(&workspace, "attrib", &["+H", A]);
        let show = || {
            let list = run(&workspace, "icacls", &[A]);
            let attributes = run(&workspace, "attrib", &[A]);
            (list, attributes)
        };
        let before = show();
        assert!(before.0.contains("(RX)"), "{before:?}");
        let output = workspace.apply(&[A], "@@ append\nb\n");
        assert_eq!(output.exit, 0, "{}", output.text());
        assert_eq!(show(), before);
        assert_eq!(workspace.text(A), "a\nb\n");
        assert_eq!(workspace.files().len(), 1);
    }

    /// A program that has the file open, as an editor does, may keep it from
    /// being replaced. Then nothing is written.
    #[test]
    fn a_file_in_use() {
        use std::os::windows::fs::OpenOptionsExt;
        let workspace = Workspace::with(&[(A, b"a\n"), ("b.txt", b"b\n")]);
        let input = "@@ file *\n@@ append\nx\n";
        // Others may read and write, but not delete.
        let open = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(workspace.path("b.txt"))
            .unwrap();
        let output = workspace.apply(&[A, "b.txt"], input);
        assert_eq!(output.exit, 5, "{}", output.text());
        assert_eq!(workspace.text(A), "a\n");
        drop(open);
        assert_eq!(workspace.text("b.txt"), "b\n");
        assert_eq!(workspace.files().len(), 2);
        assert_eq!(workspace.apply(&[A, "b.txt"], input).exit, 0);
    }
}

#[test]
fn a_file_with_several_names_on_the_command_line() {
    let workspace = Workspace::with(&[(A, b"a\n")]);
    std::fs::hard_link(workspace.path(A), workspace.path("b.txt")).unwrap();
    let output = workspace.apply(&[A, "b.txt"], "@@ file *\n@@ append\nb\n");
    assert_eq!(output.exit, 2, "{}", output.text());
    let message = "b.txt: is the same file as a.txt";
    assert!(output.error.contains(message), "{}", output.error);
    let both = ["./a.txt", A];
    let absolute = workspace.path(A).display().to_string();
    let input = format!("@@ file {absolute}\n@@ append\nb\n");
    let output = workspace.apply(&[both[0], &absolute], input);
    assert_eq!(output.exit, 0, "{}", output.text());
    assert_eq!(workspace.text(A), "a\nb\n");
}

/// A change in every one of many places on one line, where the text and the
/// file count differently.
#[test]
fn many_places_on_a_long_line() {
    let line = "const a=1;漢字 ".repeat(20_000);
    let utf16 =
        |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    let new = line.replace("a=1", "b=2");
    let gbk = |text: &str| encoding_rs::GBK.encode(text).0.into_owned();
    let cases = [
        (
            [line.as_bytes(), b"\r\n"].concat(),
            [new.as_bytes(), b"\r\n"].concat(),
        ),
        (
            [line.as_bytes(), b"\xFF\n"].concat(),
            [new.as_bytes(), b"\xFF\n"].concat(),
        ),
        (
            [b"\xFF\xFE".to_vec(), utf16(&line)].concat(),
            [b"\xFF\xFE".to_vec(), utf16(&new)].concat(),
        ),
        (gbk(&line), gbk(&new)),
    ];
    let start = std::time::Instant::now();
    for (before, after) in cases {
        let workspace = Workspace::with(&[(A, &before)]);
        let mut args = vec!["replace", "a=1", "b=2", A, "--all"];
        if before == gbk(&line) {
            args.extend(["--encoding", "gbk"]);
        }
        let output = workspace.run(&args, "");
        assert_eq!(output.exit, 0, "{}", output.text());
        assert!(workspace.get(A) == after);
    }
    // It took minutes before.
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}
