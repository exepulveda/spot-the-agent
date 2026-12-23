//! Cleaning and checking chat text, for humans and agents alike.

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TextError {
    #[error("the message is empty")]
    Empty,
    #[error("the message is {length} characters long, the limit is {limit}")]
    TooLong { length: usize, limit: usize },
    #[error("the message contains a player's real name, please rephrase")]
    RealName,
}

/// Puts text on one line and drops control characters, which could otherwise
/// move the cursor or change colours in other players' terminals.
pub fn clean(raw: &str) -> String {
    let printable: String = raw
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .collect();
    printable.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Zero-width and direction-changing characters, which could hide a name from
/// the filter or scramble a line.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200C}' | '\u{200E}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{00AD}')
}

/// Cleans a message and checks it against the chat rules.
///
/// # Errors
///
/// Says which rule was broken, in words fit for the writer.
pub fn check<'a>(
    raw: &str,
    limit: usize,
    real_names: impl IntoIterator<Item = &'a str>,
) -> Result<String, TextError> {
    let text = clean(raw);
    let length = text.chars().count();
    if text.is_empty() {
        return Err(TextError::Empty);
    }
    if length > limit {
        return Err(TextError::TooLong { length, limit });
    }
    if mentions_any(&text, real_names) {
        return Err(TextError::RealName);
    }
    Ok(text)
}

/// Whether any of `words` appears in `text` as a whole word, ignoring case.
pub fn mentions_any<'a>(text: &str, words: impl IntoIterator<Item = &'a str>) -> bool {
    let text = text.to_lowercase();
    let spoken: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    words
        .into_iter()
        .any(|word| spoken.contains(&word.to_lowercase().as_str()))
}

/// Replaces typography that people rarely type in a chat, and fits the text
/// into the limit by cutting at a word boundary.
pub fn plain_typing(raw: &str, limit: usize) -> String {
    let mut text = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '\u{2018}' | '\u{2019}' => text.push('\''),
            '\u{201C}' | '\u{201D}' => text.push('"'),
            '\u{2013}' | '\u{2014}' => text.push('-'),
            '\u{2026}' => text.push_str("..."),
            other => text.push(other),
        }
    }
    let text = clean(&text);
    match text.char_indices().nth(limit) {
        None => text,
        Some((end, _)) => {
            let cut = &text[..end];
            let end = cut.rfind(' ').unwrap_or(cut.len());
            cut[..end].to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_escapes_are_removed() {
        assert_eq!(clean("hi\x1b[2J\n there\t\u{202E}x"), "hi[2J there x");
    }

    #[test]
    fn real_names_are_blocked_as_whole_words_only() {
        let names = ["Ana", "Ben"];
        assert_eq!(check("hey ANA!", 50, names), Err(TextError::RealName));
        assert_eq!(
            check("it's a\u{200B}na", 50, names),
            Err(TextError::RealName)
        );
        assert_eq!(
            check("eating a banana", 50, names).unwrap(),
            "eating a banana"
        );
    }

    #[test]
    fn length_counts_characters_not_bytes() {
        assert!(check("ééééé", 5, []).is_ok());
        assert!(matches!(
            check("éééééé", 5, []),
            Err(TextError::TooLong { .. })
        ));
        assert_eq!(check(" \n ", 5, []), Err(TextError::Empty));
    }

    #[test]
    fn agent_text_is_flattened_and_cut_between_words() {
        assert_eq!(
            plain_typing("it\u{2019}s fine \u{2014} really", 50),
            "it's fine - really"
        );
        assert_eq!(plain_typing("one two three", 9), "one two");
    }
}
