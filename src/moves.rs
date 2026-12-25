//! `@@ move`: takes a function or type out of one place and puts it into
//! another, with what belongs to it.
//!
//! Where it goes is worked out like the place of any other edit, against the
//! files as they are. The text is made at the end, since other edits can change
//! the code that is moved.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::Path;

use ard::language::Language;
use ard::symbol::{self, Name};
use ard::syntax::{Kind, Symbol};

use crate::code::{Code as Tree, Start};
use crate::document::{Document, Patch, spliced};
use crate::indent;
use crate::plan::{Failed, MovedTo, Planner, Source, code_after, group, one, owner, plural};
use crate::problem::{Code, Problem};
use crate::script::{Body, Named, Op, Place};

/// Lines of a file, from 1, both included.
type Lines = (usize, usize);

/// What a finished move has done.
#[derive(Debug)]
pub struct Moved {
    pub edit: usize,
    /// With the type or module around it.
    pub name: String,
    pub source: usize,
    pub to: usize,
    /// Old lines, with the comments above. A type can have several parts.
    pub parts: Vec<Lines>,
    /// What went along with a type, such as `impl Display for Reader`.
    pub others: Vec<String>,
    /// Old lines that are gone, counted from 0, with empty ones around them.
    pub gone: Vec<Range<usize>>,
    /// No other edit has changed the code.
    pub is_verbatim: bool,
    /// The type it was a member of, and that it is a member of now.
    pub was_in: Option<String>,
    pub is_in: Option<String>,
    /// Declarations of the same name that stay where they were.
    pub declared: Vec<usize>,
}

/// Where the code goes.
#[derive(Debug, Clone)]
struct Spot {
    source: usize,
    /// Where new lines are put. Something is replaced only between the brackets
    /// of an empty type.
    range: Range<usize>,
    /// What the brackets of an empty type need behind the new lines.
    after: String,
    /// The code goes between the brackets of an empty type in one line.
    is_in_line: bool,
    indent: String,
    /// The type or module around it: first and last line, and the line where
    /// its signature ends.
    around: Option<(Lines, usize)>,
    /// Name of what is around it, if that is a type.
    owner: Option<String>,
    /// Name of what is around it, whatever it is.
    scope: Option<String>,
}

/// A move of which the place is known.
#[derive(Debug)]
pub struct Pending {
    edit: usize,
    source: usize,
    name: String,
    kind: Kind,
    signature: String,
    is_declaration: bool,
    /// Without what only divides them from each other.
    parts: Vec<Lines>,
    others: Vec<String>,
    was_in: Option<String>,
    /// The type or module around the code.
    around: Option<(Lines, usize)>,
    indent: String,
    declared: Vec<usize>,
    spot: Spot,
}

impl Pending {
    /// Index of the file that the code goes to.
    pub fn goal(&self) -> usize {
        self.spot.source
    }
}

/// Code that is going to be moved, with the edits in it made.
struct Content {
    lines: Body,
    is_verbatim: bool,
    /// For each of these edits its old index as a patch, and the lines, from 0,
    /// that its new text has here.
    edits: Vec<(usize, Option<Range<usize>>)>,
}

impl Content {
    fn is_short(&self) -> bool {
        self.lines.len() == 1
    }
}

fn is_container(kind: Kind) -> bool {
    group(kind) < 4
}

fn is_space(kind: Kind) -> bool {
    matches!(kind, Kind::Module | Kind::Namespace)
}

/// A name without what it is in.
pub fn last(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

fn is_script(language: Language) -> bool {
    matches!(
        language,
        Language::JavaScript | Language::TypeScript | Language::Tsx
    )
}

/// Languages in which code can go from one file to the other.
fn is_related(a: Language, b: Language) -> bool {
    let is_c = |language| matches!(language, Language::C | Language::Cpp);
    a == b || (is_script(a) && is_script(b)) || (is_c(a) && is_c(b))
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// Whether a line ends what is around the code above it.
fn is_closing(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with(['}', ')', ']']) || line == "end" || line.starts_with("end ")
}

/// Whether two functions of one name can stand side by side.
fn has_overloads(language: Language) -> bool {
    matches!(
        language,
        Language::Cpp
            | Language::CSharp
            | Language::Java
            | Language::Kotlin
            | Language::Swift
            | Language::TypeScript
            | Language::Tsx
    )
}

/// A symbol as it is called in a message, such as `impl Reader`.
fn called(symbol: &Symbol) -> String {
    format!("{} {}", symbol.kind.name(), symbol.name)
}

impl Source {
    fn symbols(&self) -> impl Iterator<Item = &Symbol> {
        let parsed = self.parsed().into_iter();
        let symbols = parsed.flat_map(|parsed| &parsed.symbols);
        symbols.filter(|symbol| symbol.kind != Kind::Block)
    }

    /// The function, type or module that a symbol is in.
    fn around(&self, symbol: &Symbol) -> Option<&Symbol> {
        self.symbols()
            .filter(|other| {
                other.depth < symbol.depth && other.start <= symbol.start && other.end >= symbol.end
            })
            .max_by_key(|other| other.depth)
    }

    fn has(&self, what: &Named) -> bool {
        self.parsed().is_some_and(|parsed| {
            let query = Name::new(&what.name, parsed.language);
            !symbol::find(&parsed.symbols, &query, None)
                .matches
                .is_empty()
        })
    }
}

/// The only file that has something, apart from the one that it goes to.
pub fn only_source(sources: &[Source], op: &Op) -> Option<usize> {
    let Op::Move { what, to, .. } = op else {
        return None;
    };
    let is_goal = |source: &Source| to.as_ref().is_some_and(|to| source.is_called(to));
    let mut found = sources.iter().enumerate();
    let mut found = found
        .by_ref()
        .filter(|(_, source)| !is_goal(source) && source.has(what));
    match (found.next(), found.next()) {
        (Some((index, _)), None) => Some(index),
        _ => None,
    }
}

impl<'a> Planner<'a> {
    fn known(&self, source: usize) -> &'a Document {
        let document = self.sources[source].document.as_ref();
        document.expect("something was found in it")
    }

    /// Works out what is moved and to where.
    pub fn start_move(&mut self, edit: usize, source: usize, op: &Op) -> Result<(), Failed> {
        let Op::Move { what, to, place } = op else {
            unreachable!("only moves get here");
        };
        self.document(source)?;
        let found = self.symbol(source, &what.name, what.line, "@@ move ");
        let symbol = found.map_err(|mut problems| {
            let mut others = self.sources.iter().enumerate();
            let other = others.find(|(index, other)| *index != source && other.has(what));
            if let (Some(problem), Some((_, other))) = (problems.first_mut(), other)
                && problem.code == Code::NotFound
            {
                problem.message += &format!(
                    "; {0} has it: put '@@ file {0}' before the move",
                    other.shown
                );
            }
            problems
        })?;
        let goal = match to {
            None => source,
            Some(path) => {
                let mut sources = self.sources.iter();
                match sources.position(|source| source.is_called(path)) {
                    Some(goal) => goal,
                    None => {
                        let message = "is not among the files of the command line; add it there";
                        return one(Problem::new(Code::UndeclaredFile, message).in_file(path));
                    }
                }
            }
        };
        self.check_languages(source, goal)?;
        if let Some(message) = self.shared_line(source, symbol, &what.name) {
            return self.fail(source, Problem::usage(message));
        }
        let (parts, others) = self.parts(source, symbol, what.line.is_some());
        let around = self.sources[source].around(symbol);
        let spot = self.spot(goal, symbol, around, place)?;
        let language = self.sources[source].parsed().map(|parsed| parsed.language);
        if matches!(language, Some(Language::Java | Language::CSharp))
            && spot.owner.is_none()
            && group(symbol.kind) == 4
        {
            let message = format!(
                "'{}' has to be in a type: say where it goes, with 'after NAME' or 'into TYPE'",
                symbol.name
            );
            return self.fail(goal, Problem::usage(message));
        }
        let document = self.known(source);
        let own_line = document.line(document.line_of(symbol.signature_range.start));
        let is_in_parts = |line: usize| {
            parts
                .iter()
                .any(|(start, end)| (*start..=*end).contains(&line))
        };
        let declared = self.sources[source].symbols().filter(|other| {
            other.is_declaration && other.name == symbol.name && !is_in_parts(other.start)
        });
        self.moves.push(Pending {
            edit,
            source,
            name: symbol.name.clone(),
            kind: symbol.kind,
            signature: document.text()[symbol.signature_range.clone()].to_owned(),
            is_declaration: symbol.is_declaration,
            declared: declared.map(|other| other.start).collect(),
            was_in: around
                .filter(|around| !is_space(around.kind))
                .and_then(|_| owner(&symbol.name))
                .map(str::to_owned),
            around: around.map(|around| self.frame(source, around)),
            indent: indent_of(own_line).to_owned(),
            parts,
            others,
            spot,
        });
        Ok(())
    }

    fn check_languages(&self, source: usize, goal: usize) -> Result<(), Failed> {
        let from = self.sources[source].parsed().map(|parsed| parsed.language);
        let to = &self.sources[goal];
        let to = to
            .parsed()
            .map(|parsed| parsed.language)
            .or_else(|| Language::of(Path::new(&to.shown)));
        match (from, to) {
            (Some(from), Some(to)) if !is_related(from, to) => {
                let message = format!("is {}, and the code to move is {}", to.name(), from.name());
                self.fail(goal, Problem::usage(message))
            }
            _ => Ok(()),
        }
    }

    /// Lines of a type or module, and the line where its signature ends.
    fn frame(&self, source: usize, symbol: &Symbol) -> (Lines, usize) {
        let end = symbol.signature_range.end;
        let line = self.known(source).line_of(end);
        ((symbol.start, symbol.end), line)
    }

    /// Why the lines of a symbol cannot be moved as they are.
    fn shared_line(&self, source: usize, symbol: &Symbol, name: &str) -> Option<String> {
        let document = self.known(source);
        let instead = "use '@@ delete' and '@@ append' or '@@ after'";
        if let Some(other) = self.beside(source, symbol) {
            return Some(format!("'{name}' shares a line with '{other}'; {instead}"));
        }
        let signature = symbol.signature_range.start;
        let own = &document.text()[document.line_start(signature)..signature];
        let is_attribute = ["@", "[", "#[", "/*"]
            .iter()
            .any(|sign| own.trim_start().starts_with(sign));
        if !is_blank(own) && !is_attribute {
            let own = own.trim();
            return Some(format!(
                "'{name}' shares its first line with '{own}'; {instead}"
            ));
        }
        let language = self.sources[source].parsed()?.language;
        if language == Language::Go && !own.is_empty() && symbol.depth == 0 {
            return Some(format!("'{name}' is in a group in parentheses; {instead}"));
        }
        let has_hashes = matches!(language, Language::Python | Language::Ruby);
        let more = code_after(document.line(symbol.end)).filter(|_| !has_hashes)?;
        Some(format!(
            "'{name}' shares its last line with '{more}'; {instead}"
        ))
    }

    /// The lines of a symbol with all that belongs to it, and the names of what
    /// a type has besides its definition. `is_single` leaves those out.
    fn parts(&self, source: usize, symbol: &Symbol, is_single: bool) -> (Vec<Lines>, Vec<String>) {
        let file = &self.sources[source];
        let text = self.known(source).text();
        let language = file.parsed().map(|parsed| parsed.language);
        let is_overload = |other: &Symbol| {
            other.is_declaration && other.name == symbol.name && language.is_some_and(is_script)
        };
        let is_part = |other: &Symbol| {
            // `Display for Reader`, perhaps with a module before it.
            let of = other.name.rsplit_once(" for ").map(|(_, name)| name);
            let is_same = other.name == symbol.name;
            match other.kind {
                Kind::Impl => is_same || of == Some(last(&symbol.name)),
                Kind::Extension => is_same,
                // Methods can stand outside, as in Go.
                _ => {
                    group(other.kind) == 4
                        && language != Some(Language::Kotlin)
                        && owner(&other.name) == Some(&symbol.name)
                }
            }
        };
        let is_type = group(symbol.kind) == 3 && !is_space(symbol.kind);
        let mut others = Vec::new();
        let mut found: Vec<Lines> = vec![(symbol.start, symbol.end)];
        for other in file.symbols().filter(|_| !is_single) {
            if other.depth != symbol.depth || other.signature_range == symbol.signature_range {
                continue;
            }
            if is_overload(other) {
                found.push((other.start, other.end));
            } else if is_type && is_part(other) {
                found.push((other.start, other.end));
                others.push(called(other));
            }
        }
        let tree = Tree::parse(Path::new(&file.shown), text);
        for (start, _) in &mut found {
            if let Some(tree) = &tree {
                *start = tree.with_comments_above(*start);
            }
        }
        found.sort_unstable();
        let lines: Vec<&str> = text.split('\n').collect();
        let mut parts: Vec<Lines> = Vec::new();
        for (start, end) in found {
            match parts.last_mut() {
                // Nothing else is between them.
                Some((_, last))
                    if start <= *last + 1
                        || lines[*last..start - 1].iter().all(|line| is_blank(line)) =>
                {
                    *last = end.max(*last);
                }
                _ => parts.push((start, end)),
            }
        }
        (parts, others)
    }

    /// Finds the place. `symbol` is what goes there, out of `around`.
    fn spot(
        &self,
        goal: usize,
        symbol: &Symbol,
        around: Option<&Symbol>,
        place: &Place,
    ) -> Result<Spot, Failed> {
        let (anchor, before) = match place {
            Place::End => return self.end(goal, symbol, around),
            Place::Before(anchor) => (anchor, "before "),
            Place::After(anchor) => (anchor, "after "),
            Place::Into(anchor) => (anchor, "into "),
        };
        if self.sources[goal].document.is_none() {
            let message = format!(
                "no such file yet, so it has no '{}'; without '{}', the code is all there is in it",
                anchor.name,
                before.trim()
            );
            return self.fail(goal, Problem::not_found(message));
        }
        let found = self.symbol(goal, &anchor.name, anchor.line, before);
        let found = found.map_err(|mut problems| {
            let is_meant = |edit: &&crate::script::Edit| {
                matches!(&edit.op, Op::Move { what, to: Some(to), .. }
                    if what.name == anchor.name && self.sources[goal].is_called(to))
            };
            let other = self.edits.iter().find(is_meant);
            if let (Some(problem), Some(other)) = (problems.first_mut(), other) {
                problem.message += &format!(
                    "; edit {} only brings it there. Leave out '{before}{}' to have both one after the other, in the order of the edits",
                    other.index, anchor.name
                );
            }
            problems
        })?;
        if let Place::Into(_) = place {
            let anchor = self.body_of(goal, found, anchor)?;
            return self.inside(goal, anchor);
        }
        if std::ptr::eq(found, symbol) {
            let message = format!("'{}' cannot go {before}itself", symbol.name);
            return self.fail(goal, Problem::usage(message));
        }
        let file = &self.sources[goal];
        let document = self.known(goal);
        let (parts, _) = self.parts(goal, found, anchor.line.is_some());
        let part = parts
            .iter()
            .find(|(start, end)| (*start..=*end).contains(&found.start));
        let (start, end) = *part.expect("a symbol is one of its parts");
        let is_before = matches!(place, Place::Before(_));
        let outer = file.around(found);
        let shares = outer.is_some_and(|outer| match is_before {
            true => outer.start == found.start && start == found.start,
            false => outer.end == found.end && !self.is_python(goal),
        });
        let own_line = document.line(document.line_of(found.signature_range.start));
        let indent = indent_of(own_line);
        let is_grouped = found.depth == 0
            && !indent.is_empty()
            && file
                .parsed()
                .is_some_and(|parsed| parsed.language == Language::Go);
        if shares || is_grouped {
            let message = format!(
                "nothing can be moved {before}'{}', which {}",
                anchor.name,
                match shares {
                    true => "shares a line with what is around it",
                    false => "is in a group in parentheses",
                }
            );
            return self.fail(goal, Problem::usage(message));
        }
        let at = match is_before {
            true => document.line_range(start, start).map(|range| range.start),
            false => document.line_range(end, end).map(|range| range.end + 1),
        };
        let at = at
            .expect("the symbol is in the text")
            .min(document.text().len());
        Ok(Spot {
            source: goal,
            range: at..at,
            after: String::new(),
            is_in_line: false,
            indent: indent.to_owned(),
            around: outer.map(|outer| self.frame(goal, outer)),
            owner: self.owner_in(outer),
            scope: outer.map(scope_of),
        })
    }

    fn is_python(&self, source: usize) -> bool {
        let parsed = self.sources[source].parsed();
        parsed.is_some_and(|parsed| parsed.language == Language::Python)
    }

    fn owner_in(&self, around: Option<&Symbol>) -> Option<String> {
        around.filter(|around| !is_space(around.kind)).map(scope_of)
    }

    /// The type, or in Rust the `impl` block, that new members go into.
    fn body_of<'b>(
        &'b self,
        goal: usize,
        symbol: &'b Symbol,
        named: &Named,
    ) -> Result<&'b Symbol, Failed> {
        let name = &named.name;
        if !is_container(symbol.kind) {
            let message = format!(
                "'{name}' is a {}, and 'into' is for types; use 'after {name}'",
                symbol.kind.name()
            );
            return self.fail(goal, Problem::usage(message));
        }
        let file = &self.sources[goal];
        let language = file.parsed().map(|parsed| parsed.language);
        if language == Some(Language::Go) {
            let message = format!(
                "methods stand beside their type in Go; use 'after {name}' or the name of a method"
            );
            return self.fail(goal, Problem::usage(message));
        }
        let has_impl = matches!(
            symbol.kind,
            Kind::Enum | Kind::Struct | Kind::Type | Kind::Union
        );
        if language != Some(Language::Rust) || !has_impl {
            return Ok(symbol);
        }
        let impls = file
            .symbols()
            .filter(|other| other.kind == Kind::Impl && other.name == symbol.name);
        let impls: Vec<&Symbol> = impls.collect();
        match impls.as_slice() {
            [one] => Ok(one),
            [] => {
                let message = format!(
                    "'{name}' has no 'impl {name}' block that it could go into; add one first"
                );
                self.fail(goal, Problem::not_found(message))
            }
            [first, ..] => {
                let lines: Vec<String> = impls.iter().map(|one| one.start.to_string()).collect();
                let message = format!(
                    "'{name}' has {} 'impl' blocks, at lines {}. Take one, as in 'into {name}@{}'",
                    impls.len(),
                    lines.join(", "),
                    first.start
                );
                self.fail(goal, Problem::new(Code::Ambiguous, message))
            }
        }
    }

    /// The end of a type or module.
    fn inside(&self, goal: usize, outer: &Symbol) -> Result<Spot, Failed> {
        let file = &self.sources[goal];
        let document = self.known(goal);
        let text = document.text();
        let (own, end) = self.frame(goal, outer);
        let first = document.line_of(outer.signature_range.start);
        let outer_indent = indent_of(document.line(first));
        let inner = file.symbols().find(|one| {
            one.depth == outer.depth + 1 && one.start >= outer.start && one.end <= outer.end
        });
        let indent = match inner {
            Some(inner) => indent_of(document.line(document.line_of(inner.signature_range.start))),
            None => {
                let mut lines = (end + 1..own.1).map(|line| document.line(line));
                let line = lines
                    .find(|line| !is_blank(line) && indent_of(line).len() > outer_indent.len());
                line.map_or("", indent_of)
            }
        };
        let indent = match indent.strip_prefix(outer_indent) {
            Some(more) if !more.is_empty() => indent.to_owned(),
            _ => format!("{outer_indent}{}", indent::unit_of(text)),
        };
        let spot = |range: Range<usize>, after: Option<&str>| Spot {
            source: goal,
            range,
            is_in_line: after.is_some(),
            after: after.unwrap_or_default().to_owned(),
            indent: indent.clone(),
            around: Some((own, end)),
            owner: self.owner_in(Some(outer)),
            scope: Some(scope_of(outer)),
        };
        let last_line = document.line(own.1);
        let last_start = document
            .line_range(own.1, own.1)
            .expect("it is in the text")
            .start;
        if self.is_python(goal) {
            if own.1 > end {
                let at = (last_start + last_line.len() + 1).min(text.len());
                return Ok(spot(at..at, None));
            }
        } else if own.1 > first && is_closing(last_line) {
            return Ok(spot(last_start..last_start, None));
        } else if let Some((before, between)) = last_line
            .rsplit_once('}')
            .and_then(|(before, _)| before.rsplit_once('{'))
            && is_blank(between)
        {
            let at = last_start + before.len() + 1;
            return Ok(spot(at..at + between.len(), Some(outer_indent)));
        }
        let message = format!(
            "cannot tell where new lines would go in '{}', whose last line holds more than its end; use 'after' with the name of a member",
            outer.name
        );
        self.fail(goal, Problem::usage(message))
    }

    /// The end of a file, or of the same type or module there.
    fn end(&self, goal: usize, symbol: &Symbol, around: Option<&Symbol>) -> Result<Spot, Failed> {
        let file = &self.sources[goal];
        if let Some(around) = around {
            let same = file.symbols().filter(|other| {
                other.name == around.name
                    && is_container(other.kind)
                    && (other.kind == Kind::Impl) == (around.kind == Kind::Impl)
            });
            let same: Vec<&Symbol> = same.collect();
            let what = called(around);
            match same.as_slice() {
                [one] => return self.inside(goal, one),
                [] if file.symbols().next().is_none() && around.kind != Kind::Namespace => {}
                [] => {
                    let message = format!(
                        "has no '{what}', which '{}' is a part of: say where it goes, with 'after NAME', 'before NAME' or 'into TYPE'",
                        last(&symbol.name)
                    );
                    return self.fail(goal, Problem::usage(message));
                }
                [first, ..] => {
                    let message = format!(
                        "has '{what}' {} times; take one, as in 'into {}@{}'",
                        same.len(),
                        first.name,
                        first.start
                    );
                    return self.fail(goal, Problem::new(Code::Ambiguous, message));
                }
            }
        }
        let text = file.text();
        let at = file.document.as_ref().map_or(0, |document| {
            let line = self.end_line(goal);
            line.and_then(|line| document.line_range(line, line))
                .map_or(text.len(), |range| range.start)
        });
        Ok(Spot {
            source: goal,
            range: at..at,
            after: String::new(),
            is_in_line: false,
            indent: String::new(),
            around: None,
            owner: None,
            scope: None,
        })
    }

    /// The line of what has to stay last in a file, such as its tests or the
    /// call of its main function.
    fn end_line(&self, source: usize) -> Option<usize> {
        let file = &self.sources[source];
        let parsed = file.parsed()?;
        let text = file.text();
        let lines: Vec<&str> = text.lines().collect();
        let tree = Tree::parse(Path::new(&file.shown), text)?;
        // The last line that starts something.
        let is_start = |line: &str| {
            !is_blank(line)
                && indent_of(line).is_empty()
                && !is_closing(line)
                && !["//", "/*", "*", "else", "elif"]
                    .iter()
                    .any(|sign| line.starts_with(sign))
                && !(parsed.language == Language::Python && line.starts_with('#'))
        };
        let last_start = || lines.iter().rposition(|line| is_start(line));
        let line = match parsed.language {
            Language::Rust => {
                let last = file.symbols().filter(|symbol| symbol.depth == 0).last()?;
                let start = last.start - 1;
                let is_test = last.kind == Kind::Module
                    && lines[start..last.end]
                        .iter()
                        .take_while(|line| !line.contains('{'))
                        .any(|line| line.contains("cfg(") && line.contains("test"));
                let is_last = lines[last.end..].iter().all(|line| is_blank(line));
                return (is_test && is_last).then(|| tree.with_comments_above(last.start));
            }
            Language::Python => {
                last_start().filter(|line| lines[*line].starts_with("if __name__"))?
            }
            Language::JavaScript | Language::TypeScript | Language::Tsx => {
                let is_export = |line: &str| {
                    let name = line.strip_prefix("export default ").map(|name| {
                        let name = name.trim_end().trim_end_matches(';');
                        name.chars()
                            .all(|c| c.is_alphanumeric() || "_$".contains(c))
                    });
                    name == Some(true)
                        || line.starts_with("module.exports")
                        || line.starts_with("exports.")
                };
                let mut line = last_start().filter(|line| is_export(lines[*line]))?;
                while line > 0 && is_export(lines[line - 1]) {
                    line -= 1;
                }
                line
            }
            Language::C | Language::Cpp => {
                let mut first = lines.iter().filter(|line| line.starts_with('#'));
                first.next().filter(|line| line.starts_with("#ifndef"))?;
                last_start().filter(|line| lines[*line].starts_with("#endif"))?
            }
            _ => return None,
        };
        Some(tree.with_comments_above(line + 1))
    }

    /// Empty lines that a file has between its functions, or between things of
    /// one line each.
    fn gap(&self, source: usize, frame: Option<(Lines, usize)>, is_short: bool) -> Option<usize> {
        let file = &self.sources[source];
        let text = file.text();
        let lines: Vec<&str> = text.split('\n').collect();
        let inner = file.symbols().filter(|symbol| match frame {
            Some(((start, end), _)) => {
                symbol.start >= start
                    && symbol.end <= end
                    && (symbol.start, symbol.end) != (start, end)
            }
            None => true,
        });
        let mut siblings: Vec<&Symbol> = inner.collect();
        let depth = siblings.iter().map(|symbol| symbol.depth).min()?;
        siblings.retain(|symbol| symbol.depth == depth);
        let mut counts = [0_usize; 5];
        for pair in siblings.windows(2) {
            let is_line = |symbol: &Symbol| symbol.start == symbol.end;
            if (is_line(pair[0]) && is_line(pair[1])) != is_short || pair[1].start <= pair[0].end {
                continue;
            }
            // Comments that no symbol has count as part of the next one.
            let between = &lines[pair[0].end..pair[1].start - 1];
            let count = between.iter().take_while(|line| is_blank(line)).count();
            let has_code = between[count..].iter().any(|line| {
                let line = line.trim_start();
                !["//", "/*", "*", "#"]
                    .iter()
                    .any(|sign| line.starts_with(sign))
            });
            if let Some(number) = counts.get_mut(count).filter(|_| !has_code) {
                *number += 1;
            }
        }
        let counts = counts.iter().enumerate().filter(|(_, number)| **number > 0);
        let most = counts.max_by_key(|(count, number)| (**number, usize::MAX - count));
        most.map(|(count, _)| count)
    }

    /// Makes the patches of all moves. Edits of the code that is moved go with
    /// it.
    pub fn finish_moves(&mut self, problems: &mut Vec<Problem>) {
        let moves = std::mem::take(&mut self.moves);
        if moves.is_empty() {
            return;
        }
        let before = problems.len();
        for (index, one) in moves.iter().enumerate() {
            problems.extend(self.conflict(&moves, index).map(|message| {
                let shown = &self.sources[one.source].shown;
                self.labelled(
                    one.edit,
                    Problem::new(Code::Overlap, message).in_file(shown),
                )
            }));
        }
        if problems.len() > before {
            return;
        }
        let inner = self.take_inner(&moves);
        let mut contents = Vec::new();
        for (index, one) in moves.iter().enumerate() {
            let patches = inner.iter().filter(|(owner, _, _)| *owner == index);
            let patches: Vec<(usize, Patch)> =
                patches.map(|(_, at, patch)| (*at, patch.clone())).collect();
            match self.content(one, &patches) {
                Ok(content) => contents.push(content),
                Err(problem) => problems.push(self.labelled(one.edit, problem)),
            }
        }
        if problems.len() > before {
            // The patches of these are gone.
            for done in &mut self.done {
                done.hits.retain(|hit| hit.patch < TAKEN);
            }
            return;
        }
        // Other problems can be the reason for this one.
        if before == 0 {
            for one in &moves {
                let found = self.twice(one, &moves);
                problems.extend(found.map(|problem| self.labelled(one.edit, problem)));
            }
        }
        let gone: Vec<Vec<Range<usize>>> = moves.iter().map(|one| self.gone(one)).collect();
        let mut places: Vec<(usize, usize, Range<usize>)> = Vec::new();
        for source in 0..self.sources.len() {
            places.extend(self.arrange(source, &moves, &contents));
        }
        places.sort_by_key(|(index, _, _)| *index);
        let mut targets: HashMap<(usize, usize), (usize, MovedTo)> = HashMap::new();
        for ((index, patch, lines), gone) in places.into_iter().zip(gone) {
            let (one, content) = (&moves[index], &contents[index]);
            for (old, inner) in &content.edits {
                let lines = inner
                    .as_ref()
                    .map(|inner| lines.start + inner.start..lines.start + inner.end);
                let to = MovedTo {
                    source: one.spot.source,
                    lines,
                };
                targets.insert((one.source, *old), (patch, to));
            }
            let done = self.done.iter_mut().find(|done| done.index == one.edit);
            let done = done.expect("every edit has one");
            let range = self.sources[one.source]
                .document
                .as_ref()
                .and_then(|document| document.line_range(one.parts[0].0, one.parts[0].1));
            done.hits.push(crate::plan::Hit {
                source: one.source,
                range: range.expect("the parts are in the text"),
                patch,
                moved: Some(MovedTo {
                    source: one.spot.source,
                    lines: Some(lines),
                }),
            });
            self.moved.push(Moved {
                edit: one.edit,
                name: one.name.clone(),
                source: one.source,
                to: one.spot.source,
                parts: one.parts.clone(),
                others: one.others.clone(),
                gone,
                is_verbatim: content.is_verbatim,
                was_in: one.was_in.clone(),
                is_in: one.spot.owner.clone(),
                declared: one.declared.clone(),
            });
        }
        // Edits that went along are somewhere else now. Their patches have been
        // marked with an index that no other has.
        for done in &mut self.done {
            for hit in done.hits.iter_mut().filter(|hit| hit.moved.is_none()) {
                if let Some((patch, to)) = hit
                    .patch
                    .checked_sub(TAKEN)
                    .and_then(|old| targets.get(&(hit.source, old)))
                {
                    hit.patch = *patch;
                    hit.moved = Some(to.clone());
                }
            }
        }
    }

    /// Why a move cannot be made together with the others.
    fn conflict(&self, moves: &[Pending], index: usize) -> Option<String> {
        let one = &moves[index];
        let ranges = |one: &Pending| -> Vec<Range<usize>> {
            let ranges = one.parts.iter().map(|part| self.whole(one.source, *part));
            ranges.collect()
        };
        for (number, other) in moves.iter().enumerate() {
            let is_inside = other.source == one.spot.source
                && ranges(other).iter().any(|range| {
                    range.start < one.spot.range.start && one.spot.range.start < range.end
                });
            if is_inside && number == index {
                return Some(format!("'{}' cannot go into itself", one.name));
            }
            if is_inside {
                return Some(format!(
                    "goes into '{}', which edit {} moves away; use two commands",
                    other.name, other.edit
                ));
            }
            let overlaps = |a: &Range<usize>| {
                let others = ranges(other);
                let mut others = others.iter();
                others.any(|b| a.start < b.end && b.start < a.end)
            };
            if number < index && other.source == one.source && ranges(one).iter().any(overlaps) {
                return Some(match other.name == one.name {
                    true => format!("edit {} moves '{}' already", other.edit, one.name),
                    false => format!(
                        "'{}' and '{}', which edit {} moves, are one in the other; use two commands",
                        one.name, other.name, other.edit
                    ),
                });
            }
        }
        None
    }

    /// The bytes of some lines, with the last line break.
    fn whole(&self, source: usize, (start, end): Lines) -> Range<usize> {
        let document = self.known(source);
        let range = document.line_range(start, end).expect("it is in the text");
        range.start..(range.end + 1).min(document.text().len())
    }

    /// Takes the patches out that are for code which is moved, each with the
    /// number of the move and its old index.
    fn take_inner(&mut self, moves: &[Pending]) -> Vec<(usize, usize, Patch)> {
        let mut inner = Vec::new();
        for source in 0..self.sources.len() {
            let mut kept = Vec::new();
            let mut position = Vec::new();
            // The first text that each patch is for.
            let mut ranges: HashMap<usize, Range<usize>> = HashMap::new();
            let hits = self.done.iter().flat_map(|done| &done.hits);
            for hit in hits.filter(|hit| hit.source == source) {
                ranges.entry(hit.patch).or_insert_with(|| hit.range.clone());
            }
            for (at, patch) in std::mem::take(&mut self.patches[source])
                .into_iter()
                .enumerate()
            {
                let hit = ranges.remove(&at).unwrap_or(patch.start..patch.end);
                let owner = moves.iter().position(|one| {
                    one.source == source
                        && one.parts.iter().any(|part| {
                            let range = self.whole(source, *part);
                            range.start <= hit.start
                                && hit.end <= range.end
                                && hit.start < range.end
                                && range.start <= patch.start
                                && patch.end <= range.end
                        })
                });
                match owner {
                    Some(owner) => {
                        inner.push((owner, at, patch));
                        position.push(TAKEN + at);
                    }
                    None => {
                        position.push(kept.len());
                        kept.push(patch);
                    }
                }
            }
            self.patches[source] = kept;
            for done in &mut self.done {
                for hit in done.hits.iter_mut().filter(|hit| hit.source == source) {
                    hit.patch = position[hit.patch];
                }
            }
        }
        inner
    }

    /// The code as it goes to the new place.
    fn content(&self, one: &Pending, patches: &[(usize, Patch)]) -> Result<Content, Problem> {
        let text = self.sources[one.source].text();
        let goal = self.sources[one.spot.source].text();
        let parsed = self.sources[one.source].parsed();
        let language = parsed.expect("something was found in it").language;
        let mut lines = Body::new();
        let mut edits = Vec::new();
        let mut patches = patches.to_vec();
        patches.sort_by_key(|(index, patch)| (patch.start, patch.end, *index));
        let overlap = patches
            .windows(2)
            .find(|pair| pair[1].1.start < pair[0].1.end);
        if let Some(pair) = overlap {
            let (a, b) = (pair[0].1.edit, pair[1].1.edit);
            let message = format!("edits {a} and {b} change the same text of '{}'", one.name);
            return Err(Problem::new(Code::Overlap, message));
        }
        for (number, part) in one.parts.iter().enumerate() {
            let range = self.whole(one.source, *part);
            if number > 0 {
                let gap = self.gap(one.spot.source, one.spot.around, false);
                let gap = gap.or_else(|| self.gap(one.source, one.around, false));
                lines.extend(vec![String::new(); gap.unwrap_or(1)]);
            }
            let here = patches
                .iter()
                .filter(|(_, patch)| range.start <= patch.start && patch.end <= range.end);
            let mut shift = 0_isize;
            let mut own = Vec::new();
            for (index, patch) in here {
                let start = (patch.start - range.start).strict_add_signed(shift);
                shift += patch.new.len() as isize - (patch.end - patch.start) as isize;
                own.push(Patch {
                    start: patch.start - range.start,
                    end: patch.end - range.start,
                    ..patch.clone()
                });
                edits.push((*index, start..start + patch.new.len(), lines.len()));
            }
            let new = spliced(&text[range], &own);
            for (_, place, first) in edits.iter_mut().rev().take(own.len()) {
                let written = &new[place.clone()];
                let line = |at: usize| *first + new[..at].matches('\n').count();
                let trimmed = written.trim_matches('\n');
                let at = place.start + (written.len() - written.trim_start_matches('\n').len());
                *place = match trimmed.is_empty() {
                    true => 0..0,
                    false => line(at)..line(at + trimmed.len()) + 1,
                };
            }
            let new = new.strip_suffix('\n').unwrap_or(&new);
            let new_lines: Body = new.split('\n').map(str::to_owned).collect();
            let tree = Tree::of(language, new);
            let starts = tree.map_or_else(Vec::new, |tree| tree.starts());
            let from = one.indent.as_str();
            let units = indent::units(text, goal);
            let moved = indent::moved(
                &new_lines,
                |line| starts.get(line) != Some(&Start::String),
                (from, &one.spot.indent),
                units,
            );
            lines.extend(moved);
        }
        if lines.iter().all(|line| is_blank(line)) {
            let number = patches.first().map_or(0, |(_, patch)| patch.edit);
            let message = format!(
                "edit {number} deletes '{}', so there is nothing to move; leave out edit {number}, since the move takes it away from its old place",
                one.name
            );
            return Err(Problem::new(Code::Overlap, message));
        }
        Ok(Content {
            is_verbatim: patches.is_empty(),
            lines,
            edits: edits
                .into_iter()
                .map(|(index, lines, _)| (index, Some(lines).filter(|lines| !lines.is_empty())))
                .collect(),
        })
    }

    /// Fails if the place has something of that name already.
    fn twice(&self, one: &Pending, moves: &[Pending]) -> Option<Problem> {
        let goal = one.spot.source;
        let file = &self.sources[goal];
        let text = file.text();
        let language = file.parsed()?.language;
        let is_same_place = goal == one.source && one.spot.scope.as_deref() == owner(&one.name);
        if is_container(one.kind) && group(one.kind) != 3 || is_same_place {
            return None;
        }
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let is_gone = |symbol: &Symbol| {
            let range = &symbol.signature_range;
            let is_deleted = self.patches[goal]
                .iter()
                .any(|patch| patch.start <= range.start && range.end <= patch.end);
            let is_moved = moves.iter().any(|other| {
                other.source == goal
                    && other
                        .parts
                        .iter()
                        .any(|(start, end)| *start <= symbol.start && symbol.end <= *end)
            });
            is_deleted || is_moved
        };
        // `@name.setter` stands beside the property that it is for.
        let accessor = format!("@{}.", last(&one.name));
        let has_accessor = |lines: Range<usize>, text: &str| {
            text.lines()
                .skip(lines.start)
                .take(lines.len())
                .any(|line| line.trim_start().starts_with(&accessor))
        };
        let own = one.parts[0];
        let is_accessor = has_accessor(own.0 - 1..own.1, self.sources[one.source].text());
        let other = file.symbols().find(|other| {
            last(&other.name) == last(&one.name)
                && owner(&other.name) == one.spot.scope.as_deref()
                && group(other.kind) == group(one.kind)
                && other.is_declaration == one.is_declaration
                && !is_gone(other)
                && !(is_accessor || has_accessor(other.start - 1..other.end, text))
                && (!has_overloads(language)
                    || group(one.kind) != 4
                    || words(&text[other.signature_range.clone()]) == words(&one.signature))
        })?;
        let message = format!(
            "has '{}' already, at line {}; delete or rename one of the two in the same command, or replace that one with '@@ symbol'",
            other.name, other.start
        );
        Some(Problem::usage(message).in_file(&file.shown))
    }

    /// The old lines of a move, from 0, with the empty ones around them.
    fn gone(&mut self, one: &Pending) -> Vec<Range<usize>> {
        let lines: Vec<&str> = self.sources[one.source].text().lines().collect();
        let mut gone = Vec::new();
        for (start, end) in &one.parts {
            let above = lines[..start - 1].iter().rev();
            let above = above.take_while(|line| is_blank(line)).count();
            let below = lines[*end..].iter().take_while(|line| is_blank(line));
            let below = below.count();
            gone.push(start - 1 - above..end + below);
            let next = lines.get(end + below);
            if let Some(((outer, _), signature)) = one.around
                && self.is_python(one.source)
                && start - 1 - above <= signature
                && next.is_none_or(|next| indent_of(next).len() < one.indent.len())
            {
                self.warnings.push(format!(
                    "edit {}: nothing is left in the class at line {outer} of {}; Python needs a 'pass' there",
                    one.edit, self.sources[one.source].shown
                ));
            }
        }
        gone
    }

    /// Empty lines between moved code and what stands next to it.
    fn needed(&self, one: &Pending, content: &Content, has_short_neighbor: bool) -> usize {
        let goal = one.spot.source;
        let around = one.spot.around;
        let is_short = content.is_short();
        let is_value = matches!(one.kind, Kind::Const | Kind::Static | Kind::Variable);
        // Between two things of one line each, there can be none.
        if has_short_neighbor && is_short {
            let gap = self.gap(goal, around, true);
            let gap = gap.or_else(|| self.gap(one.source, one.around, true));
            if let Some(gap) = gap.or(is_value.then_some(0)) {
                return gap;
            }
        }
        let gap = self.gap(goal, around, false).or_else(|| {
            let is_alike = one.around.is_some() == around.is_some();
            self.gap(one.source, one.around, false).filter(|_| is_alike)
        });
        let usual = if around.is_none() && self.is_python(one.source) {
            2
        } else {
            1
        };
        gap.unwrap_or(usual).max(usize::from(!is_short))
    }

    /// Makes the patches of one file, for the code that goes away and for that
    /// which comes. Returns for each move that ends here its number, that of its
    /// patch, and its lines in the new text of the patch, from 0.
    fn arrange(
        &mut self,
        source: usize,
        moves: &[Pending],
        contents: &[Content],
    ) -> Vec<(usize, usize, Range<usize>)> {
        let file = &self.sources[source];
        let text = file.text();
        let lines: Vec<&str> = text.lines().collect();
        let mut starts: Vec<usize> = text.match_indices('\n').map(|(at, _)| at + 1).collect();
        starts.insert(0, 0);
        let line_of = |at: usize| starts.partition_point(|start| *start < at);
        // Which edit takes a line away.
        let mut taken: Vec<Option<usize>> = vec![None; lines.len()];
        let mut runs: BTreeSet<(usize, usize)> = BTreeSet::new();
        for one in moves.iter().filter(|one| one.source == source) {
            for (start, end) in &one.parts {
                taken[start - 1..*end].fill(Some(one.edit));
            }
        }
        let is_free = |line: usize| {
            let line = lines.get(line).zip(taken.get(line));
            line.is_some_and(|(line, taken)| taken.is_some() || is_blank(line))
        };
        let run_at = |line: usize| {
            let (mut start, mut end) = (line, line);
            while start > 0 && is_free(start - 1) {
                start -= 1;
            }
            while is_free(end) {
                end += 1;
            }
            (start, end)
        };
        for one in moves.iter().filter(|one| one.source == source) {
            runs.extend(one.parts.iter().map(|(start, _)| run_at(start - 1)));
        }
        let mut coming: Vec<(usize, usize)> = Vec::new();
        let mut made: Vec<(usize, Patch, Range<usize>)> = Vec::new();
        let mut brackets: Vec<usize> = Vec::new();
        for (index, one) in moves
            .iter()
            .enumerate()
            .filter(|(_, one)| one.spot.source == source)
        {
            if one.spot.is_in_line {
                brackets.push(index);
            } else {
                let line = line_of(one.spot.range.start);
                runs.insert(run_at(line));
                coming.push((line, index));
            }
        }
        coming.sort_unstable();
        let mut patches: Vec<Patch> = Vec::new();
        for (start, end) in runs {
            let here = coming
                .iter()
                .filter(|(line, _)| (start..=end).contains(line));
            let here: Vec<(usize, usize)> = here.copied().collect();
            let frames = moves.iter().flat_map(|one| {
                let old = one.around.filter(|_| one.source == source);
                let new = one.spot.around.filter(|_| one.spot.source == source);
                [old, new].into_iter().flatten()
            });
            // The line above belongs to the start of what is around the code.
            let is_opened = |((first, last), signature): (Lines, usize)| {
                (first..=last).contains(&start) && start <= signature
            };
            let is_bracket = start > 0 && lines[start - 1].trim() == "{";
            let is_first = start == 0 || is_bracket || frames.into_iter().any(is_opened);
            let is_last = lines.get(end).is_none_or(|line| is_closing(line));
            let has_taken = |lines: &Range<usize>| taken[lines.clone()].iter().any(Option::is_some);
            // Empty lines at the start and at the end of some lines.
            let blank = |lines: &Range<usize>| {
                let is_empty = |line: &usize| taken[*line].is_none();
                (
                    lines.clone().take_while(is_empty).count(),
                    lines.clone().rev().take_while(is_empty).count(),
                )
            };
            let is_short = |line: Option<usize>| {
                let is_one =
                    |symbol: &Symbol| symbol.start == symbol.end && Some(symbol.start) == line;
                file.symbols().any(is_one)
            };
            // How many empty lines are to be left of these.
            let mut parts: Vec<(Range<usize>, usize)> = Vec::new();
            let Some((first, last)) = here.first().zip(here.last()) else {
                let all = start..end;
                let (above, below) = blank(&all);
                // As many as on the side with more, but none next to a bracket.
                let mut longest = 0;
                let mut count = 0;
                for line in all.clone() {
                    count = if taken[line].is_none() { count + 1 } else { 0 };
                    longest = longest.max(count);
                }
                let count = match (is_first, is_last) {
                    (_, true) => below,
                    (true, false) => above,
                    (false, false) => longest,
                };
                patches.extend(self.shortened(&starts, &taken, all, count).0);
                continue;
            };
            let needed =
                |index: usize, is_short| self.needed(&moves[index], &contents[index], is_short);
            let above = start..first.0;
            let have = blank(&above).1;
            parts.push((
                above.clone(),
                match is_first {
                    true if has_taken(&above) => 0,
                    true => have,
                    false => needed(first.1, is_short(Some(start))).max(have),
                },
            ));
            for pair in here.windows(2) {
                let count = needed(pair[1].1, contents[pair[0].1].is_short());
                parts.push((pair[0].0..pair[1].0, count));
            }
            let below = last.0..end;
            let (have, rest) = blank(&below);
            parts.push((
                below.clone(),
                match is_last {
                    true => rest,
                    false => needed(last.1, is_short(Some(end + 1))).max(have),
                },
            ));
            let mut more = Vec::new();
            for (lines, count) in parts {
                let (patch, missing) = self.shortened(&starts, &taken, lines, count);
                patches.extend(patch);
                more.push(missing);
            }
            for (number, (line, index)) in here.iter().enumerate() {
                let (before, content) = (more[number], &contents[*index]);
                let after = if number + 1 == here.len() {
                    more[number + 1]
                } else {
                    0
                };
                let at = starts
                    .get(*line)
                    .copied()
                    .unwrap_or(text.len())
                    .min(text.len());
                let new =
                    "\n".repeat(before) + &content.lines.join("\n") + "\n" + &"\n".repeat(after);
                let patch = Patch {
                    start: at,
                    end: at,
                    new,
                    edit: moves[*index].edit,
                };
                made.push((*index, patch, before..before + content.lines.len()));
            }
        }
        for (number, index) in brackets.iter().enumerate() {
            let (one, content) = (&moves[*index], &contents[*index]);
            let spot = &one.spot;
            let is_same = |other: Option<&usize>| {
                other.is_some_and(|other| moves[*other].spot.range == spot.range)
            };
            let above = number.checked_sub(1).and_then(|above| brackets.get(above));
            let (start, before) = match above.filter(|above| is_same(Some(above))) {
                Some(above) => (
                    spot.range.end,
                    self.needed(one, content, contents[*above].is_short()),
                ),
                None => (spot.range.start, 1),
            };
            let after = if is_same(brackets.get(number + 1)) {
                ""
            } else {
                &spot.after
            };
            let patch = Patch {
                start,
                end: spot.range.end,
                new: "\n".repeat(before) + &content.lines.join("\n") + "\n" + after,
                edit: one.edit,
            };
            made.push((*index, patch, before..before + content.lines.len()));
        }
        // A new file, for which an edit can give the first lines.
        if file.document.is_none()
            && let Some((index, patch, lines)) = made.first_mut()
        {
            let first = self.patches[source].first().map_or("", |patch| &patch.new);
            if !first.trim().is_empty() {
                let have = first
                    .lines()
                    .rev()
                    .take_while(|line| is_blank(line))
                    .count();
                let needed = self.needed(&moves[*index], &contents[*index], false);
                let more = needed.saturating_sub(have);
                patch.new.insert_str(0, &"\n".repeat(more));
                *lines = lines.start + more..lines.end + more;
            }
        }
        self.patches[source].extend(patches);
        let mut places = Vec::new();
        for (index, patch, lines) in made {
            self.patches[source].push(patch);
            places.push((index, self.patches[source].len() - 1, lines));
        }
        places
    }

    /// Takes away what is moved out of these lines, all others of which are
    /// empty, and leaves so many empty ones. Returns how many there are too few.
    fn shortened(
        &self,
        starts: &[usize],
        taken: &[Option<usize>],
        lines: Range<usize>,
        count: usize,
    ) -> (Option<Patch>, usize) {
        let Some(edit) = taken[lines.clone()].iter().flatten().next() else {
            return (None, count.saturating_sub(lines.len()));
        };
        let is_empty = |line: &usize| taken[*line].is_none();
        let above = lines.clone().take_while(is_empty).count().min(count);
        let below = lines.clone().rev().take_while(is_empty).count();
        let below = below.min(count - above);
        let patch = Patch {
            start: starts[lines.start + above],
            end: starts[lines.end - below],
            new: String::new(),
            edit: *edit,
        };
        (Some(patch), count - above - below)
    }

    /// A problem with the number and the line of an edit.
    fn labelled(&self, edit: usize, problem: Problem) -> Problem {
        let line = self.edits.iter().find(|one| one.index == edit);
        let line = line.map_or(0, |one| one.line);
        Problem {
            edit: Some(edit),
            input_line: (line > 0).then_some(line),
            op: Some("move"),
            ..problem
        }
    }
}

/// Added to the index of a patch that is not in the list any more.
const TAKEN: usize = usize::MAX / 2;

/// The name that members have before theirs.
fn scope_of(symbol: &Symbol) -> String {
    match symbol.kind {
        Kind::Impl => match symbol.name.rsplit_once(" for ") {
            Some((_, name)) => name.to_owned(),
            None => symbol.name.clone(),
        },
        _ => symbol.name.clone(),
    }
}

/// ` with impl Reader` and the like for the output.
pub fn called_of(others: &[String]) -> String {
    match others {
        [] => String::new(),
        [one] => format!(" with {one}"),
        many if many.len() <= 3 => format!(" with {}", many.join(", ")),
        many => format!(" with {}", plural(many.len(), "part")),
    }
}
