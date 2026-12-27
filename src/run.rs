//! Carries out one command: checks, reads, plans, writes and reports.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{self, IsTerminal, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use crate::batch::Batch;
use crate::change::Change;
use crate::checks;
use crate::document::{Charset, Document, LineEnding, MAX_BYTES};
use crate::guard::{self, Guard, Target, marked_line, plain};
use crate::kept::{self, Kind};
use crate::names;
use crate::plan::{self, Done, Plan, Source, plural};
use crate::problem::{Code, Exit, Problem, exit_of};
use crate::report::{self, Data, EditData, FileData, HitData, MAX_HITS, Outcome, Status};
use crate::script::{self, DEFAULT_MARK, Edit};
use crate::store::{self, Failure, Locked};
use crate::syntax;
use crate::undo::{FileRecord, Record, Standing};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Apply,
    Diff,
    Replace,
    Retry,
    Undo,
}

impl Command {
    pub fn name(self) -> &'static str {
        match self {
            Self::Apply => "apply",
            Self::Diff => "diff",
            Self::Replace => "replace",
            Self::Retry => "retry",
            Self::Undo => "undo",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub command: Command,
    /// For `retry` and `undo`: what the earlier command has printed.
    pub id: Option<String>,
    pub files: Vec<PathBuf>,
    /// Given as arguments. `None` if they come from standard input.
    pub edits: Option<Vec<Edit>>,
    pub mark: String,
    pub root: Option<PathBuf>,
    pub allows_generated: bool,
    pub encoding: Option<String>,
    pub max_chars: usize,
    pub is_json: bool,
}

/// What to print, and where.
#[derive(Debug)]
pub struct Response {
    pub out: String,
    pub error: String,
    pub exit: u8,
}

/// A file with its lock, which is held until everything is written.
struct Opened {
    target: Target,
    is_modified: bool,
    links: u64,
    _lock: Option<Locked>,
}

const MADE_MEANWHILE: &str = "another 'aed retry' has made these edits meanwhile";

/// Edits for which a hint shows how to correct them.
const MAX_TEMPLATES: usize = 5;

/// The edits, which are kept if they do not fit.
#[derive(Default)]
struct Work {
    /// `None` if there is nothing to keep.
    batch: Option<Batch>,
    /// Of a batch that is kept already.
    id: Option<String>,
    /// The kept batch is to stay as it is, since the corrections have mistakes.
    is_unchanged: bool,
    /// The kept batch is gone from the disk, so that no other program makes the
    /// same edits.
    is_taken: bool,
}

pub fn run(request: &Request) -> Response {
    let mut data = Data::default();
    let mut work = Work::default();
    let result = match request.command {
        Command::Undo => undo(request, &mut data),
        _ => carry_out(request, &mut data, &mut work),
    };
    match result {
        Ok(text) => {
            let out = if request.is_json {
                report::success_json(request.command.name(), &data) + "\n"
            } else {
                text
            };
            Response {
                out,
                error: String::new(),
                exit: 0,
            }
        }
        Err(mut problems) => {
            report::limit_excerpts(&mut problems, request.max_chars);
            data.problems = problems;
            let hint = keep(request, &mut data, work);
            failed(request, &data, &hint)
        }
    }
}

/// Keeps the edits, and says how to go on from there.
fn keep(request: &Request, data: &mut Data, work: Work) -> String {
    let Some(mut batch) = work.batch else {
        return String::new();
    };
    // What belongs to a protected file is not kept, not even as the input has
    // it. After a write that went wrong, someone has to look first.
    let is_barred =
        |code: Code| matches!(code, Code::Protected | Code::OutsideRoot | Code::Partial);
    let Ok(guard) = Guard::new(request.root.as_deref(), request.allows_generated) else {
        return String::new();
    };
    let is_barred_path = |path: &str| {
        let checked = guard.check(Path::new(path));
        checked.is_err_and(|problem| is_barred(problem.code))
    };
    if data.problems.iter().any(|problem| is_barred(problem.code))
        || batch.targets().iter().any(|path| is_barred_path(path))
    {
        return String::new();
    }
    if let Some(id) = &work.id
        && !work.is_taken
        && matches!(kept::load(Kind::Batch, id), Ok(None))
    {
        return MADE_MEANWHILE.to_owned() + "\n";
    }
    let undeclared = |problem: &&Problem| problem.code == Code::UndeclaredFile;
    if !work.is_unchanged {
        let failed = data.problems.iter().filter(|problem| !undeclared(problem));
        batch.failed = failed.filter_map(|problem| problem.edit).collect();
        batch.failed.dedup();
    }
    let id = match work.id {
        Some(id) if work.is_unchanged => Ok(id),
        id => batch.save(id.as_deref()),
    };
    let id = match id {
        Ok(id) => id,
        Err(error) => {
            let warning = format!("the edits could not be kept for 'aed retry': {error}");
            data.warnings.push(warning);
            return String::new();
        }
    };
    let mut files = request.files.clone();
    if files.len() > 1 {
        files.retain(|path| !batch.is_only_refused(&path.to_string_lossy()));
    }
    for path in data.problems.iter().filter(undeclared) {
        let path = PathBuf::from(path.path.clone().unwrap_or_default());
        if !files.contains(&path) {
            files.push(path);
        }
    }
    let args = arguments(request, "retry", &id, files);
    data.retry = ard::resume::json_args(&args);
    let Some(command) = ard::resume::command_line(&args) else {
        return String::new();
    };
    let edits = match batch.count() {
        1 => "the edit is kept".to_owned(),
        2 => "both edits are kept".to_owned(),
        count => format!("all {count} edits are kept"),
    };
    let mark = &request.mark;
    let numbers: Vec<String> = batch.failed.iter().map(usize::to_string).collect();
    let numbers = match numbers.as_slice() {
        [] => return format!("{edits}; to run it again: {command} </dev/null\n"),
        [number] => format!("edit {number}"),
        [before @ .., last] => format!("edits {} and {last}", before.join(", ")),
    };
    // What the corrections look like.
    let mut lines = String::new();
    for number in batch.failed.iter().take(MAX_TEMPLATES) {
        let _ = match batch.keyword(*number) {
            // What a patch asks for, and aed does not do.
            Some("patch") => writeln!(lines, "{mark} drop {number}"),
            Some(keyword) => {
                let directive = batch.directive(*number).unwrap_or_default();
                // This one has no text.
                let text = if keyword == "move" { "" } else { "\n..." };
                writeln!(lines, "{mark} edit {number}\n{mark} {directive}{text}")
            }
            None => writeln!(lines, "{mark} edit {number}\n..."),
        };
    }
    // If the last correction was wrong, its problem says what is needed.
    let failed = batch.failed.iter().filter(|_| !work.is_unchanged);
    let mut keywords = failed.filter_map(|number| batch.keyword(*number));
    let stays = keywords.find_map(|keyword| match keyword {
        "replace" | "regex" | "block" | "lines" => Some("with"),
        "before" | "after" => Some("insert"),
        _ => None,
    });
    let stays = stays.map_or(String::new(), |part| {
        format!(", and leave out what is right already, such as '{mark} {part}' and its text")
    });
    format!("{edits}; correct only {numbers}{stays}:\n{command} <<'AED'\n{lines}AED\n")
}

/// A command with the options of this one that still matter.
fn arguments(request: &Request, command: &str, id: &str, files: Vec<PathBuf>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["aed".into(), command.into(), id.into()];
    args.extend(files.into_iter().map(|path| {
        // A dash at the start would make it an option.
        if path.as_os_str().as_encoded_bytes().starts_with(b"-") {
            Path::new(".").join(path).into()
        } else {
            path.into()
        }
    }));
    if let Some(root) = &request.root {
        args.extend(["--root".into(), root.into()]);
    }
    if request.allows_generated {
        args.push("--allow-generated".into());
    }
    if command == "retry" {
        if let Some(encoding) = &request.encoding {
            args.extend(["--encoding".into(), encoding.into()]);
        }
        if request.mark != DEFAULT_MARK {
            args.extend(["--mark".into(), (&request.mark).into()]);
        }
    }
    args
}

fn failed(request: &Request, data: &Data, hint: &str) -> Response {
    let exit = exit_of(&data.problems);
    let main = data.problems.iter().find(|one| one.code.exit() == exit);
    let main = main.expect("there is a problem with this exit code");
    if request.is_json {
        return Response {
            out: report::failure_json(Some(request.command.name()), Some(data), main) + "\n",
            error: String::new(),
            exit: exit as u8,
        };
    }
    let what = match (exit, request.command) {
        (Exit::RolledBack, _) => "writing failed, all files are as before",
        (Exit::Partial, _) => "writing failed, and not all files are as before",
        (_, Command::Diff) => "this would write nothing",
        (_, Command::Undo) => "nothing undone",
        _ => "nothing written",
    };
    let mut error = format!("{what}, exit {}\n", exit as u8);
    for problem in &data.problems {
        let _ = writeln!(error, "{problem}");
        if let Some(excerpt) = &problem.excerpt {
            let _ = write!(error, "{excerpt}");
        }
    }
    for file in &data.files {
        let state = match file.outcome {
            Outcome::Restored => "written, then put back",
            Outcome::RestoreFailed => "NOT put back",
            Outcome::Untouched if exit == Exit::Partial => "not touched",
            _ => continue,
        };
        let _ = write!(error, "{}: {state}", file.path);
        if let Some(backup) = &file.backup {
            let _ = write!(error, "; the old file is {backup}");
        }
        error.push('\n');
    }
    push_warnings(&mut error, &data.warnings);
    error += hint;
    Response {
        out: String::new(),
        error,
        exit: exit as u8,
    }
}

fn push_warnings(out: &mut String, warnings: &[String]) {
    for warning in warnings {
        let _ = writeln!(out, "warning: {warning}");
    }
}

fn carry_out(request: &Request, data: &mut Data, work: &mut Work) -> Result<String, Vec<Problem>> {
    let single = |problem| vec![problem];
    script::check_mark(&request.mark).map_err(single)?;
    let encoding = request.encoding.as_deref().map(Charset::named);
    let encoding = encoding.transpose().map_err(single)?;
    let targets = check_paths(request)?;
    // Only now, when it is clear that no file with secrets is meant.
    let edits = match (&request.edits, request.command) {
        (Some(edits), _) => edits.clone(),
        (None, Command::Retry) => corrected(request, work)?,
        (None, _) => read_edits(request, work)?,
    };
    let is_writing = request.command != Command::Diff;
    let opened = open_all(request, targets, |_| encoding, is_writing)?;
    let (mut files, sources): (Vec<Opened>, Vec<Source>) = opened;
    data.warnings.extend(left_overs(&files));
    let plan = plan::plan(&sources, &edits)?;
    data.warnings.extend(plan.warnings.iter().cloned());
    let changes = changes(&files, &sources, &plan, encoding)?;
    for (file, change) in files.iter_mut().zip(&changes) {
        file.is_modified = change.is_changed();
    }
    data.added = changes.iter().map(Change::added).sum();
    data.removed = changes.iter().map(Change::removed).sum();
    data.files = describe_files(&files, &sources, &changes, encoding, is_writing);
    data.edits = describe_edits(&sources, &changes, &plan);
    for (source, change) in sources.iter().zip(&changes) {
        let old = source.document.as_ref().filter(|_| change.is_changed());
        let old = old.filter(|old| old.text().len() <= syntax::MAX_CHECKED);
        let old = old.and_then(|_| source.parsed());
        data.syntax_errors.extend(syntax::check(change, old));
    }
    let errors = data.syntax_errors.iter();
    let errors: Vec<String> = errors
        .map(|error| format!("{} {}", error.path, error.message))
        .collect();
    data.warnings.extend(errors);
    let befores: Vec<Option<&[u8]>> = sources
        .iter()
        .map(|source| source.document.as_ref().map(Document::bytes))
        .collect();
    // Before anything is written, so that no mistake here can make a success
    // look like a failure.
    let undo = is_writing.then(|| save_undo(request, &files, &befores, &changes, data));
    let undo = undo.flatten();
    let edits = plural(plan.done.len(), "edit");
    let start = match request.command {
        Command::Diff => format!("would apply {edits}"),
        _ => format!("applied {edits}"),
    };
    let text = finish(
        request, &files, &befores, &changes, &plan, data, &start, undo,
    );
    if let Some(id) = &work.id {
        match kept::remove(Kind::Batch, id) {
            Ok(true) => work.is_taken = true,
            Ok(false) => {
                work.batch = None;
                forget_undo(data);
                return Err(vec![Problem::new(Code::Changed, MADE_MEANWHILE)]);
            }
            Err(error) => {
                forget_undo(data);
                let message = format!("the kept edits cannot be removed: {error}");
                return Err(vec![Problem::new(Code::Io, message)]);
            }
        }
    }
    if is_writing {
        write_all(&files, &befores, &changes, data)?;
    }
    Ok(text)
}

/// Removes what takes a change back that is not made.
fn forget_undo(data: &mut Data) {
    if let Some(id) = data.undo.take().as_deref().and_then(|args| args.get(2)) {
        let _ = kept::remove(Kind::Undo, id);
    }
}

/// The path of a recorded file, as it is named from here.
fn here(record: &Record, file: &FileRecord) -> PathBuf {
    let shown = Path::new(&file.shown);
    // The name can stand for another directory by now, or for none.
    let is_right =
        || names::split(shown).is_none() || guard::real(shown).as_ref() == Some(&file.real);
    match std::fs::canonicalize(".") {
        Ok(directory) if directory == record.directory && is_right() => shown.to_owned(),
        _ => plain(&file.real),
    }
}

/// The whole command that takes a recorded change back, from here.
fn undo_command(request: &Request, id: &str, record: &Record) -> Option<String> {
    let files: Vec<PathBuf> = record.files.iter().map(|file| here(record, file)).collect();
    let is_enough = |root: Option<&Path>| {
        let guard = Guard::new(root, true);
        guard.is_ok_and(|guard| {
            let mut checked = files.iter().map(|path| guard.check(path));
            !checked.any(|one| one.is_err_and(|problem| problem.code == Code::OutsideRoot))
        })
    };
    let mut request = request.clone();
    if !is_enough(request.root.as_deref()) {
        let of_change = record.root.as_deref().map(plain);
        let roots = of_change.into_iter().chain(common_directory(record));
        let root = roots.into_iter().find(|root| is_enough(Some(root)));
        request.root = root.or(request.root);
    }
    ard::resume::command_line(&arguments(&request, "undo", id, files))
}

/// The directory that all files of a change are in. `None` if only the topmost
/// one has them all.
fn common_directory(record: &Record) -> Option<PathBuf> {
    let mut parents = record.files.iter().filter_map(|file| file.real.parent());
    let mut common = parents.next()?;
    for parent in parents {
        while !parent.starts_with(common) {
            common = common.parent()?;
        }
    }
    // It may not be there any more.
    while !common.is_dir() {
        common = common.parent()?;
    }
    common.parent().map(|_| plain(common))
}

/// How a recorded file was read. `None` if it says so itself.
fn charset_of(record: &Record, real: &Path) -> Option<Charset> {
    let file = record.files.iter().find(|file| file.real == real)?;
    let name = file.encoding.as_deref()?;
    let name = name.trim_end_matches("-bom");
    Charset::named(name)
        .ok()
        .filter(|charset| *charset != Charset::Utf8)
}

/// Why a file cannot be put back, and what can be done.
fn newer_work(request: &Request, target: &Target) -> String {
    let Ok(now) = std::fs::read(&target.real) else {
        return "is not there any more".to_owned();
    };
    // Another change by aed can be taken back first.
    let newer = Record::all().into_iter().find(|(_, _, record)| {
        let index = record
            .files
            .iter()
            .position(|file| file.real == target.real);
        index.is_some_and(|index| record.standing(index, Some(&now)) == Standing::Changed)
    });
    let command = newer.and_then(|(id, _, record)| undo_command(request, &id, &record));
    match command {
        Some(command) => {
            format!("was changed after that by aed; to take that back first: {command}")
        }
        None => "was changed after that, and aed does not overwrite newer work; edit it instead"
            .to_owned(),
    }
}

/// Lists the changes that can have been meant.
fn unknown_change(request: &Request, id: &str) -> Problem {
    const MAX_LISTED: usize = 5;
    let given = request
        .files
        .iter()
        .map(PathBuf::as_path)
        .chain([Path::new(id)]);
    let given: Vec<PathBuf> = given
        .filter_map(guard::real)
        .filter(|path| path.exists())
        .collect();
    let here_now = std::fs::canonicalize(".").unwrap_or_default();
    let found = Record::all().into_iter().filter(|(_, _, record)| {
        let mut files = record.files.iter();
        if given.is_empty() {
            record.directory == here_now
        } else {
            files.any(|file| given.contains(&file.real))
        }
    });
    let lines = found.take(MAX_LISTED).filter_map(|(id, age, record)| {
        let command = undo_command(request, &id, &record)?;
        Some(format!("\n  {}: {command}", kept::ago(age)))
    });
    let lines: Vec<String> = lines.collect();
    let known = match lines.as_slice() {
        [] => "; there is none that can be undone. Changes are kept for 7 days".to_owned(),
        lines => format!(". The last ones:{}", lines.concat()),
    };
    Problem::usage(format!(
        "no change is kept as '{id}'; 'aed undo' needs the id that the change has printed, and then its files{known}"
    ))
}

/// The edits of the standard input.
fn read_edits(request: &Request, work: &mut Work) -> Result<Vec<Edit>, Vec<Problem>> {
    let input = script::parse(&read_input()?, &request.mark);
    if request.command == Command::Apply
        && let Some(broken) = input.broken
        && let Ok(directory) = std::fs::canonicalize(".")
    {
        let mut batch = Batch::new(directory, shown_files(request), &input.edits);
        batch.missing = broken;
        work.batch = Some(batch);
    }
    if input.problems.is_empty() {
        Ok(input.edits)
    } else {
        Err(input.problems)
    }
}

fn shown_files(request: &Request) -> Vec<String> {
    let files = request.files.iter();
    files
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

/// The kept edits, with the corrections of the standard input.
fn corrected(request: &Request, work: &mut Work) -> Result<Vec<Edit>, Vec<Problem>> {
    let single = |problem| vec![problem];
    let id = request.id.as_deref().unwrap_or_default();
    let batch = Batch::load(id).map_err(single)?;
    let Some(batch) = batch else {
        return Err(vec![Problem::usage(format!(
            "no edits are kept as '{id}'; 'aed retry' needs the id that the failed command has printed, and then all files. Edits are kept for 7 days, or until they fit"
        ))]);
    };
    let here = std::fs::canonicalize(".").unwrap_or_default();
    if batch.directory != here {
        return Err(vec![Problem::usage(format!(
            "these edits are for {}; run the command there",
            plain(&batch.directory).display()
        ))]);
    }
    if let Some((name, before, now)) = batch.other_name(&request.files) {
        return Err(vec![Problem::usage(format!(
            "'@{name}' was {} for these edits and is {} now; if they are for the latter, give them to 'aed apply' again",
            plain(&before).display(),
            plain(&now).display()
        ))]);
    }
    let input = match io::stdin().is_terminal() {
        true => String::new(),
        false => read_input_soon()?,
    };
    work.id = Some(id.to_owned());
    work.is_unchanged = true;
    let batch = work.batch.insert(batch);
    let corrections = script::parse_corrections(&input, &request.mark)?;
    let edits = batch.corrected(corrections, &request.mark)?;
    *batch = Batch::new(here, shown_files(request), &edits);
    work.is_unchanged = false;
    Ok(edits)
}

/// Keeps what takes the change back. Returns the id.
fn save_undo(
    request: &Request,
    files: &[Opened],
    befores: &[Option<&[u8]>],
    changes: &[Change],
    data: &mut Data,
) -> Option<String> {
    let changed = || {
        let all = files.iter().zip(befores).zip(changes);
        all.filter(|(_, change)| change.is_changed())
    };
    changed().next()?;
    let result = std::fs::canonicalize(".").and_then(|directory| {
        let mut record = Record::new(directory);
        let root = request.root.as_ref().map(std::fs::canonicalize);
        record.root = root.transpose()?;
        for ((file, before), change) in changed() {
            let after = (!change.is_deleted).then_some(change.new_bytes.as_slice());
            let described = data.files.iter().find(|one| one.path == change.shown);
            let encoding = described.and_then(|one| one.encoding.clone());
            let real = file.target.real.clone();
            record.add(&change.shown, real, *before, after, encoding);
        }
        record.save()
    });
    match result {
        Ok(id) => {
            let paths = changed().map(|((file, _), _)| PathBuf::from(&file.target.shown));
            let mut args = arguments(request, "undo", &id, paths.collect());
            // Then the files count as generated from now on.
            let is_marked = changed().any(|(_, change)| marked_line(&change.new_text).is_some());
            if is_marked && !request.allows_generated {
                args.push("--allow-generated".into());
            }
            data.undo = ard::resume::json_args(&args);
            Some(id)
        }
        Err(error) => {
            let warning = format!("'aed undo' will not work for this change: {error}");
            data.warnings.push(warning);
            None
        }
    }
}

/// Takes back an earlier change.
fn undo(request: &Request, data: &mut Data) -> Result<String, Vec<Problem>> {
    let id = request.id.as_deref().unwrap_or_default();
    let record = Record::load(id).map_err(|problem| vec![problem])?;
    let Some(record) = record else {
        return Err(vec![unknown_change(request, id)]);
    };
    let command = || undo_command(request, id, &record).unwrap_or_default();
    if request.files.is_empty() {
        let message = format!("name the files that it changes back as well: {}", command());
        return Err(vec![Problem::usage(message)]);
    }
    let targets = check_paths(request).map_err(|mut problems| {
        // A name can be gone, but the files are still known.
        let is_unknown = |problem: &Problem| {
            let path = problem.path.as_deref().map(Path::new);
            path.is_some_and(|path| names::split(path).is_some() && names::find(path).is_err())
        };
        if problems.iter().all(is_unknown)
            && let Some(last) = problems.last_mut()
        {
            last.message += &format!("\nthe files of '{id}', without names: {}", command());
        }
        problems
    })?;
    let is_named = |real: &Path| targets.iter().any(|target| target.real == real);
    let is_recorded = |real: &Path| record.files.iter().any(|file| file.real == real);
    if !record.files.iter().all(|file| is_named(&file.real))
        || !targets.iter().all(|target| is_recorded(&target.real))
    {
        let message = format!(
            "a change is undone as a whole, and '{id}' is one of {}: {}",
            plural(record.files.len(), "file"),
            command()
        );
        return Err(vec![Problem::usage(message)]);
    }
    let opened = open_all(request, targets, |real| charset_of(&record, real), true);
    let (mut files, sources): (Vec<Opened>, Vec<Source>) = opened?;
    data.warnings.extend(left_overs(&files));
    let befores: Vec<Option<&[u8]>> = sources
        .iter()
        .map(|source| source.document.as_ref().map(Document::bytes))
        .collect();
    let index_of = |file: &Opened| {
        let mut recorded = record.files.iter();
        let index = recorded.position(|recorded| recorded.real == file.target.real);
        index.expect("the files were compared")
    };
    let standings: Vec<Standing> = files
        .iter()
        .zip(&befores)
        .map(|(file, now)| record.standing(index_of(file), *now))
        .collect();
    if standings
        .iter()
        .all(|standing| *standing == Standing::Undone)
    {
        let warning = format!("the files are as they were before '{id}' already");
        data.warnings.push(warning);
    } else {
        let changed = files.iter().zip(&standings);
        let changed = changed.filter(|(_, standing)| **standing == Standing::Other);
        let problems: Vec<Problem> = changed
            .map(|(file, _)| {
                let message = newer_work(request, &file.target);
                Problem::new(Code::Changed, message).in_file(&file.target.shown)
            })
            .collect();
        if !problems.is_empty() {
            return Err(problems);
        }
    }
    let mut changes = Vec::new();
    for ((file, source), standing) in files.iter().zip(&sources).zip(&standings) {
        let shown = &file.target.shown;
        let now = source.document.as_ref();
        if *standing == Standing::Undone {
            changes.push(Change::between(shown, now, now));
            continue;
        }
        let index = index_of(file);
        let old = record.restore(index, now.map_or(&[], Document::bytes));
        let old = old.map_err(|problem| vec![problem.in_file(shown)])?;
        let named = charset_of(&record, &file.target.real);
        let old = old.map(|old| Document::new(old, named));
        let old = old.transpose();
        let old = old.map_err(|problem| vec![problem.in_file(shown)])?;
        changes.push(Change::between(shown, now, old.as_ref()));
    }
    for (file, change) in files.iter_mut().zip(&changes) {
        file.is_modified = change.is_changed();
    }
    data.added = changes.iter().map(Change::added).sum();
    data.removed = changes.iter().map(Change::removed).sum();
    data.files = describe_files(&files, &sources, &changes, None, true);
    let redo = save_undo(request, &files, &befores, &changes, data);
    let plan = Plan {
        patches: Vec::new(),
        done: Vec::new(),
        moved: Vec::new(),
        warnings: Vec::new(),
    };
    let start = format!("undid {id}");
    let text = finish(
        request, &files, &befores, &changes, &plan, data, &start, redo,
    );
    write_all(&files, &befores, &changes, data)?;
    // While a deleted file is open, Windows still has it in its directory.
    drop(files);
    for file in &record.files {
        for directory in file.directories.iter().rev() {
            // Fails if there is something else in it by now.
            let _ = std::fs::remove_dir(directory);
        }
    }
    Ok(text)
}

fn check_paths(request: &Request) -> Result<Vec<Target>, Vec<Problem>> {
    if request.files.is_empty() {
        return Err(vec![Problem::usage(
            "name the files to edit on the command line, as in: aed apply src/a.rs <<'AED'",
        )]);
    }
    let guard = Guard::new(request.root.as_deref(), request.allows_generated);
    let guard = guard.map_err(|problem| vec![problem])?;
    let mut problems = Vec::new();
    let mut targets: Vec<Target> = Vec::new();
    for path in &request.files {
        match guard.check(path) {
            Ok(target) => match targets.iter_mut().find(|other| other.real == target.real) {
                // Named twice, perhaps by way of a link.
                Some(other) => other.other_names.push(target.shown),
                None => targets.push(target),
            },
            Err(mut problem) => {
                if problem.code == Code::OutsideRoot {
                    problem.message += &root_hint(request, &guard);
                }
                problems.push(problem);
            }
        }
    }
    for (index, target) in targets.iter().enumerate() {
        let same = |other: &&Target| store::is_same(&other.real, &target.real);
        if let Some(other) = targets[..index].iter().find(same) {
            let message = format!(
                "is the same file as {}, by another hard link; name only one of them",
                other.shown
            );
            problems.push(Problem::usage(message).in_file(&target.shown));
        }
    }
    if problems.is_empty() {
        Ok(targets)
    } else {
        Err(problems)
    }
}

/// The command that allows the directory all files are in.
fn root_hint(request: &Request, guard: &Guard) -> String {
    let mut common = guard.root().to_owned();
    for path in &request.files {
        let named = names::find(path).ok().flatten();
        let path = named.as_ref().map_or(path, |named| &named.whole);
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        let Ok(parent) = std::fs::canonicalize(parent.unwrap_or(Path::new("."))) else {
            return String::new();
        };
        while !parent.starts_with(&common) {
            if !common.pop() {
                return String::new();
            }
        }
    }
    let common = plain(&common);
    if common.parent().is_none() {
        return "; to allow another directory, add '--root DIR'".to_owned();
    }
    if let Some(id) = &request.id {
        let mut request = request.clone();
        request.root = Some(common);
        let args = arguments(&request, request.command.name(), id, request.files.clone());
        let command = ard::resume::command_line(&args);
        return command.map_or(String::new(), |command| match request.command {
            Command::Retry => format!("; to allow it: {command} <<'AED'"),
            _ => format!("; to allow it: {command}"),
        });
    }
    let mut args: Vec<std::ffi::OsString> = vec!["aed".into(), request.command.name().into()];
    args.extend(["--root".into(), common.into()]);
    if request.edits.is_some() {
        let root = ard::resume::command_line(&args[2..]);
        return root.map_or(String::new(), |root| format!("; to allow it, add {root}"));
    }
    args.extend(request.files.iter().map(|path| path.into()));
    match ard::resume::command_line(&args) {
        Some(command) => format!("; to allow it: {command} <<'AED'"),
        None => String::new(),
    }
}

/// Reads the corrections. Some programs leave standard input open without ever
/// writing to it, and here it is easy to forget that nothing is something to
/// say, too.
fn read_input_soon() -> Result<String, Vec<Problem>> {
    const MAX_WAIT: Duration = Duration::from_secs(10);
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || sender.send(read_input()));
    receiver.recv_timeout(MAX_WAIT).unwrap_or_else(|_| {
        Err(vec![Problem::usage(
            "no corrections arrived on standard input; to run the edits again as they are, add </dev/null",
        )])
    })
}

fn read_input() -> Result<String, Vec<Problem>> {
    let mut input = io::stdin().lock();
    if input.is_terminal() {
        return Err(vec![Problem::usage(
            "give the edits on standard input, as in: aed apply FILE <<'AED'. 'aed skills apply' explains the edits",
        )]);
    }
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes).map_err(|error| {
        vec![Problem::new(
            Code::Io,
            format!("cannot read standard input: {error}"),
        )]
    })?;
    // PowerShell can put one before what it passes on.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    String::from_utf8(bytes.to_vec()).map_err(|error| {
        let before = &error.as_bytes()[..error.utf8_error().valid_up_to()];
        let line = before.iter().filter(|byte| **byte == b'\n').count() + 1;
        vec![Problem::new(Code::Encoding, "standard input is not UTF-8").at_input(line)]
    })
}

fn open_all(
    request: &Request,
    targets: Vec<Target>,
    encoding: impl Fn(&Path) -> Option<Charset>,
    is_writing: bool,
) -> Result<(Vec<Opened>, Vec<Source>), Vec<Problem>> {
    let guard = Guard::new(request.root.as_deref(), request.allows_generated);
    let guard = guard.map_err(|problem| vec![problem])?;
    // Always in the same order, so that two programs never wait for each
    // other.
    let mut order: Vec<usize> = (0..targets.len()).collect();
    order.sort_by(|a, b| targets[*a].real.cmp(&targets[*b].real));
    let mut opened: Vec<Option<(Opened, Source)>> = targets.iter().map(|_| None).collect();
    let mut problems = Vec::new();
    for index in order {
        let target = &targets[index];
        match open(target, &guard, encoding(&target.real), is_writing) {
            Ok(file) => opened[index] = Some(file),
            Err(problem) => problems.push(problem.in_file(&target.shown)),
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(opened.into_iter().flatten().unzip())
}

fn open(
    target: &Target,
    guard: &Guard,
    encoding: Option<Charset>,
    is_writing: bool,
) -> Result<(Opened, Source), Problem> {
    let failed = |error: io::Error| Problem::new(Code::Io, error.to_string());
    let file = |document, lock: Option<Locked>, links| {
        let opened = Opened {
            target: target.clone(),
            is_modified: false,
            links,
            _lock: lock,
        };
        let mut source = Source::new(target.shown.clone(), document);
        source.other_names.clone_from(&target.other_names);
        (opened, source)
    };
    let mut lock = match store::open(&target.real, is_writing) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            guard.check_generated(target, "")?;
            return Ok(file(None, None, 1));
        }
        Err(error) => return Err(failed(error)),
    };
    let bytes = lock.read(MAX_BYTES).map_err(failed)?;
    let document = Document::new(bytes, encoding)?;
    guard.check_generated(target, document.text())?;
    if is_writing && lock.is_read_only(&target.real).map_err(failed)? {
        return Err(Problem::new(Code::Io, "is read-only"));
    }
    let links = lock.link_count();
    Ok(file(Some(document), Some(lock), links))
}

fn left_overs(files: &[Opened]) -> Vec<String> {
    let parents = files.iter().filter_map(|file| file.target.real.parent());
    let mut parents: Vec<&Path> = parents.collect();
    parents.sort_unstable();
    parents.dedup();
    let found = parents.into_iter().flat_map(store::left_over);
    let found: Vec<String> = found
        .map(|path| plain(&path).display().to_string())
        .collect();
    if found.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "aed was stopped earlier while it wrote; the old files are still there: {}",
        found.join(", ")
    )]
}

fn changes(
    files: &[Opened],
    sources: &[Source],
    plan: &Plan,
    encoding: Option<Charset>,
) -> Result<Vec<Change>, Vec<Problem>> {
    let mut problems = Vec::new();
    let mut changes = Vec::new();
    for ((file, source), patches) in files.iter().zip(sources).zip(&plan.patches) {
        let shown = &file.target.shown;
        let empty = Document::empty(encoding);
        let document = source.document.as_ref();
        if document.is_none() && patches.is_empty() {
            problems.push(Problem::new(Code::Io, "no such file").in_file(shown));
            continue;
        }
        match document.unwrap_or(&empty).apply(patches) {
            Ok(bytes) => changes.push(Change::new(shown, document, patches, bytes)),
            Err(mut problem) => {
                if let Some(done) = blamed(plan, patches) {
                    problem.edit = Some(done.index);
                    problem.input_line = (done.line > 0).then_some(done.line);
                    problem.op = Some(done.keyword);
                }
                problems.push(problem.in_file(shown));
            }
        }
    }
    if problems.is_empty() {
        Ok(changes)
    } else {
        Err(problems)
    }
}

/// The edit that a problem of a file comes from, if it can only be one.
fn blamed<'a>(plan: &'a Plan, patches: &[crate::document::Patch]) -> Option<&'a Done> {
    let first = patches.first()?.edit;
    let is_one = patches.iter().all(|patch| patch.edit == first);
    let mut done = plan.done.iter();
    done.find(|done| is_one && done.index == first)
}

fn describe_files(
    files: &[Opened],
    sources: &[Source],
    changes: &[Change],
    encoding: Option<Charset>,
    is_writing: bool,
) -> Vec<FileData> {
    let all = files.iter().zip(sources).zip(changes);
    all.map(|((file, source), change)| {
        let document = source.document.as_ref();
        let status = if change.is_new {
            Status::Created
        } else if change.is_deleted {
            Status::Deleted
        } else if change.is_changed() {
            Status::Modified
        } else {
            Status::Unchanged
        };
        let ending = document.and_then(Document::line_ending);
        FileData {
            path: file.target.shown.clone(),
            resolved_path: (file.target.is_linked || file.target.name.is_some())
                .then(|| plain(&file.target.real).to_string_lossy().into_owned()),
            status,
            outcome: match (is_writing, status) {
                (_, Status::Unchanged) => Outcome::Untouched,
                (true, _) => Outcome::Written,
                (false, _) => Outcome::Planned,
            },
            added: change.added(),
            removed: change.removed(),
            encoding: Some(match document {
                Some(document) => document.encoding_name(),
                None => encoding.unwrap_or(Charset::Utf8).name(),
            }),
            line_ending: match ending {
                Some((_, false)) => Some("mixed"),
                Some((LineEnding::Lf, true)) => Some("lf"),
                Some((LineEnding::Crlf, true)) => Some("crlf"),
                None if change.is_new && !change.runs.is_empty() => Some("lf"),
                None => None,
            },
            diff: None,
            diff_truncated: false,
            backup: None,
        }
    })
    .collect()
}

fn describe_edits(sources: &[Source], changes: &[Change], plan: &Plan) -> Vec<EditData> {
    // Where the new text of each patch starts.
    let starts: Vec<Vec<usize>> = plan
        .patches
        .iter()
        .map(|patches| {
            let mut shift = 0_isize;
            let starts = patches.iter().map(|patch| {
                let start = patch.start.strict_add_signed(shift);
                shift += patch.new.len() as isize - (patch.end - patch.start) as isize;
                start
            });
            starts.collect()
        })
        .collect();
    let describe = |hit: &plan::Hit| {
        let source = &sources[hit.source];
        let target = hit.target();
        let patch = &plan.patches[target][hit.patch];
        let document = source.document.as_ref();
        let line = |at: usize| document.map_or(1, |document| document.line_of(at));
        let (start, end) = (line(hit.range.start), line(hit.range.end));
        // Without the line breaks and the comma around it.
        let new = patch.new.as_str();
        let inner = new.trim_start_matches([',', '\n']);
        let from = if new.contains('\n') {
            starts[target][hit.patch] + new.len() - inner.len()
        } else {
            starts[target][hit.patch]
        };
        let to = from + inner.trim_end_matches('\n').len();
        let text = &changes[target].new_text;
        let new_line = |at: usize| {
            let before = &text.as_bytes()[..at.min(text.len())];
            before.iter().filter(|byte| **byte == b'\n').count() + 1
        };
        let is_empty = inner.is_empty();
        let mut lines = (!is_empty).then(|| (new_line(from), new_line(to)));
        if let Some(moved) = &hit.moved {
            // Of a patch that another edit has made.
            let first = new_line(starts[target][hit.patch]);
            let of = |lines: &Range<usize>| (first + lines.start, first + lines.end - 1);
            lines = moved.lines.as_ref().map(of);
        }
        HitData {
            path: source.shown.clone(),
            start,
            end,
            new_start: lines.map(|(start, _)| start),
            new_end: lines.map(|(_, end)| end),
            new_path: (target != hit.source).then(|| sources[target].shown.clone()),
            symbol: document
                .and_then(|_| source.symbol_at(start))
                .map(|symbol| symbol.name.clone()),
        }
    };
    let edits = plan.done.iter().map(|done| {
        let hits: Vec<HitData> = done.hits.iter().take(MAX_HITS).map(describe).collect();
        let mut moved = plan.moved.iter();
        let moved = moved.find(|moved| moved.edit == done.index);
        let lines = hits
            .first()
            .and_then(|hit| Some((hit.new_start?, hit.new_end?)));
        let moved = moved.zip(lines);
        EditData {
            index: done.index,
            input_line: (done.line > 0).then_some(done.line),
            op: done.keyword,
            expected: done.expected,
            total_hits: done.hits.len(),
            indentation_adjusted: done.is_indented,
            moved: moved.map(|(moved, lines)| checks::check(moved, changes, lines)),
            hits,
        }
    });
    edits.collect()
}

fn write_all(
    files: &[Opened],
    befores: &[Option<&[u8]>],
    changes: &[Change],
    data: &mut Data,
) -> Result<(), Vec<Problem>> {
    let mut to_write = Vec::new();
    let mut indexes = Vec::new();
    let mut others: Vec<(&Path, &[u8])> = Vec::new();
    let mut other_indexes = Vec::new();
    for (index, (file, change)) in files.iter().zip(changes).enumerate() {
        let before = befores[index];
        if file.is_modified {
            indexes.push(index);
            to_write.push(store::Change {
                path: &file.target.real,
                before,
                after: (!change.is_deleted).then_some(&change.new_bytes),
            });
        } else if let Some(before) = before {
            other_indexes.push(index);
            others.push((&file.target.real, before));
        }
    }
    if to_write.is_empty() {
        return Ok(());
    }
    let result = store::write(&to_write, &others, &mut |_| Ok(()));
    let Err(failure) = result else {
        return Ok(());
    };
    for file in &mut data.files {
        file.outcome = Outcome::Untouched;
        file.diff = None;
        file.diff_truncated = false;
    }
    if let Some(path) = data.diff_file.take() {
        let _ = std::fs::remove_file(path);
    }
    forget_undo(data);
    let shown = |index: usize| files[index].target.shown.as_str();
    indexes.extend(other_indexes);
    match failure {
        Failure::Changed(changed) => {
            let message =
                "was changed by another program after aed had read it; run the command again";
            let problem = |index: usize| Problem::new(Code::Changed, message).in_file(shown(index));
            let changed: Vec<Problem> = changed.iter().map(|one| problem(indexes[*one])).collect();
            Err(changed)
        }
        Failure::Prepare { index, error } => Err(vec![
            Problem::new(Code::Io, error.to_string()).in_file(shown(indexes[index])),
        ]),
        Failure::Write {
            index,
            error,
            outcomes,
        } => {
            let mut problems = Vec::new();
            let mut is_partial = false;
            for (one, outcome) in outcomes.into_iter().enumerate() {
                let file = &mut data.files[indexes[one]];
                match outcome {
                    store::Outcome::Untouched => {}
                    store::Outcome::Restored => file.outcome = Outcome::Restored,
                    store::Outcome::NotRestored { backup, reason } => {
                        is_partial = true;
                        file.outcome = Outcome::RestoreFailed;
                        file.backup = backup.map(|path| plain(&path).display().to_string());
                        let message = format!("could not be put back: {reason}");
                        problems.push(Problem::new(Code::Partial, message).in_file(&file.path));
                    }
                }
            }
            let code = if is_partial {
                Code::Partial
            } else {
                Code::RolledBack
            };
            problems.insert(
                0,
                Problem::new(code, error.to_string()).in_file(shown(indexes[index])),
            );
            Err(problems)
        }
    }
}

/// Makes the text output, which begins with `start`, and the diffs of the JSON
/// output.
#[allow(clippy::too_many_arguments)]
fn finish(
    request: &Request,
    files: &[Opened],
    befores: &[Option<&[u8]>],
    changes: &[Change],
    plan: &Plan,
    data: &mut Data,
    start: &str,
    undo: Option<String>,
) -> String {
    let mut notes: Vec<String> = files.iter().map(note).collect();
    let mut known: Vec<&str> = Vec::new();
    for (file, note) in files.iter().zip(&mut notes) {
        // Whoever reads this may not know, so it is said once.
        if let Some((name, directory)) = &file.target.name
            && !known.contains(&name.as_str())
        {
            known.push(name);
            let _ = write!(note, " | @{name} is {}", plain(directory).display());
        }
    }
    let mut text = String::new();
    let is_cut = if request.is_json {
        for ((file, change), old) in data.files.iter_mut().zip(changes).zip(befores) {
            if change.is_changed() {
                let old = old.unwrap_or_default();
                let patch = String::from_utf8(change.patch(Some(old)));
                let patch = patch
                    .unwrap_or_else(|_| String::from_utf8_lossy(&change.patch(None)).into_owned());
                file.diff = Some(patch);
            }
        }
        report::limit_diffs(&mut data.files, request.max_chars)
    } else {
        let moves = moved_lines(plan, data);
        let body = report::body(changes, &notes, &moves, request.max_chars);
        let count = changes.iter().filter(|change| change.is_changed()).count();
        let undo = undo.map_or(String::new(), |id| format!(" (undo: {id})"));
        let _ = match count {
            0 => writeln!(text, "{start}, but the new text is the same as the old"),
            count => writeln!(
                text,
                "{start} in {}, +{} -{}{undo}",
                plural(count, "file"),
                data.added,
                data.removed
            ),
        };
        text += &body.text;
        for (done, edit) in plan.done.iter().zip(&data.edits) {
            if let Some(moved) = &edit.moved {
                let _ = writeln!(text, "edit {}: {}", done.index, moved.summary());
                for note in moved.notes() {
                    let _ = writeln!(text, "check: {note}");
                }
            }
            // Says how far a block reaches, since only its ends were given.
            if done.keyword == "block" {
                for hit in &edit.hits {
                    let _ = writeln!(
                        text,
                        "edit {} replaced lines {}-{} of {}",
                        done.index, hit.start, hit.end, hit.path
                    );
                }
            }
        }
        let indented = plan.done.iter().filter(|done| done.is_indented);
        for done in indented {
            let what = match done.keyword {
                "symbol" => "the new code was moved to the indentation of the old one",
                _ => {
                    "only the indentation of the old text was different; the new text got that of the file"
                }
            };
            let _ = writeln!(text, "edit {}: {what}", done.index);
        }
        body.is_cut
    };
    if is_cut {
        let all = changes
            .iter()
            .zip(befores)
            .filter(|(change, _)| change.is_changed());
        let patches: Vec<u8> = all
            .flat_map(|(change, old)| change.patch(Some(old.unwrap_or_default())))
            .collect();
        match kept::save(Kind::Diff, &patches) {
            Ok((_, path)) => {
                let _ = writeln!(text, "full diff: {}", path.display());
                data.diff_file = Some(path.display().to_string());
            }
            Err(error) => {
                let warning = format!("the full diff could not be saved: {error}");
                data.warnings.push(warning);
            }
        }
    }
    push_warnings(&mut text, &data.warnings);
    // The id and the files are not enough then.
    let needs_more = |args: &&Vec<String>| {
        request.root.is_some() || args.iter().any(|arg| arg == "--allow-generated")
    };
    if let Some(args) = data.undo.as_ref().filter(needs_more) {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        if let Some(command) = ard::resume::command_line(&args) {
            let _ = writeln!(text, "to undo: {command}");
        }
    }
    text
}

/// For each file, the lines that moves have taken away and put there.
fn moved_lines(plan: &Plan, data: &Data) -> Vec<report::Moves> {
    let mut files: Vec<report::Moves> = Vec::new();
    files.resize_with(data.files.len(), report::Moves::default);
    for moved in &plan.moved {
        let mut edits = data.edits.iter().filter(|edit| edit.index == moved.edit);
        let Some(made) = edits.next().and_then(|edit| edit.moved.as_ref()) else {
            continue;
        };
        let goal = match moved.source == moved.to {
            true => format!(" to line {}", made.new_start),
            false => format!(" to {}:{}", made.new_path, made.new_start),
        };
        let gone = moved.gone.iter().map(|lines| (lines.clone(), goal.clone()));
        files[moved.source].gone.extend(gone);
        if moved.is_verbatim {
            files[moved.to].same.push(made.new_start - 1..made.new_end);
        }
    }
    files
}

/// What is unusual about a file.
fn note(file: &Opened) -> String {
    let mut note = String::new();
    if file.target.is_linked {
        let _ = write!(note, " | link to {}", plain(&file.target.real).display());
    }
    if file.links > 1 && file.is_modified {
        let _ = write!(
            note,
            " | had {}, only this one is changed",
            plural(file.links as usize, "name")
        );
    }
    note
}
