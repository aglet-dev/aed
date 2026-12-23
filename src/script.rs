//! Reads the edits from standard input.
//!
//! A line that starts with the mark, `@@` by default, and a space is a
//! directive. All other lines are content, taken as they are.

use crate::problem::Problem;

pub const DEFAULT_MARK: &str = "@@";

/// Lines of content. No line at all is not the same as one empty line.
pub type Body = Vec<String>;

/// How many places an edit is meant to match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Count {
    Exactly(usize),
    /// At least one.
    All,
}

/// The files that an edit is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Nothing was said: the only file of the command line.
    Only,
    Path(String),
    Every,
}

/// The part of a file that is searched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Lines(usize, usize),
    /// A symbol, and a line in it if several have the name.
    Symbol(String, Option<usize>),
}

/// What a text edit looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    pub count: Count,
    pub scope: Option<Scope>,
    pub text: Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Set,
    Text,
    Add,
    Delete,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Text => "text",
            Self::Add => "add",
            Self::Delete => "delete",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Replace(Search, Body),
    Regex(Search, Body),
    Delete(Search),
    Before(Search, Body),
    After(Search, Body),
    Block {
        scope: Option<Scope>,
        first: Body,
        last: Body,
        new: Body,
    },
    Lines {
        start: usize,
        end: usize,
        /// All of the old text, or its start if `last` is given.
        first: Body,
        last: Option<Body>,
        new: Body,
    },
    Append(Body),
    Create(Body),
    Section {
        scope: Option<Scope>,
        level: usize,
        title: String,
        new: Body,
    },
    Json(Action, String, Body),
    Xcstrings {
        language: String,
        key: String,
        value: Body,
    },
    Xml(Action, String, Body),
}

impl Op {
    pub fn keyword(&self) -> &'static str {
        match self {
            Self::Replace(..) => "replace",
            Self::Regex(..) => "regex",
            Self::Delete(..) => "delete",
            Self::Before(..) => "before",
            Self::After(..) => "after",
            Self::Block { .. } => "block",
            Self::Lines { .. } => "lines",
            Self::Append(..) => "append",
            Self::Create(..) => "create",
            Self::Section { .. } => "section",
            Self::Json(..) => "json",
            Self::Xcstrings { .. } => "xcstrings",
            Self::Xml(..) => "xml",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    /// From 1.
    pub index: usize,
    /// Line of the input that starts it. 0 if it came from arguments.
    pub line: usize,
    pub target: Target,
    pub op: Op,
}

/// An edit of which not all lines have been read.
struct Open<'a> {
    line: usize,
    target: Target,
    keyword: &'a str,
    argument: &'a str,
    /// The content after the keyword, and that after `to`, `with` or `insert`.
    parts: Vec<(&'a str, Body)>,
    /// An error was reported already.
    is_broken: bool,
}

const KEYWORDS: [&str; 13] = [
    "replace",
    "regex",
    "delete",
    "before",
    "after",
    "block",
    "lines",
    "append",
    "create",
    "section",
    "json",
    "xcstrings",
    "xml",
];
const PARTS: [&str; 3] = ["with", "insert", "to"];

/// Whether the mark can be told from content.
pub fn check_mark(mark: &str) -> Result<(), Problem> {
    if mark.is_empty() || mark.contains(char::is_whitespace) {
        return Err(Problem::usage(
            "--mark needs one word without spaces, such as '%%'",
        ));
    }
    Ok(())
}

/// Returns every mistake it finds, not only the first.
pub fn parse(input: &str, mark: &str) -> Result<Vec<Edit>, Vec<Problem>> {
    let mut parser = Parser {
        mark,
        target: Target::Only,
        open: None,
        edits: Vec::new(),
        count: 0,
        problems: Vec::new(),
    };
    let input = input.strip_suffix('\n').unwrap_or(input);
    for (index, line) in input.split('\n').enumerate() {
        // A shell on Windows may end the lines with `\r\n`.
        parser.line(index + 1, line.strip_suffix('\r').unwrap_or(line));
    }
    parser.close();
    if parser.count == 0 && parser.problems.is_empty() {
        let message = format!("no edits in the input: it needs a line such as '{mark} replace'");
        parser.problems.push(Problem::usage(message));
    }
    if parser.problems.is_empty() {
        Ok(parser.edits)
    } else {
        Err(parser.problems)
    }
}

struct Parser<'a> {
    mark: &'a str,
    target: Target,
    open: Option<Open<'a>>,
    edits: Vec<Edit>,
    /// Edits so far, those with mistakes included.
    count: usize,
    problems: Vec<Problem>,
}

impl<'a> Parser<'a> {
    fn fail(&mut self, line: usize, message: String) {
        self.problems.push(Problem::usage(message).at_input(line));
        if let Some(open) = &mut self.open {
            open.is_broken = true;
        }
    }

    fn line(&mut self, number: usize, line: &'a str) {
        let mark = self.mark;
        let directive = match line.strip_prefix(mark) {
            Some("") => "",
            Some(rest) if rest.starts_with(' ') => &rest[1..],
            _ => return self.content(number, line),
        };
        let (word, argument) = directive.split_once(' ').unwrap_or((directive, ""));
        if word == "file" {
            self.close();
            let path = argument.trim();
            self.target = match path {
                "" => {
                    self.fail(number, format!("'{mark} file' needs a path"));
                    Target::Only
                }
                "*" => Target::Every,
                path => Target::Path(path.to_owned()),
            };
        } else if KEYWORDS.contains(&word) {
            self.close();
            self.count += 1;
            self.open = Some(Open {
                line: number,
                target: self.target.clone(),
                keyword: word,
                argument,
                parts: vec![("", Body::new())],
                is_broken: false,
            });
        } else if PARTS.contains(&word) && argument.trim().is_empty() {
            self.part(number, word);
        } else {
            self.fail(number, self.unknown(word, argument));
        }
    }

    fn content(&mut self, number: usize, line: &str) {
        match &mut self.open {
            Some(open) => {
                let (_, body) = open.parts.last_mut().expect("there is a first part");
                body.push(line.to_owned());
            }
            None if line.trim().is_empty() => {}
            None => {
                let mark = self.mark;
                let message = format!("content before the first edit, such as '{mark} replace'");
                self.fail(number, message);
            }
        }
    }

    /// Adds `with`, `insert` or `to` to the edit that is open.
    fn part(&mut self, number: usize, word: &'a str) {
        let mark = self.mark;
        let Some(open) = &mut self.open else {
            return self.fail(number, format!("'{mark} {word}' without an edit before it"));
        };
        let have = open.parts.last().expect("there is a first part").0;
        let fits = match open.keyword {
            "replace" | "regex" => have.is_empty() && word == "with",
            "before" | "after" => have.is_empty() && word == "insert",
            "block" => (have.is_empty() && word == "to") || (have == "to" && word == "with"),
            "lines" => matches!((have, word), ("", "to" | "with") | ("to", "with")),
            _ => false,
        };
        if fits {
            open.parts.push((word, Body::new()));
            return;
        }
        let keyword = open.keyword;
        let after = match have {
            "" => format!("'{mark} {keyword}'"),
            have => format!("'{mark} {have}' of '{keyword}'"),
        };
        let expected = match (keyword, have) {
            ("replace" | "regex", "") => Some("with"),
            ("before" | "after", "") => Some("insert"),
            ("block", "") => Some("to"),
            ("block" | "lines", "to") => Some("with"),
            _ => None,
        };
        let expected = match expected {
            Some(expected) => format!("; expected '{mark} {expected}'"),
            None => String::new(),
        };
        self.fail(
            number,
            format!(
                "'{mark} {word}' does not belong after {after}{expected}. If this line is content, choose another mark with --mark"
            ),
        );
    }

    fn unknown(&self, word: &str, argument: &str) -> String {
        let mark = self.mark;
        if word.is_empty() {
            return format!(
                "'{mark}' without a keyword. If this line is content, choose another mark with --mark, such as --mark '%%'"
            );
        }
        let known = KEYWORDS.into_iter().chain(PARTS).chain(["file"]);
        let similar = if PARTS.contains(&word) {
            format!("nothing can follow '{mark} {word}', but there is '{argument}'")
        } else {
            match ard::similar::closest(word, known) {
                Some(similar) => {
                    format!("unknown edit '{mark} {word}'; did you mean '{mark} {similar}'?")
                }
                None => format!("unknown edit '{mark} {word}'"),
            }
        };
        format!(
            "{similar}. If this line is content, choose another mark with --mark, such as --mark '%%'"
        )
    }

    /// Ends the edit that is open.
    fn close(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        if open.is_broken {
            return;
        }
        let line = open.line;
        let target = open.target.clone();
        let index = self.count;
        match finish(open, self.mark) {
            Ok(op) => self.edits.push(Edit {
                index,
                line,
                target,
                op,
            }),
            Err(message) => self.problems.push(Problem::usage(message).at_input(line)),
        }
    }
}

/// Checks that all parts are there, and reads the arguments.
fn finish(open: Open, mark: &str) -> Result<Op, String> {
    let keyword = open.keyword;
    let mut arguments = Arguments {
        keyword,
        rest: open.argument,
    };
    let last = open.parts.last().expect("there is a first part").0;
    let needed = match keyword {
        "replace" | "regex" | "block" | "lines" => "with",
        "before" | "after" => "insert",
        _ => "",
    };
    if last != needed {
        let missing = if keyword == "block" && last.is_empty() {
            "to"
        } else {
            needed
        };
        return Err(format!("'{mark} {keyword}' has no '{mark} {missing}'"));
    }
    let mut parts = open.parts.into_iter().map(|(_, body)| body);
    let first = parts.next().expect("there is a first part");
    let mut next = || parts.next().expect("the parts were checked");
    let needs_text = |body: &Body, what: &str| {
        if body.iter().all(String::is_empty) {
            Err(format!("'{mark} {what}' has no text to look for"))
        } else {
            Ok(())
        }
    };
    let op = match keyword {
        "replace" | "regex" | "delete" | "before" | "after" => {
            needs_text(&first, keyword)?;
            let search = Search {
                count: arguments.count()?,
                scope: arguments.scope()?,
                text: first,
            };
            match keyword {
                "replace" => Op::Replace(search, next()),
                "regex" => Op::Regex(search, next()),
                "delete" => Op::Delete(search),
                "before" => Op::Before(search, next()),
                _ => Op::After(search, next()),
            }
        }
        "block" => {
            needs_text(&first, "block")?;
            let last = next();
            needs_text(&last, "to")?;
            Op::Block {
                scope: arguments.scope()?,
                first,
                last,
                new: next(),
            }
        }
        "lines" => {
            let (start, end) = arguments.lines(mark)?;
            if first.is_empty() {
                return Err(format!(
                    "'{mark} lines' needs the text of these lines before '{mark} with', to check it"
                ));
            }
            let mut rest: Vec<Body> = parts.collect();
            let new = rest.pop().expect("the parts were checked");
            Op::Lines {
                start,
                end,
                first,
                last: rest.pop(),
                new,
            }
        }
        "append" => Op::Append(first),
        "create" => Op::Create(first),
        "section" => {
            let scope = arguments.scope_before_title()?;
            let (level, title) = arguments.title(mark)?;
            Op::Section {
                scope,
                level,
                title,
                new: first,
            }
        }
        "json" => {
            let (action, path) = arguments.action(mark)?;
            check_action(action, &first, mark, keyword)?;
            Op::Json(action, path, first)
        }
        "xml" => {
            let (action, path) = arguments.action(mark)?;
            check_action(action, &first, mark, keyword)?;
            Op::Xml(action, path, first)
        }
        "xcstrings" => {
            let Some((language, key)) = arguments.rest.split_once(' ') else {
                return Err(format!(
                    "'{mark} xcstrings' needs a language and a key, as in '{mark} xcstrings ja Hello'"
                ));
            };
            if !is_language(language) {
                return Err(format!(
                    "'{language}' is no language code; write '{mark} xcstrings ja KEY', with the language before the key"
                ));
            }
            arguments.rest = "";
            Op::Xcstrings {
                language: language.to_owned(),
                key: key.to_owned(),
                value: first,
            }
        }
        _ => unreachable!("every keyword is handled"),
    };
    arguments.end()?;
    Ok(op)
}

/// `ja`, `pt-BR`, `zh-Hans` and the like.
fn is_language(code: &str) -> bool {
    let mut parts = code.split(['-', '_']);
    let first = parts.next().unwrap_or_default();
    matches!(first.len(), 2 | 3)
        && first.bytes().all(|byte| byte.is_ascii_alphabetic())
        && parts.all(|part| {
            matches!(part.len(), 1..=8) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

fn check_action(action: Action, body: &Body, mark: &str, keyword: &str) -> Result<(), String> {
    let name = action.name();
    let is_blank = body.iter().all(|line| line.trim().is_empty());
    match action {
        Action::Delete if !is_blank => Err(format!(
            "'{mark} {keyword} delete' takes no content; what follows would be ignored"
        )),
        Action::Set | Action::Add if is_blank => {
            Err(format!("'{mark} {keyword} {name}' has no value below it"))
        }
        _ => Ok(()),
    }
}

/// What follows a keyword on its line.
struct Arguments<'a> {
    keyword: &'a str,
    rest: &'a str,
}

impl<'a> Arguments<'a> {
    /// The next word, if it passes.
    fn word(&mut self, passes: impl Fn(&str) -> bool) -> Option<&'a str> {
        let rest = self.rest.trim_start();
        let (word, after) = rest.split_once(' ').unwrap_or((rest, ""));
        passes(word.trim_end()).then(|| {
            self.rest = after;
            word.trim_end()
        })
    }

    fn count(&mut self) -> Result<Count, String> {
        if self.word(|word| word == "all").is_some() {
            return Ok(Count::All);
        }
        let is_number = |word: &str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit());
        match self.word(is_number).map(str::parse) {
            None => Ok(Count::Exactly(1)),
            Some(Ok(count)) if count > 0 => Ok(Count::Exactly(count)),
            Some(_) => Err("the number of matches has to be 1 or more".to_owned()),
        }
    }

    /// `in 40-80`, `in Reader::open` or `in open@120`. A name can hold spaces.
    fn scope(&mut self) -> Result<Option<Scope>, String> {
        if self.word(|word| word == "in").is_none() {
            return Ok(None);
        }
        let scope = std::mem::take(&mut self.rest).trim();
        if scope.is_empty() {
            return Err("'in' needs lines or a name, as in 'in 40-80' or 'in open'".to_owned());
        }
        read_scope(scope).map(Some)
    }

    fn scope_before_title(&mut self) -> Result<Option<Scope>, String> {
        if self.word(|word| word == "in").is_none() {
            return Ok(None);
        }
        let lines = self.word(|_| true).unwrap_or_default();
        match read_scope(lines)? {
            scope @ Scope::Lines(..) => Ok(Some(scope)),
            Scope::Symbol(..) => Err(format!(
                "'section in' needs the line of the heading, not '{lines}'"
            )),
        }
    }

    fn lines(&mut self, mark: &str) -> Result<(usize, usize), String> {
        let word = self.word(|_| true).unwrap_or_default();
        match read_lines(word) {
            Some(lines) => check_lines(lines, word),
            None => Err(format!(
                "'{mark} lines' needs line numbers, as in '{mark} lines 42-97'"
            )),
        }
    }

    fn title(&mut self, mark: &str) -> Result<(usize, String), String> {
        let title = std::mem::take(&mut self.rest).trim();
        let level = title.bytes().take_while(|byte| *byte == b'#').count();
        let text = &title[level..];
        if !(1..=6).contains(&level) || !text.starts_with(' ') {
            return Err(format!(
                "'{mark} section' needs the heading as it is in the file, as in '{mark} section ## Usage'"
            ));
        }
        Ok((level, text.trim().to_owned()))
    }

    fn action(&mut self, mark: &str) -> Result<(Action, String), String> {
        let keyword = self.keyword;
        let word = self.word(|_| true).unwrap_or_default();
        let action = match word {
            "set" => Action::Set,
            "text" => Action::Text,
            "add" => Action::Add,
            "delete" => Action::Delete,
            other => {
                return Err(format!(
                    "'{mark} {keyword}' needs set, text, add or delete and a path, not '{other}'"
                ));
            }
        };
        let path = std::mem::take(&mut self.rest).trim();
        if path.is_empty() {
            return Err(format!("'{mark} {keyword} {word}' needs a path"));
        }
        Ok((action, path.to_owned()))
    }

    fn end(self) -> Result<(), String> {
        let rest = self.rest.trim();
        if rest.is_empty() {
            return Ok(());
        }
        let hint = match self.keyword {
            "replace" | "regex" | "delete" | "before" | "after" => {
                "; it takes a number or 'all', then 'in' and lines or a name. The text goes on the next line"
            }
            "block" => "; it takes 'in' and lines or a name. The text goes on the next line",
            "append" | "create" => "; the text goes on the next line",
            _ => "",
        };
        Err(format!(
            "cannot read '{rest}' after '{}'{hint}",
            self.keyword
        ))
    }
}

fn read_lines(text: &str) -> Option<(usize, usize)> {
    let number = |text: &str| -> Option<usize> {
        let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        is_number.then(|| text.parse().unwrap_or(usize::MAX))
    };
    match text.split_once('-') {
        Some((start, end)) => Some((number(start)?, number(end)?)),
        None => number(text).map(|line| (line, line)),
    }
}

fn check_lines((start, end): (usize, usize), text: &str) -> Result<(usize, usize), String> {
    if start == 0 || end < start {
        return Err(format!(
            "'{text}' is no range of lines: they count from 1, and the first comes first"
        ));
    }
    Ok((start, end))
}

fn read_scope(text: &str) -> Result<Scope, String> {
    if let Some(lines) = read_lines(text) {
        let (start, end) = check_lines(lines, text)?;
        return Ok(Scope::Lines(start, end));
    }
    if let Some((name, line)) = text.rsplit_once('@')
        && let Some((line, _)) = read_lines(line)
        && !name.is_empty()
    {
        return Ok(Scope::Symbol(name.to_owned(), Some(line)));
    }
    Ok(Scope::Symbol(text.to_owned(), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ops(input: &str) -> Vec<Op> {
        let edits = parse(input, DEFAULT_MARK).unwrap();
        edits.into_iter().map(|edit| edit.op).collect()
    }

    fn message(input: &str) -> String {
        let problems = parse(input, DEFAULT_MARK).unwrap_err();
        let lines: Vec<String> = problems.iter().map(Problem::to_string).collect();
        lines.join("\n")
    }

    fn body(lines: &[&str]) -> Body {
        lines.iter().map(|line| (*line).to_owned()).collect()
    }

    fn search(count: Count, scope: Option<Scope>, text: &[&str]) -> Search {
        Search {
            count,
            scope,
            text: body(text),
        }
    }

    #[test]
    fn content_is_taken_as_it_is() {
        let input = "@@ replace\n  a \\n $x\t\n@@count\n @@ with\n@@ with\n\n@@@ b\n";
        assert_eq!(
            ops(input),
            [Op::Replace(
                search(
                    Count::Exactly(1),
                    None,
                    &["  a \\n $x\t", "@@count", " @@ with"]
                ),
                body(&["", "@@@ b"])
            )]
        );
    }

    #[test]
    fn counts_and_scopes() {
        for (line, count, scope) in [
            ("delete", Count::Exactly(1), None),
            ("delete 5", Count::Exactly(5), None),
            ("delete all", Count::All, None),
            (
                "delete in 40-80",
                Count::Exactly(1),
                Some(Scope::Lines(40, 80)),
            ),
            ("delete in 7", Count::Exactly(1), Some(Scope::Lines(7, 7))),
            (
                "delete 2 in Reader::open",
                Count::Exactly(2),
                Some(Scope::Symbol("Reader::open".into(), None)),
            ),
            (
                "delete all in Display for A@12 ",
                Count::All,
                Some(Scope::Symbol("Display for A".into(), Some(12))),
            ),
        ] {
            let expected = Op::Delete(search(count, scope, &["x"]));
            assert_eq!(ops(&format!("@@ {line}\nx\n")), [expected], "{line}");
        }
    }

    #[test]
    fn arguments_that_are_free_text() {
        assert_eq!(
            ops(
                "@@ xcstrings ja %d in all \nx\n@@ section in 12 ## A # b\n@@ json delete /a b/c\n"
            ),
            [
                Op::Xcstrings {
                    language: "ja".into(),
                    key: "%d in all ".into(),
                    value: body(&["x"])
                },
                Op::Section {
                    scope: Some(Scope::Lines(12, 12)),
                    level: 2,
                    title: "A # b".into(),
                    new: body(&[])
                },
                Op::Json(Action::Delete, "/a b/c".into(), body(&[])),
            ]
        );
    }

    #[test]
    fn a_file_line_holds_for_the_edits_below_it() {
        let input =
            "@@ append\n1\n@@ file a b.rs\n@@ append\n2\n@@ append\n3\n@@ file *\n@@ append\n4\n";
        let targets: Vec<Target> = parse(input, "@@")
            .unwrap()
            .into_iter()
            .map(|edit| edit.target)
            .collect();
        let path = Target::Path("a b.rs".into());
        assert_eq!(targets, [Target::Only, path.clone(), path, Target::Every]);
    }

    #[test]
    fn every_mistake_is_listed() {
        let text = message(
            "text\n@@ replace\na\n@@ replace\n@@ with\nb\n@@ -1,3 +1,4 @@\n@@ delete 0\nx\n@@ append\ny\n@@ with\nz\n",
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5, "{text}");
        for (line, part) in lines.iter().zip([
            "input line 1: content before",
            "input line 2: '@@ replace' has no '@@ with'",
            "input line 7: unknown edit '@@ -1,3'",
            "input line 8: the number of matches",
            "input line 12: '@@ with' does not belong after '@@ append'",
        ]) {
            assert!(line.starts_with(part), "{line}\n{part}");
        }
    }

    #[test]
    fn mistakes_name_the_way_out() {
        for (input, part) in [
            ("", "no edits in the input"),
            ("@@ replcae\nx\n", "did you mean '@@ replace'?"),
            (
                "@@ replace foo\nx\n@@ with\ny\n",
                "The text goes on the next line",
            ),
            ("@@ replace\nx\n@@ with y\n", "nothing can follow '@@ with'"),
            ("@@ block\nx\n@@ with\ny\n", "expected '@@ to'"),
            ("@@ block\nx\n", "has no '@@ to'"),
            ("@@ lines 9-3\nx\n@@ with\n", "no range of lines"),
            ("@@ lines 3\n@@ with\n", "needs the text of these lines"),
            ("@@ section Usage\nx\n", "'@@ section ## Usage'"),
            ("@@ json put /a\n1\n", "needs set, text, add or delete"),
            ("@@ json set /a\n", "has no value"),
            ("@@ json delete /a\n1\n", "takes no content"),
            ("@@ file\n@@ append\nx\n", "needs a path"),
            ("@@\n", "without a keyword"),
            ("@@ replace\n\n@@ with\nx\n", "no text to look for"),
        ] {
            let text = message(input);
            assert!(text.contains(part), "{input:?}: {text}");
        }
    }

    #[test]
    fn another_mark_makes_the_default_one_content() {
        let edits = parse("%% append\n@@ replace\n%%x\n", "%%").unwrap();
        assert_eq!(edits[0].op, Op::Append(body(&["@@ replace", "%%x"])));
        assert!(check_mark("a b").is_err() && check_mark("").is_err() && check_mark("%%").is_ok());
    }
}
