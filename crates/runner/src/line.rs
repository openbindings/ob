//! The one line of text that Windows gives a program in the place of words,
//! written by the rules of the [C runtime][rules]. This is text alone, so its
//! tests run on every system.
//!
//! [rules]: https://learn.microsoft.com/en-us/cpp/c-language/parsing-c-command-line-arguments

/// `words` as the line that follows the program's own name. Each has a space
/// before it.
pub fn line(words: &[String]) -> String {
    let mut line = String::new();
    for word in words {
        line.push(' ');
        push(&mut line, word);
    }
    line
}

fn push(line: &mut String, word: &str) {
    // Some programs read a word such as `*` as the files that match it, and many
    // of those not where it is in quotes. So only what means nothing more to any
    // of them goes without.
    let plain = |c: char| c.is_ascii_alphanumeric() || r"-_./\:=,+%".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        line.push_str(word);
        return;
    }
    line.push('"');
    // Backslashes stand for themselves, but not before a quote.
    let mut backslashes = 0;
    for c in word.chars() {
        if c == '"' {
            line.extend(std::iter::repeat_n('\\', backslashes + 1));
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        line.push(c);
    }
    line.extend(std::iter::repeat_n('\\', backslashes));
    line.push('"');
}

#[cfg(test)]
mod tests {
    use super::line;

    /// The documented rules, read the other way.
    fn read(line: &str) -> Vec<String> {
        let mut words = Vec::new();
        let mut word: Option<String> = None;
        let (mut quoted, mut backslashes) = (false, 0);
        let mut rest = line.chars().peekable();
        while let Some(c) = rest.next() {
            if c == '\\' {
                backslashes += 1;
                continue;
            }
            if backslashes > 0 {
                let count = if c == '"' {
                    backslashes / 2
                } else {
                    backslashes
                };
                let word = word.get_or_insert_default();
                word.extend(std::iter::repeat_n('\\', count));
            }
            let escaped = backslashes % 2 == 1;
            backslashes = 0;
            match c {
                '"' if escaped => word.get_or_insert_default().push('"'),
                '"' if quoted && rest.next_if_eq(&'"').is_some() => {
                    word.get_or_insert_default().push('"');
                }
                '"' => {
                    word.get_or_insert_default();
                    quoted = !quoted;
                }
                ' ' | '\t' if !quoted => words.extend(word.take()),
                c => word.get_or_insert_default().push(c),
            }
        }
        if backslashes > 0 {
            let word = word.get_or_insert_default();
            word.extend(std::iter::repeat_n('\\', backslashes));
        }
        words.extend(word);
        words
    }

    /// Microsoft's own examples.
    #[test]
    fn the_reader_of_these_tests_follows_the_documented_rules() {
        for (line, words) in [
            (r#""a b c" d e"#, &["a b c", "d", "e"][..]),
            (r#""ab\"c" "\\" d"#, &[r#"ab"c"#, r"\", "d"]),
            (r#"a\\\b d"e f"g h"#, &[r"a\\\b", "de fg", "h"]),
            (r#"a\\\"b c d"#, &[r#"a\"b"#, "c", "d"]),
            (r#"a\\\\"b c" d e"#, &[r"a\\b c", "d", "e"]),
            (r#"a"b"" c d"#, &[r#"ab" c d"#]),
        ] {
            assert_eq!(read(line), words, "{line}");
        }
    }

    #[test]
    fn each_word_is_read_back_as_it_was() {
        // Every word of up to six of the characters that mean something.
        let mut words = vec![String::new()];
        let mut from = 0;
        for _ in 0..6 {
            let to = words.len();
            for at in from..to {
                for c in ['\\', '"', ' ', '\t', 'a'] {
                    words.push(format!("{}{c}", words[at]));
                }
            }
            from = to;
        }
        assert_eq!(words.len(), 19_531);
        assert!(read(&line(&words)) == words);
        for word in &words {
            // Beside others, so that one that is read wrongly is not made up for.
            let words = ["x".to_owned(), word.clone(), "y".to_owned()];
            assert_eq!(read(&line(&words)), words, "{}", line(&words));
        }
    }

    #[test]
    fn what_a_program_could_read_more_into_is_in_quotes() {
        let words = ["C:\\a\\", "--x=1", "*", "~", "@file", "", "é", "a\nb"];
        assert_eq!(
            line(&words.map(str::to_owned)),
            " C:\\a\\ --x=1 \"*\" \"~\" \"@file\" \"\" \"é\" \"a\nb\""
        );
    }
}
