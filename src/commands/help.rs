// The root page, and the summary `-h` prints, cut from a command's full page.

pub(crate) const ROOT_HELP: &str = r####"ob works with OpenBindings interface documents (OBIs): check them,
compare them with shared contracts, pull operations in from their
sources, and call the operations they describe.

Usage: ob <command> [options]
       ob <file, address or shortcut> [<operation>] [options]

Start here:
  ob init tasks.obi.json --name "Task Manager"
                                            start a document
  ob source add tasks.obi.json httpApi \
      --from openapi.yaml                   add an OpenAPI description
  ob source pull tasks.obi.json             pull its operations in
  ob show tasks.obi.json                    see what a document describes
  ob validate tasks.obi.json                check that it conforms
  ob invoke tasks.obi.json getTask \
      --input '{"id":"t_1"}'                get a task by its ID

Write and change a document in any editor; ob validate checks the result
('ob help obi' shows how).

Documents:
  init          Create a new document
  get           Save a published document to a file
  show          Show what a document describes
  validate      Check a document, values, or examples
  compat        Check a document against a shared contract
  merge         Bring operations in from another document
  bundle        Embed the external schemas the document references
  fmt           Format documents
  describe      Print an interface for the commands of ob or of a local file

Sources:
  source        Add sources and pull what they offer

Using a service:
  invoke        Call an operation
  context       Store what calls need beyond their input
  list          List the interfaces in this folder, and your shortcuts
  shortcut      Give a file or an address a word of your own

This installation:
  kind          See which kinds this ob supports, or describe one
  delegate      Let other tools do jobs for ob
  runtime       Register interfaces by name (preview)

Shell:
  completion    Print a shell completion script

Help topics:
  obi              Document parts and how to edit them
  documents        Paths, standard input, and URLs
  commands         A file, an address or a shortcut as the first word
  exit-codes       What each exit status means
  output           Text and JSON output
  interfaces       The specification and interfaces ob follows
  native           Native references and resource files
  validation       Findings, value checks and validation reports
  compatibility    How ob matches operations and compares their schemas
  merging          Conflicts, references and reports when copying operations
  bundling         Fetching and embedding external schemas
  formatting       Document layout and canonical JSON
  adding-sources   Source descriptions, replacement and stored context
  pulling-sources  Pull reports, proposals and checks
  invoking         Binding choice, value delivery, deadlines and errors
  openapi          OpenAPI credentials, servers, redirects, limits and statuses
  programs         Calls that run a command-line tool here, and when ob asks
  sign-ins         Why ob asks before it sends a stored sign-in
  kind-support     Kind descriptions and the provider chosen for each job
  delegation       Registration, jobs and provider selection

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

/// `command` and the commands below it, each argument described by its row
/// in the command's page: what a completion script says of it, so there is
/// one text to maintain. An argument the page has no row for keeps its own.
pub(crate) fn described(command: clap::Command) -> clap::Command {
    let page = command.clone().render_long_help().to_string();
    let rows = rows(&page);
    command
        .mut_args(|arg| {
            let name = match arg.get_long() {
                Some(long) => format!("--{long}"),
                None => format!("<{}>", arg.get_id()),
            };
            match rows.iter().find(|(named, _)| *named == name) {
                Some((_, text)) => arg.help(text.clone()),
                None => arg,
            }
        })
        .mut_subcommands(described)
}

/// Each row of a page's arguments and options: the argument (`<obi>`) or the
/// option (`--format`) it describes, and its text, on one line.
pub(super) fn rows(page: &str) -> Vec<(&str, String)> {
    let lines: Vec<&str> = page.lines().collect();
    let mut rows: Vec<(&str, String)> = Vec::new();
    for heading in ["Arguments:", "Options:"] {
        let Some(at) = lines.iter().position(|line| *line == heading) else {
            continue;
        };
        for line in &lines[at + 1..at + 1 + section_length(&lines[at + 1..])] {
            let text = line.trim_start();
            // A row starts at the second column, or past a short form's
            // place; a line further in continues the row above it.
            if line.len() - text.len() <= 6 && text.starts_with(['-', '<']) {
                let (named, text) = text.split_once("  ").unwrap_or((text, ""));
                let from = named.find("--").unwrap_or(0);
                let rest = &named[from..];
                let end = if from == 0 && rest.starts_with('<') {
                    rest.find('>').map_or(rest.len(), |end| end + 1)
                } else {
                    rest.find([' ', '=', '[']).unwrap_or(rest.len())
                };
                rows.push((&rest[..end], text.trim().to_owned()));
            } else if let Some((_, row)) = rows.last_mut()
                && !text.is_empty()
            {
                row.push(' ');
                row.push_str(text);
            }
        }
    }
    rows
}
