// The root page, and the summary `-h` prints, cut from a command's full page.

pub(crate) const ROOT_HELP: &str = r####"ob works with OpenBindings interface documents (OBIs): read and check them,
compare them with shared contracts, pull operations in from their sources,
and call the operations they describe.

Usage: ob <command> [options]

Start here:
  ob init tasks.obi.json --name "Task Manager"
                                            start a document (ob fetch gets
                                            a published one)
  ob source add tasks.obi.json httpApi      add a source, such as an OpenAPI
                                            description (the built-in kind
                                            is a preview)
  ob source pull tasks.obi.json             pull its operations in
  ob operation add tasks.obi.json archiveTask
                                            add an operation by hand
  ob schema add tasks.obi.json TaskId '{"type":"string"}'
                                            name a reusable schema
  ob dependency add tasks.obi.json notifier --operation notifications.send
                                            declare an operation the
                                            software calls
  ob show tasks.obi.json                    see what a document describes
  ob validate tasks.obi.json                check that it conforms
  ob invoke tasks.obi.json createTask --input '{"title":"Plan the release"}'
                                            call one of its operations

Edit a document in any editor; ob validate checks the result, and
ob patch changes one from a script.

Documents:
  init          Create a new document
  show          Show what a document describes
  validate      Check a document, values, or examples
  diff          Show what changed between two documents
  compat        Check a document against a shared contract
  merge         Bring operations in from another document
  patch         Apply a JSON Patch
  fmt           Format documents

Parts of a document:
  operation     Read, add, rename, and remove operations
  binding       Read bindings, and add one by hand
  dependency    Read and add dependencies
  schema        Read, add, rename, remove, and bundle schemas

Sources:
  source        Add sources and pull what they offer

Using a service:
  fetch         Download a service's OBI
  invoke        Call an operation
  context       Store what calls need beyond their input

This installation:
  kind          See which kinds this ob supports
  delegate      Let other tools do jobs for ob
  describe      Describe this ob: what it is and what it supports

Shell:
  completion    Print a shell completion script

Help topics:
  obi           What an OBI contains, and which command does what
  documents     Paths, standard input, and URLs
  exit-codes    What each exit status means
  output        Text and JSON output

Options:
  -h, --help       Print help (see a summary with '-h')
  -V, --version    Print this ob's version

Run 'ob <command> -h' for a summary, and 'ob help <command>' or
'ob <command> --help' for the full help."####;

/// The help row of a full page, and the one its summary prints instead
/// (spine, section 3; choice 42).
const FULL_ROW: &str = "Print help (see a summary with '-h')";
const SHORT_ROW: &str = "Print help (see more with '--help')";

/// The sections a summary keeps, in the order the page gives them.
const KEPT: [&str; 4] = ["Commands:", "Options:", "Examples:", "Exit status:"];

/// What `-h` prints: the summary cut mechanically from the full page,
/// so there is one text to maintain (choice 42). It keeps the title, the
/// usage, the first paragraph, a group's commands, the options, examples
/// and exit statuses, and a group's closing pointer; never the arguments
/// or the later paragraphs, which only `--help` prints.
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

/// What `ob -h` prints: the root page, whose help row points to `--help`.
pub(crate) fn root_summary() -> String {
    ROOT_HELP.replace(FULL_ROW, SHORT_ROW) + "\n"
}
