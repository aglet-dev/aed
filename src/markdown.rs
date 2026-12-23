//! The sections of a Markdown file.

use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub level: usize,
    /// As written, without the marks around it.
    pub title: String,
    /// Where the heading starts.
    pub start: usize,
}

/// The headings outside of code, lists and quotes.
pub fn headings(text: &str) -> Vec<Heading> {
    let options = Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_TABLES;
    let mut found = Vec::new();
    let mut depth = 0;
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                if depth == 0 {
                    found.push(Heading {
                        level: level as usize,
                        title: title(&text[range.clone()]),
                        start: line_start(text, range.start),
                    });
                }
            }
            Event::End(TagEnd::Heading(_)) => {}
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
    }
    found
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |at| at + 1)
}

/// The words of a heading in either form: `## Title ##`, or underlined.
fn title(source: &str) -> String {
    let source = source.trim();
    let Some(rest) = source.strip_prefix('#') else {
        let lines: Vec<&str> = source.lines().collect();
        let words = &lines[..lines.len().saturating_sub(1)];
        return words.join("\n").trim().to_owned();
    };
    let rest = rest.trim_start_matches('#').trim();
    let without_end = rest.trim_end_matches('#');
    // `C#` is no end mark.
    if without_end.is_empty() || without_end.ends_with([' ', '\t']) {
        without_end.trim_end().to_owned()
    } else {
        rest.to_owned()
    }
}

/// From a heading to the next one of its level or above. The empty lines at
/// the end are given apart: they stay when the section is replaced.
pub fn section(text: &str, headings: &[Heading], index: usize) -> (Range<usize>, usize) {
    let heading = &headings[index];
    let next = headings[index + 1..]
        .iter()
        .find(|next| next.level <= heading.level);
    let end = next.map_or(text.len(), |next| next.start);
    let body = text[heading.start..end].trim_end();
    let stop = heading.start + body.len();
    (heading.start..stop, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_of_all_forms() {
        let text = "---\n# yaml: 1\n---\n# A #\n\nx\n\nB `c`\n===\n\n```\n# no\n```\n\n    # no\n\n- # no\n\n> ## no\n\n## C#\n### D ###\ntext\n\n## E";
        let found: Vec<_> = headings(text)
            .into_iter()
            .map(|heading| (heading.level, heading.title))
            .collect();
        let expected = [(1, "A"), (1, "B `c`"), (2, "C#"), (3, "D"), (2, "E")];
        let expected = expected.map(|(level, title)| (level, title.to_owned()));
        assert_eq!(found, expected);
    }

    #[test]
    fn a_section_ends_at_the_next_of_its_level() {
        let text = "# A\n\n## B\nb\n### C\nc\n\n\n## D\nd\n";
        let headings = headings(text);
        let (range, end) = section(text, &headings, 1);
        assert_eq!(&text[range.clone()], "## B\nb\n### C\nc");
        assert_eq!(&text[range.end..end], "\n\n\n");
        let (range, _) = section(text, &headings, 0);
        assert_eq!(range, 0..text.len() - 1);
    }
}
