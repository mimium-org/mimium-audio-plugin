use mimium_lang::utils::error::ReportableError;
use mimium_lang::utils::metadata::Location;
use serde::Serialize;

/// The names of brackets in the messages of the parser.
const BRACKETS: [(&str, &str); 6] = [
    ("ParenBegin", "\"(\""),
    ("ParenEnd", "\")\""),
    ("BlockBegin", "\"{\""),
    ("BlockEnd", "\"}\""),
    ("ArrayBegin", "\"[\""),
    ("ArrayEnd", "\"]\""),
];

const NOT_DEFINED: &str = " is not defined";
const END_OF_INPUT: &str = "Unexpected end of input";

/// Why the code does not compile, and which parts of it the editor marks.
pub struct CompileError {
    pub message: String,
    pub markers: Vec<Marker>,
}

impl From<String> for CompileError {
    fn from(message: String) -> Self {
        Self { message, markers: Vec::new() }
    }
}

/// An error at a place in the code of the editor. Lines and columns count from 1, and columns in UTF-16 as in Monaco.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Marker {
    message: String,
    start_line: usize,
    start_column: usize,
    end_line: usize,
    end_column: usize,
}

/// Every error with its reason, and where it is in `source` or in the library file that has it.
pub fn describe(source: &str, errors: &[Box<dyn ReportableError>]) -> CompileError {
    let mut descriptions = Vec::new();
    let mut markers = Vec::new();
    for error in errors {
        let description = describe_one(source, &error.get_message(), &error.get_labels());
        if !descriptions.contains(&description) {
            descriptions.push(description);
        }
        for marker in markers_of(source, &error.get_message(), &error.get_labels()) {
            if !markers.contains(&marker) {
                markers.push(marker);
            }
        }
    }
    CompileError { message: descriptions.join("\n\n"), markers }
}

/// Only for the places in `source`: the editor does not show library files.
fn markers_of(source: &str, message: &str, labels: &[(Location, String)]) -> Vec<Marker> {
    labels
        .iter()
        .filter(|(location, label)| location.path.as_os_str().is_empty() && names_match(source, location, label))
        .filter_map(|(location, label)| {
            let (start, end) = if !is_unknown(location) {
                (location.span.start, location.span.end)
            } else if message.contains(END_OF_INPUT) {
                last_character(source)?
            } else {
                return None;
            };
            let (start_line, start_column) = editor_position(source, start)?;
            let (end_line, end_column) = editor_position(source, end.max(start)).unwrap_or((start_line, start_column));
            // An undefined name is already in the message.
            let text = if label == message || label.ends_with(NOT_DEFINED) {
                message.to_string()
            } else {
                format!("{message}: {label}")
            };
            Some(Marker { message: show_brackets(text), start_line, start_column, end_line, end_column })
        })
        .collect()
}

fn last_character(source: &str) -> Option<(usize, usize)> {
    let end = source.trim_end().len();
    let last = source[..end].chars().next_back()?;
    Some((end - last.len_utf8(), end))
}

fn editor_position(text: &str, offset: usize) -> Option<(usize, usize)> {
    let before = text.get(..offset)?;
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or_default().encode_utf16().count() + 1;
    Some((line, column))
}

fn show_brackets(text: String) -> String {
    BRACKETS.iter().fold(text, |text, (name, bracket)| text.replace(name, bracket))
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
    show_brackets(lines.join("\n"))
}

/// mimium marks the first one or two bytes when it does not know the place, or when it is the end of the file.
fn is_unknown(location: &Location) -> bool {
    location.span.start == 0 && location.span.end <= 2
}

fn place(source: &str, location: &Location) -> Option<String> {
    if is_unknown(location) {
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
    let Some(name) = label.strip_suffix(NOT_DEFINED) else {
        return true;
    };
    !location.path.as_os_str().is_empty()
        // mimium puts `$` for the `::` between modules.
        || source.get(location.span.start..).is_some_and(|text| text.starts_with(&name.replace('$', "::")))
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

    fn marker(message: &str, start: (usize, usize), end: (usize, usize)) -> Marker {
        Marker {
            message: message.to_string(),
            start_line: start.0,
            start_column: start.1,
            end_line: end.0,
            end_column: end.1,
        }
    }

    #[test]
    fn marks_the_error_with_the_columns_of_the_editor() {
        let source = "// 日本語\nlet s = \"😀\" + gian\n";
        let start = source.find("gian").unwrap();
        let message = "Variable \"gian\" not found in this scope";
        let labels = [(at(start, start + 4), "gian is not defined".to_string())];
        // The emoji has two UTF-16 units.
        assert_eq!(markers_of(source, message, &labels), [marker(message, (2, 16), (2, 20))]);
    }

    #[test]
    fn marks_the_last_character_when_the_code_ends_too_early() {
        let message = "Parse error: Unexpected end of input, expected BlockEnd";
        assert_eq!(
            markers_of("fn dsp() {\n  (0.0, 0.0)\n", message, &[(at(0, 0), message.to_string())]),
            [marker("Parse error: Unexpected end of input, expected \"}\"", (2, 12), (2, 13))]
        );
        assert_eq!(markers_of("", message, &[(at(0, 0), message.to_string())]), []);
    }

    #[test]
    fn marks_nothing_for_library_files_and_unknown_places() {
        let source = "use mine::wrong\nfn dsp() {}\n";
        let in_file = Location::new(4..8, "/lib/mine.mmm".into());
        assert_eq!(markers_of(source, "Type mismatch", &[(in_file, "expected type: number".to_string())]), []);
        assert_eq!(markers_of(source, "Type mismatch", &[(at(0, 1), "expected type: number".to_string())]), []);
        assert_eq!(markers_of(source, "Not found", &[(at(19, 26), "nowhere is not defined".to_string())]), []);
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
