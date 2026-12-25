//! What a move leaves to do: imports, and code that uses what is somewhere else
//! now. Only the two files of the move are looked at, and only for names.

use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

use ard::language::Language;
use ard::syntax::{Kind, Symbol};
use serde::Serialize;

use crate::change::Change;
use crate::code::{Code, Import};
use crate::moves::{Moved, called_of, last};
use crate::plan::{group, owner};
use crate::syntax::MAX_CHECKED;

/// Lines or statements that one line of the output lists.
const MAX_LISTED: usize = 5;

/// An import of the old file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportData {
    /// What the code uses of it. Empty if the statement does not tell.
    pub names: Vec<String>,
    pub statement: String,
}

/// Lines from 1, both included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LineData {
    pub start: usize,
    pub end: usize,
}

/// Lines of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Places {
    pub path: String,
    pub lines: Vec<usize>,
}

/// What one move has done, and what it may leave to do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MoveData {
    pub name: String,
    pub path: String,
    pub new_path: String,
    /// Lines of the old file. A type can have several parts.
    pub parts: Vec<LineData>,
    /// Lines of the new file.
    pub new_start: usize,
    pub new_end: usize,
    /// What went along with a type.
    pub others: Vec<String>,
    /// Imports that only the old file has.
    pub missing_imports: Vec<ImportData>,
    /// Imports that the old file has no other use for.
    pub unused_imports: Vec<ImportData>,
    /// What the code uses and what is still in the old file.
    pub left_behind: Vec<String>,
    /// Where the old file, as it is now, uses the name without an import.
    pub still_used: Vec<usize>,
    /// The old file uses it, but it is not visible there.
    pub is_private: bool,
    /// A method that is in another type now, or in none: where its name is.
    pub mentioned: Vec<Places>,
    /// Lines above the new place that use it, where that needs a declaration.
    pub used_above: Vec<usize>,
    /// Declarations that stay in the old file.
    pub declared: Vec<usize>,
}

/// One side of a move after it.
struct Side<'a> {
    change: &'a Change,
    code: Code<'a>,
    imports: Vec<Import>,
    /// What the file defines and can use without anything before it.
    defined: HashSet<&'a str>,
}

/// Names that code anywhere in a file can use.
fn defined(symbols: &[Symbol]) -> HashSet<&str> {
    let is_space = |name: &str| {
        let mut symbols = symbols.iter();
        symbols
            .any(|other| matches!(other.kind, Kind::Module | Kind::Namespace) && other.name == name)
    };
    let listed = symbols.iter().filter(|symbol| {
        !matches!(symbol.kind, Kind::Block | Kind::Impl | Kind::Extension)
            && (symbol.depth == 0 || group(symbol.kind) == 3 || owner(&symbol.name).is_some_and(is_space))
            // `Reader::open` outside of its type.
            && (symbol.depth > 0 || owner(&symbol.name).is_none_or(is_space))
    });
    listed.map(|symbol| last(&symbol.name)).collect()
}

impl<'a> Side<'a> {
    fn new(change: &'a Change) -> Option<Self> {
        let code = Code::parse(Path::new(&change.shown), &change.new_text)?;
        Some(Self {
            imports: code.imports(),
            defined: defined(&change.new_parsed()?.symbols),
            code,
            change,
        })
    }

    fn text(&self) -> &'a str {
        &self.change.new_text
    }

    fn statement(&self, import: &Import) -> String {
        statement(self.text(), import)
    }

    fn imports_name(&self, name: &str) -> bool {
        let mut names = self.imports.iter().flat_map(|import| &import.names);
        names.any(|known| known == name)
    }

    /// Whether an import that does not say what it brings names a file.
    fn sees(&self, other: &Change) -> bool {
        let stem = Path::new(&other.shown).file_stem();
        let stem = stem.map(|stem| stem.to_string_lossy().into_owned());
        let mut imports = self.imports.iter().filter(|import| import.names.is_empty());
        stem.is_some_and(|stem| {
            imports.any(|import| {
                let text = &self.text()[import.range.clone()];
                let mut words = text.split(|c: char| !c.is_alphanumeric() && !"_-".contains(c));
                words.any(|word| word == stem)
            })
        })
    }

    fn line_of(&self, at: usize) -> usize {
        self.text()[..at].matches('\n').count() + 1
    }

    fn lines(&self, places: impl Iterator<Item = usize>) -> Vec<usize> {
        let mut lines: Vec<usize> = places.map(|at| self.line_of(at)).collect();
        lines.dedup();
        lines
    }
}

fn statement(text: &str, import: &Import) -> String {
    let text = &text[import.range.clone()];
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether files see what is in each other without an import.
fn is_shared(language: Language, a: &str, b: &str) -> bool {
    match language {
        Language::Swift => true,
        Language::Go | Language::Java | Language::Kotlin | Language::CSharp => {
            Path::new(a).parent() == Path::new(b).parent()
        }
        _ => false,
    }
}

/// Bytes of some lines, from 1, both included.
fn bytes_of(text: &str, start: usize, end: usize) -> Range<usize> {
    let mut starts = std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at + 1));
    let first = starts.nth(start - 1).unwrap_or(text.len());
    let last = starts.nth(end - start).unwrap_or(text.len());
    first..last
}

/// Looks at the files as they are after all edits.
pub fn check(moved: &Moved, changes: &[Change], (start, end): (usize, usize)) -> MoveData {
    let (from, to) = (&changes[moved.source], &changes[moved.to]);
    let lines = moved.parts.iter();
    let mut data = MoveData {
        name: moved.name.clone(),
        path: from.shown.clone(),
        new_path: to.shown.clone(),
        parts: lines
            .map(|(start, end)| LineData {
                start: *start,
                end: *end,
            })
            .collect(),
        new_start: start,
        new_end: end,
        others: moved.others.clone(),
        declared: moved.declared.clone(),
        ..MoveData::default()
    };
    let longest = [&from.old_text, &from.new_text, &to.new_text].map(String::len);
    if longest.into_iter().max() > Some(MAX_CHECKED) {
        return data;
    }
    let name = last(&moved.name);
    let Some(mut new) = Side::new(to) else {
        return data;
    };
    let place = bytes_of(new.text(), start, end);
    let language = new.code.language;
    let is_c = matches!(language, Language::C | Language::Cpp);
    if moved.was_in != moved.is_in {
        let mut sides = vec![Side::new(from)];
        if moved.source != moved.to {
            sides.push(Side::new(to));
        }
        for side in sides.into_iter().flatten() {
            let mut places = side.code.mentions(name);
            if side.change.shown == to.shown {
                places.retain(|at| !place.contains(at));
            }
            let lines = side.lines(places.into_iter());
            if !lines.is_empty() {
                let path = side.change.shown.clone();
                data.mentioned.push(Places { path, lines });
            }
        }
    }
    if moved.source == moved.to {
        if is_c && moved.declared.is_empty() && moved.was_in.is_none() {
            let names = new.code.names(0..place.start).into_iter();
            data.used_above = new.lines(names.filter(|(used, _)| *used == name).map(|(_, at)| at));
        }
        return data;
    }
    let (Some(old), Some(rest)) = (
        Code::parse(Path::new(&from.shown), &from.old_text),
        Side::new(from),
    ) else {
        return data;
    };
    let mut used: Vec<&str> = Vec::new();
    for (name, _) in new.code.names(place.clone()) {
        if !used.contains(&name) {
            used.push(name);
        }
    }
    let is_shared = is_shared(language, &from.shown, &to.shown);
    // What only another module of the file imports does not count.
    new.imports.retain(|import| {
        let module = import.module.as_ref();
        module.is_none_or(|module| module.contains(&place.start))
    });
    let is_missing = |used: &&&str| !new.imports_name(used) && !new.defined.contains(**used);
    let statements: HashSet<String> = new
        .imports
        .iter()
        .map(|import| new.statement(import))
        .collect();
    let first = moved.parts.first().map_or(1, |(start, _)| *start);
    let first = bytes_of(&from.old_text, first, first).start;
    let mut old_imports = old.imports();
    old_imports.retain(|import| {
        let module = import.module.as_ref();
        module.is_none_or(|module| module.contains(&first))
    });
    for import in &old_imports {
        let names = used.iter().filter(is_missing);
        let names = names.filter(|used| import.names.iter().any(|name| name == **used));
        let names: Vec<String> = names.map(|name| (*name).to_owned()).collect();
        let statement = statement(&from.old_text, import);
        // Such as a header, which is the file itself for one that goes into it.
        let is_itself = Path::new(&to.shown)
            .file_name()
            .is_some_and(|name| statement.contains(&*name.to_string_lossy()));
        let is_opaque = import.names.is_empty() && !statements.contains(&statement) && !is_itself;
        if !names.is_empty() || is_opaque {
            data.missing_imports.push(ImportData { names, statement });
        }
    }
    let is_imported = |name: &str| {
        let mut names = old_imports.iter().flat_map(|import| &import.names);
        names.any(|known| known == name)
    };
    if !is_shared && !new.sees(from) {
        let left = used.iter().filter(is_missing);
        let left = left.filter(|used| rest.defined.contains(**used) && !is_imported(used));
        data.left_behind = left.map(|name| (*name).to_owned()).collect();
    }
    // Without `this`, the other members of the type are meant.
    let has_implicit_owner = matches!(
        language,
        Language::Cpp | Language::CSharp | Language::Java | Language::Kotlin | Language::Swift
    );
    if let Some(was_in) = moved
        .was_in
        .as_deref()
        .filter(|_| has_implicit_owner && moved.was_in != moved.is_in)
        && let Some(parsed) = from.new_parsed()
    {
        let members = parsed.symbols.iter();
        let members = members.filter(|symbol| owner(&symbol.name) == Some(was_in));
        let members = members.filter(|symbol| used.contains(&last(&symbol.name)));
        data.left_behind
            .extend(members.map(|symbol| symbol.name.clone()));
        data.left_behind.dedup();
    }
    let all = rest.code.names(0..rest.text().len());
    for import in &rest.imports {
        let text = rest.statement(import);
        let is_public = text.starts_with("pub ") || text.starts_with("export ");
        let names = import.names.iter().filter(|name| {
            used.contains(&name.as_str()) && !all.iter().any(|(other, _)| other == name)
        });
        let names: Vec<String> = names.cloned().collect();
        if !names.is_empty() && !is_public {
            let statement = rest.statement(import);
            data.unused_imports.push(ImportData { names, statement });
        }
    }
    if moved.was_in.is_some() {
        return data;
    }
    let is_bound = rest.imports_name(name);
    let uses = rest.code.uses(name);
    if !is_bound && !rest.defined.contains(name) && !is_shared && !rest.sees(to) {
        data.still_used = rest.lines(uses.iter().copied());
    }
    let is_needed = is_bound || !uses.is_empty();
    data.is_private = is_needed && is_private(to, name, (start, end), language);
    data
}

/// Whether other files cannot use what is in these lines.
fn is_private(to: &Change, name: &str, (start, end): (usize, usize), language: Language) -> bool {
    let symbols = to.new_parsed().map_or(&[][..], |parsed| &parsed.symbols);
    let symbol = symbols
        .iter()
        .find(|symbol| symbol.start >= start && symbol.end <= end && last(&symbol.name) == name);
    let Some(symbol) = symbol else {
        return false;
    };
    let text = &to.new_text;
    let range = &symbol.signature_range;
    let line = text[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let signature = &text[line..range.end];
    let mut words = signature.split(|c: char| !c.is_alphanumeric());
    match language {
        Language::Rust => symbol.kind != Kind::Macro && !words.any(|word| word == "pub"),
        Language::JavaScript | Language::TypeScript | Language::Tsx => {
            let has_name = |text: &str| {
                let mut words = text.split(|c: char| !c.is_alphanumeric() && !"_$".contains(c));
                words.any(|word| word == name)
            };
            let listed = text.split("export").skip(1).any(|rest| {
                let end = rest.find(['}', ';', '\n']).unwrap_or(rest.len());
                let end = match rest.trim_start_matches('s').trim_start_matches([' ', '=']) {
                    list if list.starts_with('{') => rest.find('}').unwrap_or(rest.len()),
                    _ => end,
                };
                has_name(&rest[..end])
            });
            !words.any(|word| word == "export") && !listed
        }
        Language::C | Language::Cpp => words.any(|word| word == "static"),
        _ => words.any(|word| matches!(word, "private" | "fileprivate")),
    }
}

fn list<T: ToString>(items: &[T]) -> String {
    let shown = items.iter().take(MAX_LISTED).map(T::to_string);
    let shown = shown.collect::<Vec<_>>().join(", ");
    match items.len().saturating_sub(MAX_LISTED) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

fn lines(lines: &[usize]) -> String {
    let word = if lines.len() == 1 { "line" } else { "lines" };
    format!("{word} {}", list(lines))
}

fn range(start: usize, end: usize) -> String {
    match start == end {
        true => format!("line {start}"),
        false => format!("lines {start}-{end}"),
    }
}

impl MoveData {
    /// What was moved, in one line.
    pub fn summary(&self) -> String {
        let parts: Vec<String> = self
            .parts
            .iter()
            .map(|part| range(part.start, part.end))
            .collect();
        let parts = match parts.as_slice() {
            [one] => one.clone(),
            parts => format!(
                "lines {}",
                list(
                    &parts
                        .iter()
                        .map(|part| part.split_once(' ').map_or("", |(_, lines)| lines))
                        .collect::<Vec<_>>()
                )
            ),
        };
        let to = range(self.new_start, self.new_end);
        let others = called_of(&self.others);
        let name = &self.name;
        match self.path == self.new_path {
            true => format!("moved {name}{others} from {parts} to {to}"),
            false => format!(
                "moved {name}{others} from {} {parts} to {} {to}",
                self.path, self.new_path
            ),
        }
    }

    /// What is left to do, one line for each thing.
    pub fn notes(&self) -> Vec<String> {
        let Self {
            name,
            path,
            new_path,
            ..
        } = self;
        let name = last(name);
        let mut notes = Vec::new();
        for import in self
            .missing_imports
            .iter()
            .filter(|import| !import.names.is_empty())
        {
            notes.push(format!(
                "{new_path} has no import for {}; {path} has: {}",
                list(&import.names),
                import.statement
            ));
        }
        let unclear = self
            .missing_imports
            .iter()
            .filter(|import| import.names.is_empty());
        let unclear: Vec<&str> = unclear.map(|import| import.statement.as_str()).collect();
        if !unclear.is_empty() {
            notes.push(format!(
                "{new_path} may need what only {path} has: {}",
                list(&unclear)
            ));
        }
        if !self.left_behind.is_empty() {
            notes.push(format!(
                "{new_path} uses {}, still in {path}",
                list(&self.left_behind)
            ));
        }
        if !self.still_used.is_empty() {
            notes.push(format!(
                "{path} uses {name} at {}, without an import",
                lines(&self.still_used)
            ));
        }
        if self.is_private {
            notes.push(format!(
                "{name} is private in {new_path}, and {path} uses it"
            ));
        }
        for import in &self.unused_imports {
            notes.push(format!(
                "{path} does not use {} any more: {}",
                list(&import.names),
                import.statement
            ));
        }
        for places in &self.mentioned {
            notes.push(format!(
                "{} has the name {name} at {}, perhaps a call of the old method",
                places.path,
                lines(&places.lines)
            ));
        }
        if !self.used_above.is_empty() {
            notes.push(format!(
                "{name} is used at {}, above its new place, and has no declaration",
                lines(&self.used_above)
            ));
        }
        if !self.declared.is_empty() && path != new_path {
            notes.push(format!(
                "{name} is still declared at {} of {path}",
                lines(&self.declared)
            ));
        }
        notes
    }
}
