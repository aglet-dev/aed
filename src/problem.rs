//! What can be wrong with an edit, and the exit codes.

use std::fmt;

use serde::Serialize;

use crate::nearest::Nearest;

/// Exit codes for a group of problems. 0 is success.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    NotFound = 1,
    Usage = 2,
    Count = 3,
    Changed = 4,
    RolledBack = 5,
    Partial = 6,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Usage,
    NotFound,
    Count,
    Ambiguous,
    Overlap,
    UndeclaredFile,
    Protected,
    OutsideRoot,
    Encoding,
    Binary,
    Io,
    Changed,
    RolledBack,
    Partial,
}

impl Code {
    pub fn exit(self) -> Exit {
        match self {
            Self::NotFound => Exit::NotFound,
            Self::Count | Self::Ambiguous => Exit::Count,
            Self::Changed => Exit::Changed,
            Self::RolledBack => Exit::RolledBack,
            Self::Partial => Exit::Partial,
            Self::Usage
            | Self::Overlap
            | Self::UndeclaredFile
            | Self::Protected
            | Self::OutsideRoot
            | Self::Encoding
            | Self::Binary
            | Self::Io => Exit::Usage,
        }
    }
}

/// Lines of a file that an edit could mean.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    pub path: String,
    pub start: usize,
    pub end: usize,
    /// The function or type around it.
    pub symbol: Option<String>,
}

/// What the file has where the text was expected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Excerpt {
    pub start: usize,
    pub end: usize,
    /// The lines, without the last line break.
    pub text: String,
    /// Not all lines of the place, or not all of a line.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// Number of the edit in the input, from 1.
    pub edit: Option<usize>,
    pub input_line: Option<usize>,
    pub path: Option<String>,
    pub code: Code,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nearest: Option<Nearest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<Excerpt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<Candidate>>,
    /// The keyword of the edit.
    #[serde(skip)]
    pub op: Option<&'static str>,
}

impl Problem {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            edit: None,
            input_line: None,
            path: None,
            code,
            message: message.into(),
            nearest: None,
            excerpt: None,
            candidates: None,
            op: None,
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(Code::Usage, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(Code::NotFound, message)
    }

    pub fn at_input(mut self, line: usize) -> Self {
        self.input_line = Some(line);
        self
    }

    pub fn of_edit(mut self, index: usize) -> Self {
        self.edit = Some(index);
        self
    }

    pub fn in_file(mut self, path: &str) -> Self {
        self.path = Some(path.to_owned());
        self
    }
}

impl fmt::Display for Excerpt {
    /// The lines with their numbers, as `ard read` prints them.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, line) in self.text.split('\n').enumerate() {
            writeln!(f, "{:>4} | {line}", self.start + index)?;
        }
        Ok(())
    }
}

/// The message on one line, without the excerpt.
impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.edit, self.input_line) {
            (Some(edit), Some(line)) => write!(f, "edit {edit} (input line {line})")?,
            (Some(edit), None) => write!(f, "edit {edit}")?,
            (None, Some(line)) => write!(f, "input line {line}")?,
            (None, None) => {}
        }
        if let Some(op) = self.op {
            write!(f, " {op}")?;
        }
        if self.edit.is_some() || self.input_line.is_some() {
            f.write_str(": ")?;
        }
        if let Some(path) = &self.path {
            write!(f, "{path}: ")?;
        }
        f.write_str(&self.message)?;
        if let Some(nearest) = &self.nearest {
            write!(f, "; {nearest}")?;
        }
        Ok(())
    }
}

/// Of several kinds of problems, how the input is written comes first, then
/// matches that are not clear, then missing ones.
pub fn exit_of(problems: &[Problem]) -> Exit {
    let exits = problems.iter().map(|problem| problem.code.exit());
    exits
        .min_by_key(|exit| match exit {
            Exit::Partial => 0,
            Exit::RolledBack => 1,
            Exit::Changed => 2,
            Exit::Usage => 3,
            Exit::Count => 4,
            Exit::NotFound => 5,
        })
        .unwrap_or(Exit::Usage)
}
