use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aed::problem::Problem;
use aed::report;
use aed::run::{self, Command, Request, Response};
use aed::script::{Count, DEFAULT_MARK, Edit, Op, Search, Target, Written};
use clap::Parser;
use clap::error::ErrorKind;

/// Edit files by exact text, all or nothing.
#[derive(Parser)]
#[command(
    version,
    arg_required_else_help = true,
    disable_help_subcommand = true,
    override_usage = "aed apply FILE... <<'AED'\n       aed diff FILE... <<'AED'\n       aed replace OLD NEW FILE...\n       aed retry ID FILE... <<'AED'\n       aed undo ID FILE...",
    after_help = include_str!("help.txt")
)]
struct Cli {
    #[command(subcommand)]
    command: Subcommand,

    /// Print the result as one JSON object
    #[arg(long, global = true)]
    json: bool,

    /// Allow files in this directory instead of the current one
    #[arg(long, global = true, value_name = "DIR")]
    root: Option<PathBuf>,

    /// Allow lock files and generated files
    #[arg(long, global = true)]
    allow_generated: bool,

    /// Encoding of files that are not UTF-8 or UTF-16, such as gbk
    #[arg(long, global = true, value_name = "NAME")]
    encoding: Option<String>,

    /// Characters of changes to show [env: AED_MAX_CHARS] [default: 2000]
    #[arg(long, global = true, value_name = "N")]
    max_chars: Option<usize>,
}

#[derive(clap::Args)]
struct Input {
    /// Files that the edits are for
    #[arg(value_name = "FILE")]
    files: Vec<PathBuf>,

    /// The same as FILE
    #[arg(long = "file", value_name = "FILE")]
    more_files: Vec<PathBuf>,

    /// What directives start with, if '@@ ' is part of the text
    #[arg(long, value_name = "MARK", default_value = DEFAULT_MARK)]
    mark: String,
}

const SEE_HELP: &str = "'aed --help' explains the edits.";

#[derive(clap::Subcommand)]
enum Subcommand {
    /// Make the edits given on standard input
    #[command(after_help = SEE_HELP)]
    Apply(Input),
    /// Show what 'apply' would do, without writing
    #[command(after_help = SEE_HELP)]
    Diff(Input),
    /// Correct the edits of a command that failed, and make all of them
    #[command(after_help = SEE_HELP)]
    Retry {
        /// What the failed command has printed
        id: String,
        #[command(flatten)]
        input: Input,
    },
    /// Take back a change
    #[command(after_help = "\
        Without an ID that is known, the last changes of the files are listed.")]
    Undo {
        /// What the change has printed
        id: String,
        /// The files that it has changed
        #[arg(value_name = "FILE")]
        files: Vec<PathBuf>,
    },
    /// Replace one short text
    #[command(after_help = "\
        OLD has to be there exactly once, in all files together. If OLD or NEW is the name of\n\
        an option, put '--' before it. For text with single quotes, use 'aed apply'.")]
    Replace {
        /// Text to replace
        old: String,
        /// New text
        new: String,
        /// Files to change
        #[arg(value_name = "FILE")]
        files: Vec<PathBuf>,
        /// The same as FILE
        #[arg(long = "file", value_name = "FILE")]
        more_files: Vec<PathBuf>,
        /// Number of matches, in all files together
        #[arg(long, value_name = "N", conflicts_with = "all")]
        count: Option<usize>,
        /// Replace every match
        #[arg(long)]
        all: bool,
        /// OLD is a regular expression, and $1 in NEW is a group
        #[arg(short = 'E', long = "regex")]
        regex: bool,
    },
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let parsed = Cli::try_parse_from(&args).or_else(|error| match marked_texts(&args) {
        // Such as `aed replace '- a' '- b' FILE`.
        Some(args) if error.kind() == ErrorKind::UnknownArgument => {
            Cli::try_parse_from(args).map_err(|_| error)
        }
        _ => Err(error),
    });
    let response = match parsed {
        Ok(cli) => match request(cli) {
            Ok(request) => run::run(&request),
            Err((problem, is_json)) => refused(&problem, is_json),
        },
        Err(error) => {
            let is_help = matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            );
            if is_help {
                let _ = error.print();
                return ExitCode::SUCCESS;
            }
            if error.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand {
                let _ = error.print();
                return ExitCode::from(2);
            }
            let is_json = std::env::args_os()
                .take_while(|arg| arg != "--")
                .any(|arg| arg == "--json");
            let message = error.to_string();
            let message = message.trim().strip_prefix("error: ").unwrap_or(&message);
            refused(&Problem::usage(message.trim()), is_json)
        }
    };
    // The files are written. Whether anyone reads this changes nothing.
    let _ = io::stdout().write_all(response.out.as_bytes());
    let _ = io::stderr().write_all(response.error.as_bytes());
    ExitCode::from(response.exit)
}

/// Puts `--` before the texts of `aed replace`, if one of them starts with a
/// dash. `None` if that is not clear.
fn marked_texts(args: &[OsString]) -> Option<Vec<OsString>> {
    const WITH_VALUE: [&str; 5] = ["--count", "--file", "--root", "--encoding", "--max-chars"];
    const WITHOUT: [&str; 5] = ["--all", "--regex", "-E", "--json", "--allow-generated"];
    let start = args.iter().position(|arg| arg == "replace")? + 1;
    let (mut before, mut texts) = (args[..start].to_vec(), Vec::new());
    let mut has_file = false;
    let mut rest = args[start..].iter();
    while let Some(arg) = rest.next() {
        let text = arg.to_string_lossy();
        let name = text.split_once('=').map(|(name, _)| name);
        if text == "--" {
            return None;
        } else if WITH_VALUE.contains(&&*text) {
            has_file |= text == "--file";
            before.extend([arg.clone(), rest.next()?.clone()]);
        } else if WITHOUT.contains(&&*text) || name.is_some_and(|name| WITH_VALUE.contains(&name)) {
            has_file |= name == Some("--file");
            before.push(arg.clone());
        } else {
            texts.push(arg.clone());
        }
    }
    // A mistyped option would move all others by one, and then the new text
    // counts as a file.
    let files = texts.get(2..)?;
    if (files.is_empty() && !has_file) || !files.iter().all(|file| Path::new(file).exists()) {
        return None;
    }
    before.push("--".into());
    before.extend(texts);
    Some(before)
}

/// A mistake in the arguments.
fn refused(problem: &Problem, is_json: bool) -> Response {
    let exit = problem.code.exit() as u8;
    if is_json {
        return Response {
            out: report::failure_json(None, None, problem) + "\n",
            error: String::new(),
            exit,
        };
    }
    Response {
        out: String::new(),
        error: format!("nothing written, exit {exit}\n{problem}\n"),
        exit,
    }
}

fn request(cli: Cli) -> Result<Request, (Problem, bool)> {
    let is_json = cli.json;
    let fail = |message: String| (Problem::usage(message), is_json);
    let max_chars = match (cli.max_chars, std::env::var_os("AED_MAX_CHARS")) {
        (Some(max_chars), _) => max_chars,
        (None, None) => report::DEFAULT_MAX_CHARS,
        (None, Some(value)) => {
            let number = value.to_str().and_then(|value| value.trim().parse().ok());
            number.ok_or_else(|| fail("AED_MAX_CHARS is no number".to_owned()))?
        }
    };
    let mut mark = DEFAULT_MARK.to_owned();
    let mut edits = None;
    let mut given_id = None;
    let (command, files, more_files) = match cli.command {
        Subcommand::Apply(input) => {
            mark = input.mark;
            (Command::Apply, input.files, input.more_files)
        }
        Subcommand::Diff(input) => {
            mark = input.mark;
            (Command::Diff, input.files, input.more_files)
        }
        Subcommand::Retry { id, input } => {
            mark = input.mark;
            given_id = Some(id);
            (Command::Retry, input.files, input.more_files)
        }
        Subcommand::Undo { id, files } => {
            given_id = Some(id);
            (Command::Undo, files, Vec::new())
        }
        Subcommand::Replace {
            old,
            new,
            files,
            more_files,
            count,
            all,
            regex,
        } => {
            if old.is_empty() {
                return Err(fail("the text to replace is empty".to_owned()));
            }
            // As with other tools for editing, where the file comes first.
            let is_there = |name: &Path| name.exists();
            if let [last] = files.as_slice()
                && !is_there(last)
                && is_there(Path::new(&old))
            {
                return Err(fail(format!(
                    "the files come last: aed replace OLD NEW {old}"
                )));
            }
            let count = match count {
                Some(0) => return Err(fail("--count has to be 1 or more".to_owned())),
                Some(count) => Count::Exactly(count),
                None if all => Count::All,
                None => Count::Exactly(1),
            };
            let lines = |text: &str| -> Vec<String> {
                if text.is_empty() {
                    return Vec::new();
                }
                text.split('\n').map(str::to_owned).collect()
            };
            let search = Search {
                count,
                scope: None,
                text: lines(&old),
                is_whole: false,
                is_last: false,
            };
            let new = lines(&new);
            edits = Some(vec![Edit {
                index: 1,
                line: 0,
                target: Target::Every,
                op: if regex {
                    Op::Regex(search, new)
                } else {
                    Op::Replace(search, new)
                },
                written: Written::default(),
            }]);
            (Command::Replace, files, more_files)
        }
    };
    Ok(Request {
        command,
        id: given_id,
        files: files.into_iter().chain(more_files).collect(),
        edits,
        mark,
        root: cli.root,
        allows_generated: cli.allow_generated,
        encoding: cli.encoding,
        max_chars,
        is_json,
    })
}
