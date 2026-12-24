//! What stands above the signature of a function or type.

/// Comments and attributes, line by line.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Head {
    lines: Vec<(bool, String)>,
}

/// Whether each line is part of a comment. Empty lines count as such.
/// `has_hashes` says that a comment starts with `#` in this language.
fn comments(lines: &[String], has_hashes: bool) -> Vec<bool> {
    let mut is_open = false;
    // Brackets of an attribute that goes over several lines.
    let mut depth = 0_isize;
    let one = |line: &String| {
        let text = line.trim();
        let is_start = text.starts_with("/*");
        let is_comment = is_open
            || (depth == 0
                && (text.is_empty()
                    || is_start
                    || text.starts_with("//")
                    || (has_hashes && text.starts_with('#'))));
        if is_open || (is_start && is_comment) {
            is_open = !text.contains("*/");
        }
        if !is_comment {
            let count = |signs: &[char]| text.matches(signs).count() as isize;
            depth = (depth + count(&['(', '[', '{']) - count(&[')', ']', '}'])).max(0);
        }
        is_comment
    };
    lines.iter().map(one).collect()
}

impl Head {
    pub fn of(lines: &[String], has_hashes: bool) -> Self {
        let lines = comments(lines, has_hashes)
            .into_iter()
            .zip(lines.iter().cloned());
        Self {
            lines: lines.collect(),
        }
    }

    /// Takes the comment that ends these lines, if it has no empty line below
    /// it, and puts it on top.
    pub fn take_comment(&mut self, above: &mut Vec<String>, has_hashes: bool) {
        let is_comment = comments(above, has_hashes);
        let count = above
            .iter()
            .zip(is_comment)
            .rev()
            .take_while(|(line, is_comment)| *is_comment && !line.trim().is_empty())
            .count();
        let taken = above.split_off(above.len() - count);
        self.lines
            .splice(0..0, taken.into_iter().map(|line| (true, line)));
    }

    fn has(&self, is_comment: bool) -> bool {
        self.lines.iter().any(|(other, _)| *other == is_comment)
    }

    pub fn has_attributes(&self) -> bool {
        self.has(false)
    }

    /// New comments take the place of comments, and new attributes that of
    /// attributes. What the new code does not have stays.
    pub fn replaced_by(self, new: Self, keeps_attributes: bool) -> Vec<String> {
        let keeps_comments = !new.has(true);
        let keeps_attributes = keeps_attributes && !new.has(false);
        let pick = |head: Self, comments: bool, attributes: bool| {
            let lines = head.lines.into_iter();
            lines
                .filter(move |(is_comment, _)| if *is_comment { comments } else { attributes })
                .map(|(_, line)| line)
        };
        let new_lines = pick(new, true, true);
        let old_lines = pick(self, keeps_comments, keeps_attributes);
        // Comments stand above attributes in all of these languages.
        if keeps_comments {
            old_lines.chain(new_lines).collect()
        } else {
            new_lines.chain(old_lines).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn comments_and_attributes_are_told_apart() {
        for (old, new, expected) in [
            ("/// a\n#[b]", "", "/// a\n#[b]"),
            ("/// a\n#[b]", "/// c", "/// c\n#[b]"),
            ("/// a\n#[b]", "#[c]", "/// a\n#[c]"),
            ("/// a\n#[b]", "/// c\n#[d]", "/// c\n#[d]"),
            ("# a\n@b(\n    '# c',\n)", "# d", "# d\n@b(\n    '# c',\n)"),
            (
                "/** a\n * @b\n */\n@Override",
                "@Test",
                "/** a\n * @b\n */\n@Test",
            ),
        ] {
            let has_hashes = old.starts_with("# ");
            let of = |text: &str| Head::of(&lines(text), has_hashes);
            let found = of(old).replaced_by(of(new), true);
            assert_eq!(found.join("\n"), expected, "{old:?} {new:?}");
        }
        for (text, has_hashes, left, taken) in [
            ("use a;\n// b\n// c", false, "use a;", 2),
            ("import a\n# b", true, "import a", 1),
            (
                "#include <a>\n#define B",
                false,
                "#include <a>\n#define B",
                0,
            ),
        ] {
            let mut above = lines(text);
            let mut head = Head::default();
            head.take_comment(&mut above, has_hashes);
            assert_eq!((above, head.lines.len()), (lines(left), taken));
        }
    }
}
