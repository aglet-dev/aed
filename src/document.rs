//! A file as text with `\n` line breaks, and where each part of it is stored.
//!
//! Edits are made on the text. Only the bytes under an edit are written anew;
//! all others are copied, whatever they are.

use std::borrow::Cow;
use std::cell::RefCell;
use std::io::Cursor;
use std::ops::Range;

use encoding_rs::{DecoderResult, Encoding};

use crate::problem::{Code, Problem};

/// Larger files are refused.
pub const MAX_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Charset {
    Utf8,
    Utf16Le,
    Utf16Be,
    Legacy(&'static Encoding),
}

impl Charset {
    /// Reads a name such as `gbk`. Fails for encodings in which the bytes of a
    /// character depend on what stands before it.
    pub fn named(name: &str) -> Result<Self, Problem> {
        let Some(encoding) = Encoding::for_label(name.trim().as_bytes()) else {
            return Err(Problem::usage(format!(
                "unknown encoding '{name}'; examples are gbk, shift_jis, euc-kr, big5 and windows-1252"
            )));
        };
        if encoding == encoding_rs::UTF_8 {
            Ok(Self::Utf8)
        } else if encoding == encoding_rs::UTF_16LE {
            Ok(Self::Utf16Le)
        } else if encoding == encoding_rs::UTF_16BE {
            Ok(Self::Utf16Be)
        } else if encoding == encoding_rs::ISO_2022_JP || encoding == encoding_rs::REPLACEMENT {
            Err(Problem::usage(format!(
                "cannot write the encoding '{name}'"
            )))
        } else {
            Ok(Self::Legacy(encoding))
        }
    }

    pub fn name(self) -> String {
        match self {
            Self::Utf8 => "utf-8".to_owned(),
            Self::Utf16Le => "utf-16le".to_owned(),
            Self::Utf16Be => "utf-16be".to_owned(),
            Self::Legacy(encoding) => encoding.name().to_ascii_lowercase(),
        }
    }

    fn encode(self, text: &str) -> Result<Vec<u8>, char> {
        match self {
            Self::Utf8 => Ok(text.as_bytes().to_vec()),
            Self::Utf16Le => Ok(text.encode_utf16().flat_map(u16::to_le_bytes).collect()),
            Self::Utf16Be => Ok(text.encode_utf16().flat_map(u16::to_be_bytes).collect()),
            Self::Legacy(encoding) => {
                let (bytes, _, has_unmappable) = encoding.encode(text);
                if !has_unmappable {
                    return Ok(bytes.into_owned());
                }
                let cannot = |c: &char| encoding.encode(c.encode_utf8(&mut [0; 4])).2;
                Err(text.chars().find(cannot).unwrap_or('\u{FFFD}'))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
}

/// A piece of new text. `start` and `end` are bytes of the old text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub start: usize,
    pub end: usize,
    pub new: String,
    /// Number of the edit it belongs to.
    pub edit: usize,
}

#[derive(Debug)]
pub struct Document {
    bytes: Vec<u8>,
    text: String,
    pub charset: Charset,
    has_bom: bool,
    /// The encoding is a guess, which can be wrong.
    pub is_guessed: bool,
    /// Where each line of the text starts.
    lines: Vec<usize>,
    /// Where each line of the text starts in `bytes`. `None` if the text is the
    /// same as the bytes, apart from a byte order mark.
    stored: Option<Vec<usize>>,
    /// The last line had no line break. The text has one, for the time of
    /// editing.
    is_open_ended: bool,
    /// Some bytes are not valid in the encoding.
    has_malformed: bool,
    /// Of the line that was looked at last, since edits come in order.
    places: RefCell<Option<Places>>,
}

/// Where the characters of a line are stored.
#[derive(Debug)]
struct Places {
    /// Index of the line.
    line: usize,
    /// Where its content ends in `bytes`.
    end: usize,
    /// Bytes in the text and in the file before each character. `None` if both
    /// are the same.
    offsets: Option<Vec<(usize, usize)>>,
    /// Bytes that could be read in more than one way, so that every place has to
    /// be checked.
    is_doubtful: bool,
}

impl Document {
    /// `charset` is what the user says the encoding is.
    pub fn new(bytes: Vec<u8>, charset: Option<Charset>) -> Result<Self, Problem> {
        let is_utf16 = matches!(charset, Some(Charset::Utf16Le | Charset::Utf16Be));
        let sniffed = ard::encoding::sniff_bytes(&bytes);
        let (found, bom, is_guessed) = if bytes.starts_with(b"\xEF\xBB\xBF") {
            (Charset::Utf8, 3, false)
        } else if bytes.starts_with(b"\xFF\xFE") && sniffed.is_some() {
            (Charset::Utf16Le, 2, false)
        } else if bytes.starts_with(b"\xFE\xFF") {
            (Charset::Utf16Be, 2, false)
        } else if is_utf16 {
            (charset.unwrap_or(Charset::Utf8), 0, false)
        } else if sniffed.is_none() {
            return Err(Problem::new(Code::Binary, "is a binary file"));
        } else if std::str::from_utf8(&bytes).is_ok() {
            match charset {
                Some(charset) if bytes.is_ascii() => (charset, 0, false),
                Some(charset) if charset != Charset::Utf8 => {
                    return Err(Problem::new(
                        Code::Encoding,
                        format!("is UTF-8, not {}: leave out --encoding", charset.name()),
                    ));
                }
                _ => (Charset::Utf8, 0, false),
            }
        } else if let Some(charset) = charset {
            (charset, 0, false)
        } else {
            let (charset, is_guessed) = guess(&bytes)?;
            (charset, 0, is_guessed)
        };
        if sniffed.is_none() && charset.is_none() {
            return Err(Problem::new(Code::Binary, "is a binary file"));
        }
        let mut document = Self {
            bytes,
            text: String::new(),
            charset: found,
            has_bom: bom > 0,
            is_guessed,
            lines: vec![0],
            stored: None,
            is_open_ended: false,
            has_malformed: false,
            places: RefCell::new(None),
        };
        document.decode(bom);
        if !document.text.is_empty() && !document.text.ends_with('\n') {
            document.text.push('\n');
            document.is_open_ended = true;
        }
        let breaks = document.text.bytes().enumerate();
        let breaks = breaks.filter(|(_, byte)| *byte == b'\n');
        document.lines.extend(breaks.map(|(index, _)| index + 1));
        document.lines.pop_if(|last| *last > 0);
        if let Some(stored) = &mut document.stored {
            stored.truncate(document.lines.len());
        }
        Ok(document)
    }

    /// An empty file that does not exist yet.
    pub fn empty(charset: Option<Charset>) -> Self {
        Self {
            bytes: Vec::new(),
            text: String::new(),
            charset: charset.unwrap_or(Charset::Utf8),
            has_bom: false,
            is_guessed: false,
            lines: vec![0],
            stored: None,
            is_open_ended: false,
            has_malformed: false,
            places: RefCell::new(None),
        }
    }

    fn decode(&mut self, bom: usize) {
        let body = &self.bytes[bom..];
        match self.charset {
            Charset::Utf8 => {
                if let Ok(text) = std::str::from_utf8(body)
                    && !text.contains("\r\n")
                {
                    self.text = text.to_owned();
                    return;
                }
            }
            Charset::Legacy(_) | Charset::Utf16Le | Charset::Utf16Be => {}
        }
        let mut stored = vec![bom];
        let mut text = String::with_capacity(body.len());
        let mut start = bom;
        while start < self.bytes.len() {
            let (end, break_len) = self.line_end(start);
            text += &self.decode_line(&self.bytes[start..end]);
            if break_len > 0 {
                text.push('\n');
            }
            start = end + break_len;
            stored.push(start);
        }
        self.has_malformed = text.contains(char::REPLACEMENT_CHARACTER)
            && !(self.charset == Charset::Utf8 && std::str::from_utf8(body).is_ok());
        self.text = text;
        self.stored = Some(stored);
    }

    /// Where the content of the stored line at `start` ends, and the length of
    /// its line break.
    fn line_end(&self, start: usize) -> (usize, usize) {
        let rest = &self.bytes[start..];
        let unit = |index: usize| -> Option<u16> {
            let pair = [*rest.get(index)?, *rest.get(index + 1)?];
            Some(match self.charset {
                Charset::Utf16Be => u16::from_be_bytes(pair),
                _ => u16::from_le_bytes(pair),
            })
        };
        let (at, has_return, width) = match self.charset {
            Charset::Utf8 | Charset::Legacy(_) => {
                match rest.iter().position(|byte| *byte == b'\n') {
                    Some(at) => (at, at > 0 && rest[at - 1] == b'\r', 1),
                    None => return (self.bytes.len(), 0),
                }
            }
            Charset::Utf16Le | Charset::Utf16Be => {
                let mut index = 0;
                loop {
                    match unit(index) {
                        None => return (self.bytes.len(), 0),
                        Some(0x0A) => break,
                        Some(_) => index += 2,
                    }
                }
                (index, index > 1 && unit(index - 2) == Some(0x0D), 2)
            }
        };
        if has_return {
            (start + at - width, 2 * width)
        } else {
            (start + at, width)
        }
    }

    /// Every malformed sequence becomes one U+FFFD, as `ard read` shows it.
    fn decode_line<'a>(&self, line: &'a [u8]) -> Cow<'a, str> {
        match self.charset {
            Charset::Utf8 => match std::str::from_utf8(line) {
                Ok(text) => Cow::Borrowed(text),
                Err(_) => Cow::Owned(self.characters(line).map(|(c, _)| c).collect()),
            },
            Charset::Legacy(encoding) => encoding.decode_without_bom_handling(line).0,
            Charset::Utf16Le | Charset::Utf16Be => {
                Cow::Owned(self.characters(line).map(|(c, _)| c).collect())
            }
        }
    }

    /// The characters of a stored line, each with its length in bytes. A
    /// malformed sequence counts as U+FFFD.
    fn characters<'a>(&self, line: &'a [u8]) -> Box<dyn Iterator<Item = (char, usize)> + 'a> {
        const BAD: char = char::REPLACEMENT_CHARACTER;
        match self.charset {
            Charset::Utf8 => Box::new(line.utf8_chunks().flat_map(|chunk| {
                let malformed = chunk.invalid().len();
                let malformed = (malformed > 0).then_some((BAD, malformed));
                let valid = chunk.valid().chars();
                valid.map(|c| (c, c.len_utf8())).chain(malformed)
            })),
            Charset::Utf16Le | Charset::Utf16Be => {
                let is_big = self.charset == Charset::Utf16Be;
                let (pairs, rest) = line.as_chunks::<2>();
                let units = pairs.iter().map(move |pair| match is_big {
                    true => u16::from_be_bytes(*pair),
                    false => u16::from_le_bytes(*pair),
                });
                let characters = char::decode_utf16(units).map(|unit| {
                    let c = unit.unwrap_or(BAD);
                    (c, 2 * c.len_utf16())
                });
                let odd = (!rest.is_empty()).then_some((BAD, rest.len()));
                Box::new(characters.chain(odd))
            }
            Charset::Legacy(encoding) => {
                let mut decoder = encoding.new_decoder_without_bom_handling();
                let mut found = Vec::new();
                let (mut at, mut start) = (0, 0);
                while at < line.len() {
                    let mut text = String::with_capacity(16);
                    let (result, read) = decoder.decode_to_string_without_replacement(
                        &line[at..=at],
                        &mut text,
                        at + 1 == line.len(),
                    );
                    at += read;
                    if matches!(result, DecoderResult::Malformed(..)) {
                        text.push(BAD);
                    }
                    // A pair of characters can share its bytes.
                    for (index, c) in text.chars().enumerate() {
                        found.push((c, if index == 0 { at - start } else { 0 }));
                        start = at;
                    }
                }
                Box::new(found.into_iter())
            }
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The file as it was read.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// As in `ard read`: `utf-8`, `utf-8-bom`, `gbk`.
    pub fn encoding_name(&self) -> String {
        let name = self.charset.name();
        if self.has_bom && self.charset == Charset::Utf8 {
            name + "-bom"
        } else {
            name
        }
    }

    /// The line break of the first line, and whether all lines have the same.
    pub fn line_ending(&self) -> Option<(LineEnding, bool)> {
        let count = self.lines.len() - usize::from(self.is_open_ended);
        if self.text.is_empty() || count == 0 {
            return None;
        }
        let first = self.ending_of(0)?;
        let same = match self.stored {
            None => true,
            Some(_) => (1..count).all(|line| self.ending_of(line) == Some(first)),
        };
        Some((first, same))
    }

    /// The line break stored for a line, counted from 0.
    fn ending_of(&self, line: usize) -> Option<LineEnding> {
        if line + 1 >= self.lines.len() && self.is_open_ended {
            return None;
        }
        let Some(stored) = &self.stored else {
            return Some(LineEnding::Lf);
        };
        let end = stored.get(line + 1).copied().unwrap_or(self.bytes.len());
        let before = &self.bytes[stored[line]..end];
        let before = &before[..before.len().saturating_sub(self.break_len(LineEnding::Lf))];
        let is_return = match self.charset {
            Charset::Utf8 | Charset::Legacy(_) => before.ends_with(b"\r"),
            Charset::Utf16Le => before.ends_with(b"\r\0"),
            Charset::Utf16Be => before.ends_with(b"\0\r"),
        };
        Some(if is_return {
            LineEnding::Crlf
        } else {
            LineEnding::Lf
        })
    }

    /// What new text at this place gets: the line break of the same line, or of
    /// the last one that has any.
    fn ending_near(&self, at: usize) -> LineEnding {
        // The end of the text belongs to the last line.
        let line = self.line_of(at.min(self.text.len().saturating_sub(1))) - 1;
        self.ending_of(line)
            .or_else(|| self.ending_of(line.checked_sub(1)?))
            .unwrap_or(LineEnding::Lf)
    }

    /// Whether the last line has no line break. The text has one all the same.
    pub fn is_open_ended(&self) -> bool {
        self.is_open_ended
    }

    pub fn line_count(&self) -> usize {
        if self.text.is_empty() {
            0
        } else {
            self.lines.len()
        }
    }

    /// The line, from 1, that holds a byte of the text. The end of the text
    /// belongs to the last line.
    pub fn line_of(&self, at: usize) -> usize {
        self.lines.partition_point(|start| *start <= at).max(1)
    }

    pub fn line_start(&self, at: usize) -> usize {
        self.text[..at].rfind('\n').map_or(0, |index| index + 1)
    }

    /// Where the content of the line ends, before its line break.
    pub fn line_stop(&self, at: usize) -> usize {
        self.text[at..]
            .find('\n')
            .map_or(self.text.len(), |index| at + index)
    }

    /// The text of these lines, without the last line break.
    pub fn line_range(&self, start: usize, end: usize) -> Option<Range<usize>> {
        if start == 0 || end < start || end > self.line_count() {
            return None;
        }
        Some(self.lines[start - 1]..self.line_stop(self.lines[end - 1]))
    }

    /// The content of one line, from 1.
    pub fn line(&self, number: usize) -> &str {
        let range = self.line_range(number, number);
        range.map_or("", |range| &self.text[range])
    }

    pub fn is_whole_lines(&self, range: &Range<usize>) -> bool {
        let bytes = self.text.as_bytes();
        (range.start == 0 || bytes[range.start - 1] == b'\n')
            && bytes.get(range.end).is_none_or(|byte| *byte == b'\n')
    }

    /// Characters before a byte of the text in its line, plus 1.
    pub fn column_of(&self, at: usize) -> usize {
        self.text[self.line_start(at)..at].chars().count() + 1
    }

    /// Length of the byte order mark.
    fn mark_len(&self) -> usize {
        match (self.has_bom, self.charset) {
            (false, _) => 0,
            (true, Charset::Utf8) => 3,
            (true, _) => 2,
        }
    }

    /// Where a byte of the text is stored. `None` if the characters of the
    /// line cannot be told apart.
    fn stored_at(&self, at: usize) -> Option<usize> {
        // An added line break is not stored.
        if at >= self.text.len() {
            return Some(self.bytes.len());
        }
        let Some(stored) = &self.stored else {
            return Some(self.mark_len() + at);
        };
        let line = self.line_of(at) - 1;
        let start = stored[line];
        let offset = at - self.lines[line];
        if offset == 0 {
            return Some(start);
        }
        let mut places = self.places.borrow_mut();
        if places.as_ref().is_none_or(|places| places.line != line) {
            *places = Some(self.places_of(line, start));
        }
        let places = places.as_ref()?;
        if self.text.as_bytes()[at] == b'\n' {
            return Some(places.end);
        }
        let Some(offsets) = &places.offsets else {
            return Some(start + offset);
        };
        let index = offsets.binary_search_by_key(&offset, |(text, _)| *text);
        let (_, bytes) = offsets[index.ok()?];
        let content = &self.bytes[start..places.end];
        let line = self.lines[line]..self.line_stop(at);
        let is_right = !places.is_doubtful
            || (self.decode_line(&content[..bytes]) == self.text[line.start..at]
                && self.decode_line(&content[bytes..]) == self.text[at..line.end]);
        is_right.then_some(start + bytes)
    }

    fn places_of(&self, line: usize, start: usize) -> Places {
        let (end, _) = self.line_end(start);
        let content = &self.bytes[start..end];
        if self.charset == Charset::Utf8 && std::str::from_utf8(content).is_ok() {
            return Places {
                line,
                end,
                offsets: None,
                is_doubtful: false,
            };
        }
        let mut offsets = Vec::new();
        let (mut text, mut bytes) = (0, 0);
        let mut has_malformed = false;
        for (c, length) in self.characters(content) {
            offsets.push((text, bytes));
            has_malformed |= c == char::REPLACEMENT_CHARACTER;
            text += c.len_utf8();
            bytes += length;
        }
        offsets.push((text, bytes));
        // In these, a byte can change the meaning of all that follow it.
        let is_stateful = matches!(self.charset, Charset::Legacy(encoding)
            if encoding == encoding_rs::ISO_2022_JP || encoding == encoding_rs::REPLACEMENT);
        let is_legacy = matches!(self.charset, Charset::Legacy(_));
        Places {
            line,
            end,
            offsets: Some(offsets),
            is_doubtful: is_stateful || (is_legacy && has_malformed),
        }
    }

    /// The new content of the file. The patches are in order and do not
    /// overlap.
    pub fn apply(&self, patches: &[Patch]) -> Result<Vec<u8>, Problem> {
        let mark = self.mark_len();
        let mut out = Vec::with_capacity(self.bytes.len());
        out.extend_from_slice(&self.bytes[..mark]);
        // Length of the line break that `out` ends with.
        let mut break_len = 0;
        let mut at = 0;
        for patch in self.refine(patches) {
            self.copy(at..patch.start, &mut out, &mut break_len)?;
            let is_damaged = self.has_malformed && patch.new.contains(char::REPLACEMENT_CHARACTER);
            if is_damaged {
                return Err(self.unclear(patch.start));
            }
            let ending = self.ending_near(patch.start);
            self.push(&patch.new, ending, &mut out, &mut break_len)?;
            at = patch.end;
        }
        self.copy(at..self.text.len(), &mut out, &mut break_len)?;
        if out.len() == mark {
            return Ok(out);
        }
        // The file ends as it did: with or without a line break.
        if self.is_open_ended {
            out.truncate(out.len() - break_len);
        } else if break_len == 0 {
            let ending = self.ending_near(self.text.len());
            self.push("\n", ending, &mut out, &mut break_len)?;
        }
        Ok(out)
    }

    fn unclear(&self, at: usize) -> Problem {
        Problem::new(
            Code::Encoding,
            format!(
                "line {} has bytes that are not valid {}; edit only the text around them",
                self.line_of(at),
                self.charset.name()
            ),
        )
    }

    /// Adds bytes of the file as they are.
    fn copy(
        &self,
        range: Range<usize>,
        out: &mut Vec<u8>,
        break_len: &mut usize,
    ) -> Result<(), Problem> {
        if range.is_empty() {
            return Ok(());
        }
        let start = self.stored_at(range.start);
        let start = start.ok_or_else(|| self.unclear(range.start))?;
        let end = self.stored_at(range.end);
        let end = end.ok_or_else(|| self.unclear(range.end))?;
        out.extend_from_slice(&self.bytes[start..end]);
        *break_len = 0;
        if self.text.as_bytes()[range.end - 1] == b'\n' {
            if range.end == self.text.len() && self.is_open_ended {
                let ending = self.ending_near(range.end);
                self.push("\n", ending, out, break_len)?;
            } else {
                let line = self.line_of(range.end - 1) - 1;
                *break_len = self.break_len(self.ending_of(line).unwrap_or(LineEnding::Lf));
            }
        }
        Ok(())
    }

    fn break_len(&self, ending: LineEnding) -> usize {
        let width = match self.charset {
            Charset::Utf8 | Charset::Legacy(_) => 1,
            Charset::Utf16Le | Charset::Utf16Be => 2,
        };
        match ending {
            LineEnding::Lf => width,
            LineEnding::Crlf => 2 * width,
        }
    }

    /// Adds new text.
    fn push(
        &self,
        text: &str,
        ending: LineEnding,
        out: &mut Vec<u8>,
        break_len: &mut usize,
    ) -> Result<(), Problem> {
        if text.is_empty() {
            return Ok(());
        }
        let name = || self.charset.name();
        if self.is_guessed && !text.is_ascii() {
            return Err(Problem::new(
                Code::Encoding,
                format!(
                    "is not UTF-8, but probably {0}. To write other characters than ASCII, give the encoding: --encoding {0}",
                    name()
                ),
            ));
        }
        let stored = match ending {
            LineEnding::Lf => Cow::Borrowed(text),
            LineEnding::Crlf => Cow::Owned(text.replace('\n', "\r\n")),
        };
        let bytes = self.charset.encode(&stored).map_err(|c| {
            let number = u32::from(c);
            Problem::new(
                Code::Encoding,
                format!("{} has no '{c}' (U+{number:04X})", name()),
            )
        })?;
        out.extend(bytes);
        *break_len = if text.ends_with('\n') {
            self.break_len(ending)
        } else {
            0
        };
        Ok(())
    }

    /// Leaves out what an edit writes as it was, so that these bytes are not
    /// touched.
    fn refine(&self, patches: &[Patch]) -> Vec<Patch> {
        let mut out = Vec::new();
        for patch in patches {
            let old = &self.text[patch.start..patch.end];
            for change in crate::lines::changes(old, &patch.new) {
                let (old, new) = (&old[change.old.clone()], &patch.new[change.new]);
                let (before, after) = common_ends(old, new);
                out.push(Patch {
                    start: patch.start + change.old.start + before,
                    end: patch.start + change.old.end - after,
                    new: new[before..new.len() - after].to_owned(),
                    edit: patch.edit,
                });
            }
        }
        out
    }
}

/// The encoding of text that is not valid UTF-8, and whether that is a guess.
fn guess(bytes: &[u8]) -> Result<(Charset, bool), Problem> {
    let failed = |error| Problem::new(Code::Encoding, format!("cannot tell the encoding: {error}"));
    let found = ard::encoding::identify(&mut Cursor::new(bytes)).map_err(failed)?;
    if found.is_utf8() {
        return Ok((Charset::Utf8, false));
    }
    Ok((Charset::named(&found.name())?, found.is_guessed()))
}

/// The text with the patches made.
pub fn spliced(text: &str, patches: &[Patch]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for patch in patches {
        out += &text[at..patch.start];
        out += &patch.new;
        at = patch.end;
    }
    out + &text[at..]
}

/// Length of what both start with, and of what both end with after that.
fn common_ends(a: &str, b: &str) -> (usize, usize) {
    let same = a.chars().zip(b.chars()).take_while(|(a, b)| a == b);
    let start: usize = same.map(|(c, _)| c.len_utf8()).sum();
    let (a, b) = (&a[start..], &b[start..]);
    let same = a.chars().rev().zip(b.chars().rev());
    let same = same.take_while(|(a, b)| a == b);
    (start, same.map(|(c, _)| c.len_utf8()).sum())
}
