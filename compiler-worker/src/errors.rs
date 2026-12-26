use mimium_lang::utils::error::ReportableError;
use mimium_lang::utils::metadata::Location;

/// The names of brackets in the messages of the parser.
const BRACKETS: [(&str, &str); 6] = [
    ("ParenBegin", "\"(\""),
    ("ParenEnd", "\")\""),
    ("BlockBegin", "\"{\""),
    ("BlockEnd", "\"}\""),
    ("ArrayBegin", "\"[\""),
    ("ArrayEnd", "\"]\""),
];

/// Every error with its reason, and where it is in `source` or in the library file that has it.
pub fn describe(source: &str, errors: &[Box<dyn ReportableError>]) -> String {
    let mut descriptions = Vec::new();
    for error in errors {
        let description = describe_one(source, &error.get_message(), &error.get_labels());
        if !descriptions.contains(&description) {
            descriptions.push(description);
        }
    }
    descriptions.join("\n\n")
}

fn describe_one(source: &str, message: &str, labels: &[(Location, String)]) -> String {
    let mut lines = Vec::new();
    // The parser repeats the message as the label.
    if labels.iter().all(|(_, label)| label != message) {
        lines.push(message.to_string());
    }
    for (location, label) in labels {
        let indent = if lines.is_empty() { "" } else { "  " };
        let line = match place(source, location).filter(|_| names_match(source, location, label)) {
            Some(place) => format!("{indent}{place}: {label}"),
            None => format!("{indent}{label}"),
        };
        lines.push(line);
    }
    BRACKETS.iter().fold(lines.join("\n"), |text, (name, bracket)| text.replace(name, bracket))
}

fn place(source: &str, location: &Location) -> Option<String> {
    // mimium marks the first one or two bytes when it does not know the place, or when it is the end of the file.
    if location.span.start == 0 && location.span.end <= 2 {
        return None;
    }
    if location.path.as_os_str().is_empty() {
        return line_and_column(source, location.span.start);
    }
    let name = location.path.file_name().unwrap_or(location.path.as_os_str()).to_string_lossy();
    let text = std::fs::read_to_string(&location.path).ok()?;
    line_and_column(&text, location.span.start).map(|place| format!("{name}, {place}"))
}

/// mimium gives errors in library files without the path. An undefined name that is not at the place in `source` is one
/// of those.
fn names_match(source: &str, location: &Location, label: &str) -> bool {
    let Some(name) = label.strip_suffix(" is not defined") else {
        return true;
    };
    !location.path.as_os_str().is_empty()
        || source.get(location.span.start..).is_some_and(|text| text.starts_with(name))
}

/// Spans count bytes, and the editor characters.
fn line_and_column(text: &str, offset: usize) -> Option<String> {
    let before = text.get(..offset)?;
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or_default().chars().count() + 1;
    Some(format!("Line {line}, column {column}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: usize, end: usize) -> Location {
        Location::new(start..end, Default::default())
    }

    #[test]
    fn has_the_reason_and_the_place() {
        let source = "// 日本語\nfn dsp() {\n  gian\n}\n";
        let start = source.find("gian").unwrap();
        let labels = [(at(start, start + 4), "gian is not defined".to_string())];
        assert_eq!(
            describe_one(source, "Variable \"gian\" not found in this scope", &labels),
            "Variable \"gian\" not found in this scope\n  Line 3, column 3: gian is not defined"
        );
    }

    #[test]
    fn says_a_repeated_message_once_and_shows_brackets() {
        let message = "Parse error: Expected ParenEnd, found BlockBegin";
        assert_eq!(
            describe_one("fn dsp( {", message, &[(at(8, 9), message.to_string())]),
            "Line 1, column 9: Parse error: Expected \")\", found \"{\""
        );
    }

    #[test]
    fn leaves_out_the_place_of_a_name_in_a_library_file() {
        let labels = [(at(19, 26), "nowhere is not defined".to_string())];
        assert_eq!(
            describe_one("use mine::wrong\nfn dsp() {}\n", "Variable \"nowhere\" not found in this scope", &labels),
            "Variable \"nowhere\" not found in this scope\n  nowhere is not defined"
        );
    }

    #[test]
    fn leaves_out_a_place_that_mimium_does_not_know() {
        let labels = [(at(0, 1), "expected type: number".to_string())];
        assert_eq!(describe_one("fn dsp() {}", "Type mismatch", &labels), "Type mismatch\n  expected type: number");
        // Outside of the text, or inside of a character.
        assert_eq!(line_and_column("ab", 9), None);
        assert_eq!(line_and_column("日", 1), None);
    }
}
