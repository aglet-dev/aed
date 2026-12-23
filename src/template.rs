//! The new text of a regular expression, where `$1` stands for a group.

use regex::Captures;

/// Fills in the groups. Only a number makes a reference: `${name}` and `$x`
/// are content, as in Kotlin and shell code. `$$1` is a literal `$1`.
pub fn fill(template: &str, captures: &Captures) -> Result<String, String> {
    let groups = captures.len();
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(at) = rest.find(['$', '\\']) {
        out += &rest[..at];
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix('\\') {
            let digit = after.chars().next().and_then(|c| c.to_digit(10));
            if let Some(digit) = digit
                && digit >= 1
                && (digit as usize) < groups
            {
                return Err(format!(
                    "'\\{digit}' is no reference to a group here; write ${digit}"
                ));
            }
            out.push('\\');
            rest = after;
        } else if let Some((_, length)) = reference(&rest[1..])
            && rest[1..].starts_with('$')
        {
            out += &rest[1..1 + length];
            rest = &rest[1 + length..];
        } else if let Some((group, length)) = reference(rest) {
            if group >= groups {
                let count = match groups - 1 {
                    0 => "no group".to_owned(),
                    1 => "only 1 group".to_owned(),
                    count => format!("only {count} groups"),
                };
                let text = &rest[..length];
                return Err(format!(
                    "'{text}' refers to a group, but the pattern has {count}; write '${text}' for the text itself"
                ));
            }
            out += captures.get(group).map_or("", |group| group.as_str());
            rest = &rest[length..];
        } else {
            out.push('$');
            rest = &rest[1..];
        }
    }
    Ok(out + rest)
}

/// Reads `$1` or `${1}` at the start. Returns the number and the length.
fn reference(text: &str) -> Option<(usize, usize)> {
    let after = text.strip_prefix('$')?;
    let (digits, around) = match after.strip_prefix('{') {
        Some(inner) => (inner.split_once('}')?.0, 3),
        None => {
            let end = after.bytes().take_while(u8::is_ascii_digit).count();
            (&after[..end], 1)
        }
    };
    let is_number = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    is_number.then(|| {
        let group = digits.parse().unwrap_or(usize::MAX);
        (group, digits.len() + around)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(template: &str) -> Result<String, String> {
        let regex = regex::Regex::new("(a)(b)?(x)?").unwrap();
        fill(template, &regex.captures("ab").unwrap())
    }

    #[test]
    fn only_numbers_are_references() {
        for (template, expected) in [
            ("$1-${2}c$0", "a-bcab"),
            ("$1_x", "a_x"),
            ("[$3]", "[]"),
            ("$$1 $${1} $$ $$$", "$1 ${1} $$ $$$"),
            ("${name} $x ${} $ \\n \\\\", "${name} $x ${} $ \\n \\\\"),
        ] {
            assert_eq!(filled(template).as_deref(), Ok(expected), "{template}");
        }
        assert!(filled("$4").unwrap_err().contains("only 3 groups"));
        assert!(filled("\\1").unwrap_err().contains("write $1"));
        assert_eq!(filled("\\7").as_deref(), Ok("\\7"));
    }
}
