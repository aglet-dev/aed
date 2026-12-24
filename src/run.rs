//! Carries out one command: checks, reads, plans, writes and reports.

use std::fmt::Write as _;
use std::io::{self, IsTerminal, Read};
use std::path::{Path, PathBuf};

use crate::change::Change;
use crate::document::{Charset, Document, LineEnding, MAX_BYTES, Patch};
use crate::guard::{Guard, Target, plain};
use crate::js;
use crate::lines;
use crate::plan::{self, Done, Plan, Source, plural};
use crate::problem::{Code, Exit, Problem, exit_of};
use crate::report::{self, Data, EditData, FileData, HitData, MAX_HITS, Outcome, Status};
use crate::script::{self, Edit};
use crate::store::{self, Failure, Locked};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Apply,
    Diff,
    Replace,
    /// A script. `is_dry` shows what it would do.
    Run {
        is_dry: bool,
    },
}

impl Command {
    pub fn name(self) -> &'static str {
        match self {
            Self::Apply => "apply",
            Self::Diff => "diff",
            Self::Replace => "replace",
            Self::Run { .. } => "run",
        }
    }
}

#[derive(Debug)]
pub struct Request {
    pub command: Command,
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

pub fn run(request: &Request) -> Response {
    let mut data = Data::default();
    match carry_out(request, &mut data) {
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
        Err(problems) => {
            data.problems = problems;
            failed(request, &data)
        }
    }
}

fn failed(request: &Request, data: &Data) -> Response {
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
        (_, Command::Diff | Command::Run { is_dry: true }) => "this would write nothing",
        _ => "nothing written",
    };
    let mut error = format!("{what}, exit {}\n", exit as u8);
    for problem in &data.problems {
        let _ = writeln!(error, "{problem}");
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

fn carry_out(request: &Request, data: &mut Data) -> Result<String, Vec<Problem>> {
    let single = |problem| vec![problem];
    script::check_mark(&request.mark).map_err(single)?;
    let encoding = request.encoding.as_deref().map(Charset::named);
    let encoding = encoding.transpose().map_err(single)?;
    if let Command::Run { is_dry } = request.command {
        return run_script(request, data, encoding, !is_dry);
    }
    let targets = check_paths(request)?;
    // Only now, when it is clear that no file with secrets is meant.
    let edits = match &request.edits {
        Some(edits) => edits.clone(),
        None => script::parse(&read_input()?, &request.mark)?,
    };
    let is_writing = request.command != Command::Diff;
    let opened = open_all(request, targets, encoding, is_writing)?;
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
    // Before anything is written, so that no mistake here can make a success
    // look like a failure.
    let text = finish(request, &files, &sources, &changes, &plan, data);
    if is_writing {
        write_all(&files, &sources, &changes, data)?;
    }
    Ok(text)
}

/// Runs a script on copies of the files, then writes those that it changed.
fn run_script(
    request: &Request,
    data: &mut Data,
    encoding: Option<Charset>,
    is_writing: bool,
) -> Result<String, Vec<Problem>> {
    if request.files.is_empty() {
        return Err(vec![Problem::usage(
            "name the files that the script may change, as in: aed run src/a.rs <<'JS'",
        )]);
    }
    let guard = Guard::new(request.root.as_deref(), request.allows_generated);
    let session = js::Session::new(guard.map_err(|one| vec![one])?, &request.files, encoding)?;
    let script = read_input()?;
    let outcome = js::run(session, &script).map_err(|(mut problem, printed)| {
        if let Some(line) = problem.input_line.take() {
            let path = problem
                .path
                .take()
                .map_or(String::new(), |path| path + ": ");
            problem.message = format!("script line {line}: {path}{}", problem.message);
        }
        if !printed.is_empty() {
            problem.message += &format!("\nprinted before that:\n{}", printed.trim_end());
        }
        vec![problem]
    })?;
    let mut targets = Vec::new();
    let mut texts = Vec::new();
    for copy in outcome.copies {
        let old = copy.document.as_ref().map(Document::text);
        if let Some(new) = copy.text.filter(|new| old != Some(new)) {
            targets.push(copy.target);
            texts.push((copy.document, new));
        }
    }
    let mut text = outcome.printed;
    if targets.is_empty() {
        text += "the script changed nothing\n";
        return Ok(text);
    }
    // From here on the files are locked, and have to be as the script saw them.
    let (mut files, sources) = open_all(request, targets, encoding, is_writing)?;
    let mut patches = Vec::new();
    for (source, (before, new)) in sources.iter().zip(&texts) {
        let bytes = |document: Option<&Document>| document.map(|one| one.bytes().to_vec());
        if bytes(source.document.as_ref()) != bytes(before.as_ref()) {
            let message = "was changed by another program meanwhile; run the command again";
            return Err(vec![
                Problem::new(Code::Changed, message).in_file(&source.shown),
            ]);
        }
        let changes = lines::changes(source.text(), new).into_iter();
        let changes = changes.map(|change| Patch {
            start: change.old.start,
            end: change.old.end,
            new: new[change.new].to_owned(),
            edit: 1,
        });
        patches.push(changes.collect());
    }
    let plan = Plan {
        patches,
        done: Vec::new(),
        warnings: Vec::new(),
    };
    data.warnings.extend(left_overs(&files));
    let changes = changes(&files, &sources, &plan, encoding)?;
    for (file, change) in files.iter_mut().zip(&changes) {
        file.is_modified = change.is_changed();
    }
    data.added = changes.iter().map(Change::added).sum();
    data.removed = changes.iter().map(Change::removed).sum();
    data.files = describe_files(&files, &sources, &changes, encoding, is_writing);
    text += &finish(request, &files, &sources, &changes, &plan, data);
    if is_writing {
        write_all(&files, &sources, &changes, data)?;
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

fn read_input() -> Result<String, Vec<Problem>> {
    let mut input = io::stdin().lock();
    if input.is_terminal() {
        return Err(vec![Problem::usage(
            "give the edits on standard input, as in: aed apply FILE <<'AED'. 'aed --help' shows how",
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
    encoding: Option<Charset>,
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
        match open(target, &guard, encoding, is_writing) {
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
        } else if change.is_changed() {
            Status::Modified
        } else {
            Status::Unchanged
        };
        let ending = document.and_then(Document::line_ending);
        FileData {
            path: file.target.shown.clone(),
            resolved_path: file
                .target
                .is_linked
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
        let patch = &plan.patches[hit.source][hit.patch];
        let document = source.document.as_ref();
        let line = |at: usize| document.map_or(1, |document| document.line_of(at));
        let (start, end) = (line(hit.range.start), line(hit.range.end));
        // Without the line breaks and the comma around it.
        let new = patch.new.as_str();
        let inner = new.trim_start_matches([',', '\n']);
        let from = if new.contains('\n') {
            starts[hit.source][hit.patch] + new.len() - inner.len()
        } else {
            starts[hit.source][hit.patch]
        };
        let to = from + inner.trim_end_matches('\n').len();
        let text = &changes[hit.source].new_text;
        let new_line = |at: usize| {
            let before = &text.as_bytes()[..at.min(text.len())];
            before.iter().filter(|byte| **byte == b'\n').count() + 1
        };
        let is_empty = inner.is_empty();
        HitData {
            path: source.shown.clone(),
            start,
            end,
            new_start: (!is_empty).then(|| new_line(from)),
            new_end: (!is_empty).then(|| new_line(to)),
            symbol: document
                .and_then(|_| source.symbol_at(start))
                .map(|symbol| symbol.name.clone()),
        }
    };
    plan.done
        .iter()
        .map(|done| EditData {
            index: done.index,
            input_line: (done.line > 0).then_some(done.line),
            op: done.keyword,
            expected: done.expected,
            hits: done.hits.iter().take(MAX_HITS).map(describe).collect(),
            total_hits: done.hits.len(),
        })
        .collect()
}

fn write_all(
    files: &[Opened],
    sources: &[Source],
    changes: &[Change],
    data: &mut Data,
) -> Result<(), Vec<Problem>> {
    let mut to_write = Vec::new();
    let mut indexes = Vec::new();
    let mut others: Vec<(&Path, &[u8])> = Vec::new();
    let mut other_indexes = Vec::new();
    for (index, (file, change)) in files.iter().zip(changes).enumerate() {
        let before = sources[index].document.as_ref().map(Document::bytes);
        if file.is_modified {
            indexes.push(index);
            to_write.push(store::Change {
                path: &file.target.real,
                before,
                after: &change.new_bytes,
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

/// Makes the text output, and the diffs of the JSON output.
fn finish(
    request: &Request,
    files: &[Opened],
    sources: &[Source],
    changes: &[Change],
    plan: &Plan,
    data: &mut Data,
) -> String {
    let notes: Vec<String> = files.iter().map(note).collect();
    let mut text = String::new();
    let is_cut = if request.is_json {
        for (file, change) in data.files.iter_mut().zip(changes) {
            if change.is_changed() {
                let source = sources.iter().find(|source| source.shown == file.path);
                let old = source.and_then(|source| source.document.as_ref());
                let old = old.map(Document::bytes).unwrap_or_default();
                let patch = String::from_utf8(change.patch(Some(old)));
                let patch = patch
                    .unwrap_or_else(|_| String::from_utf8_lossy(&change.patch(None)).into_owned());
                file.diff = Some(patch);
            }
        }
        report::limit_diffs(&mut data.files, request.max_chars)
    } else {
        let body = report::body(changes, &notes, request.max_chars);
        let count = changes.iter().filter(|change| change.is_changed()).count();
        let edits = plural(plan.done.len(), "edit");
        let verb = match request.command {
            Command::Diff => "would apply",
            _ => "applied",
        };
        let _ = match count {
            count if matches!(request.command, Command::Run { .. }) => writeln!(
                text,
                "{} {}, +{} -{}",
                match request.command {
                    Command::Run { is_dry: true } => "would change",
                    _ => "changed",
                },
                plural(count, "file"),
                data.added,
                data.removed
            ),
            0 => writeln!(
                text,
                "{verb} {edits}, but the new text is the same as the old"
            ),
            count => writeln!(
                text,
                "{verb} {edits} in {}, +{} -{}",
                plural(count, "file"),
                data.added,
                data.removed
            ),
        };
        text += &body.text;
        for (done, edit) in plan.done.iter().zip(&data.edits) {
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
        body.is_cut
    };
    if is_cut {
        let all = changes
            .iter()
            .zip(sources)
            .filter(|(change, _)| change.is_changed());
        let patches: Vec<u8> = all
            .flat_map(|(change, source)| {
                let old = source.document.as_ref().map(Document::bytes);
                change.patch(Some(old.unwrap_or_default()))
            })
            .collect();
        match report::save_patch(&patches) {
            Ok(path) => {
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
    text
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
