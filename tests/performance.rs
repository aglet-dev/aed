//! How long a call takes, from start to end of the program. Runs with
//! `cargo test --release --test performance -- --ignored --test-threads=1`.

mod common;

use std::fmt::Write;
use std::time::{Duration, Instant};

use common::{Output, Workspace};

/// The time that 95 of 100 calls stay below. Other work on a machine that is
/// shared can disturb a round, but not all of them.
fn measure(name: &str, limit: Duration, runs: usize, mut call: impl FnMut(usize) -> Duration) {
    const ROUNDS: usize = 5;
    for round in 0..ROUNDS {
        let mut times: Vec<Duration> = (0..runs).map(|run| call(round * runs + run)).collect();
        times.sort();
        let (middle, high) = (times[runs / 2], times[(runs * 95).div_ceil(100) - 1]);
        println!("{name}: p50 {middle:?}, p95 {high:?}, limit {limit:?}");
        if high < limit {
            return;
        }
    }
    panic!("{name}: p95 is over {limit:?} in all of {ROUNDS} rounds");
}

fn timed(exit: i32, call: impl FnOnce() -> Output) -> Duration {
    let start = Instant::now();
    let output = call();
    let time = start.elapsed();
    assert_eq!(output.exit, exit, "{}", output.text());
    time
}

/// A catalogue of strings like the ones that Xcode writes, of about 5 MB.
fn catalogue() -> String {
    let mut text = String::from("{\n  \"sourceLanguage\" : \"en\",\n  \"strings\" : {\n");
    let count = 9000;
    for number in 0..count {
        write!(
            text,
            "    \"screen.{number:05}.title\" : {{\n      \"extractionState\" : \"manual\",\n"
        )
        .unwrap();
        text += "      \"localizations\" : {\n";
        for (index, language) in ["de", "en", "ja"].iter().enumerate() {
            write!(
                text,
                "        \"{language}\" : {{\n          \"stringUnit\" : {{\n            \"state\" : \"translated\",\n            \"value\" : \"文字 “{number}” \\\"%@\\\"\"\n          }}\n        }}{}\n",
                if index < 2 { "," } else { "" }
            )
            .unwrap();
        }
        let comma = if number + 1 < count { "," } else { "" };
        write!(text, "      }}\n    }}{comma}\n").unwrap();
    }
    text += "  },\n  \"version\" : \"1.0\"\n}";
    text
}

#[test]
#[ignore = "measures time, needs a release build"]
fn small_file() {
    let content: String = (0..200).map(|n| format!("fn line_{n}() {{}}\n")).collect();
    let workspace = Workspace::with(&[("a.rs", content.as_bytes())]);
    measure("small file", Duration::from_millis(10), 200, |run| {
        let line = run % 200;
        if line == 0 {
            workspace.put("a.rs", &content);
        }
        let input = format!("@@ replace\nline_{line}()\n@@ with\nnew_{line}()\n");
        timed(0, || workspace.apply(&["a.rs"], &input))
    });
}

#[test]
#[ignore = "measures time, needs a release build"]
fn big_catalogue() {
    let text = catalogue();
    assert!(text.len() > 5_000_000, "{}", text.len());
    let workspace = Workspace::with(&[("a.xcstrings", text.as_bytes())]);
    let limit = Duration::from_millis(300);
    measure("5 MB xcstrings, 1 key", limit, 20, |run| {
        let input = format!(
            "@@ json text /strings/screen.{run:05}.title/localizations/ja/stringUnit/value\nneu\n"
        );
        timed(0, || workspace.apply(&["a.xcstrings"], &input))
    });
    measure("5 MB xcstrings, 50 keys", limit, 20, |run| {
        let mut input = String::new();
        for number in 0..50 {
            let key = 100 + run * 50 + number;
            write!(input, "@@ json text /strings/screen.{key:05}.title/localizations/ja/stringUnit/value\nneu\n").unwrap();
        }
        timed(0, || workspace.apply(&["a.xcstrings"], &input))
    });
    measure("5 MB xcstrings, as text", limit, 20, |run| {
        let input = format!(
            "@@ replace\nscreen.{:05}.title\n@@ with\nscreen.new.{run}\n",
            5000 + run
        );
        timed(0, || workspace.apply(&["a.xcstrings"], &input))
    });
}

#[test]
#[ignore = "measures time, needs a release build"]
fn big_xml() {
    let mut text = String::from("<resources>\n");
    for number in 0..60_000 {
        writeln!(
            text,
            "    <string name=\"key_{number}\">Some text, number {number} &amp; more</string>"
        )
        .unwrap();
    }
    text += "</resources>\n";
    let workspace = Workspace::with(&[("strings.xml", text.as_bytes())]);
    measure(
        "4 MB XML, 50 elements",
        Duration::from_millis(300),
        20,
        |run| {
            let mut input = String::new();
            for number in 0..50 {
                let key = run * 50 + number;
                write!(input, "@@ xml text string[@name=\"key_{key}\"]\nneu\n").unwrap();
            }
            timed(0, || workspace.apply(&["strings.xml"], &input))
        },
    );
}

#[test]
#[ignore = "measures time, needs a release build"]
fn hint_in_a_long_file() {
    let content: String = (0..5000)
        .map(|n| {
            format!(
                "    let value_{n} = compute(input_{}, &options)?;\n",
                n * 7 % 5000
            )
        })
        .collect();
    let workspace = Workspace::with(&[("a.rs", content.as_bytes())]);
    measure(
        "not found in 5000 lines",
        Duration::from_millis(100),
        50,
        |run| {
            let mut input = String::from("@@ replace\n");
            for line in 0..20 {
                let number = 200 * line + run;
                writeln!(
                    input,
                    "    let value_{number} = compute(input_x, &option)?;"
                )
                .unwrap();
            }
            input += "@@ with\nx\n";
            timed(1, || workspace.apply(&["a.rs"], &input))
        },
    );
}
