// The root page, and the summary `-h` prints, cut from a command's full page.

pub(crate) const ROOT_HELP: &str = r####"ob works with OpenBindings interface documents (OBIs): check them,
compare them with shared contracts, pull operations in from their
sources, and call the operations they describe.

Usage: ob <command> [options]

Start here:
  ob init tasks.obi.json --name "Task Manager"
                                            start a document
  ob source add tasks.obi.json httpApi      add a source (the built-in OpenAPI
                                            kind is a preview)
  ob source pull tasks.obi.json             pull its operations in
  ob show tasks.obi.json                    see what a document describes
  ob validate tasks.obi.json                check that it conforms
  ob invoke tasks.obi.json createTask --input '{"title":"Plan the release"}'
                                            call one of its operations

Write and change a document in any editor; ob validate checks the result
('ob help obi' shows how).

Documents:
  init          Create a new document
  show          Show what a document describes
  validate      Check a document, values, or examples
  compat        Check a document against a shared contract
  merge         Bring operations in from another document
  bundle        Embed the external schemas the document references
  fmt           Format documents

Sources:
  source        Add sources and pull what they offer

Using a service:
  invoke        Call an operation
  context       Store what calls need beyond their input

This installation:
  kind          See which kinds this ob supports, or describe one
  delegate      Let other tools do jobs for ob

Shell:
  completion    Print a shell completion script

Help topics:
  obi           What an OBI contains, which command does what, and how
                to write one by hand
  documents     Paths, standard input, and URLs
  exit-codes    What each exit status means
  output        Text and JSON output
  interfaces    The specification and interfaces ob follows

Options:
  -h, --help       Print help (see a summary with '-h')
  -V, --version    Print this ob's version, and the OpenBindings release
                   and revision it applies

Run 'ob <command> -h' for a summary, and 'ob help <command>' or
'ob <command> --help' for the full help."####;

/// The help row of a full page, and the one its summary prints instead
/// (spine, section 3; choice 42).
const FULL_ROW: &str = "Print help (see a summary with '-h')";
const SHORT_ROW: &str = "Print help (see more with '--help')";

/// The sections a summary keeps, in the order the page gives them.
const KEPT: [&str; 4] = ["Commands:", "Arguments:", "Options:", "Examples:"];

/// The last line of a page's exit table, all a summary keeps of it
/// (choice 76).
const EXIT_POINTER: &str = "  See 'ob help exit-codes'.";

/// What `-h` prints: the summary cut mechanically from the full page,
/// so there is one text to maintain (choices 42 and 76). It keeps the
/// title, the usage, the first paragraph, a group's commands, the
/// arguments, options and examples, the pointer to ob help exit-codes that
/// ends a page's exit table, and a group's closing pointer; never the exit
/// table or the later paragraphs, which only `--help` prints.
pub(crate) fn summary(page: &str) -> String {
    let lines: Vec<&str> = page.trim_end().lines().collect();
    let mut at = 0;
    let mut blocks = Vec::new();
    // The title, the usage and the first paragraph.
    for _ in 0..3 {
        let end = at + lines[at..].iter().take_while(|l| !l.is_empty()).count();
        blocks.push(lines[at..end].join("\n"));
        at = end + lines[end..].iter().take_while(|l| l.is_empty()).count();
    }
    while at < lines.len() {
        let line = lines[at];
        let end = at + 1 + section_length(&lines[at + 1..]);
        if KEPT.contains(&line) {
            let body = lines[at..end].join("\n");
            blocks.push(body.trim_end().replace(FULL_ROW, SHORT_ROW));
        } else if lines[at..end].contains(&EXIT_POINTER) {
            blocks.push(EXIT_POINTER.to_owned());
        } else if line.starts_with("Run '") {
            blocks.push(line.to_owned());
        }
        at = end;
    }
    blocks.join("\n\n") + "\n"
}

/// The lines that belong to a heading: indented or blank, up to the next
/// line that starts in the first column.
fn section_length(lines: &[&str]) -> usize {
    lines
        .iter()
        .take_while(|l| l.is_empty() || l.starts_with(' '))
        .count()
}

/// What `ob -h` prints: the root page cut as `summary` cuts a group's page
/// (choice 42). The root has no title line and lists its commands under
/// group headings, with the help topics, so the cut keeps the first
/// paragraph, the usage, each section that is a table of names, the
/// options and the closing pointer; the Start here examples and the later
/// paragraph print only with `--help`.
pub(crate) fn root_summary() -> String {
    let lines: Vec<&str> = ROOT_HELP.lines().collect();
    let mut at = 0;
    let mut blocks = Vec::new();
    for _ in 0..2 {
        let end = at + lines[at..].iter().take_while(|l| !l.is_empty()).count();
        blocks.push(lines[at..end].join("\n"));
        at = end + lines[end..].iter().take_while(|l| l.is_empty()).count();
    }
    // A name, at least two spaces, then what it is; a row indented further
    // continues the text of the row above it.
    let named = |row: &&str| {
        row.starts_with("   ")
            || row
                .strip_prefix("  ")
                .and_then(|rest| rest.split_once("  "))
                .is_some_and(|(name, _)| !name.contains(' '))
    };
    while at < lines.len() {
        let line = lines[at];
        let end = at + 1 + section_length(&lines[at + 1..]);
        let rows = &lines[at + 1..end];
        if KEPT.contains(&line)
            || line.ends_with(':') && rows.iter().filter(|r| !r.is_empty()).all(named)
        {
            let body = lines[at..end].join("\n");
            blocks.push(body.trim_end().replace(FULL_ROW, SHORT_ROW));
        } else if line.starts_with("Run '") {
            let last = at + lines[at..].iter().take_while(|l| !l.is_empty()).count();
            blocks.push(lines[at..last].join("\n"));
            at = last;
            continue;
        }
        at = end;
    }
    blocks.join("\n\n") + "\n"
}
