//! Spoken voice-command parsing and text formatting helpers.
//!
//! Only entire normalized utterances match a command, so ordinary dictation containing command
//! phrases (e.g. "add a new line and then type best regards") is never intercepted.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    NewLine,
    NewParagraph,
    DeleteThat,
    Undo,
    SelectLastSentence,
    CapitalizeThat,
    StopListening,
    Send,
    SwitchLanguage(Option<String>),
}

fn is_outer_punct(c: char) -> bool {
    c.is_whitespace() || matches!(c, '.' | ',' | '!' | '?' | '"' | '\'' | '“' | '”' | '‘' | '’')
}

fn strip_wake_prefix(s: &str) -> &str {
    for prefix in ["hey cadence", "cadence"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            if rest.starts_with(|c: char| c.is_whitespace() || c == ',' || c == ':') {
                return rest
                    .trim_start_matches(|c: char| is_outer_punct(c) || c == ':')
                    .trim_matches(is_outer_punct);
            }
        }
    }
    s
}

fn parse_language(lang: &str) -> Option<Option<String>> {
    let code = match lang {
        "arabic" => Some("ar"),
        "german" => Some("de"),
        "greek" => Some("el"),
        "english" => Some("en"),
        "spanish" => Some("es"),
        "french" => Some("fr"),
        "italian" => Some("it"),
        "japanese" => Some("ja"),
        "korean" => Some("ko"),
        "dutch" => Some("nl"),
        "polish" => Some("pl"),
        "portuguese" => Some("pt"),
        "vietnamese" => Some("vi"),
        "chinese" | "mandarin" | "mandarin chinese" => Some("zh"),
        "auto" | "automatic" | "detect automatically" | "auto detect" | "auto-detect" => return Some(None),
        _ => return None,
    };
    Some(code.map(str::to_string))
}

pub fn language_name(code: &str) -> &str {
    match code {
        "ar" => "arabic",
        "de" => "german",
        "el" => "greek",
        "en" => "english",
        "es" => "spanish",
        "fr" => "french",
        "it" => "italian",
        "ja" => "japanese",
        "ko" => "korean",
        "nl" => "dutch",
        "pl" => "polish",
        "pt" => "portuguese",
        "vi" => "vietnamese",
        "zh" => "chinese",
        other => other,
    }
}

/// Parses an entire spoken utterance into a `Command`, returning `None` for normal dictation.
pub fn parse(text: &str) -> Option<Command> {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let trimmed = collapsed.trim_matches(is_outer_punct);
    let phrase = strip_wake_prefix(trimmed);

    match phrase {
        "new line" | "newline" => Some(Command::NewLine),
        "new paragraph" => Some(Command::NewParagraph),
        "delete that" | "scratch that" => Some(Command::DeleteThat),
        "undo" | "undo that" => Some(Command::Undo),
        "select last sentence" => Some(Command::SelectLastSentence),
        "capitalize that" | "capitalise that" => Some(Command::CapitalizeThat),
        "stop listening" | "stop dictation" => Some(Command::StopListening),
        "send" => Some(Command::Send),
        _ => phrase.strip_prefix("switch to ").and_then(parse_language).map(Command::SwitchLanguage),
    }
}

/// Short human-readable label for the UI / last-action display.
pub fn label(cmd: &Command) -> String {
    match cmd {
        Command::NewLine => "command: new line".into(),
        Command::NewParagraph => "command: new paragraph".into(),
        Command::DeleteThat => "command: delete that".into(),
        Command::Undo => "command: undo".into(),
        Command::SelectLastSentence => "command: select last sentence".into(),
        Command::CapitalizeThat => "command: capitalize that".into(),
        Command::StopListening => "command: stop listening".into(),
        Command::Send => "command: send".into(),
        Command::SwitchLanguage(None) => "command: switch to auto".into(),
        Command::SwitchLanguage(Some(code)) => format!("command: switch to {}", language_name(code)),
    }
}

/// Uppercases the first alphabetic character in `text`, preserving leading whitespace and quotes.
pub fn capitalize_first(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut done = false;
    for c in text.chars() {
        if !done && c.is_alphabetic() {
            out.extend(c.to_uppercase());
            done = true;
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_command_with_case_punctuation_and_wake_prefix() {
        let cases = [
            ("new line", Command::NewLine),
            ("  NewLine! ", Command::NewLine),
            ("Hey Cadence, new line.", Command::NewLine),
            ("New paragraph.", Command::NewParagraph),
            ("cadence:   new   paragraph?", Command::NewParagraph),
            ("Delete that.", Command::DeleteThat),
            ("Hey Cadence scratch that!", Command::DeleteThat),
            ("Undo.", Command::Undo),
            ("  \"Undo that!\" ", Command::Undo),
            ("Select last sentence.", Command::SelectLastSentence),
            ("Cadence, select last sentence.", Command::SelectLastSentence),
            ("Capitalize that.", Command::CapitalizeThat),
            ("hey cadence, capitalise that!", Command::CapitalizeThat),
            ("Stop listening.", Command::StopListening),
            ("Cadence stop dictation?", Command::StopListening),
            ("Send!", Command::Send),
            ("Hey Cadence: send.", Command::Send),
            ("Switch to Arabic.", Command::SwitchLanguage(Some("ar".into()))),
            ("Switch to German.", Command::SwitchLanguage(Some("de".into()))),
            ("Switch to Greek.", Command::SwitchLanguage(Some("el".into()))),
            ("Switch to English.", Command::SwitchLanguage(Some("en".into()))),
            ("Switch to Spanish.", Command::SwitchLanguage(Some("es".into()))),
            ("Hey Cadence, switch to French!", Command::SwitchLanguage(Some("fr".into()))),
            ("Switch to Italian.", Command::SwitchLanguage(Some("it".into()))),
            ("Switch to Japanese.", Command::SwitchLanguage(Some("ja".into()))),
            ("Switch to Korean.", Command::SwitchLanguage(Some("ko".into()))),
            ("Switch to Dutch.", Command::SwitchLanguage(Some("nl".into()))),
            ("Switch to Polish.", Command::SwitchLanguage(Some("pl".into()))),
            ("Switch to Portuguese.", Command::SwitchLanguage(Some("pt".into()))),
            ("Switch to Vietnamese.", Command::SwitchLanguage(Some("vi".into()))),
            ("Switch to Chinese.", Command::SwitchLanguage(Some("zh".into()))),
            ("Cadence, switch to Mandarin.", Command::SwitchLanguage(Some("zh".into()))),
            ("Switch to auto.", Command::SwitchLanguage(None)),
            ("Switch to automatic.", Command::SwitchLanguage(None)),
            ("Hey Cadence, switch to detect automatically!", Command::SwitchLanguage(None)),
        ];

        for (input, expected) in cases {
            assert_eq!(parse(input), Some(expected), "failed for {input:?}");
        }
    }

    #[test]
    fn rejects_non_command_dictation_with_zero_false_positives() {
        // Every non-command prompt from bench/dictation.py plus tricky near-misses.
        let non_commands = [
            "Hi Priya, thanks for the notes.",
            "Can we move the standup to 9:30 tomorrow?",
            "Email jane.doe@example.com about the invoice.",
            "The meeting is on March 3rd at 4:30 PM.",
            "Rename the function parse_config to load_settings.",
            "Set the timeout to 250 milliseconds.",
            "Send $25 to Mateo for the tickets.",
            "send twenty five dollars to Mateo for the tickets",
            "My phone number is 555, 123, 4567.",
            "The build failed on line 42 of main.rs.",
            "Call getUserById with the session token.",
            "Please review pull request 1204 before Friday.",
            "Siobhan and Nguyen will join the call from Dublin.",
            "\"Ship it\" is not a plan.",
            "The API returns a 404 when the user ID is missing.",
            "Add a new line and then type best regards.",
            "add a new line and then type best regards",
            "We grew revenue by 12.5% last quarter.",
            "Install numpy with pip and pin version 2.1.",
            "Kowalski said the deadline is the 15th!",
            "Let's sync with Aiko and Oluwaseun after lunch.",
            "The variable is called max_retries in snake case.",
            "Book a table for 6 at 7:15 on Saturday.",
            "cd into the src folder and run cargo test.",
            "The server at 192.168.1.10 is down.",
            "Forward this to support@cadence.dev with the logs attached.",
            "My flight is UA837 leaving at 6 AM.",
            "Use git rebase -i to squash the last three commits.",
            "Dr. Okonkwo prescribed it twice a day for 10 days.",
            "The latency dropped from 200 to 114 milliseconds.",
            "Set the color to #ff5733.",
            "Quick reminder: the offsite starts at 8 sharp.",
            "Ask Zhang Wei whether the Q3 report is final.",
            "The docs live at docs.cadence.dev/setup.",
            "Ping me on Slack if the deploy breaks again.",
            "The order total was $119.99.",
            "Import torch from the requirements file and remove tensorflow.",
            "Undo that change.",
            "Please undo.",
            "Don't delete that file.",
            "Switch to dark mode.",
            "Switch to it later.",
            "Cadence.",
            "Hey Cadence,",
            "Cadence's undo buffer",
            "",
            "   ...   ",
        ];

        for text in non_commands {
            assert_eq!(parse(text), None, "false positive for {text:?}");
        }
    }

    #[test]
    fn formats_labels() {
        assert_eq!(label(&Command::NewParagraph), "command: new paragraph");
        assert_eq!(label(&Command::SwitchLanguage(Some("fr".into()))), "command: switch to french");
        assert_eq!(label(&Command::SwitchLanguage(None)), "command: switch to auto");
        assert_eq!(label(&Command::StopListening), "command: stop listening");
    }

    #[test]
    fn capitalizes_first_alphabetic_character() {
        assert_eq!(capitalize_first(""), "");
        assert_eq!(capitalize_first("   "), "   ");
        assert_eq!(capitalize_first("hello world"), "Hello world");
        assert_eq!(capitalize_first("  hello world"), "  Hello world");
        assert_eq!(capitalize_first("\"hello world\""), "\"Hello world\"");
        assert_eq!(capitalize_first("  'single quoted'"), "  'Single quoted'");
        assert_eq!(capitalize_first("123 abc"), "123 Abc");
        assert_eq!(capitalize_first("123!?"), "123!?");
        assert_eq!(capitalize_first("Already capitalized"), "Already capitalized");
        assert_eq!(capitalize_first("école"), "École");
    }
}
