//! Finds the place of every edit, and works out the new text.
//!
//! All edits are matched against the files as they are, never against what
//! another edit makes of them. So all mistakes can be found at once.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::Path;

use ard::language::Language;
use ard::search::grep_syntax;
use ard::symbol::{self, Name};
use ard::syntax::{self, Kind, Parsed, Symbol};
use regex::RegexBuilder;

use crate::document::{Document, Patch, spliced};
use crate::guard::is_same_path;
use crate::head::Head;
use crate::indent::{self, Fit};
use crate::json::{self, Lookup, New};
use crate::markdown;
use crate::moves::{self, Moved, Pending};
use crate::nearest::{self, Nearest};
use crate::problem::{Candidate, Code, Problem};
use crate::report;
use crate::script::{self, Action, Body, Count, Edit, Op, Scope, Search, Target};
use crate::template;
use crate::xml::{self, Xml};

/// Places that are listed when there are more than expected.
const MAX_CANDIDATES: usize = 5;
const MAX_SUGGESTIONS: usize = 5;
/// Shorter new text can be in the file by chance.
const MIN_APPLIED: usize = 8;
/// Shorter lines are the same by chance.
const MIN_LINE: usize = 5;
/// A place of so few lines is shown as a whole.
const MAX_SHOWN: usize = 15;
/// Of a line that is quoted in a message.
const MAX_QUOTED: usize = 200;

/// A file of the command line.
#[derive(Debug)]
pub struct Source {
    pub shown: String,
    /// Other paths of it on the command line.
    pub other_names: Vec<String>,
    /// `None` if there is no such file yet.
    pub document: Option<Document>,
    parsed: OnceCell<Option<Parsed>>,
    xml: OnceCell<Result<Xml, String>>,
}

impl Source {
    pub fn new(shown: String, document: Option<Document>) -> Self {
        Self {
            shown,
            other_names: Vec::new(),
            document,
            parsed: OnceCell::new(),
            xml: OnceCell::new(),
        }
    }

    pub fn text(&self) -> &str {
        self.document.as_ref().map_or("", Document::text)
    }

    /// The functions and types, if the language is known.
    pub fn parsed(&self) -> Option<&Parsed> {
        let parse = || syntax::parse_text(Path::new(&self.shown), self.text()).ok();
        self.parsed.get_or_init(parse).as_ref()
    }

    fn xml(&self) -> Result<&Xml, &String> {
        self.xml.get_or_init(|| xml::parse(self.text())).as_ref()
    }

    /// Whether a path in the input means this file.
    pub fn is_called(&self, path: &str) -> bool {
        let mut names = self.other_names.iter().chain([&self.shown]);
        names.any(|name| is_same_path(Path::new(name), Path::new(path)))
    }

    /// The function or type that a line is in.
    pub fn symbol_at(&self, line: usize) -> Option<&Symbol> {
        innermost(&self.parsed()?.symbols, line)
    }
}

pub fn innermost(symbols: &[Symbol], line: usize) -> Option<&Symbol> {
    symbols
        .iter()
        .filter(|symbol| symbol.kind != Kind::Block && symbol.holds(line))
        .min_by_key(|symbol| symbol.end - symbol.start)
}

/// A place that an edit has changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Index of the file.
    pub source: usize,
    /// In the old text.
    pub range: Range<usize>,
    /// Which of the patches of the file it is.
    pub patch: usize,
    /// If the new text went to another place: `patch` is one of that file.
    pub moved: Option<MovedTo>,
}

impl Hit {
    /// Index of the file that has the new text.
    pub fn target(&self) -> usize {
        self.moved.as_ref().map_or(self.source, |to| to.source)
    }
}

/// Where the new text of an edit is after a move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedTo {
    pub source: usize,
    /// Lines of the patch, from 0. `None` if the edit has deleted its text.
    pub lines: Option<Range<usize>>,
}

/// What one edit does.
#[derive(Debug)]
pub struct Done {
    pub index: usize,
    pub line: usize,
    pub keyword: &'static str,
    /// `None` for any number.
    pub expected: Option<usize>,
    pub hits: Vec<Hit>,
    /// Only the indentation of the old text was different, or the new code was
    /// moved to where the old one stood.
    pub is_indented: bool,
}

#[derive(Debug)]
pub struct Plan {
    /// For each file, in order and without overlaps.
    pub patches: Vec<Vec<Patch>>,
    pub done: Vec<Done>,
    pub moved: Vec<Moved>,
    pub warnings: Vec<String>,
}

/// JSON edits of one file, joined before they are written.
struct JsonFile {
    json: json::Json,
    style: json::Style,
    /// By the start of the object or array.
    pending: BTreeMap<usize, (Vec<String>, json::Pending)>,
}

pub struct Planner<'a> {
    pub sources: &'a [Source],
    pub edits: &'a [Edit],
    pub patches: Vec<Vec<Patch>>,
    pub done: Vec<Done>,
    /// Moves, which are made after all other edits.
    pub moves: Vec<Pending>,
    pub moved: Vec<Moved>,
    json: HashMap<usize, JsonFile>,
    /// Elements to add, by file and element.
    xml: BTreeMap<(usize, usize), Vec<(usize, Body)>>,
    /// Things that an edit gives a value to, by file.
    claimed: HashMap<(usize, String), usize>,
    pub warnings: Vec<String>,
}

pub type Failed = Vec<Problem>;

pub fn one<T>(problem: Problem) -> Result<T, Failed> {
    Err(vec![problem])
}

pub fn plan(sources: &[Source], edits: &[Edit]) -> Result<Plan, Vec<Problem>> {
    let mut planner = Planner {
        sources,
        edits,
        patches: vec![Vec::new(); sources.len()],
        done: Vec::new(),
        moves: Vec::new(),
        moved: Vec::new(),
        json: HashMap::new(),
        xml: BTreeMap::new(),
        claimed: HashMap::new(),
        warnings: Vec::new(),
    };
    let mut problems = Vec::new();
    let mut used = vec![false; sources.len()];
    let labelled = |edit: &Edit, problem: Problem| Problem {
        edit: Some(edit.index),
        input_line: (edit.line > 0).then_some(edit.line),
        op: Some(edit.op.keyword()),
        ..problem
    };
    for edit in edits {
        if let Op::Refused(message) = &edit.op {
            problems.push(labelled(edit, Problem::usage(message.clone())));
            continue;
        }
        let only = (edit.target == Target::Only && sources.len() > 1)
            .then(|| moves::only_source(sources, &edit.op))
            .flatten();
        let selected = match only.map_or_else(|| select(sources, &edit.target), |one| Ok(vec![one]))
        {
            Ok(selected) => selected,
            Err(problem) => {
                problems.push(labelled(edit, problem));
                continue;
            }
        };
        for index in &selected {
            used[*index] = true;
        }
        planner.done.push(Done {
            index: edit.index,
            line: edit.line,
            keyword: edit.op.keyword(),
            expected: match &edit.op {
                Op::Replace(search, _)
                | Op::Regex(search, _)
                | Op::Delete(search)
                | Op::Before(search, _)
                | Op::After(search, _) => match search.count {
                    Count::Exactly(count) => Some(count),
                    Count::All => None,
                },
                _ => Some(selected.len()),
            },
            hits: Vec::new(),
            is_indented: false,
        });
        if edit.op.new_text().is_some_and(script::holds_block) {
            planner.warnings.push(format!(
                "edit {}: the text that was written has a SEARCH/REPLACE block in it; if that was meant as an edit, put '@@ file PATH' before it",
                edit.index
            ));
        }
        if let Err(found) = planner.edit(edit, &selected) {
            problems.extend(found.into_iter().map(|problem| labelled(edit, problem)));
        }
    }
    planner.finish_json(&mut problems);
    planner.finish_xml();
    for one in &planner.moves {
        used[one.goal()] = true;
    }
    planner.finish_moves(&mut problems);
    planner.order();
    problems.extend(planner.overlaps(edits));
    if !problems.is_empty() {
        problems.sort_by_key(|problem| problem.edit);
        return Err(problems);
    }
    let unused = sources.iter().zip(&used).filter(|(_, used)| !**used);
    let unused: Vec<&str> = unused.map(|(source, _)| source.shown.as_str()).collect();
    if !unused.is_empty() {
        let names = unused.join(", ");
        planner.warnings.push(format!("no edit is for {names}"));
    }
    Ok(Plan {
        patches: planner.patches,
        done: planner.done,
        moved: planner.moved,
        warnings: planner.warnings,
    })
}

fn select(sources: &[Source], target: &Target) -> Result<Vec<usize>, Problem> {
    match target {
        Target::Every => Ok((0..sources.len()).collect()),
        Target::Only if sources.len() == 1 => Ok(vec![0]),
        Target::Only => Err(Problem::usage(
            "which file is it for? With several files, put '@@ file PATH' or '@@ file *' before it",
        )),
        Target::Path(path) => match sources.iter().position(|source| source.is_called(path)) {
            Some(index) => Ok(vec![index]),
            None => Err(Problem::new(
                Code::UndeclaredFile,
                "is not among the files of the command line; add it there",
            )
            .in_file(path)),
        },
    }
}

fn join(body: &Body) -> String {
    body.join("\n")
}

/// Where the text is, overlapping places included.
fn places(text: &str, wanted: &Body, within: Range<usize>) -> Vec<Range<usize>> {
    let joined = join(wanted);
    // An empty line at either end is a whole empty line, not the end of any
    // line.
    let starts_empty = wanted.len() > 1 && wanted[0].is_empty();
    let ends_empty = wanted.len() > 1 && wanted[wanted.len() - 1].is_empty();
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut at = within.start;
    while at < within.end
        && let Some(index) = text[at..within.end].find(&joined)
    {
        let start = at + index;
        let end = start + joined.len();
        let fits = (!starts_empty || start == 0 || bytes[start - 1] == b'\n')
            && (!ends_empty || bytes.get(end) == Some(&b'\n'));
        if fits {
            found.push(start..end);
        }
        at = start + text[start..].chars().next().map_or(1, char::len_utf8);
    }
    found
}

/// What `body` puts in place of a range. Whole lines go with their line break
/// if there is nothing to put there.
fn put(document: &Document, range: &Range<usize>, body: &Body, edit: usize) -> Patch {
    let mut end = range.end;
    if body.is_empty() && document.is_whole_lines(range) && end < document.text().len() {
        end += 1;
    }
    Patch {
        start: range.start,
        end,
        new: join(body),
        edit,
    }
}

fn quoted(line: &str) -> String {
    ard::budget::clip_line(line, MAX_QUOTED).to_string()
}

fn list(lines: impl IntoIterator<Item = usize>) -> String {
    let lines: Vec<String> = lines.into_iter().map(|line| line.to_string()).collect();
    let more = lines.len().saturating_sub(MAX_CANDIDATES);
    let shown = lines[..lines.len() - more].join(", ");
    match more {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

pub fn plural(count: usize, noun: &str) -> String {
    match (count, noun) {
        (1, noun) => format!("1 {noun}"),
        (count, "match") => format!("{count} matches"),
        (count, noun) => format!("{count} {noun}s"),
    }
}

fn describe(scope: &Scope) -> String {
    match scope {
        Scope::Lines(start, end) if start == end => format!("line {start}"),
        Scope::Lines(start, end) => format!("lines {start}-{end}"),
        Scope::Symbol(name, None) => format!("'{name}'"),
        Scope::Symbol(name, Some(line)) => format!("'{name}@{line}'"),
        Scope::Below(headers) => {
            let last = headers.last().map_or("", String::as_str);
            format!("what '@@ {}' names", quoted(last))
        }
    }
}

pub fn owner(name: &str) -> Option<&str> {
    name.rsplit_once("::").map(|(owner, _)| owner)
}

/// Kinds that can take each other's place.
pub fn group(kind: Kind) -> u8 {
    match kind {
        Kind::Impl => 1,
        Kind::Extension => 2,
        Kind::Actor
        | Kind::Annotation
        | Kind::Class
        | Kind::Concept
        | Kind::Delegate
        | Kind::Enum
        | Kind::Interface
        | Kind::Module
        | Kind::Namespace
        | Kind::Object
        | Kind::Protocol
        | Kind::Record
        | Kind::Struct
        | Kind::Trait
        | Kind::Type
        | Kind::Union => 3,
        _ => 4,
    }
}

/// Adds what the last line of the old code has after its `}`: a sign that
/// divides it from what follows, and a comment.
fn keep_end(old: &str, new: &mut String) {
    let after = |line: &str| {
        line.trim_end()
            .rsplit_once('}')
            .map(|(_, end)| end.to_owned())
    };
    let (Some(old_end), Some(new_end)) = (after(old), after(new)) else {
        return;
    };
    let Some(more) = old_end.strip_prefix(&new_end) else {
        return;
    };
    let rest = more.trim_start_matches([',', ';']).trim_start();
    if more.len() - more.trim_start_matches([',', ';']).len() <= 1
        && (rest.is_empty() || rest.starts_with("//") || rest.starts_with("/*"))
    {
        new.truncate(new.trim_end().len());
        new.push_str(more);
    }
}

/// What the last line of some code has after its last `}`.
fn after_bracket(line: &str) -> Option<&str> {
    let (_, after) = line.rsplit_once('}')?;
    Some(after.trim())
}

/// Other code in the last line of a function, after its `}`.
pub fn code_after(line: &str) -> Option<&str> {
    let after = after_bracket(line)?;
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    let next = after.trim_start_matches([',', ';']).trim_start();
    // The end of a call that the function is an argument of, or its type.
    let is_part = after.matches(')').count() > after.matches('(').count()
        || ["as ", "satisfies "]
            .iter()
            .any(|word| after.starts_with(word));
    (next.starts_with(is_word) && !is_part).then_some(after)
}

/// Whether the text is a whole line that was given without its indentation, or
/// with less.
fn is_cut_off(document: &Document, range: &Range<usize>) -> bool {
    let start = document.line_start(range.start);
    start < range.start
        && document.text()[start..range.start].trim().is_empty()
        && document.line_stop(range.end) == range.end
}

/// A match of a text edit, before it is a patch.
struct Match {
    source: usize,
    range: Range<usize>,
    /// The new text of a regular expression.
    filled: Option<String>,
}

impl<'a> Planner<'a> {
    pub fn document(&self, source: usize) -> Result<&'a Document, Failed> {
        let source = &self.sources[source];
        source.document.as_ref().ok_or_else(|| {
            let message = "no such file; '@@ create' makes a new one";
            vec![Problem::new(Code::Io, message).in_file(&source.shown)]
        })
    }

    pub fn fail<T>(&self, source: usize, problem: Problem) -> Result<T, Failed> {
        one(problem.in_file(&self.sources[source].shown))
    }

    /// Adds a patch for the last edit.
    fn add(&mut self, source: usize, range: Range<usize>, patch: Patch) {
        self.patches[source].push(patch);
        let hit = Hit {
            source,
            range,
            patch: self.patches[source].len() - 1,
            moved: None,
        };
        let done = self.done.last_mut().expect("an edit is being made");
        done.hits.push(hit);
    }

    /// Fails if an earlier edit has given a value to the same thing. If that is
    /// empty or new, it has no text that would overlap.
    fn claim(&mut self, source: usize, what: &str, edit: usize) -> Result<(), Failed> {
        let first = self.claimed.entry((source, what.to_owned()));
        let first = *first.or_insert(edit);
        if first == edit {
            return Ok(());
        }
        let message = format!("changes the same as edit {first}: join the two");
        self.fail(source, Problem::new(Code::Overlap, message))
    }

    fn edit(&mut self, edit: &Edit, selected: &[usize]) -> Result<(), Failed> {
        let index = edit.index;
        match &edit.op {
            Op::Replace(search, new) | Op::Before(search, new) | Op::After(search, new) => {
                self.text_edit(&edit.op, index, search, new, selected)
            }
            Op::Regex(search, new) => self.text_edit(&edit.op, index, search, new, selected),
            Op::Delete(search) => self.text_edit(&edit.op, index, search, &Body::new(), selected),
            op => {
                let mut problems = Vec::new();
                for source in selected {
                    if let Err(found) = self.one_file(op, index, *source) {
                        problems.extend(found);
                    }
                }
                if problems.is_empty() {
                    Ok(())
                } else {
                    Err(problems)
                }
            }
        }
    }

    fn one_file(&mut self, op: &Op, edit: usize, source: usize) -> Result<(), Failed> {
        match op {
            Op::Create(new) => self.create(edit, source, new),
            Op::Move { .. } => self.start_move(edit, source, op),
            Op::Append(new) => {
                let end = self.document(source)?.text().len();
                let new = match new.as_slice() {
                    [] => return self.fail(source, Problem::usage("there is no text to append")),
                    new => new.join("\n") + "\n",
                };
                let patch = Patch {
                    start: end,
                    end,
                    new,
                    edit,
                };
                self.add(source, end..end, patch);
                Ok(())
            }
            Op::Block {
                scope,
                first,
                last,
                new,
            } => self.block(edit, source, scope.as_ref(), first, last, new),
            Op::Lines {
                start,
                end,
                first,
                last,
                new,
            } => self.lines(edit, source, (*start, *end), first, last.as_ref(), new),
            Op::Symbol { name, line, new } => self.whole_symbol(edit, source, name, *line, new),
            Op::Section {
                scope,
                level,
                title,
                new,
            } => self.section(edit, source, scope.as_ref(), (*level, title), new),
            Op::Json(action, path, value) => self.json(edit, source, *action, path, value),
            Op::Xcstrings {
                language,
                key,
                value,
            } => self.xcstrings(edit, source, language, key, value),
            Op::Xml(action, path, body) => self.xml(edit, source, *action, path, body),
            Op::Replace(..) | Op::Regex(..) | Op::Delete(..) | Op::Before(..) | Op::After(..) => {
                unreachable!("these can be for several files at once")
            }
            Op::Refused(..) => unreachable!("it was refused"),
        }
    }

    fn create(&mut self, edit: usize, source: usize, new: &Body) -> Result<(), Failed> {
        if self.sources[source].document.is_some() {
            return self.fail(
                source,
                Problem::usage("exists already, and '@@ create' is only for new files"),
            );
        }
        self.claim(source, "create", edit)?;
        let new = match new.as_slice() {
            [] => String::new(),
            new => new.join("\n") + "\n",
        };
        let patch = Patch {
            start: 0,
            end: 0,
            new,
            edit,
        };
        self.add(source, 0..0, patch);
        Ok(())
    }

    /// The part of the text that a scope means, without the last line break.
    fn within(&self, source: usize, scope: Option<&Scope>) -> Result<Range<usize>, Failed> {
        let document = self.document(source)?;
        let Some(scope) = scope else {
            return Ok(0..document.text().len());
        };
        let (start, end) = match scope {
            Scope::Lines(start, end) => (*start, *end),
            Scope::Symbol(name, line) => {
                let symbol = self.symbol(source, name, *line, "in ")?;
                (symbol.start, symbol.end)
            }
            Scope::Below(..) => unreachable!("only text edits have it, by way of `regions`"),
        };
        match document.line_range(start, end) {
            Some(range) => Ok(range),
            None => {
                let count = plural(document.line_count(), "line");
                let verb = if start == end { "is" } else { "are" };
                let message = format!("has {count}, so there {verb} no {}", describe(scope));
                self.fail(source, Problem::usage(message))
            }
        }
    }

    /// The parts of the text that are searched. They can overlap.
    fn regions(&self, source: usize, scope: Option<&Scope>) -> Result<Vec<Range<usize>>, Failed> {
        let Some(Scope::Below(headers)) = scope else {
            return Ok(vec![self.within(source, scope)?]);
        };
        let document = self.document(source)?;
        let text = document.text();
        let whole = 0..text.len();
        let mut regions = Vec::from([whole]);
        for header in headers {
            let below = |is_meant: &dyn Fn(&str) -> bool| -> Vec<Range<usize>> {
                let mut found = Vec::new();
                for region in &regions {
                    let mut at = region.start;
                    while at < region.end {
                        let stop = document.line_stop(at);
                        if is_meant(text[at..stop].trim()) {
                            let end = self.end_of_header(source, at).unwrap_or(region.end);
                            found.push(at..end.min(region.end));
                        }
                        at = stop + 1;
                    }
                }
                found
            };
            let mut found = below(&|line| line == header);
            if found.is_empty() {
                found = below(&|line| line.starts_with(header));
            }
            if found.is_empty() {
                let message = format!("the line '{}' after '@@' was not found", quoted(header));
                let mut problem = Problem::not_found(message);
                self.show_nearest(source, &mut problem, std::slice::from_ref(header), 1);
                return self.fail(source, problem);
            }
            regions = found;
        }
        Ok(regions)
    }

    /// Where the function or type ends whose signature starts in this line.
    fn end_of_header(&self, source: usize, at: usize) -> Option<usize> {
        let document = self.sources[source].document.as_ref()?;
        let line = document.line_of(at);
        let symbols = &self.sources[source].parsed()?.symbols;
        let mut symbols = symbols.iter().filter(|symbol| symbol.kind != Kind::Block);
        let symbol =
            symbols.find(|symbol| document.line_of(symbol.signature_range.start) == line)?;
        Some(document.line_range(symbol.end, symbol.end)?.end)
    }

    /// Adds the place that is closest to the text. `first` is the line of the
    /// file from which on it is looked for.
    fn show_nearest(&self, source: usize, problem: &mut Problem, wanted: &[String], first: usize) {
        let lines: Vec<&str> = self.sources[source].text().split('\n').collect();
        if let Some((_, nearest)) = nearest::find(&lines[first - 1..], wanted) {
            self.show(source, problem, nearest, first);
        }
    }

    /// Shows all of the place that was searched, if it is one and short.
    fn show_place(&self, source: usize, problem: &mut Problem, scope: Option<&Scope>) {
        let regions = scope.and_then(|scope| self.regions(source, Some(scope)).ok());
        let Some([region]) = regions.as_deref() else {
            return;
        };
        let Some(document) = &self.sources[source].document else {
            return;
        };
        let (start, end) = (document.line_of(region.start), document.line_of(region.end));
        if end - start < MAX_SHOWN {
            let lines: Vec<&str> = document.text().split('\n').collect();
            problem.excerpt = Some(report::excerpt(&lines, (start, end), start));
        }
    }

    /// Adds a place with what is there. `first` is the line that the place
    /// counts from.
    fn show(&self, source: usize, problem: &mut Problem, mut nearest: Nearest, first: usize) {
        nearest.start += first - 1;
        nearest.end += first - 1;
        nearest.line += first - 1;
        let lines: Vec<&str> = self.sources[source].text().split('\n').collect();
        let place = (nearest.start, nearest.end);
        problem.excerpt = Some(report::excerpt(&lines, place, nearest.line));
        problem.nearest = Some(nearest);
    }

    /// `before` is what stands before a name in the input.
    pub fn symbol(
        &self,
        source: usize,
        name: &str,
        line: Option<usize>,
        before: &str,
    ) -> Result<&'a Symbol, Failed> {
        let file = &self.sources[source];
        let Some(parsed) = file.parsed() else {
            let extension = Path::new(&file.shown).extension();
            let what = match extension {
                Some(extension) => format!("in '.{}' files", extension.display()),
                None => "in files without an extension".to_owned(),
            };
            let what = if file.text().len() as u64 > syntax::MAX_BYTES {
                "in files over 10 MB".to_owned()
            } else {
                what
            };
            let instead = match before {
                "in " => "give lines, as in 'in 40-80'",
                "@@ symbol " => "use '@@ block'",
                _ => "use '@@ delete' and '@@ after' or '@@ append'",
            };
            let message = format!("cannot find '{name}' {what}; {instead}");
            return self.fail(source, Problem::usage(message));
        };
        let query = Name::new(name, parsed.language);
        let found = symbol::find(&parsed.symbols, &query, line);
        let candidate = |symbol: &&Symbol| Candidate {
            path: file.shown.clone(),
            start: symbol.start,
            end: symbol.end,
            symbol: Some(symbol.name.clone()),
        };
        let show = |symbols: &[&Symbol]| {
            let shown = symbols.iter().take(MAX_CANDIDATES);
            let shown = shown.map(|symbol| {
                let Symbol {
                    name, start, end, ..
                } = symbol;
                format!("{name}@{start} (lines {start}-{end})")
            });
            shown.collect::<Vec<_>>().join(", ")
        };
        let selected = &found.selected;
        let candidates = |symbols: &[&Symbol]| Some(symbols.iter().map(candidate).collect());
        match selected.as_slice() {
            [] if found.matches.is_empty() => {
                let names = parsed.symbols.iter();
                let names = names.filter(|symbol| symbol.kind != Kind::Block);
                let names = names.map(|symbol| symbol.name.as_str());
                let similar = ard::similar::closest_names(query.last(), names, MAX_SUGGESTIONS);
                let mut message = format!("has no function or type '{name}'");
                if !similar.is_empty() {
                    message += &format!("; similar: {}", similar.join(", "));
                }
                let unparsed = parsed.unparsed(file.text());
                if !unparsed.is_empty() {
                    let lines = unparsed.describe();
                    message += &format!("; {lines} could not be parsed, which can hide it");
                }
                self.fail(source, Problem::not_found(message))
            }
            [] => {
                let line = line.unwrap_or_default();
                let shown = show(&found.matches);
                let message = format!("no '{name}' holds line {line}; there is {shown}");
                let mut problem = Problem::not_found(message);
                problem.candidates = candidates(&found.matches);
                self.fail(source, problem)
            }
            [first, rest @ ..] => {
                if rest
                    .iter()
                    .all(|other| (other.start, other.end) == (first.start, first.end))
                {
                    return Ok(first);
                }
                let message = format!(
                    "'{name}' is the name of {}: {}. Take one, as in '{before}{name}@{}'",
                    plural(selected.len(), "symbol"),
                    show(selected),
                    first.start
                );
                let mut problem = Problem::new(Code::Ambiguous, message);
                problem.candidates = candidates(selected);
                self.fail(source, problem)
            }
        }
    }

    fn text_edit(
        &mut self,
        op: &Op,
        edit: usize,
        search: &Search,
        new: &Body,
        selected: &[usize],
    ) -> Result<(), Failed> {
        let is_insertion = matches!(op, Op::Before(..) | Op::After(..));
        if is_insertion && new.is_empty() {
            return one(Problem::usage("there are no lines to insert"));
        }
        let mut problems = Vec::new();
        let mut matches: Vec<Match> = Vec::new();
        // Places that overlap the one before them.
        let mut overlapping = 0;
        for source in selected {
            let found = match op {
                Op::Regex(..) => self.regex_matches(*source, search, new),
                _ => self.text_matches(*source, search, &mut overlapping),
            };
            match found {
                Ok(found) => matches.extend(found),
                Err(found) => problems.extend(found),
            }
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        if is_insertion {
            // Lines are inserted once for a line, however often it matches.
            matches.dedup_by(|a, b| {
                a.source == b.source && {
                    let document = self.sources[a.source].document.as_ref();
                    document.is_some_and(|document| {
                        document.line_of(a.range.start) == document.line_of(b.range.start)
                    })
                }
            });
            overlapping = 0;
        }
        let mut fitted = None;
        if matches.is_empty() {
            match self.fitted(op, search, new, selected) {
                Ok(Some((found, new))) => {
                    matches.push(found);
                    fitted = Some(new);
                    self.done
                        .last_mut()
                        .expect("an edit is being made")
                        .is_indented = true;
                }
                Ok(None) => return one(self.missing(op, search, new, selected)),
                Err(problem) => return one(problem),
            }
        }
        let new = fitted.as_ref().unwrap_or(new);
        if let Count::Exactly(count) = search.count
            && (matches.len() != count || (count == 1 && overlapping > 0))
        {
            return one(self.miscounted(count, matches.len() + overlapping, &matches));
        }
        let mut is_warned = false;
        for found in matches {
            let document = self.document(found.source)?;
            let text_end = document.text().len();
            let mut range = found.range;
            let is_line = search.text.len() == 1
                && !matches!(op, Op::Regex(..))
                && is_cut_off(document, &range);
            if is_line && !is_insertion && new.is_empty() && !search.text[0].trim().is_empty() {
                range.start = document.line_start(range.start);
            } else if is_line && !is_warned {
                // These go in as they are, since they can be meant so.
                let indent = document.line(document.line_of(range.start));
                let indent = indent.len() - indent.trim_start().len();
                let mut lines = new.iter().skip(usize::from(!is_insertion));
                let is_left = |line: &String| {
                    !line.trim().is_empty() && line.len() - line.trim_start().len() < indent
                };
                if lines.any(is_left) {
                    is_warned = true;
                    self.warnings.push(format!(
                        "edit {edit}: line {} was given without its indentation, and the new lines were written as they are, further left than it; if that is wrong, undo it and give the old text with its indentation",
                        document.line_of(range.start)
                    ));
                }
            }
            let patch = match (op, found.filled) {
                (Op::Before(..), _) => {
                    let start = document.line_start(range.start);
                    Patch {
                        start,
                        end: start,
                        new: join(new) + "\n",
                        edit,
                    }
                }
                (Op::After(..), _) => {
                    let start = (document.line_stop(range.end) + 1).min(text_end);
                    Patch {
                        start,
                        end: start,
                        new: join(new) + "\n",
                        edit,
                    }
                }
                // Without new text, whole lines go. But a pattern can have the
                // line break in it already, and spaces that are taken away, as
                // from the ends of all lines, leave an empty line.
                (_, Some(filled))
                    if !new.is_empty()
                        || document.text()[range.clone()].ends_with('\n')
                        || document.text()[range.clone()].trim().is_empty() =>
                {
                    Patch {
                        start: range.start,
                        end: range.end,
                        new: filled,
                        edit,
                    }
                }
                _ => put(document, &range, new, edit),
            };
            self.add(found.source, range, patch);
        }
        Ok(())
    }

    fn text_matches(
        &self,
        source: usize,
        search: &Search,
        overlapping: &mut usize,
    ) -> Result<Vec<Match>, Failed> {
        let regions = self.regions(source, search.scope.as_ref())?;
        let document = self.document(source)?;
        let text = document.text();
        let found = regions
            .into_iter()
            .flat_map(|region| places(text, &search.text, region));
        let mut found: Vec<Range<usize>> = found
            .filter(|range| !search.is_whole || document.is_whole_lines(range))
            .filter(|range| !search.is_last || range.end + 1 >= text.len())
            .collect();
        found.sort_by_key(|range| range.start);
        found.dedup();
        let mut matches: Vec<Match> = Vec::new();
        let mut end = 0;
        for range in found {
            if range.start < end {
                *overlapping += 1;
                continue;
            }
            end = range.end;
            matches.push(Match {
                source,
                range,
                filled: None,
            });
        }
        Ok(matches)
    }

    /// The only place that is the same apart from its indentation, and the new
    /// text with the indentation of the file. An error if there are several.
    fn fitted(
        &self,
        op: &Op,
        search: &Search,
        new: &Body,
        selected: &[usize],
    ) -> Result<Option<(Match, Body)>, Problem> {
        let is_replacement = matches!(op, Op::Replace(..));
        if matches!(op, Op::Regex(..))
            || search.count != Count::Exactly(1)
            || (is_replacement && indent::is_reindent(&search.text, new))
        {
            return Ok(None);
        }
        // The text as it is given counts more, wherever it is.
        let has = |wanted: &Body| {
            self.sources.iter().any(|source| {
                let text = source.text();
                !places(text, wanted, 0..text.len()).is_empty()
            })
        };
        let is_done =
            |new: &Body| is_replacement && join(new).trim().len() >= MIN_APPLIED && has(new);
        if is_done(new) || (!search.is_whole && has(&search.text)) {
            return Ok(None);
        }
        let mut found: Vec<(usize, Range<usize>)> = Vec::new();
        for source in selected {
            let Ok(regions) = self.regions(*source, search.scope.as_ref()) else {
                return Ok(None);
            };
            let mut here = Vec::new();
            for region in regions {
                here.extend(self.same_apart_from_indentation(*source, &search.text, region));
            }
            here.sort_by_key(|range| range.start);
            here.dedup();
            let end = self.sources[*source].text().len();
            here.retain(|range| !search.is_last || range.end + 1 >= end);
            found.extend(here.into_iter().map(|range| (*source, range)));
        }
        let (source, range) = match found.as_slice() {
            [] => return Ok(None),
            [found] => found.clone(),
            several => {
                let places = several.iter();
                let places = places.filter_map(|(source, range)| self.candidate(*source, range));
                let places: Vec<Candidate> = places.collect();
                let lines = list(places.iter().map(|place| place.start));
                let mut problem = Problem::not_found(format!(
                    "not found; with another indentation it is there {} times: lines {lines}. Give the indentation, or look only in a part with 'in NAME' or 'in 40-80'",
                    several.len()
                ));
                problem.candidates = Some(places.into_iter().take(MAX_CANDIDATES).collect());
                if let [source] = selected {
                    problem.path = Some(self.sources[*source].shown.clone());
                }
                return Err(problem);
            }
        };
        let new = if new.is_empty() {
            Body::new()
        } else {
            let text = self.sources[source].text();
            let lines = text[range.clone()].split('\n');
            let fit = indent::fit(lines.zip(&search.text), text);
            let Some(new) = fit.and_then(|fit| fit.lines(new)) else {
                return Ok(None);
            };
            new
        };
        if is_done(&new) {
            return Ok(None);
        }
        let found = Match {
            source,
            range,
            filled: None,
        };
        Ok(Some((found, new)))
    }

    /// Whole lines that differ from the text in their indentation only.
    fn same_apart_from_indentation(
        &self,
        source: usize,
        wanted: &Body,
        within: Range<usize>,
    ) -> Vec<Range<usize>> {
        let Some(document) = &self.sources[source].document else {
            return Vec::new();
        };
        let text = &document.text()[within.clone()];
        let lines: Vec<&str> = text
            .strip_suffix('\n')
            .unwrap_or(text)
            .split('\n')
            .collect();
        let mut found = Vec::new();
        let mut start = within.start;
        for (index, line) in lines.iter().enumerate() {
            let here = lines.get(index..index + wanted.len());
            if let Some(here) = here.filter(|here| indent::is_same(here, wanted)) {
                let length: usize = here.iter().map(|line| line.len() + 1).sum();
                found.push(start..start + length - 1);
            }
            start += line.len() + 1;
        }
        // A part can start or end within a line.
        found.retain(|range| document.is_whole_lines(range));
        found
    }

    fn regex_matches(
        &self,
        source: usize,
        search: &Search,
        new: &Body,
    ) -> Result<Vec<Match>, Failed> {
        let pattern = join(&search.text);
        let regex = RegexBuilder::new(&pattern).multi_line(true).build();
        let regex = match regex {
            Ok(regex) => regex,
            Err(error) => {
                let error = error.to_string();
                let error = error.lines().map(str::trim).filter(|line| !line.is_empty());
                let error: Vec<&str> = error.collect();
                return one(Problem::usage(error.join(" | ")));
            }
        };
        let within = self.within(source, search.scope.as_ref())?;
        let text = self.sources[source].text();
        // The line break of the last line belongs to it. What follows is not
        // seen, so that a match ends there.
        let limit = (within.end + 1).min(text.len());
        let text = &text[..limit];
        let template = join(new);
        let mut matches = Vec::new();
        let mut at = within.start;
        while at < limit
            && let Some(captures) = regex.captures_at(text, at)
        {
            let whole = captures.get(0).expect("group 0 is the match");
            if whole.is_empty() {
                let message = "the pattern can match nothing at all, which would be everywhere";
                return self.fail(source, Problem::usage(message));
            }
            let filled = match template::fill(&template, &captures) {
                Ok(filled) => filled,
                Err(message) => return one(Problem::usage(message)),
            };
            matches.push(Match {
                source,
                range: whole.range(),
                filled: Some(filled),
            });
            at = whole.end();
        }
        Ok(matches)
    }

    fn candidate(&self, source: usize, range: &Range<usize>) -> Option<Candidate> {
        let file = &self.sources[source];
        let document = file.document.as_ref()?;
        let (start, end) = (document.line_of(range.start), document.line_of(range.end));
        Some(Candidate {
            path: file.shown.clone(),
            start,
            end,
            symbol: file.symbol_at(start).map(|symbol| symbol.name.clone()),
        })
    }

    fn miscounted(&self, expected: usize, found: usize, matches: &[Match]) -> Problem {
        let shown = matches.iter().take(MAX_CANDIDATES);
        let shown = shown.filter_map(|found| self.candidate(found.source, &found.range));
        let candidates: Vec<Candidate> = shown.collect();
        let is_one_file = matches
            .iter()
            .all(|found| found.source == matches[0].source);
        let mut distinct = candidates.clone();
        distinct.dedup_by_key(|place| (place.path.clone(), place.start));
        let places: Vec<String> = distinct
            .iter()
            .map(|place| {
                let file = match is_one_file {
                    true => String::new(),
                    false => format!("{}:", place.path),
                };
                let symbol = place.symbol.as_ref();
                let symbol = symbol.map_or(String::new(), |symbol| format!(" ({symbol})"));
                format!("{file}{}{symbol}", place.start)
            })
            .collect();
        let more = match matches.len() - candidates.len() {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        let word = if places.len() == 1 && more.is_empty() {
            "line"
        } else {
            "lines"
        };
        let hint = match expected {
            1 => {
                "; add lines around it, look only in a part with 'in NAME' or 'in 40-80', or change all with 'all'"
            }
            _ => "",
        };
        let message = format!(
            "expected {}, found {found}: {word} {}{more}{hint}",
            plural(expected, "match"),
            places.join(", "),
        );
        let mut problem = Problem::new(Code::Count, message);
        problem.candidates = Some(candidates);
        if is_one_file {
            problem.path = Some(self.sources[matches[0].source].shown.clone());
        }
        problem
    }

    /// Says what may be meant by text that was not found.
    fn missing(&self, op: &Op, search: &Search, new: &Body, selected: &[usize]) -> Problem {
        let within = search.scope.as_ref();
        let scope = within.map_or(String::new(), |scope| format!(" in {}", describe(scope)));
        let of = |source: usize, message: String| {
            Problem::not_found(message).in_file(&self.sources[source].shown)
        };
        let first = selected[0];
        let plain = |message: String| match selected {
            [source] => of(*source, message),
            _ => Problem::not_found(format!("{message} in any of the files")),
        };
        if let Op::Regex(..) = op {
            let pattern = join(&search.text);
            if grep_syntax::looks_like_grep(&pattern)
                && let Some(reading) = grep_syntax::readings(&pattern).first()
            {
                return plain(format!(
                    "not found{scope}; the pattern is written for grep, here it would be: {}",
                    quoted(reading)
                ));
            }
            return plain(format!("not found{scope}"));
        }
        if search.is_whole {
            for source in selected {
                let document = self.sources[*source].document.as_ref();
                let regions = self.regions(*source, within).unwrap_or_default();
                let text = self.sources[*source].text();
                let part = regions
                    .into_iter()
                    .find_map(|region| places(text, &search.text, region).into_iter().next());
                if let (Some(document), Some(part)) = (document, part) {
                    if document.is_whole_lines(&part) {
                        let line = document.line_of(part.start);
                        return of(
                            *source,
                            format!(
                                "not found{scope} at the end of the file, but it is at line {line}"
                            ),
                        );
                    }
                    return self.not_whole_line(*source, document, "not found", &part);
                }
            }
        }
        // Somewhere else.
        let line_in = |source: usize, wanted: &Body| {
            let document = self.sources[source].document.as_ref()?;
            let text = document.text();
            let found = places(text, wanted, 0..text.len());
            found.first().map(|range| document.line_of(range.start))
        };
        for source in selected {
            if let Some(line) = line_in(*source, &search.text) {
                return of(
                    *source,
                    format!("not found{scope}, but it is at line {line}"),
                );
            }
        }
        for (index, source) in self.sources.iter().enumerate() {
            if let Some(line) = line_in(index, &search.text) {
                let other = &source.shown;
                return plain(format!("not found, but it is in {other} at line {line}"));
            }
        }
        // An agent can expect that the edits are made one after the other.
        let current = self.done.last().map(|done| done.index);
        let is_there = |line: &str| {
            let mut texts = selected.iter().map(|source| self.sources[*source].text());
            texts.any(|text| text.lines().any(|other| other.trim() == line))
        };
        let written = search.text.iter().map(|line| line.trim()).find_map(|line| {
            if line.len() < MIN_LINE || is_there(line) {
                return None;
            }
            let writes = |edit: &&Edit| {
                let mut new = edit.op.new_text().into_iter().flatten();
                Some(edit.index) != current && new.any(|other| other.trim() == line)
            };
            Some((line, self.edits.iter().find(writes)?.index))
        });
        if let Some((line, other)) = written {
            let mut problem = plain(format!(
                "not found{scope}, since '{}' is only in the new text of edit {other}. All edits are matched against the file as it was: give the text that is there now, or join the two",
                quoted(line)
            ));
            if let [source] = selected {
                self.show_nearest(*source, &mut problem, &search.text, 1);
            }
            return problem;
        }
        // Only the empty lines around it are too many.
        let is_empty = |line: &&String| line.trim().is_empty();
        let before = search.text.iter().take_while(is_empty).count();
        let after = search.text.iter().rev().take_while(is_empty).count();
        if before + after > 0 && before + after < search.text.len() {
            let trimmed = search.text[before..search.text.len() - after].to_vec();
            for source in selected {
                if let Some(line) = line_in(*source, &trimmed) {
                    return of(
                        *source,
                        format!(
                            "not found{scope}, but it is at line {line} without the empty lines before or after it"
                        ),
                    );
                }
            }
        }
        if nearest::has_line_numbers(&search.text) {
            return plain(format!(
                "not found{scope}; leave out the line numbers that a program has put before the text"
            ));
        }
        let applied = join(new);
        if applied.trim().len() >= MIN_APPLIED && matches!(op, Op::Replace(..)) {
            for source in selected {
                if let Some(line) = line_in(*source, new) {
                    let message =
                        format!("not found{scope}, but the new text is at line {line} already");
                    let mut problem = of(*source, message);
                    self.show_nearest(*source, &mut problem, &search.text, 1);
                    return problem;
                }
            }
        }
        let closest = selected
            .iter()
            .filter_map(|source| {
                let text = self.sources[*source].text();
                let regions = self.regions(*source, within).ok()?;
                let region = regions.into_iter().next()?;
                let first = self.document(*source).ok()?.line_of(region.start);
                let lines: Vec<&str> = text[region].split('\n').collect();
                let (score, nearest) = nearest::find(&lines, &search.text)?;
                Some((score, *source, nearest, first))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0));
        match closest {
            Some((_, source, nearest, first)) => {
                let mut problem = of(source, format!("not found{scope}"));
                self.show(source, &mut problem, nearest, first);
                self.show_place(source, &mut problem, within);
                problem
            }
            None => match selected {
                [_] => {
                    let message = format!("not found{scope}, nor anything close to it");
                    let mut problem = of(first, message);
                    self.show_place(first, &mut problem, within);
                    problem
                }
                _ => plain(format!("not found{scope}")),
            },
        }
    }

    fn block(
        &mut self,
        edit: usize,
        source: usize,
        scope: Option<&Scope>,
        first: &Body,
        last: &Body,
        new: &Body,
    ) -> Result<(), Failed> {
        let document = self.document(source)?;
        let text = document.text();
        let within = self.within(source, scope)?;
        let whole = |wanted: &Body, within: Range<usize>| -> Vec<Range<usize>> {
            let found = places(text, wanted, within);
            let whole = found
                .into_iter()
                .filter(|range| document.is_whole_lines(range));
            whole.collect()
        };
        let of_scope = scope.map_or(String::new(), |scope| format!(" in {}", describe(scope)));
        let mut starts = whole(first, within.clone());
        // The indentation of the first lines says that of all others.
        let mut fitted = None;
        if starts.is_empty() {
            let same = self.same_apart_from_indentation(source, first, within.clone());
            if let [start] = same.as_slice() {
                let lines = text[start.clone()].split('\n');
                let fit = indent::fit(lines.zip(first), text);
                fitted = fit.and_then(|fit| Some((fit.lines(last)?, fit.lines(new)?)));
                starts.extend(fitted.is_some().then(|| start.clone()));
            }
        }
        let (last, new) = fitted
            .as_ref()
            .map_or((last, new), |(last, new)| (last, new));
        let start = match starts.as_slice() {
            [start] => start.clone(),
            [] => {
                let message = format!("the first lines were not found{of_scope}");
                return self.fail(source, self.not_whole(source, message, first, within));
            }
            starts => {
                let lines = list(starts.iter().map(|range| document.line_of(range.start)));
                let message = format!(
                    "the first lines are there {} times{of_scope}: lines {lines}; add the line below them, or look only in a part with 'in NAME' or 'in 40-80'",
                    starts.len()
                );
                let mut problem = Problem::new(Code::Count, message);
                let shown = starts.iter().take(MAX_CANDIDATES);
                let shown = shown.filter_map(|range| self.candidate(source, range));
                problem.candidates = Some(shown.collect());
                return self.fail(source, problem);
            }
        };
        let after = (start.end + 1).min(within.end)..within.end;
        let Some(end) = whole(last, after.clone()).into_iter().next() else {
            let line = document.line_of(start.start);
            let message = format!("the last lines were not found below line {line}{of_scope}");
            return self.fail(source, self.not_whole(source, message, last, after));
        };
        let range = start.start..end.end;
        self.add(source, range.clone(), put(document, &range, new, edit));
        self.done
            .last_mut()
            .expect("an edit is being made")
            .is_indented = fitted.is_some();
        Ok(())
    }

    /// Lines that were not found as whole lines.
    fn not_whole(
        &self,
        source: usize,
        message: String,
        wanted: &Body,
        within: Range<usize>,
    ) -> Problem {
        let file = &self.sources[source];
        let Some(document) = &file.document else {
            return Problem::not_found(message);
        };
        let text = document.text();
        if let Some(part) = places(text, wanted, within.clone()).first() {
            return self.not_whole_line(source, document, &message, part);
        }
        let mut problem = Problem::not_found(message);
        let first = document.line_of(within.start);
        let lines: Vec<&str> = text[within].split('\n').collect();
        if let Some((_, nearest)) = nearest::find(&lines, wanted) {
            self.show(source, &mut problem, nearest, first);
        }
        problem
    }

    /// Text that starts or ends within a line where it should not.
    fn not_whole_line(
        &self,
        source: usize,
        document: &Document,
        message: &str,
        part: &Range<usize>,
    ) -> Problem {
        let line = if document.line_start(part.start) == part.start {
            document.line_of(part.end)
        } else {
            document.line_of(part.start)
        };
        let message = format!(
            "{message} as whole lines; line {line} is, with its indentation: {}",
            quoted(document.line(line))
        );
        Problem::not_found(message).in_file(&self.sources[source].shown)
    }

    fn lines(
        &mut self,
        edit: usize,
        source: usize,
        (start, end): (usize, usize),
        first: &Body,
        last: Option<&Body>,
        new: &Body,
    ) -> Result<(), Failed> {
        let document = self.document(source)?;
        let range = self.within(source, Some(&Scope::Lines(start, end)))?;
        let text = document.text();
        let have: Vec<&str> = text[range.clone()].split('\n').collect();
        let is_right = match last {
            None => have == *first,
            Some(last) => {
                first.len() + last.len() <= have.len()
                    && have.starts_with(&first.iter().map(String::as_str).collect::<Vec<_>>())
                    && have.ends_with(&last.iter().map(String::as_str).collect::<Vec<_>>())
            }
        };
        if is_right {
            self.add(source, range.clone(), put(document, &range, new, edit));
            return Ok(());
        }
        // The place is certain, so only the text has to be the same.
        let ends = last.map_or(0, Vec::len);
        let pairs = (first.len() + ends <= have.len()).then(|| {
            let from_start = have.iter().copied().zip(first);
            let from_end = have[have.len() - ends..].iter().copied();
            from_start.chain(from_end.zip(last.into_iter().flatten()))
        });
        let given: Body = first
            .iter()
            .chain(last.into_iter().flatten())
            .cloned()
            .collect();
        let is_same = (last.is_some() || first.len() == have.len())
            && first.len() + ends <= have.len()
            && indent::is_same(&have[..first.len()], first)
            && last.is_none_or(|last| indent::is_same(&have[have.len() - ends..], last));
        if is_same
            && !indent::is_reindent(&given, new)
            && let Some(fit) = pairs.and_then(|pairs| indent::fit(pairs, text))
            && let Some(new) = fit.lines(new)
        {
            self.add(source, range.clone(), put(document, &range, &new, edit));
            self.done
                .last_mut()
                .expect("an edit is being made")
                .is_indented = true;
            return Ok(());
        }
        let what = describe(&Scope::Lines(start, end));
        // Where the text is now.
        let found = places(text, first, 0..text.len());
        let mut found = found
            .iter()
            .filter(|range| document.is_whole_lines(range))
            .map(|range| document.line_of(range.start));
        let message = match (found.next(), found.next()) {
            (Some(line), None) if line != start => {
                format!("{what} are other text; what you gave starts at line {line}")
            }
            _ if last.is_none() && first.len() != have.len() => format!(
                "{what} are {}, but you gave {}",
                plural(have.len(), "line"),
                plural(first.len(), "line")
            ),
            _ => format!("{what} are other text"),
        };
        let message = match start == end {
            true => message.replacen(" are ", " is ", 1),
            false => message,
        };
        let mut problem = Problem::not_found(message);
        // Compared line by line where they should be.
        let given = first.iter().chain(last.into_iter().flatten());
        if given.count() <= have.len() {
            let found = nearest::find(&have[..first.len()], first);
            if let Some((_, nearest)) = found.filter(|_| have[..first.len()] != *first) {
                self.show(source, &mut problem, nearest, start);
            }
        }
        // What is there, whatever was expected.
        let lines: Vec<&str> = text.split('\n').collect();
        let line = problem
            .nearest
            .as_ref()
            .map_or(start, |nearest| nearest.line);
        problem.excerpt = Some(report::excerpt(&lines, (start, end), line));
        self.fail(source, problem)
    }

    /// What else is in the first or last line of a function or type, and would
    /// go with it.
    pub fn beside(&self, source: usize, symbol: &Symbol) -> Option<&'a str> {
        let file = &self.sources[source];
        let lines = file
            .document
            .as_ref()?
            .line_range(symbol.start, symbol.end)?;
        let is_apart = |other: &&Symbol| {
            let is_beside = other.depth == symbol.depth
                && other.signature_range != symbol.signature_range
                && other.start <= symbol.end
                && other.end >= symbol.start;
            // The bracket at the end can be that of the type.
            let has_more = || {
                let count = |sign| file.text()[lines.clone()].matches(sign).count();
                count('}') > count('{')
            };
            is_beside
                || (other.depth < symbol.depth
                    && (other.start == symbol.start || (other.end == symbol.end && has_more())))
        };
        let symbols = &file.parsed()?.symbols;
        let mut listed = symbols.iter().filter(|other| other.kind != Kind::Block);
        listed.find(is_apart).map(|other| other.name.as_str())
    }

    /// Puts new code in place of a function or type. Comments and attributes
    /// above it stay, unless the new code starts with some.
    fn whole_symbol(
        &mut self,
        edit: usize,
        source: usize,
        name: &str,
        line: Option<usize>,
        new: &Body,
    ) -> Result<(), Failed> {
        let document = self.document(source)?;
        let text = document.text();
        let symbol = self.symbol(source, name, line, "@@ symbol ")?;
        let lines = document.line_range(symbol.start, symbol.end);
        let lines = lines.expect("the symbol is in the text");
        let signature = symbol.signature_range.start;
        let is_blank = |line: &&String| line.trim().is_empty();
        let before = new.iter().take_while(is_blank).count();
        let after = new.iter().rev().take_while(is_blank).count();
        let mut new = new[before..new.len() - after].to_vec();
        let parsed = self.sources[source].parsed();
        let parsed = parsed.expect("the symbol was found");
        let has_hashes = matches!(parsed.language, Language::Python | Language::Ruby);
        let symbols = &parsed.symbols;
        if let Some(other) = self.beside(source, symbol) {
            let message = format!("'{name}' shares a line with '{other}'; use '@@ replace'");
            return self.fail(source, Problem::usage(message));
        }
        // To where the old code stands.
        let own_line = document.line(document.line_of(signature));
        let Some(fit) = Fit::of_code(&new, own_line, text) else {
            let message = "the new code is indented with other characters than the old one";
            return self.fail(source, Problem::usage(message));
        };
        let Some(moved) = fit.lines(&new) else {
            let message = "the new code cannot be moved to the place of the old one: a line goes out further than the first, tabs and spaces would be mixed, or a string of several lines would change; give all lines the indentation that they have in the file";
            return self.fail(source, Problem::usage(message));
        };
        new = moved;
        if let Some(last) = new.last_mut() {
            let old = document.line(symbol.end);
            keep_end(old, last);
            if !has_hashes
                && let Some(more) = code_after(old)
                && after_bracket(last) != after_bracket(old)
            {
                let message = format!(
                    "'{name}' shares its last line with '{}', which would be lost; use '@@ replace'",
                    quoted(more)
                );
                return self.fail(source, Problem::usage(message));
            }
        }
        // How the new code reads in its place.
        let whole = Patch {
            start: lines.start,
            end: lines.end,
            new: join(&new),
            edit,
        };
        let result = spliced(text, std::slice::from_ref(&whole));
        let parsed = syntax::parse_text(Path::new(&self.sources[source].shown), &result);
        let end = symbol.start + new.len() - 1;
        let is_inside = |found: &Symbol| found.start >= symbol.start && found.end <= end;
        let found: Vec<&Symbol> = parsed
            .iter()
            .flat_map(|parsed| &parsed.symbols)
            .filter(|found| {
                found.kind != Kind::Block
                    && is_inside(found)
                    && owner(&found.name) == owner(&symbol.name)
                    && group(found.kind) == group(symbol.kind)
            })
            .collect();
        let same = found.iter().filter(|found| found.name == symbol.name);
        let same: Vec<&Symbol> = same.copied().collect();
        // Signatures without a body, which stand on their own.
        let declared = symbols.iter().find(|other| {
            other.is_declaration && other.name == symbol.name && other.start != symbol.start
        });
        // One of them can be meant if the line says so.
        let is_one = line.is_some() && same.len() == 1;
        if let Some(other) =
            declared.filter(|_| !is_one && same.iter().any(|one| one.is_declaration))
        {
            let at = document.line_of(signature);
            let message = format!(
                "'{name}' is declared at line {} as well, and only the one at line {at} would be replaced; give that one alone, as in '@@ symbol {name}@{at}', or use '@@ block' for all of them",
                other.start,
            );
            return self.fail(source, Problem::usage(message));
        }
        let found = match (same.as_slice(), found.as_slice()) {
            ([.., found], _) | ([], [found]) => *found,
            ([], []) => {
                let message = format!(
                    "the new code has nothing in it that could take the place of '{name}': give all of it, with its signature, but without the type around it"
                );
                return self.fail(source, Problem::usage(message));
            }
            ([], [..]) => {
                let message = format!(
                    "the new code holds {}, but none is called '{name}', so it is not clear which one takes its place",
                    plural(found.len(), "function")
                );
                return self.fail(source, Problem::usage(message));
            }
        };
        // A parser can find a method in a type that is within the same type, or
        // that is not closed.
        let mut around = parsed.iter().flat_map(|parsed| &parsed.symbols);
        let is_wrapped = around.any(|other| {
            other.kind != Kind::Block
                && other.depth < found.depth
                && is_inside(other)
                && other.start <= found.start
                && other.end >= found.end
        });
        let is_open = {
            let above = new[..found.start - symbol.start].join("\n");
            above.matches('{').count() != above.matches('}').count()
        };
        if is_wrapped || is_open {
            let message = format!(
                "the new code has something around '{name}': give only the function or type itself, without the type around it"
            );
            return self.fail(source, Problem::usage(message));
        }
        // Comments and attributes stay with the function, and not with what
        // the new code has above it.
        let starts = |text: &str| -> Vec<usize> {
            let breaks = text.match_indices('\n').map(|(at, _)| at + 1);
            std::iter::once(0).chain(breaks).collect()
        };
        let line_in_result = |at: usize| starts(&result).partition_point(|start| *start <= at);
        let signature_line = line_in_result(found.signature_range.start);
        let mut above = new[..found.start - symbol.start].to_vec();
        let mut head = Head::of(
            &new[found.start - symbol.start..signature_line - symbol.start],
            has_hashes,
        );
        head.take_comment(&mut above, has_hashes);
        let mut rest = new[signature_line - symbol.start..].to_vec();
        let old_line = document.line_of(signature);
        let old_head: Body = (symbol.start..old_line)
            .map(|line| document.line(line).to_owned())
            .collect();
        // Attributes in the line of the signature itself.
        let own = own_line[..signature - document.line_start(signature)].trim_start();
        let given = result[..found.signature_range.start].rsplit('\n').next();
        let given = given.unwrap_or_default().trim();
        let has_own = !given.is_empty();
        let is_attribute = own.is_empty() || own.starts_with(['@', '[']) || own.starts_with("#[");
        if !is_attribute && own.trim() != given && (!has_own || own.contains([',', ';', '=', '}']))
        {
            let message = format!(
                "'{name}' shares its first line with '{}', which would be lost; use '@@ replace'",
                quoted(own.trim())
            );
            return self.fail(source, Problem::usage(message));
        }
        let keeps_attributes = !has_own;
        if !own.is_empty() && !has_own && !head.has_attributes() {
            let indent = rest[0].len() - rest[0].trim_start().len();
            rest[0].insert_str(indent, own);
        }
        let signature_text = |text: &str| text.trim_start().starts_with("export ");
        if signature_text(&text[signature..])
            && !signature_text(&result[found.signature_range.start..])
        {
            self.warnings.push(format!(
                "edit {edit}: '{name}' had an 'export' before it, and the new code has none"
            ));
        }
        let head = Head::of(&old_head, has_hashes).replaced_by(head, keeps_attributes);
        let new: Body = above.into_iter().chain(head).chain(rest).collect();
        self.add(source, lines.clone(), put(document, &lines, &new, edit));
        self.done
            .last_mut()
            .expect("an edit is being made")
            .is_indented = !fit.is_same();
        Ok(())
    }

    fn section(
        &mut self,
        edit: usize,
        source: usize,
        scope: Option<&Scope>,
        (level, title): (usize, &str),
        new: &Body,
    ) -> Result<(), Failed> {
        let document = self.document(source)?;
        let text = document.text();
        let within = self.within(source, scope)?;
        let headings = markdown::headings(text);
        let marks = "#".repeat(level);
        let same: Vec<usize> = (0..headings.len())
            .filter(|index| {
                let heading = &headings[*index];
                heading.level == level && heading.title == title
            })
            .collect();
        let inside: Vec<usize> = same
            .iter()
            .copied()
            .filter(|index| within.contains(&headings[*index].start))
            .collect();
        let line_of = |index: &usize| document.line_of(headings[*index].start);
        let index = match inside.as_slice() {
            [index] => *index,
            [] if !same.is_empty() => {
                let message = format!(
                    "no heading '{marks} {title}' starts there; it is at {}",
                    list(same.iter().map(line_of))
                );
                return self.fail(source, Problem::not_found(message));
            }
            [] => {
                let mut message = format!("no heading '{marks} {title}'");
                let other = headings.iter().find(|heading| heading.title == title);
                if let Some(other) = other {
                    message += &format!("; it has another level: {}", "#".repeat(other.level));
                } else {
                    let titles = headings.iter().map(|heading| heading.title.as_str());
                    let titles = titles.filter(|_| title.chars().count() > 2);
                    let mut similar = ard::similar::closest_names(title, titles, MAX_SUGGESTIONS);
                    let what = if similar.is_empty() {
                        let same_level = headings.iter().filter(|heading| heading.level == level);
                        similar = same_level.map(|heading| heading.title.as_str()).collect();
                        "there are"
                    } else {
                        "similar"
                    };
                    let names = similar
                        .iter()
                        .take(2 * MAX_SUGGESTIONS)
                        .map(|title| quoted(title));
                    let names: Vec<String> = names.collect();
                    if !names.is_empty() {
                        message += &format!("; {what}: {}", names.join(" | "));
                    }
                }
                return self.fail(source, Problem::not_found(message));
            }
            several => {
                let message = format!(
                    "{} headings '{marks} {title}': lines {}. Take one, as in 'section in {} {marks} {title}'",
                    several.len(),
                    list(several.iter().map(line_of)),
                    line_of(&several[0])
                );
                return self.fail(source, Problem::new(Code::Ambiguous, message));
            }
        };
        let (range, end) = markdown::section(text, &headings, index);
        // The empty lines below the section stay, so those given are too many.
        let is_empty = |line: &&String| line.trim().is_empty();
        let after = new.iter().rev().take_while(is_empty).count();
        let mut new = new[..new.len() - after].to_vec();
        if new.is_empty() {
            let patch = Patch {
                start: range.start,
                end,
                new: String::new(),
                edit,
            };
            self.add(source, range, patch);
            return Ok(());
        }
        let first = markdown::headings(&join(&new)).into_iter().next();
        if first.is_none_or(|first| first.start > 0 || first.level != level) {
            let message = format!(
                "the new text has to start with its heading, as in '{marks} {title}'; the title can be another"
            );
            return self.fail(source, Problem::usage(message));
        }
        // The next heading has to stay one. An underlined one would take in a
        // paragraph right above it.
        if end < text.len() {
            let is_kept = |new: &Body| {
                let start = join(new).len() + end - range.end;
                let after = format!("{}{}", join(new), &text[range.end..]);
                markdown::headings(&after)
                    .iter()
                    .any(|heading| heading.start == start)
            };
            if !is_kept(&new) {
                new.push(String::new());
            }
            if !is_kept(&new) {
                let message =
                    "the new text would take in the next heading; is a code block left open?";
                return self.fail(source, Problem::usage(message));
            }
        }
        self.add(source, range.clone(), put(document, &range, &new, edit));
        Ok(())
    }

    fn json_file(&mut self, source: usize) -> Result<&JsonFile, Failed> {
        if !self.json.contains_key(&source) {
            let text = self.document(source)?.text();
            let json = match json::parse(text) {
                Ok(json) => json,
                Err(message) => {
                    let message = format!("is no valid JSON: {message}");
                    return self.fail(source, Problem::usage(message));
                }
            };
            let style = json::Style::of(text, &json.root);
            let file = JsonFile {
                json,
                style,
                pending: BTreeMap::new(),
            };
            self.json.insert(source, file);
        }
        Ok(&self.json[&source])
    }

    fn json(
        &mut self,
        edit: usize,
        source: usize,
        action: Action,
        path: &str,
        body: &Body,
    ) -> Result<(), Failed> {
        let keys = match json::read_path(path) {
            Ok(keys) => keys,
            Err(message) => return one(Problem::usage(message)),
        };
        let text = self.sources[source].text();
        let file = self.json_file(source)?;
        let raw = match action {
            Action::Text => file.style.quote(&join(body)),
            Action::Delete => String::new(),
            Action::Set | Action::Add => {
                let raw = join(body);
                let raw = raw.trim();
                match json::parse(raw) {
                    Err(message) => {
                        let hint = match action {
                            Action::Set => "; for a plain string, use 'json text'",
                            _ => "",
                        };
                        let message = format!("the new value is no valid JSON: {message}{hint}");
                        return one(Problem::usage(message));
                    }
                    Ok(value) if value.is_relaxed && !file.json.is_relaxed => {
                        return one(Problem::usage(
                            "the new value has comments or trailing commas, but the file has none",
                        ));
                    }
                    Ok(_) => raw.to_owned(),
                }
            }
        };
        let found = json::look_up(text, &file.json.root, &keys);
        let (container, change) = match (action, found) {
            (_, Lookup::Repeated { node, depth }) => {
                let _ = node;
                let message = format!(
                    "{} is there more than once; use '@@ replace'",
                    json::show_path(&keys[..=depth])
                );
                return self.fail(source, Problem::new(Code::Ambiguous, message));
            }
            (Action::Set | Action::Text, Lookup::Value { node, .. }) => {
                if action == Action::Text
                    && matches!(node.kind, json::Kind::Object(_) | json::Kind::Array(_))
                {
                    let message = format!(
                        "'{path}' is {}; to put other JSON there, use 'json set'",
                        node.what()
                    );
                    return self.fail(source, Problem::usage(message));
                }
                let indent = xml::indentation(text, node.range.start);
                let patch = Patch {
                    start: node.range.start,
                    end: node.range.end,
                    new: json::indent_rest(&raw, indent),
                    edit,
                };
                let range = node.range.clone();
                self.add(source, range, patch);
                return Ok(());
            }
            (Action::Set | Action::Text, Lookup::Missing { node, depth })
                if depth + 1 == keys.len() && matches!(node.kind, json::Kind::Object(_)) =>
            {
                (node.range.start, Some((Some(keys[depth].clone()), raw)))
            }
            (Action::Add, Lookup::Value { node, .. }) => {
                if !matches!(node.kind, json::Kind::Array(_)) {
                    let message = format!(
                        "'{path}' is {}, and 'json add' is for arrays; for a new key, use 'json set' with its path",
                        node.what()
                    );
                    return self.fail(source, Problem::usage(message));
                }
                (node.range.start, Some((None, raw)))
            }
            (Action::Delete, Lookup::Value { node, parent }) => {
                let _ = node;
                let Some((parent, index)) = parent else {
                    return one(Problem::usage("the whole file cannot be deleted this way"));
                };
                let start = parent.range.start;
                return self.json_pending(source, edit, start, &keys, |pending| {
                    pending.remove(edit, index)
                });
            }
            (_, Lookup::Missing { node, depth }) => {
                let key = &keys[depth];
                let mut message = format!("{} is {}", json::show_path(&keys[..depth]), node.what());
                match &node.kind {
                    json::Kind::Object(_) => {
                        message = format!("no key '{key}' in {}", json::show_path(&keys[..depth]));
                        let names = node.keys(text);
                        let names = names.iter().map(|name| name.as_ref());
                        // Every other key holds a letter.
                        let names = names.filter(|_| key.chars().count() > 2);
                        let similar = ard::similar::closest_names(key, names, MAX_SUGGESTIONS);
                        if !similar.is_empty() {
                            message += &format!("; similar: {}", similar.join(", "));
                        }
                    }
                    json::Kind::Array(values) => {
                        let count = plural(values.len(), "value");
                        message += &format!(" of {count}, so there is no '{key}'");
                    }
                    _ => message += &format!(", so there is no '{key}' in it"),
                }
                return self.fail(source, Problem::not_found(message));
            }
        };
        let (key, raw) = change.expect("only additions get here");
        self.json_pending(source, edit, container, &keys, |pending| {
            pending.add(edit, key, New::Raw(raw))
        })
    }

    fn json_pending(
        &mut self,
        source: usize,
        edit: usize,
        container: usize,
        keys: &[String],
        change: impl FnOnce(&mut json::Pending) -> Result<(), usize>,
    ) -> Result<(), Failed> {
        let _ = edit;
        let file = self.json.get_mut(&source).expect("it was parsed");
        let (_, pending) = file
            .pending
            .entry(container)
            .or_insert_with(|| (keys.to_vec(), json::Pending::default()));
        match change(pending) {
            Ok(()) => Ok(()),
            Err(other) => {
                let message = format!("edit {other} changes {} as well", json::show_path(keys));
                self.fail(source, Problem::new(Code::Overlap, message))
            }
        }
    }

    fn xcstrings(
        &mut self,
        edit: usize,
        source: usize,
        language: &str,
        key: &str,
        value: &Body,
    ) -> Result<(), Failed> {
        let text = self.sources[source].text();
        let file = self.json_file(source)?;
        let path = ["strings", key, "localizations", language].map(str::to_owned);
        let members = [
            ("state", New::Raw(file.style.quote("translated"))),
            ("value", New::Raw(file.style.quote(&join(value)))),
        ];
        let unit = |members: Vec<(&str, New)>| -> Vec<(String, New)> {
            let members = members.into_iter();
            members
                .map(|(key, value)| (key.to_owned(), value))
                .collect()
        };
        let mut full = path.to_vec();
        full.push("stringUnit".to_owned());
        match json::look_up(text, &file.json.root, &full) {
            Lookup::Repeated { depth, .. } => {
                let message = format!(
                    "{} is there more than once",
                    json::show_path(&full[..=depth])
                );
                self.fail(source, Problem::new(Code::Ambiguous, message))
            }
            Lookup::Value { node, .. } => {
                let start = node.range.start;
                let found: Vec<(Option<Range<usize>>, &str, New)> = members
                    .into_iter()
                    .map(|(name, new)| {
                        let path = [name.to_owned()];
                        let range = match json::look_up(text, node, &path) {
                            Lookup::Value { node, .. } => Some(node.range.clone()),
                            _ => None,
                        };
                        (range, name, new)
                    })
                    .collect();
                for (range, name, new) in found {
                    match (range, new) {
                        (Some(range), New::Raw(new)) => {
                            let patch = Patch {
                                start: range.start,
                                end: range.end,
                                new,
                                edit,
                            };
                            self.add(source, range, patch);
                        }
                        (_, new) => self.json_pending(source, edit, start, &full, |pending| {
                            pending.add(edit, Some(name.to_owned()), new)
                        })?,
                    }
                }
                Ok(())
            }
            Lookup::Missing { depth: 0, .. } => self.fail(
                source,
                Problem::usage("has no \"strings\", so it is no string catalog"),
            ),
            Lookup::Missing { node, depth } => {
                if !matches!(node.kind, json::Kind::Object(_)) {
                    let message = format!("{} is {}", json::show_path(&full[..depth]), node.what());
                    return self.fail(source, Problem::usage(message));
                }
                // Plurals and the like have more than one text.
                if depth == 4 && node.keys(text).iter().any(|key| key == "variations") {
                    let message = format!(
                        "'{key}' has variations in '{language}'; change one with 'json text' and its path, such as {}",
                        json::show_path(&[&path[..], &["variations".to_owned()]].concat())
                    );
                    return self.fail(source, Problem::usage(message));
                }
                let mut new = New::Object(unit(members.into_iter().collect()));
                for name in full[depth + 1..].iter().rev() {
                    new = New::Object(vec![(name.clone(), new)]);
                }
                let start = node.range.start;
                let name = full[depth].clone();
                self.json_pending(source, edit, start, &full, |pending| {
                    pending.add(edit, Some(name), new)
                })
            }
        }
    }

    /// Writes what was added to and removed from objects and arrays.
    fn finish_json(&mut self, problems: &mut Vec<Problem>) {
        let mut files: Vec<(usize, JsonFile)> = self.json.drain().collect();
        files.sort_by_key(|(source, _)| *source);
        for (source, mut file) in files {
            let text = self.sources[source].text();
            for (start, (keys, pending)) in std::mem::take(&mut file.pending) {
                let Some(node) = container_at(&file.json.root, start) else {
                    let what = json::show_path(&keys);
                    problems.push(Problem::usage(format!("cannot write {what}")));
                    continue;
                };
                for piece in json::write(text, &file.style, node, pending) {
                    self.patches[source].push(Patch {
                        start: piece.range.start,
                        end: piece.range.end,
                        new: piece.new,
                        edit: piece.edits.first().copied().unwrap_or_default(),
                    });
                    let hit = Hit {
                        source,
                        range: piece.range,
                        patch: self.patches[source].len() - 1,
                        moved: None,
                    };
                    self.hit(&piece.edits, &hit);
                }
            }
        }
    }

    /// Notes a place for edits that came earlier.
    fn hit(&mut self, edits: &[usize], hit: &Hit) {
        for done in &mut self.done {
            if edits.contains(&done.index) {
                done.hits.push(hit.clone());
            }
        }
    }

    fn xml(
        &mut self,
        edit: usize,
        source: usize,
        action: Action,
        path: &str,
        body: &Body,
    ) -> Result<(), Failed> {
        let parsed_path = match xml::read_path(path) {
            Ok(path) => path,
            Err(message) => return one(Problem::usage(message)),
        };
        let document = self.document(source)?;
        let text = document.text();
        let file = match self.sources[source].xml() {
            Ok(file) => file,
            Err(message) => {
                let message = format!("is no well-formed XML: {message}");
                return self.fail(source, Problem::usage(message));
            }
        };
        let found = xml::find(text, file, &parsed_path);
        let index = match found.as_slice() {
            [index] => *index,
            [] => {
                let hint = match action {
                    Action::Set | Action::Text => "; 'xml add' makes a new element",
                    _ => "",
                };
                return self.fail(source, Problem::not_found(format!("no '{path}'{hint}")));
            }
            several => {
                let lines = several
                    .iter()
                    .map(|index| document.line_of(file.elements[*index].open.start));
                let message = format!(
                    "'{path}' is there {} times: lines {}; add [@name=\"value\"] or a position such as [2]",
                    several.len(),
                    list(lines)
                );
                return self.fail(source, Problem::new(Code::Ambiguous, message));
            }
        };
        let element = &file.elements[index];
        let joined = join(body);
        if matches!(action, Action::Set | Action::Text) {
            let name = parsed_path.attribute.as_deref().unwrap_or_default();
            self.claim(source, &format!("{index}@{name}"), edit)?;
        }
        if action == Action::Text
            && let Some(c) = joined
                .chars()
                .find(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        {
            let message = format!("XML cannot hold the character U+{:04X}", u32::from(c));
            return one(Problem::usage(message));
        }
        if let Some(name) = &parsed_path.attribute {
            let attribute = xml::attribute(text, element, name);
            let (range, new) = match (action, attribute) {
                (Action::Set | Action::Text, Some(found)) => {
                    let new = xml::escape_attribute(&joined, found.quote);
                    (found.value, new)
                }
                (Action::Set | Action::Text, None) => {
                    // At the end of the start tag.
                    let tag = &text[element.open.clone()];
                    let tag = tag.trim_end_matches(['>', '/']).trim_end();
                    let at = element.open.start + tag.len();
                    (
                        at..at,
                        format!(" {name}=\"{}\"", xml::escape_attribute(&joined, '"')),
                    )
                }
                (Action::Delete, Some(found)) => (found.range, String::new()),
                (Action::Delete, None) => {
                    let line = document.line_of(element.open.start);
                    let message = format!("the element at line {line} has no '{name}'");
                    return self.fail(source, Problem::not_found(message));
                }
                (Action::Add, _) => {
                    return one(Problem::usage(
                        "'xml add' adds an element; for an attribute, use 'xml text'",
                    ));
                }
            };
            let patch = Patch {
                start: range.start,
                end: range.end,
                new,
                edit,
            };
            self.add(source, range, patch);
            return Ok(());
        }
        let patch = match action {
            Action::Text => {
                if xml::children(file, index).next().is_some() {
                    let message = format!(
                        "'{path}' has other elements in it; replace all of it with 'xml set'"
                    );
                    return self.fail(source, Problem::usage(message));
                }
                let old = &text[element.inner_or_empty()];
                if old.contains("<!--") || old.contains("<?") {
                    let message = format!(
                        "'{path}' has a comment or an instruction in it, which would be lost; replace all of it with 'xml set'"
                    );
                    return self.fail(source, Problem::usage(message));
                }
                self.warn_of_apostrophes(source, &joined, edit);
                let escaped = xml::escape_text(&joined);
                if element.is_closed() {
                    let tag = text[element.open.clone()].trim_end_matches("/>").trim_end();
                    Patch {
                        start: element.open.start + tag.len(),
                        end: element.open.end,
                        new: format!(">{escaped}</{}>", element.name),
                        edit,
                    }
                } else {
                    let inner = element.inner();
                    Patch {
                        start: inner.start,
                        end: inner.end,
                        new: escaped,
                        edit,
                    }
                }
            }
            Action::Set => {
                let trimmed = joined.trim();
                let new = match xml::parse_new(trimmed) {
                    Ok(new) => new,
                    Err(message) => {
                        let message = format!("the new text is no well-formed XML: {message}");
                        return one(Problem::usage(message));
                    }
                };
                let whole = new.elements.get(1);
                let is_one = whole.is_some_and(|whole| {
                    whole.name == element.name && whole.range() == (0..trimmed.len())
                });
                if !is_one {
                    let name = &element.name;
                    let message = format!(
                        "'xml set' replaces the whole element, so the new text has to be one <{name}>...</{name}>; for its text alone, use 'xml text'"
                    );
                    return one(Problem::usage(message));
                }
                let indent = xml::indentation(text, element.open.start);
                let range = element.range();
                Patch {
                    start: range.start,
                    end: range.end,
                    new: xml::indent_rest(trimmed, indent),
                    edit,
                }
            }
            Action::Delete => {
                if element.is_outermost() {
                    let message =
                        format!("'{path}' is the outermost element, and a file has to have one");
                    return self.fail(source, Problem::usage(message));
                }
                let range = xml::removal(text, element.range());
                Patch {
                    start: range.start,
                    end: range.end,
                    new: String::new(),
                    edit,
                }
            }
            Action::Add => {
                let message = match xml::parse_new(&joined) {
                    Ok(new) if new.elements.len() > 1 || joined.contains("<!--") => None,
                    Ok(_) => {
                        Some("'xml add' adds an element; for text alone, use 'xml text'".to_owned())
                    }
                    Err(message) => Some(format!("the new text is no well-formed XML: {message}")),
                };
                if let Some(message) = message {
                    return one(Problem::usage(message));
                }
                self.warn_of_apostrophes(source, &joined, edit);
                let added = self.xml.entry((source, index)).or_default();
                added.push((edit, body.clone()));
                return Ok(());
            }
        };
        let range = patch.start..patch.end;
        self.add(source, range, patch);
        Ok(())
    }

    /// Android reads an apostrophe in its string files only after a backslash.
    fn warn_of_apostrophes(&mut self, source: usize, new: &str, edit: usize) {
        let path = Path::new(&self.sources[source].shown);
        let is_values = path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name.to_string_lossy().starts_with("values"));
        let is_strings = path.extension().is_some_and(|extension| extension == "xml") && is_values;
        // In a tag, they are quotes.
        let text: String = new
            .split('<')
            .map(|part| part.rsplit('>').next().unwrap_or(""))
            .collect();
        let is_quoted = text.trim().starts_with('"') && text.trim().ends_with('"');
        let has_bare = text
            .match_indices('\'')
            .any(|(at, _)| !text[..at].ends_with('\\'));
        if is_strings && has_bare && !is_quoted {
            self.warnings.push(format!(
                "edit {edit}: Android needs \\' for an apostrophe in a string, and the new text has a bare one"
            ));
        }
    }

    fn finish_xml(&mut self) {
        for ((source, index), added) in std::mem::take(&mut self.xml) {
            let text = self.sources[source].text();
            let Ok(file) = self.sources[source].xml() else {
                continue;
            };
            let bodies: Vec<&[String]> = added.iter().map(|(_, body)| body.as_slice()).collect();
            let (range, new) = xml::append(text, file, index, &bodies);
            let others = self.patches[source].iter();
            let others = others.map(|patch| (patch.start..patch.end, patch.new.is_empty()));
            let (place, new) = xml::beside(text, range.clone(), new, others);
            let edits: Vec<usize> = added.iter().map(|(edit, _)| *edit).collect();
            self.patches[source].push(Patch {
                start: place.start,
                end: place.end,
                new,
                edit: edits[0],
            });
            let hit = Hit {
                source,
                range,
                patch: self.patches[source].len() - 1,
                moved: None,
            };
            self.hit(&edits, &hit);
        }
    }

    /// Puts the patches in the order of the file.
    fn order(&mut self) {
        for (source, patches) in self.patches.iter_mut().enumerate() {
            let mut order: Vec<usize> = (0..patches.len()).collect();
            order.sort_by_key(|index| (patches[*index].start, patches[*index].end, *index));
            let mut position = vec![0; patches.len()];
            for (new, old) in order.iter().enumerate() {
                position[*old] = new;
            }
            *patches = order.iter().map(|index| patches[*index].clone()).collect();
            for done in &mut self.done {
                let hits = done.hits.iter_mut();
                for hit in hits.filter(|hit| hit.target() == source) {
                    hit.patch = position[hit.patch];
                }
            }
        }
    }

    fn overlaps(&self, edits: &[Edit]) -> Vec<Problem> {
        let mut problems = Vec::new();
        for (source, patches) in self.sources.iter().zip(&self.patches) {
            let mut last: Option<&Patch> = None;
            for patch in patches {
                if let Some(before) = last
                    && (patch.start < before.end
                        || (patch.start == before.start && before.end > before.start))
                {
                    let document = source.document.as_ref();
                    let line = document.map_or(1, |document| document.line_of(patch.start));
                    let (first, second) = if before.edit <= patch.edit {
                        (before.edit, patch.edit)
                    } else {
                        (patch.edit, before.edit)
                    };
                    let message = format!(
                        "changes the same text as edit {first}, at line {line}, or has it in its old text. All edits are matched against the file as it was: join the two, or leave out the lines that both have"
                    );
                    let mut problem = Problem::new(Code::Overlap, message).in_file(&source.shown);
                    problem.edit = Some(second);
                    if let Some(edit) = edits.iter().find(|edit| edit.index == second) {
                        problem.input_line = (edit.line > 0).then_some(edit.line);
                        problem.op = Some(edit.op.keyword());
                    }
                    if !problems.contains(&problem) {
                        problems.push(problem);
                    }
                }
                if last.is_none_or(|last| patch.end >= last.end) {
                    last = Some(patch);
                }
            }
        }
        problems
    }
}

fn container_at(root: &json::Node, start: usize) -> Option<&json::Node> {
    let mut node = root;
    while node.range.start != start {
        let holds = |node: &&json::Node| node.range.contains(&start);
        node = match &node.kind {
            json::Kind::Object(members) => {
                members.iter().map(|member| &member.value).find(holds)?
            }
            json::Kind::Array(values) => values.iter().find(holds)?,
            _ => return None,
        };
    }
    Some(node)
}
