//! Reads patches of the kind that `apply_patch` takes:
//!
//! ```text
//! *** Begin Patch
//! *** Update File: src/a.rs
//! @@ fn open
//!  context
//! -old
//! +new
//! *** Add File: b.txt
//! +content
//! *** End Patch
//! ```
//!
//! Each hunk becomes a `replace` of whole lines.

use std::ffi::OsString;

use crate::script::{Body, Written};

const BEGIN: &str = "*** Begin Patch";
const END: &str = "*** End Patch";
const ADD: &str = "*** Add File: ";
const UPDATE: &str = "*** Update File: ";
const DELETE: &str = "*** Delete File: ";
const MOVE: &str = "*** Move to: ";
const END_OF_FILE: &str = "*** End of File";

/// An edit, or a mistake.
#[derive(Debug)]
pub struct Item {
    pub line: usize,
    pub path: Option<String>,
    /// Whether a mistake is that of one edit, which counts as one.
    pub is_edit: bool,
    pub found: Result<Written, String>,
}

/// Whether the first line that is not empty starts a patch.
pub fn is_patch(lines: &[&str]) -> bool {
    let first = lines
        .iter()
        .map(|line| line.trim())
        .find(|line| !line.is_empty());
    first.is_some_and(|first| {
        first == BEGIN
            || [ADD, UPDATE, DELETE]
                .iter()
                .any(|start| first.starts_with(start))
    })
}

/// The lines of one hunk.
struct Hunk {
    line: usize,
    headers: Vec<String>,
    old: Body,
    new: Body,
    has_change: bool,
    is_last: bool,
    mistake: Option<(usize, String)>,
    /// Empty lines without the space that marks context, at the end so far.
    bare: usize,
}

enum Section {
    None,
    /// A file that is changed, with the hunk that is being read.
    Update(String, Option<Hunk>),
    /// A new file, with the line that starts it and its content.
    Add(String, usize, Body),
    /// What follows was refused already.
    Skip,
}

struct Reader {
    section: Section,
    items: Vec<Item>,
}

pub fn parse(lines: &[&str]) -> Vec<Item> {
    let mut reader = Reader {
        section: Section::None,
        items: Vec::new(),
    };
    for (index, line) in lines.iter().enumerate() {
        reader.line(index + 1, line);
    }
    reader.end_section();
    // The rest may be missing, so nothing of it counts.
    let has = |wanted: &str| lines.iter().any(|line| line.trim_end() == wanted);
    if has(BEGIN) && !has(END) {
        reader.stray(
            lines.len(),
            format!("the patch has no '{END}', so it can be cut off"),
        );
    }
    reader.items
}

fn command(args: &[&str]) -> String {
    let words: Vec<OsString> = args.iter().map(|arg| (*arg).into()).collect();
    ard::resume::command_line(&words).unwrap_or_else(|| args.join(" "))
}

impl Reader {
    fn stray(&mut self, line: usize, message: impl Into<String>) {
        self.items.push(Item {
            line,
            path: None,
            is_edit: false,
            found: Err(message.into()),
        });
    }

    /// Something that aed leaves to other programs.
    fn refuse(&mut self, line: usize, path: &str, message: String) {
        self.items.push(Item {
            line,
            path: Some(path.to_owned()),
            is_edit: true,
            found: Ok(Written::new("patch", &message)),
        });
    }

    fn line(&mut self, number: usize, line: &str) {
        let end = line.trim_end();
        if let Some(path) = end.strip_prefix(ADD) {
            self.end_section();
            self.section = Section::Add(path.trim().to_owned(), number, Body::new());
        } else if let Some(path) = end.strip_prefix(UPDATE) {
            self.end_section();
            self.section = Section::Update(path.trim().to_owned(), None);
        } else if let Some(path) = end.strip_prefix(DELETE) {
            self.end_section();
            let path = path.trim();
            let message = format!(
                "aed does not delete files: leave this out, and run: {}",
                command(&["rm", path])
            );
            self.refuse(number, path, message);
            self.section = Section::Skip;
        } else if let Some(to) = end.strip_prefix(MOVE) {
            let Section::Update(from, None) = &self.section else {
                return self.stray(
                    number,
                    "'*** Move to:' belongs right below '*** Update File:'",
                );
            };
            let from = from.clone();
            let message = format!(
                "aed does not move files: leave this out, and afterwards run: {}",
                command(&["git", "mv", &from, to.trim()])
            );
            self.refuse(number, &from, message);
        } else if end == BEGIN || end == END {
            self.end_section();
            self.section = Section::None;
        } else if end == END_OF_FILE {
            if let Section::Update(_, Some(hunk)) = &mut self.section {
                hunk.is_last = true;
            }
        } else {
            self.content(number, line);
        }
    }

    fn content(&mut self, number: usize, line: &str) {
        let is_header = line == "@@" || line.starts_with("@@ ");
        let has_lines = |hunk: &Hunk| !hunk.old.is_empty() || !hunk.new.is_empty();
        match &mut self.section {
            Section::Skip => {}
            Section::None if line.trim().is_empty() => {}
            Section::None => self.stray(
                number,
                "expected '*** Update File: PATH' or '*** Add File: PATH'",
            ),
            Section::Add(_, _, body) => match line.strip_prefix('+') {
                Some(content) => body.push(content.to_owned()),
                None if line.is_empty() => body.push(String::new()),
                None => {
                    self.section = Section::Skip;
                    self.items.push(Item {
                        line: number,
                        path: None,
                        is_edit: true,
                        found: Err("every line of a new file has to start with '+'".to_owned()),
                    });
                }
            },
            Section::Update(_, hunk) if is_header => {
                if hunk.as_ref().is_some_and(has_lines) {
                    self.end_hunk();
                }
                if let Section::Update(_, hunk) = &mut self.section {
                    let hunk = hunk.get_or_insert_with(|| Hunk::new(number));
                    hunk.headers.extend(header(&line[2..]));
                }
            }
            Section::Update(_, None) if line.trim().is_empty() => {}
            Section::Update(_, hunk) => {
                hunk.get_or_insert_with(|| Hunk::new(number))
                    .add(number, line);
            }
        }
    }

    fn end_hunk(&mut self) {
        let Section::Update(path, hunk) = &mut self.section else {
            return;
        };
        let Some(hunk) = hunk.take() else {
            return;
        };
        let (line, found) = hunk.finish();
        self.items.push(Item {
            line,
            path: Some(path.clone()),
            is_edit: true,
            found,
        });
    }

    fn end_section(&mut self) {
        self.end_hunk();
        if let Section::Add(path, line, mut body) =
            std::mem::replace(&mut self.section, Section::None)
        {
            let mut written = Written::new("create", "");
            std::mem::swap(&mut written.parts[0].1, &mut body);
            self.items.push(Item {
                line,
                path: Some(path),
                is_edit: true,
                found: Ok(written),
            });
        }
    }
}

/// What follows `@@`: a line of the file, or line numbers as in other patches,
/// which are often wrong and so not used.
fn header(text: &str) -> Option<String> {
    let text = text.trim();
    let is_numbers = text.starts_with('-') && text.contains(" +") && text.contains("@@");
    (!text.is_empty() && !is_numbers).then(|| text.to_owned())
}

impl Hunk {
    fn new(line: usize) -> Self {
        Self {
            line,
            headers: Vec::new(),
            old: Body::new(),
            new: Body::new(),
            has_change: false,
            is_last: false,
            mistake: None,
            bare: 0,
        }
    }

    fn add(&mut self, number: usize, line: &str) {
        self.bare = if line.is_empty() { self.bare + 1 } else { 0 };
        let content = line.get(1..).unwrap_or_default().to_owned();
        match line.as_bytes().first() {
            None | Some(b' ') => {
                self.old.push(content.clone());
                self.new.push(content);
            }
            Some(b'-') => {
                self.old.push(content);
                self.has_change = true;
            }
            Some(b'+') => {
                self.new.push(content);
                self.has_change = true;
            }
            Some(_) => {
                let message =
                    "every line of a hunk has to start with a space, '-' or '+'".to_owned();
                self.mistake.get_or_insert((number, message));
            }
        }
    }

    fn finish(mut self) -> (usize, Result<Written, String>) {
        if let Some((line, message)) = self.mistake {
            return (line, Err(message));
        }
        // They only divide it from what follows.
        self.old.truncate(self.old.len() - self.bare);
        self.new.truncate(self.new.len() - self.bare);
        let found = if !self.has_change {
            Err("the hunk changes nothing: it has no line with '-' or '+'".to_owned())
        } else if self.old.iter().all(|line| line.trim().is_empty()) {
            Err(
                "the hunk has no old line, so its place is not clear: add a line of context, with a space before it"
                    .to_owned(),
            )
        } else {
            let mut written = Written::replacement(self.old, self.new);
            written.form.is_last = self.is_last;
            written.form.headers = self.headers;
            Ok(written)
        };
        (self.line, found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Vec<Item> {
        let lines: Vec<&str> = text.lines().collect();
        assert!(is_patch(&lines));
        parse(&lines)
    }

    #[test]
    fn hunks_become_replacements() {
        let items = read(
            "*** Begin Patch\n*** Update File: a b.rs\n@@ class A\n@@ def f\n x\n-y\n+z\n\n w\n@@ -1,2 +3,4 @@ fn x\n-1\n*** End of File\n\n*** Add File: b\n+1\n+\n*** End Patch\n",
        );
        assert_eq!(items.len(), 3);
        let written = |index: usize| items[index].found.as_ref().unwrap();
        assert_eq!(items[0].path.as_deref(), Some("a b.rs"));
        assert_eq!((items[0].line, items[1].line, items[2].line), (3, 10, 14));
        assert_eq!(written(0).form.headers, ["class A", "def f"]);
        assert_eq!(written(0).part("").unwrap(), &["x", "y", "", "w"]);
        assert_eq!(written(0).part("with").unwrap(), &["x", "z", "", "w"]);
        assert!(written(1).form.headers.is_empty() && written(1).form.is_last);
        assert_eq!(written(1).part("").unwrap(), &["1"]);
        assert_eq!(written(2).keyword, "create");
        assert_eq!(written(2).part("").unwrap(), &["1", ""]);
    }

    #[test]
    fn mistakes() {
        for (text, line, part) in [
            ("*** Update File: a\n@@\n x\n", 2, "changes nothing"),
            ("*** Update File: a\n@@\n+x\n", 2, "no old line"),
            ("*** Update File: a\n@@\n-x\ny\n", 4, "has to start with"),
            ("*** Add File: a\n+x\ny\nz\n", 3, "has to start with '+'"),
            (
                "*** Begin Patch\nx\n*** End Patch\n",
                2,
                "expected '*** Update File",
            ),
            ("*** Begin Patch\n", 1, "can be cut off"),
        ] {
            let items = read(text);
            assert_eq!(items.len(), 1, "{text}");
            assert_eq!(items[0].line, line, "{text}");
            let message = items[0].found.as_ref().unwrap_err();
            assert!(message.contains(part), "{message}");
        }
        let items = read("*** Delete File: a b\n*** Update File: c\n*** Move to: d\n@@\n-x\n");
        let argument = |index: usize| &items[index].found.as_ref().unwrap().argument;
        assert_eq!(items.len(), 3);
        assert!(argument(0).contains("run: rm "), "{}", argument(0));
        assert!(argument(1).ends_with("git mv c d"), "{}", argument(1));
    }
}
