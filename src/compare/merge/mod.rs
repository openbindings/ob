//! Plan against immutable snapshots, then verify references and conformance
//! on the exact candidate bytes before a single atomic replacement.
mod edit;
mod references;

use super::{
    profile::{self, Issue, Location, NotCompared, Role, Roles, Row, Side, Verdict},
    *,
};
use crate::{
    install::review,
    json::{Json, Members},
    output::{self, Tense},
    service::carry,
};
use openbindings::{Binding, JsonRef, JsonValue, Source};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
};

/// Why a kept operation brings no binding: a slot only <obi> states, so the
/// comparison established nothing for it (choice 76).
const NOT_COMPARED: &str = "a slot not compared";

/// Why an operation --ours kept in a conflict brings no binding.
const KEPT: &str = "kept in a conflict";

#[derive(Default)]
struct Edits {
    maps: BTreeMap<&'static str, BTreeMap<String, JsonValue>>,
    added: Vec<String>,
    replaced: Vec<String>,
    aliases: Vec<String>,
    skipped: Vec<String>,
    /// The bindings of <from> not brought, each by its path, and why.
    bindings_skipped: Vec<(String, &'static str)>,
    /// The entries of <obi> --ours kept in a conflict, by path (choice 77).
    kept: Vec<String>,
    /// The identifiers --theirs adds to each operation the merge leaves as
    /// it is, by the operation's entry path (choice 77).
    identifiers: Vec<(String, Vec<String>)>,
    /// Each replaced operation's sentence, by the operation's entry path.
    messages: Vec<(String, Replaced)>,
    /// The guard's, for the examples the merge makes fail, then the others.
    warnings: Vec<Warning>,
    /// Whether a binding was left out that --theirs, which takes the incoming
    /// schemas, could bring, and one that it would not.
    left_by_schemas: bool,
    left_to_editor: bool,
    hints: Vec<&'static str>,
    conflicts: Vec<Conflict>,
    /// The fields of a replaced entry that its replacement does not have,
    /// by entry path, for the summary (the newcomer user test).
    dropped: BTreeMap<String, Vec<String>>,
    // Incoming operation key to its installed key, only where its schemas
    // were taken. Kept/skipped operations do not introduce references.
    copied: BTreeMap<String, String>,
    retained_with_bindings: Vec<(Operation, String)>,
    selected: BTreeSet<String>,
    /// The operations of <obi> that reach each schema or operation the merge
    /// replaces, by the replaced entry's path.
    reach: BTreeMap<String, Vec<String>>,
    /// The bindings the result holds as <from> has them for an incoming
    /// operation, brought in or already identical: <from> vouches for them.
    from_bindings: BTreeSet<String>,
    /// The operations of <from> that --operation names. None for all.
    named: BTreeSet<String>,
    /// Take or refuse each incoming source only once, even for many bindings.
    settled_sources: BTreeSet<String>,
    /// What comparing each incoming source with <obi>'s found, by its key. Its data
    /// can be large, and many bindings can use it.
    sources: BTreeMap<String, Compared>,
    /// The operation of <from> that identified each one skipped as already
    /// compatible, by the skipped operation's key.
    matched: BTreeMap<String, String>,
    /// Each operation whose schemas --theirs changed through a schema it
    /// replaced and that still differs from <from>'s, with the slots it
    /// differs in (choice 79).
    differs: Vec<(String, Vec<&'static str>)>,
    /// What comparing each operation --theirs replaces with <from>'s found,
    /// by the operation's key, for a conflict over it.
    compared: BTreeMap<String, (Vec<Issue>, Vec<NotCompared>)>,
}
impl Edits {
    /// Record an entry's new value; whether that changes the entry.
    fn set(
        &mut self,
        map: &'static str,
        key: &str,
        v: JsonValue,
        previous: Option<JsonRef<'_>>,
    ) -> bool {
        if previous.is_some_and(|p| p.to_owned().semantic_eq(&v) == Some(true)) {
            return false;
        }
        let dropped: Vec<String> = match (previous.and_then(|p| p.members()), map) {
            (Some(members), "operations" | "sources" | "bindings") => members
                .filter_map(|m| m.name.as_str())
                .filter(|name| v.view().get(name).is_none())
                .map(Cow::into_owned)
                .collect(),
            _ => Vec::new(),
        };
        if self
            .maps
            .entry(map)
            .or_default()
            .insert(key.into(), v)
            .is_none()
        {
            if previous.is_some() {
                self.replaced.push(entry(map, key));
                if !dropped.is_empty() {
                    self.dropped.insert(entry(map, key), dropped);
                }
            } else {
                self.added.push(entry(map, key));
            }
        }
        true
    }
    /// Record an entry of <obi> that --ours kept in a conflict, once.
    fn keep(&mut self, map: &str, key: &str) {
        let path = entry(map, key);
        if !self.kept.contains(&path) {
            self.kept.push(path);
        }
    }
    /// Record the identifiers `local`, an operation the merge leaves as it
    /// is, gains from `incoming` under --theirs: those of <from>'s operation
    /// it has neither as its key nor among its aliases (choice 77).
    fn gain(&mut self, incoming: &Operation, local: &Operation) {
        let path = entry("operations", local.key());
        let at = self.identifiers.iter().position(|(p, _)| *p == path);
        let known = at.map_or(&[][..], |at| &self.identifiers[at].1);
        let gained: Vec<String> = gained(incoming, local)
            .into_iter()
            .filter(|name| !known.contains(name))
            .collect();
        if gained.is_empty() {
            return;
        }
        let held = local.aliases().into_iter().flatten().count() + known.len();
        for index in held..held + gained.len() {
            self.aliases.push(format!("{path}/aliases/{index}"));
        }
        match at {
            Some(at) => self.identifiers[at].1.extend(gained),
            None => self.identifiers.push((path, gained)),
        }
    }
    /// Puts each list in the order of the document it locates (STYLE S12),
    /// for the summary and the report: the entries the merge added,
    /// replaced, kept, gave aliases or skipped, as the result holds them
    /// (the entries it adds in <from>'s order), and the bindings it did not
    /// bring, as <from> holds them.
    fn in_document_order(&mut self, result: &Document, from: &Document) {
        let place = |doc: &Document, pointer: &str| {
            let pointer = pointer.parse::<openbindings::Pointer>().ok()?;
            doc.value().locate(&pointer).map(|at| at.byte_offset)
        };
        for list in [
            &mut self.added,
            &mut self.replaced,
            &mut self.kept,
            &mut self.aliases,
        ] {
            list.sort_by_cached_key(|pointer| place(result, pointer));
        }
        self.identifiers
            .sort_by_cached_key(|(pointer, _)| place(result, pointer));
        self.skipped
            .sort_by_cached_key(|key| place(result, &entry("operations", key)));
        self.messages
            .sort_by_cached_key(|(pointer, _)| place(result, pointer));
        self.differs
            .sort_by_cached_key(|(key, _)| place(result, &entry("operations", key)));
        self.bindings_skipped
            .sort_by_cached_key(|(pointer, _)| place(from, pointer));
    }
    /// Whether a call of <obi> can be another one now.
    fn changes_calls(&self) -> bool {
        let of_calls = |path: &String| {
            ["/sources/", "/bindings/"]
                .iter()
                .any(|it| path.starts_with(it))
        };
        self.replaced.iter().any(of_calls)
    }
    fn conflict(&mut self, conflict: Conflict) {
        // Escaped display text can coincide for distinct document keys.
        if !self.conflicts.iter().any(|c| {
            c.map == conflict.map && c.key == conflict.key && c.message == conflict.message
        }) {
            self.conflicts.push(conflict);
        }
    }
}
/// The conflicts a merge is refused for, as text and as JSON, so the two
/// cannot differ (section 5, choice 77).
struct Conflicts(Vec<Conflict>);
impl Conflicts {
    /// Every conflict, reported once (STYLE S2: one error line per run): one
    /// conflict as its own error, several under one summary line, each with
    /// its detail lines, then each distinct hint once, those of a conflict
    /// that either side refuses first (STYLE S6).
    fn refusal(&self, merge: &Merge<'_>, ways: &Ways, shows: bool) -> Error {
        let mut message = match self.0.as_slice() {
            [one] => format!("{}; nothing was written", one.message),
            many => format!(
                "{} conflicts between {} and {}, so nothing was written",
                many.len(),
                text::visible(&merge.ours.name),
                text::visible(&merge.from.name)
            ),
        };
        let indent = if self.0.len() == 1 { "" } else { "  " };
        for conflict in &self.0 {
            if self.0.len() > 1 {
                message.push_str(&format!("\n  {}", conflict.message));
            }
            for detail in &conflict.details {
                message.push_str(&format!("\n{indent}  {detail}"));
            }
        }
        if let Some(result) = ways.result.as_ref().filter(|_| shows) {
            let with = format!("with --theirs{}", attach_options(&ways.attach));
            for line in merge.review(result, &ways.named, &with) {
                message.push_str(&format!("\n{line}"));
            }
        }
        let (first, then): (Vec<_>, Vec<_>) = self.0.iter().partition(|c| c.reason.either_side());
        let found = || first.iter().chain(&then).flat_map(|c| &c.hints);
        let sides = found().any(|hint| matches!(hint, Hint::Sides));
        let mut hints: Vec<String> = Vec::new();
        for hint in found().filter_map(|hint| hint.line(merge, ways, sides)) {
            if !hints.contains(&hint) {
                hints.push(hint);
            }
        }
        for hint in hints {
            message.push_str(&format!("\nhint: {hint}"));
        }
        refused(message)
    }
    /// The report -F json prints beside the refusal.
    fn report(&self, ours: &Side, from: &Side) -> Members {
        vec![
            ("document", Json::string(&ours.name)),
            ("from", Json::string(&from.name)),
            ("applied", Json::Bool(false)),
            (
                "conflicts",
                Json::Array(self.0.iter().map(Conflict::json).collect()),
            ),
        ]
    }
}
/// An incoming source beside the one of <obi> with its key, if there is one.
#[derive(Clone, Default)]
struct Compared {
    /// It has another kind or other data, so that a binding may call something else.
    is_other: bool,
    /// All its calls go to the servers or the program that they went to.
    keeps_recipients: bool,
    /// Whether --theirs can take it. One that leads elsewhere and that no binding of
    /// <obi> uses is another source with the same key, and not a newer version.
    can_be_taken: bool,
    /// The operations of <obi> that would use it and that the merge leaves as they
    /// are, where that can be more than a call of a newer version of one service.
    outside: Vec<String>,
}
const NOT_CHOSEN: &str = "not chosen with --attach";
/// Why a merge cannot be written as asked.
#[derive(Clone, Copy)]
enum Reason {
    /// The two documents hold the entry differently: --ours or --theirs is a
    /// side to choose.
    Differs,
    /// A reference or a binding of <from> would be read against another
    /// entry than in <from>. Neither side settles that, but --ours leaves a
    /// binding out that only --attach brings.
    Rebinds,
    /// Bringing in a schema would change operations outside the merge.
    UsedOutside,
    /// An operation of one document identifies several of the other.
    Several,
}
impl Reason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Differs => "differs",
            Self::Rebinds => "rebinds",
            Self::UsedOutside => "used-outside",
            Self::Several => "several",
        }
    }
    /// Whether it is no choice between two sides. Its hints go first.
    fn either_side(self) -> bool {
        matches!(self, Self::Rebinds | Self::Several)
    }
}
/// A hint of a conflict: a way past it, or one that depends on which side
/// the whole merge could take ([Ways]).
enum Hint {
    Fixed(String),
    /// Choose a side.
    Sides,
    /// The command that takes what <from> has, once a person has seen that.
    Theirs,
    /// Make room for a schema the two documents hold differently, or
    /// --theirs.
    Schema,
    /// Make room for a schema that operations outside the merge use, by the
    /// edit given, or bring them in.
    Outside(String),
    /// Give a source another key, by the edit given, or bring in the operations that
    /// use it too.
    Separate(String),
}
impl Hint {
    /// `sides` is whether another hint offers the sides: a command is hinted
    /// once, whatever asks for it.
    fn line(&self, merge: &Merge<'_>, ways: &Ways, sides: bool) -> Option<String> {
        let also = ways
            .also
            .iter()
            .map(|key| option("--operation", key))
            .collect::<Vec<_>>()
            .join(" ");
        let also = also + &attach_options(&ways.also_attach);
        let attach = attach_options(&ways.attach);
        Some(match self {
            Self::Fixed(hint) => hint.clone(),
            Self::Sides => return merge.sides_hint(ways),
            Self::Theirs if ways.theirs && !ways.attach.is_empty() => {
                format!("if you want that, {}", merge.command(ways))
            }
            Self::Theirs => return None,
            Self::Schema if ways.theirs && !sides => {
                format!("{}, or choose --theirs{attach}", references::RENAME)
            }
            Self::Schema if !also.is_empty() => format!(
                "{}, or choose --theirs and also name {also}",
                references::RENAME
            ),
            Self::Schema => references::RENAME.to_owned(),
            Self::Outside(first) if !also.is_empty() => format!("{first}, or also name {also}"),
            Self::Separate(first) if !also.is_empty() && merge.choice == Choice::Neither => {
                format!("{first}, or choose --theirs and also name {also}")
            }
            Self::Separate(first) if !also.is_empty() => format!("{first}, or also name {also}"),
            Self::Outside(first) | Self::Separate(first) => first.clone(),
        })
    }
}
/// The sides with which a refused merge would not be refused: a hint offers
/// no other (STYLE S6).
#[derive(Default)]
struct Ways {
    ours: bool,
    theirs: bool,
    /// The operations of <from> that would have to be named too for --theirs
    /// not to be refused; none where it is not, or would be all the same.
    also: Vec<String>,
    /// The bindings of <from> to name with --attach beside each side: those that
    /// were named and that the side brings, and those that --theirs needs. Then
    /// those that also naming the operations needs.
    ours_attach: Vec<String>,
    attach: Vec<String>,
    also_attach: Vec<String>,
    /// What --theirs gives, and the operations that --operation names.
    result: Option<ConformantDocument>,
    named: BTreeSet<String>,
}
/// One reason a merge cannot be written: the entry that conflicts, and why,
/// the lines that explain it, and the hints that resolve it.
struct Conflict {
    /// The entry's map, and its key there.
    map: &'static str,
    key: String,
    reason: Reason,
    message: String,
    details: Vec<String>,
    members: Vec<String>,
    /// The bindings of <from> that only --attach brings to the operation that
    /// conflicts, or the binding itself.
    attach: Vec<String>,
    hints: Vec<Hint>,
    /// The operations of <obi> outside the merge that use the entry.
    outside: Vec<String>,
    /// Where each document holds what conflicts, <from>'s first.
    places: Vec<Location>,
    /// For an operation, the comparison's issues and the slots it skipped,
    /// as compat reports them.
    issues: Vec<Issue>,
    not_compared: Vec<NotCompared>,
}
impl Conflict {
    fn new(map: &'static str, key: &str, reason: Reason, message: String) -> Self {
        Self {
            map,
            key: key.to_owned(),
            reason,
            message,
            details: Vec::new(),
            members: Vec::new(),
            attach: Vec::new(),
            hints: Vec::new(),
            outside: Vec::new(),
            places: Vec::new(),
            issues: Vec::new(),
            not_compared: Vec::new(),
        }
    }
    fn hint(mut self, hint: Hint) -> Self {
        self.hints.push(hint);
        self
    }
    /// Adds the places of `keys`, entries of the conflict's map in `side`.
    fn at<'a>(mut self, side: &Side, keys: impl IntoIterator<Item = &'a str>) -> Self {
        let map = self.map;
        self.places.extend(
            keys.into_iter()
                .filter_map(|key| Location::new(side, &entry(map, key))),
        );
        self
    }
    /// Adds what comparing the two operations of `row` found.
    fn compared(mut self, row: &Row) -> Self {
        self.issues.extend(row.issues.iter().cloned());
        self.not_compared.extend(row.not_compared.iter().cloned());
        self
    }
    fn json(&self) -> Json {
        let mut fields = vec![
            ("part", Json::string(noun(self.map))),
            ("key", Json::string(&self.key)),
            ("reason", Json::string(self.reason.as_str())),
            ("message", Json::string(&self.message)),
            ("locations", report::places(&self.places)),
        ];
        if !self.members.is_empty() {
            fields.push((
                "members",
                report::strings(self.members.iter().map(String::as_str)),
            ));
        }
        if !self.attach.is_empty() {
            let keys = self.attach.iter().map(String::as_str);
            fields.push(("attach", report::strings(keys)));
        }
        if self.map == "operations" {
            fields.push(("issues", report::issues(&self.issues)));
            fields.push(("notCompared", report::not_compared(&self.not_compared)));
        }
        Json::Object(fields)
    }
}
fn differing_members(old: JsonRef<'_>, new: JsonRef<'_>) -> Vec<String> {
    let keys: BTreeSet<_> = [old, new]
        .into_iter()
        .flat_map(|v| v.members().into_iter().flatten())
        .filter_map(|m| m.name.as_str())
        .collect();
    keys.into_iter()
        .filter(|k| match (old.get(k), new.get(k)) {
            (Some(a), Some(b)) => a.to_owned().semantic_eq(&b.to_owned()) != Some(true),
            _ => true,
        })
        .map(Cow::into_owned)
        .collect()
}
/// What an entry of `map` is called.
fn noun(map: &str) -> &'static str {
    match map {
        "operations" => "operation",
        "sources" => "source",
        "bindings" => "binding",
        _ => "schema",
    }
}
type Candidate = (Edits, Document, ConformantDocument);
#[derive(Clone, Copy, PartialEq)]
enum Choice {
    Ours,
    Theirs,
    Neither,
}
#[derive(Clone, Copy)]
struct Merge<'a> {
    from: &'a Side,
    ours: &'a Side,
    roles: &'a Roles,
    choice: Choice,
    bindings: bool,
    /// Exact incoming binding keys the author chose for existing operations.
    attach: &'a BTreeSet<String>,
}
pub(super) fn run(args: &ArgMatches, warnings: &Warnings) -> Result<Status> {
    let path = arg(args, "obi");
    if obi::read_only(path) {
        // A usage error ends with the syntax hint (STYLE S4).
        return Err(trouble(
            "the document to change must be a path or -\nhint: ob merge --help shows the syntax",
        ));
    }
    let mut reader = obi::Reader::new(warnings);
    let ours = Side::load(
        &mut reader,
        args,
        "obi",
        true,
        Operand {
            placeholder: "<obi>",
            consequence: "nothing can be merged into it",
        },
    )?;
    let from = Side::load(
        &mut reader,
        args,
        "from",
        true,
        Operand {
            placeholder: "<from>",
            consequence: "its operations cannot be merged",
        },
    )?;
    let keys = selected(args, &from)?;
    let mut attach = BTreeSet::new();
    for name in args.get_many::<String>("attach").into_iter().flatten() {
        let Some(binding) = from.doc.binding(name) else {
            return Err(trouble(format!(
                "no binding {} in {}",
                merge_key(name),
                text::visible(&from.name)
            )));
        };
        if !keys.is_empty() && !keys.contains(&*binding.operation_key()) {
            return Err(trouble(format!(
                "binding {} is outside the operations selected by --operation",
                merge_key(name)
            )));
        }
        attach.insert(name.clone());
    }
    let merge = Merge {
        from: &from,
        ours: &ours,
        // An operation <obi> neither realizes nor consumes is checked both
        // ways, compat's default (choice 5).
        roles: &Roles::new(&ours.doc, Role::Both),
        choice: if args.get_flag("ours") {
            Choice::Ours
        } else if args.get_flag("theirs") {
            Choice::Theirs
        } else {
            Choice::Neither
        },
        bindings: !args.get_flag("no-bindings"),
        attach: &attach,
    };
    let (mut edits, result, checked) = match merge.candidate(&keys)? {
        Ok(candidate) => candidate,
        // Refused for its conflicts, a merge still prints them with -F json
        // (section 5, choice 77).
        Err(conflicts) => {
            if arg(args, "format") == "json" {
                // A reader that went away leaves the refusal.
                let written = report::write(conflicts.report(&ours, &from), warnings);
                crate::output::unless_gone(written)?;
            }
            let ways = merge.ways(&keys, &conflicts);
            let shows = args.get_flag("dry-run") || merge.choice == Choice::Theirs;
            return Err(conflicts.refusal(&merge, &ways, shows));
        }
    };
    merge.unskip_changed(&mut edits, &checked);
    edits.in_document_order(&result, from.doc.document());
    if !edits.maps.is_empty() {
        // Every edit warns about an example it makes fail in one form.
        edits.warnings =
            crate::documents::Guard::merge().example_warnings(&ours.doc, &checked, &ours.name);
    }
    let tense = Tense::of(args.get_flag("dry-run"));
    merge.selection_warnings(&mut edits, &checked, tense);
    merge.unbound_warnings(&mut edits, &checked, tense);
    merge.graph_warnings(&mut edits, &checked, &keys, tense);
    if !edits.replaced.is_empty() {
        merge.drift_warnings(&mut edits, &checked);
        merge.consumer_warnings(&mut edits, &checked);
    }
    if let Some(about) = &from.asked_about {
        let [before, after] = [ours.doc.document(), &result].map(|doc| doc.value().view());
        let brought = crate::programs::brought(path, about, before, after, tense);
        edits.warnings.extend(brought);
    }
    edits.hints = merge.binding_hints(&keys, &edits);
    let review = match args.get_flag("dry-run") && edits.changes_calls() {
        true => merge.review(&checked, &keys, "after the merge"),
        false => vec![],
    };
    finish(args, &merge, &edits, (&result, &review), warnings)
}

impl Merge<'_> {
    /// The merge's edits and its result, or the conflicts it is refused for.
    fn candidate(
        &self,
        keys: &BTreeSet<String>,
    ) -> Result<std::result::Result<Candidate, Conflicts>> {
        let original = self.ours.doc.document();
        let same = original
            .value()
            .semantic_eq(self.from.doc.document().value())
            == Some(true);
        let mut affected = BTreeSet::new();
        loop {
            let mut edits = Edits {
                named: keys.clone(),
                ..Edits::default()
            };
            if !same {
                self.plan(&mut edits, keys, &affected)?;
            }
            if !edits.conflicts.is_empty() {
                return Ok(Err(Conflicts(edits.conflicts)));
            }
            let result = edit::document(original, self.from.doc.document(), &edits)?;
            if !edits.copied.is_empty() {
                let conflicts = references::check(self, &edits, &result)?;
                if !conflicts.is_empty() {
                    return Ok(Err(Conflicts(conflicts)));
                }
            }
            let checked = guard(&self.ours.argument, self.from, &result)?;
            // An edit to another operation or named schema can change a
            // kept operation's effective input or output through a reference.
            // Replan each affected binding group at most once.
            let previous = affected.len();
            affected.extend(self.changed_contracts(&edits, &checked));
            if affected.len() == previous {
                return Ok(Ok((edits, result, checked)));
            }
        }
    }
    /// The same merge with `choice` made, of the operations `keys` of <from>.
    fn under(
        &self,
        choice: Choice,
        keys: &BTreeSet<String>,
    ) -> Result<std::result::Result<Candidate, Conflicts>> {
        Merge { choice, ..*self }.candidate(keys)
    }
    /// The same, also naming each binding that nobody has chosen and that it
    /// would be refused for: their keys, and what the merge then gives.
    fn attaching(
        &self,
        choice: Choice,
        keys: &BTreeSet<String>,
    ) -> (
        Vec<String>,
        Result<std::result::Result<Candidate, Conflicts>>,
    ) {
        let found = self.under(choice, keys);
        let named: Vec<String> = match &found {
            Ok(Err(refused)) => refused.0.iter().flat_map(|c| &c.attach).cloned().collect(),
            _ => Vec::new(),
        };
        if named.is_empty() {
            return (named, found);
        }
        let attach: BTreeSet<String> = self.attach.iter().chain(&named).cloned().collect();
        let merge = Merge {
            choice,
            attach: &attach,
            ..*self
        };
        let found = merge.candidate(keys);
        (named, found)
    }
    /// What to choose, or also to name, for this merge, refused for
    /// `conflicts`, not to be refused, where one of their hints asks.
    fn ways(&self, keys: &BTreeSet<String>, conflicts: &Conflicts) -> Ways {
        let mut ways = Ways {
            named: keys.clone(),
            ..Ways::default()
        };
        let mut hints = conflicts.0.iter().flat_map(|c| &c.hints);
        if hints.all(|hint| matches!(hint, Hint::Fixed(_))) {
            return ways;
        }
        let mut theirs = Vec::new();
        let mut hints = conflicts.0.iter().flat_map(|c| &c.hints);
        let asks = match self.choice {
            Choice::Neither => {
                hints.any(|hint| matches!(hint, Hint::Sides | Hint::Schema | Hint::Theirs))
            }
            Choice::Theirs => hints.any(|hint| matches!(hint, Hint::Theirs)),
            Choice::Ours => false,
        };
        if asks {
            // Who gives the options of a hint in place of those before keeps what
            // was chosen with them.
            if self.choice == Choice::Neither
                && let Ok(Ok((edits, ..))) = self.under(Choice::Ours, keys)
            {
                let brought = |key: &&String| edits.from_bindings.contains(*key);
                ways.ours = true;
                ways.ours_attach = self.attach.iter().filter(brought).cloned().collect();
            }
            match self.attaching(Choice::Theirs, keys) {
                (needed, Ok(Ok((edits, _, result)))) => {
                    ways.theirs = true;
                    ways.result = edits.changes_calls().then_some(result);
                    ways.attach = self.attach.iter().cloned().chain(needed).collect();
                }
                (_, Ok(Err(conflicts))) => theirs = conflicts.0,
                (_, Err(_)) => {}
            }
        }
        // For a refused replacement we may be offering --theirs, while a
        // capture can also refuse the merge as asked.
        let (refused, choice) =
            if self.choice == Choice::Neither && conflicts.0.iter().all(|c| c.outside.is_empty()) {
                (&theirs, Choice::Theirs)
            } else {
                (&conflicts.0, self.choice)
            };
        let outside: Vec<&String> = refused.iter().flat_map(|c| &c.outside).collect();
        let also = references::also_named(self, &outside);
        if !keys.is_empty() && !also.is_empty() {
            let named = keys.iter().chain(&also).cloned().collect();
            if let (attach, Ok(Ok(_))) = self.attaching(choice, &named) {
                (ways.also, ways.also_attach) = (also, attach);
            }
        }
        ways
    }
    /// The ways on for the bindings a merge left out: --theirs takes what
    /// <from> states, so it is one only where the two state a slot
    /// differently, and where the same merge with it is not refused. Where
    /// <obi> alone states a slot, --theirs would drop the schema (choice 76).
    fn binding_hints(&self, keys: &BTreeSet<String>, e: &Edits) -> Vec<&'static str> {
        let theirs = e.left_by_schemas && matches!(self.under(Choice::Theirs, keys), Ok(Ok(_)));
        let mut hints = Vec::new();
        if theirs {
            hints.push(
                "take the incoming schemas with --theirs, or write the binding in your editor",
            );
        }
        if e.left_to_editor || e.left_by_schemas && !theirs {
            hints.push("write the binding in your editor");
        }
        hints
    }
    /// The merge's result as a comparison side, named as <obi> is.
    fn result_side(&self, checked: &ConformantDocument) -> Side {
        Side::new(
            checked.clone(),
            self.ours.name.clone(),
            self.ours.argument.clone(),
            self.ours.placeholder,
        )
    }
    /// The slots of <obi>'s operation `key` whose schemas the merge changes,
    /// or that a comparison cannot say it leaves as they are.
    fn changed_slots(
        &self,
        after: &Side,
        checked: &ConformantDocument,
        key: &str,
    ) -> Vec<&'static str> {
        let (Some(old), Some(new)) = (self.ours.doc.operation(key), checked.operation(key)) else {
            return Vec::new();
        };
        ["input", "output"]
            .into_iter()
            .filter(
                |slot| match (old.value().get(slot), new.value().get(slot)) {
                    (None, None) => false,
                    (Some(o), Some(n)) => {
                        !matches!(profile::identity(self.ours, o, after, n), Ok(true))
                    }
                    _ => true,
                },
            )
            .collect()
    }
    /// An operation is skipped as already compatible only where the merge
    /// leaves its schemas as they are: one that reaches what --theirs
    /// replaces takes part of what <from> has (e2e9-steward 1). Where it
    /// still differs from <from>'s, in a slot the merge kept, the report
    /// says in which (choices 77 item 27, 79).
    fn unskip_changed(&self, e: &mut Edits, checked: &ConformantDocument) {
        let reach: BTreeSet<&String> = e.reach.values().flatten().collect();
        if reach.is_empty() {
            return;
        }
        let after = self.result_side(checked);
        let mut differs = Vec::new();
        e.skipped.retain(|key| {
            if !reach.contains(key) || self.changed_slots(&after, checked, key).is_empty() {
                return true;
            }
            let slots = e
                .matched
                .get(key)
                .map(|incoming| self.differing_slots(&after, checked, key, incoming))
                .unwrap_or_default();
            if !slots.is_empty() {
                differs.push((key.clone(), slots));
            }
            false
        });
        e.differs = differs;
    }
    /// The slots in which <obi>'s operation `key`, as the merge leaves it,
    /// is not identical to <from>'s operation `incoming`.
    fn differing_slots(
        &self,
        after: &Side,
        checked: &ConformantDocument,
        key: &str,
        incoming: &str,
    ) -> Vec<&'static str> {
        let (Some(ours), Some(theirs)) =
            (checked.operation(key), self.from.doc.operation(incoming))
        else {
            return Vec::new();
        };
        ["input", "output"]
            .into_iter()
            .filter(
                |slot| match (ours.value().get(slot), theirs.value().get(slot)) {
                    (None, None) => false,
                    (Some(o), Some(t)) => {
                        !matches!(profile::identity(after, o, self.from, t), Ok(true))
                    }
                    _ => true,
                },
            )
            .collect()
    }
    /// A binding <obi> keeps declares a realization of its operation as
    /// that operation was (spec §5.3). Where --theirs changed what the
    /// operation takes or returns, by replacing it or a schema it reaches,
    /// the binding's data may no longer carry it out: warn once per source,
    /// with the pull check that compares them (e2e4-contracts F4).
    fn drift_warnings(&self, e: &mut Edits, checked: &ConformantDocument) {
        let after = self.result_side(checked);
        let mut by_source = BTreeMap::<String, (Vec<String>, Vec<String>)>::new();
        for binding in self.ours.doc.bindings().into_iter().flatten() {
            if e.from_bindings.contains(binding.key()) {
                continue;
            }
            let key = binding.operation_key();
            let slots = self.changed_slots(&after, checked, &key);
            if slots.is_empty() {
                continue;
            }
            let (bindings, changes) = by_source
                .entry(binding.source().key().to_owned())
                .or_default();
            bindings.push(binding.key().to_owned());
            let change = format!("{}'s {}", key, slots.join(" and "));
            if !changes.contains(&change) {
                changes.push(change);
            }
        }
        let document = validate::operand(&self.ours.argument, "<obi>");
        for (source, (bindings, changes)) in by_source {
            let (noun, pronoun, verb) = if bindings.len() == 1 {
                ("binding", "it", "does")
            } else {
                ("bindings", "they", "do")
            };
            e.warnings.push(Warning::new(format!(
                "{noun} {} may no longer match source {}, because --theirs changed {}; ob source pull {document} {} --check shows whether {pronoun} {verb}",
                text::visible(&bindings.join(", ")),
                text::visible(&source),
                text::visible(&changes.join(", ")),
                text::visible(&text::shell(&source))
            )));
        }
    }
    /// A call that names no binding is carried by the operation's only one,
    /// and one with several must choose (the Operation Invoker's selection),
    /// so warn of each operation of <obi> that had one binding and has
    /// several after the merge, naming them in the result's order (choice
    /// 79). Which kinds this ob can invoke takes asking its delegates, which
    /// a merge does not, so every binding counts.
    fn selection_warnings(&self, e: &mut Edits, checked: &ConformantDocument, tense: Tense) {
        let view = checked.document().value().view();
        let order = crate::names::keys(view, "bindings");
        for key in crate::names::keys(self.ours.doc.document().value().view(), "operations") {
            let had = self.ours.doc.operation(key).map(|op| op.bindings().len());
            let now: Vec<&str> = order
                .iter()
                .copied()
                .filter(|b| checked.binding(b).is_some_and(|b| b.operation_key() == key))
                .collect();
            if had != Some(1) || now.len() < 2 {
                continue;
            }
            let has = match tense {
                Tense::Done => "now has",
                Tense::Would => "would have",
            };
            let names: Vec<_> = now.iter().map(|b| merge_key(b)).collect();
            e.warnings.push(Warning::new(format!(
                "{} {has} {} bindings, {}; a call must choose one with --binding",
                text::visible(key),
                now.len(),
                text::series(&names, "and")
            )));
        }
    }
    /// An incoming binding that --theirs takes can have the key of <obi>'s
    /// binding for another operation, so name each operation that loses its
    /// last binding by that.
    fn unbound_warnings(&self, e: &mut Edits, checked: &ConformantDocument, tense: Tense) {
        let (has, gave) = match tense {
            Tense::Done => ("now has", "gave"),
            Tense::Would => ("would have", "would give"),
        };
        let ours = &self.ours.doc;
        for key in crate::names::keys(ours.document().value().view(), "operations") {
            let (Some(before), Some(after)) = (ours.operation(key), checked.operation(key)) else {
                continue;
            };
            let had = before.bindings();
            if had.is_empty() || !after.bindings().is_empty() {
                continue;
            }
            let taken: Vec<String> = (had.iter())
                .filter_map(|binding| {
                    let now = checked.binding(binding.key())?;
                    let to = now.operation_key();
                    Some(format!(
                        "binding {} to {}",
                        merge_key(binding.key()),
                        merge_key(&to)
                    ))
                })
                .collect();
            e.warnings.push(Warning::new(format!(
                "{} {has} no binding, because --theirs {gave} {}",
                merge_key(key),
                text::series(&taken, "and")
            )));
        }
    }
    /// A graph calls operations of its document by their keys, and a merge
    /// brings what was asked for. So a step of a graph from <from> can name an
    /// operation that is not in the result, or one that <obi> already had, which
    /// may do another job. The merge changes neither, and names each step.
    fn graph_warnings(
        &self,
        e: &mut Edits,
        checked: &ConformantDocument,
        keys: &BTreeSet<String>,
        tense: Tense,
    ) {
        let Some(brought) = e.maps.get("bindings") else {
            return;
        };
        let (lead, calls, lacks) = match tense {
            Tense::Done => ("lead", "calls", "does not have"),
            Tense::Would => ("would lead", "would call", "would not have"),
        };
        let ours = text::visible(&self.ours.name);
        let from = text::visible(&self.from.name);
        let mut warnings = Vec::new();
        let mut graphs = Vec::new();
        for key in crate::names::keys(checked.document().value().view(), "bindings") {
            let binding = checked.binding(key).filter(|_| brought.contains_key(key));
            let Some((binding, steps)) =
                binding.and_then(|it| crate::service::graph_steps(&it).map(|steps| (it, steps)))
            else {
                continue;
            };
            match steps {
                Ok(steps) => graphs.push((binding, steps)),
                Err(why) => {
                    let mut warning = Warning::new(format!(
                        "binding {} for {} is a graph that ob cannot read, so its steps were not checked",
                        merge_key(key),
                        merge_key(&binding.operation_key())
                    ));
                    warning.detail(text::visible(&why));
                    warnings.push(warning);
                }
            }
        }
        let steps = graphs.iter().flat_map(|(_, steps)| steps);
        let brings = self.brought_by_name(checked, keys, steps.map(|(_, operation)| operation));
        for (binding, steps) in graphs {
            let mut lines = Vec::new();
            for (step, operation) in steps {
                let (step, shown) = (merge_key(&step), merge_key(&operation));
                if checked.operation(&operation).is_none() {
                    let mut line =
                        format!("step {step} names operation {shown}, which {ours} {lacks}");
                    if let Some(local) = checked.operation_identified_by(&operation) {
                        let local = merge_key(local.key());
                        line.push_str(&format!(" under that key. It is an alias of {local} there"));
                    } else if brings.contains(&operation) {
                        let option = option("--operation", &operation);
                        line.push_str(&format!(". {option} brings it from {from}"));
                    }
                    lines.push(line);
                } else if self.ours.doc.operation(&operation).is_some()
                    && !self.same_job(checked, &operation)
                {
                    let mut line = format!(
                        "step {step} {calls} the operation {shown} that {ours} already had"
                    );
                    if self.from.doc.operation(&operation).is_some() {
                        line.push_str(&format!(". It may do another job than {shown} in {from}"));
                    }
                    lines.push(line);
                }
            }
            if lines.is_empty() {
                continue;
            }
            let mut warning = Warning::new(format!(
                "binding {} for {} is a graph, and not all of its steps {lead} to an operation that came with it",
                merge_key(binding.key()),
                merge_key(&binding.operation_key())
            ))
            .capped();
            lines.into_iter().for_each(|line| warning.detail(line));
            warnings.push(warning);
        }
        e.warnings.extend(warnings);
    }
    /// Those of `named` that the result lacks and that the same merge brings under
    /// their keys once --operation names them too. It is tried once, with all of them.
    /// Without --operation the merge has looked at every operation already.
    fn brought_by_name<'a>(
        &self,
        checked: &ConformantDocument,
        keys: &BTreeSet<String>,
        named: impl Iterator<Item = &'a String>,
    ) -> BTreeSet<String> {
        let there = |key: &&String| can_attach(key) && self.from.doc.operation(key).is_some();
        let lacking = named.filter(|key| checked.operation(key).is_none());
        let mut lacking: BTreeSet<String> = lacking.filter(there).cloned().collect();
        if keys.is_empty() || lacking.is_empty() {
            return BTreeSet::new();
        }
        let all = keys.union(&lacking).cloned().collect();
        match self.candidate(&all) {
            Ok(Ok((_, _, then))) => lacking.retain(|key| then.operation(key).is_some()),
            _ => lacking.clear(),
        }
        lacking
    }
    /// Whether the operation `key` of the result is <from>'s own: the same entry,
    /// with the same bindings and what they call.
    fn same_job(&self, checked: &ConformantDocument, key: &str) -> bool {
        let same =
            |a: JsonRef<'_>, b: JsonRef<'_>| a.to_owned().semantic_eq(&b.to_owned()) == Some(true);
        let (Some(theirs), Some(now)) = (self.from.doc.operation(key), checked.operation(key))
        else {
            return false;
        };
        let bindings = now.bindings();
        same(theirs.value(), now.value())
            && theirs.bindings().len() == bindings.len()
            && bindings.iter().all(|binding| {
                self.from.doc.binding(binding.key()).is_some_and(|other| {
                    same(binding.value(), other.value())
                        && same_target(&binding.source(), &other.source())
                })
            })
    }
    /// A dependency of <obi> relies on the operation it consumes as that
    /// operation was (spec §5.4), so where --theirs changed what the
    /// operation takes or returns, warn of each, with the check of a
    /// candidate against it as it is now (choice 77).
    fn consumer_warnings(&self, e: &mut Edits, checked: &ConformantDocument) {
        let after = self.result_side(checked);
        let document = validate::operand(&self.ours.argument, "<obi>");
        for dependency in self.ours.doc.dependencies().into_iter().flatten() {
            let key = dependency.operation_key();
            let slots = self.changed_slots(&after, checked, &key);
            if slots.is_empty() {
                continue;
            }
            e.warnings.push(Warning::new(format!(
                "dependency {} consumes {}, whose {} --theirs changed; ob compat '<candidate>' {document} --dependency {} checks a candidate",
                text::visible(dependency.key()),
                text::visible(&key),
                slots.join(" and "),
                text::visible(&text::shell(dependency.key()))
            )));
        }
    }
    fn changed_contracts(&self, edits: &Edits, checked: &ConformantDocument) -> Vec<String> {
        if edits.copied.is_empty() || edits.retained_with_bindings.is_empty() {
            return Vec::new();
        }
        let final_side = self.result_side(checked);
        edits
            .retained_with_bindings
            .iter()
            .filter_map(|(incoming, key)| {
                let kept = checked
                    .operation(key)
                    .expect("kept operation in validated result");
                let check =
                    profile::explicit(self.from, incoming.clone(), &final_side, kept, Role::Both);
                (check.verdict != Verdict::Compatible).then(|| incoming.key().to_owned())
            })
            .collect()
    }
    fn plan(
        &self,
        e: &mut Edits,
        keys: &BTreeSet<String>,
        affected: &BTreeSet<String>,
    ) -> Result<()> {
        let rows =
            profile::interface(self.from, self.ours, keys, self.roles).map_err(
                |err| match err {
                    Error::Diagnostic(_, message) => Error::Diagnostic(Status::Refused, message),
                    other => other,
                },
            )?;
        for group in rows.chunk_by(|a, b| a.required == b.required) {
            let row = &group[0];
            if group.len() > 1 {
                let keys: Vec<_> = group.iter().filter_map(|r| r.provided.clone()).collect();
                // Each is in the merge, which the conflict stops.
                e.selected.extend(keys.iter().cloned());
                let named = keys
                    .iter()
                    .map(|key| text::visible(key))
                    .collect::<Vec<_>>()
                    .join(", ");
                let conflict = Conflict::new(
                    "operations",
                    &row.required,
                    Reason::Several,
                    format!(
                        "{} in {} identifies more than one operation of {}: {named}",
                        text::visible(&row.required),
                        text::visible(&self.from.name),
                        text::visible(&self.ours.name)
                    ),
                )
                .at(self.from, [row.required.as_str()])
                .at(self.ours, keys.iter().map(String::as_str));
                e.conflict(group.iter().fold(conflict, Conflict::compared));
                continue;
            }
            self.plan_op(e, row, affected.contains(&row.required))?;
        }
        // Two incoming operations may each match the same local operation.
        // A replacement must not silently replace the contract just used
        // to attach the other one's bindings.
        let destinations: BTreeSet<_> = e.copied.values().collect();
        let mut matches = BTreeMap::<&str, Vec<&Row>>::new();
        for row in &rows {
            if let Some(key) = &row.provided
                && destinations.contains(key)
            {
                matches.entry(key).or_default().push(row);
            }
        }
        for (key, matched) in matches {
            if matched.len() > 1 {
                let sources: Vec<&str> = matched.iter().map(|r| r.required.as_str()).collect();
                let conflict = Conflict::new(
                    "operations",
                    key,
                    Reason::Several,
                    format!(
                        "{} in {} would receive competing operations of {}: {}",
                        text::visible(key),
                        text::visible(&self.ours.name),
                        text::visible(&self.from.name),
                        text::visible(&sources.join(", "))
                    ),
                )
                .hint(Hint::Fixed("select one with --operation".into()))
                .at(self.from, sources)
                .at(self.ours, [key]);
                e.conflict(matched.into_iter().fold(conflict, Conflict::compared));
            }
        }
        self.left_behind(e);
        if !e.copied.is_empty() {
            references::plan(self, e)?;
        }
        Ok(())
    }
    /// No binding that stays as it is may call through a source that leads elsewhere
    /// now, whatever kept it out of the merge.
    fn left_behind(&self, e: &mut Edits) {
        for binding in self.ours.doc.bindings().into_iter().flatten() {
            let (key, source) = (binding.key(), binding.source_key().into_owned());
            let taken = e
                .maps
                .get("sources")
                .is_some_and(|all| all.contains_key(&source));
            let Some(new) = self.from.doc.source(&source).filter(|_| taken) else {
                continue;
            };
            let compared = self.compared(e, &new);
            let is_same = !compared.is_other || compared.keeps_recipients && e.named.is_empty();
            let is_told =
                |e: &Edits| (e.conflicts.iter()).any(|it| it.map == "bindings" && it.key == key);
            if is_same || e.from_bindings.contains(key) || is_told(e) {
                continue;
            }
            let brings: Vec<_> = (self.from.doc.bindings().into_iter().flatten())
                .filter(|it| *it.source_key() == *source && e.from_bindings.contains(it.key()))
                .map(|it| merge_key(it.key()).into_owned())
                .collect();
            let ours = text::visible(&self.ours.name);
            let mut conflict = Conflict::new(
                "bindings",
                key,
                Reason::Rebinds,
                format!(
                    "binding {} of {ours} stays as it is and would call source {} of {}, which comes with {}",
                    merge_key(key),
                    merge_key(&source),
                    text::visible(&self.from.name),
                    text::series(&brings, "and")
                ),
            )
            .at(self.ours, [key]);
            conflict.details.push(
                "ob cannot tell that its calls still go to the same servers or program".into(),
            );
            let is_ours = entry("bindings", key);
            if (e.bindings_skipped.iter()).any(|(at, why)| *at == is_ours && *why == NOT_CHOSEN) {
                conflict.details.push(attach_hint(key, false));
                conflict.attach = attach_keys(key);
            }
            e.conflict(
                conflict
                    .hint(Hint::Theirs)
                    .hint(Hint::Fixed(self.source_hint())),
            );
        }
    }
    fn plan_op(&self, e: &mut Edits, row: &Row, affected: bool) -> Result<()> {
        let incoming = self
            .from
            .doc
            .operation(&row.required)
            .expect("SDK required operation");
        let Some(key) = row.provided.as_deref() else {
            e.copied.insert(row.required.clone(), row.required.clone());
            e.set(
                "operations",
                incoming.key(),
                incoming.value().to_owned(),
                None,
            );
            return self.bind(e, &incoming, incoming.key());
        };
        e.selected.insert(key.into());
        let local = self.ours.doc.operation(key).expect("SDK matched operation");
        if self.keep_compatible(e, &incoming, &local, row, affected)? {
            return Ok(());
        }
        self.resolve_conflict(e, &incoming, &local, row)
    }
    fn keep_compatible(
        &self,
        e: &mut Edits,
        incoming: &Operation,
        local: &Operation,
        row: &Row,
        affected: bool,
    ) -> Result<bool> {
        let key = local.key();
        let same = local
            .value()
            .to_owned()
            .semantic_eq(&incoming.value().to_owned())
            == Some(true);
        // Skipped only where it states each schema the incoming one states:
        // a schema only <from> states was compared with nothing, and skipping
        // it would lose it (choice 76).
        if row.verdict != Verdict::Compatible || row.not_compared.iter().any(|n| n.by_provided) {
            return Ok(false);
        }
        // Schema comparison cannot decide between two different descriptions.
        if self.from.doc.retains_native_chains() && descriptions_differ(incoming, local) {
            return Ok(false);
        }
        // A binding explicitly left out cannot force --theirs to replace
        // an otherwise compatible operation for its sake.
        let has_bindings = self.bindings
            && incoming
                .bindings()
                .iter()
                .any(|binding| self.attach.is_empty() || self.attach.contains(binding.key()));
        let kept_out = if has_bindings {
            self.unbindable(incoming, local, row, affected)
        } else {
            None
        };
        if kept_out.is_some() && self.choice == Choice::Theirs {
            return Ok(false);
        }
        // Two operations of <from> can match one of <obi>'s, which is skipped
        // once.
        if !same && !e.skipped.iter().any(|skipped| skipped == key) {
            e.skipped.push(key.into());
            e.matched.insert(key.into(), incoming.key().into());
        }
        if self.choice == Choice::Theirs {
            e.gain(incoming, local);
        }
        if let Some(why) = kept_out {
            self.leave_bindings(e, incoming, local, why)?;
            return Ok(true);
        }
        if has_bindings {
            e.retained_with_bindings
                .push((incoming.clone(), key.into()));
        }
        self.bind(e, incoming, key)?;
        Ok(true)
    }
    /// List the bindings of `incoming` as not brought to `local`, the operation
    /// the merge keeps, for `why`, with the way on. A binding <obi> already
    /// has is not one left out.
    fn leave_bindings(
        &self,
        e: &mut Edits,
        incoming: &Operation,
        local: &Operation,
        why: &'static str,
    ) -> Result<()> {
        if !self.bindings {
            return Ok(());
        }
        let before = e.bindings_skipped.len();
        for binding in incoming.bindings() {
            let new = attached(&binding, local.key())?;
            if !self.changes(binding.key(), &new) {
                continue;
            }
            e.bindings_skipped
                .push((entry("bindings", binding.key()), why));
        }
        if e.bindings_skipped.len() == before {
            return Ok(());
        }
        if why == NOT_COMPARED {
            e.left_to_editor = true;
        } else {
            e.left_by_schemas = true;
        }
        Ok(())
    }
    /// Whether <obi> has no binding `key`, or another one than `new`.
    fn changes(&self, key: &str, new: &JsonValue) -> bool {
        let old = self.ours.doc.binding(key);
        old.is_none_or(|old| old.value().to_owned().semantic_eq(new) != Some(true))
    }
    /// The bindings of `incoming` that only --attach brings to `local`, and that
    /// nobody has named.
    fn attachable(&self, incoming: &Operation, local: &Operation) -> Result<Vec<String>> {
        let mut keys = Vec::new();
        if self.bindings {
            for binding in incoming.bindings() {
                let (key, new) = (binding.key(), attached(&binding, local.key())?);
                if can_attach(key) && !self.attach.contains(key) && self.changes(key, &new) {
                    keys.push(key.to_owned());
                }
            }
        }
        Ok(keys)
    }
    /// Why `incoming`'s bindings cannot come with `local`, an operation the
    /// merge keeps: a binding of <from>'s operation must take <obi>'s inputs
    /// and stay inside <obi>'s outputs, which only a comparison both ways
    /// establishes, and only for a slot both state or neither does (choices
    /// 40, 76). `None` when they can.
    fn unbindable(
        &self,
        incoming: &Operation,
        local: &Operation,
        row: &Row,
        affected: bool,
    ) -> Option<&'static str> {
        let both = !affected
            && (row.roles.len() == 2
                || profile::explicit(
                    self.from,
                    incoming.clone(),
                    self.ours,
                    local.clone(),
                    Role::Both,
                )
                .verdict
                    == Verdict::Compatible);
        if !both {
            Some("compatible one way only")
        } else if !row.not_compared.is_empty() {
            Some(NOT_COMPARED)
        } else {
            None
        }
    }
    fn resolve_conflict(
        &self,
        e: &mut Edits,
        incoming: &Operation,
        local: &Operation,
        row: &Row,
    ) -> Result<()> {
        let key = local.key();
        match self.choice {
            Choice::Ours => {
                e.keep("operations", key);
                self.leave_bindings(e, incoming, local, KEPT)?;
            }
            Choice::Theirs => {
                if e.copied.values().any(|kept| kept == key) {
                    let first = e.copied.iter().filter(|(_, kept)| *kept == key);
                    let sources: Vec<String> = first
                        .map(|(incoming, _)| incoming.clone())
                        .chain([row.required.clone()])
                        .collect();
                    e.conflict(
                        Conflict::new(
                            "operations",
                            key,
                            Reason::Several,
                            format!(
                                "more than one operation of {} would replace {} in {}",
                                text::visible(&self.from.name),
                                text::visible(key),
                                text::visible(&self.ours.name)
                            ),
                        )
                        .at(self.from, sources.iter().map(String::as_str))
                        .at(self.ours, [key])
                        .compared(row),
                    );
                    return Ok(());
                }
                e.copied.insert(row.required.clone(), key.into());
                e.compared
                    .insert(key.into(), (row.issues.clone(), row.not_compared.clone()));
                self.replace_op(e, incoming, local)?;
                self.bind(e, incoming, key)?;
            }
            Choice::Neither => {
                let attach = self.attachable(incoming, local)?;
                let key = text::visible(key);
                let published = text::visible(&row.required);
                let matched = if local.key() == incoming.key() {
                    String::new()
                } else if local
                    .aliases()
                    .into_iter()
                    .flatten()
                    .any(|a| a == incoming.key())
                {
                    ", which carries it as an alias".into()
                } else {
                    ", identified by a published name".into()
                };
                // Name both documents: the two operations often share a key
                // (the newcomer user test read "createTask conflicts with
                // createTask").
                let mut conflict = Conflict::new(
                    "operations",
                    &row.required,
                    Reason::Differs,
                    format!(
                        "{published} in {} conflicts with {key} in {}{matched}",
                        text::visible(&self.from.name),
                        text::visible(&self.ours.name)
                    ),
                )
                .at(self.from, [row.required.as_str()])
                .at(self.ours, [local.key()])
                .compared(row);
                conflict.attach = attach;
                // The lines compat prints for the pair, where they are why it
                // conflicts: each schema only <from> states, then whose
                // callers each side breaks, with that side's issues.
                conflict.details = row
                    .not_compared
                    .iter()
                    .filter(|n| n.by_provided)
                    .map(NotCompared::line)
                    .chain(row.lines(self.from, self.ours))
                    .collect();
                if self.from.doc.retains_native_chains() && descriptions_differ(incoming, local) {
                    conflict.details.push("the descriptions differ. Check that both operations describe the same capability".into());
                }
                conflict.hints = row
                    .hints
                    .iter()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .cloned()
                    .map(Hint::Fixed)
                    .collect();
                e.conflict(conflict.hint(Hint::Sides));
            }
        }
        Ok(())
    }
    fn replace_op(&self, e: &mut Edits, incoming: &Operation, local: &Operation) -> Result<()> {
        let key = local.key();
        let mut aliases: Vec<_> = local
            .aliases()
            .into_iter()
            .flatten()
            .map(Cow::into_owned)
            .collect();
        let initial = aliases.len();
        for name in gained(incoming, local) {
            e.aliases.push(format!(
                "{}/aliases/{}",
                entry("operations", key),
                aliases.len()
            ));
            aliases.push(name);
        }
        let replacement =
            if aliases.is_empty() && incoming.aliases().is_none() && local.aliases().is_none() {
                incoming.value().to_owned()
            } else {
                edit::with_field(
                    incoming.value(),
                    "aliases",
                    format!(
                        "[{}]",
                        aliases
                            .iter()
                            .map(|s| crate::json::quoted(s))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )?
            };
        if !e.set("operations", key, replacement, Some(local.value())) {
            // The operation is already what <from> has: what conflicted was
            // a schema it reaches, which the summary names as replaced.
            return Ok(());
        }
        // Only what happened (STYLE S7): the key kept where <from>'s
        // differs, the aliases kept where there were some, and the aliases
        // added where any were (e2e4-contracts C6).
        let kept = match (key != incoming.key(), initial > 0) {
            (true, true) => ", keeping its key and its aliases",
            (true, false) => ", keeping its key",
            (false, true) => ", keeping its aliases",
            (false, false) => "",
        };
        e.messages.push((
            entry("operations", key),
            Replaced {
                key: key.to_owned(),
                with: incoming.key().to_owned(),
                from: self.from.name.clone(),
                kept,
                aliases: aliases[initial..].to_vec(),
            },
        ));
        Ok(())
    }
    /// A conflict over an entry both documents hold under one key, with its
    /// place in each.
    fn both(&self, conflict: Conflict) -> Conflict {
        let key = conflict.key.clone();
        conflict
            .at(self.from, [key.as_str()])
            .at(self.ours, [key.as_str()])
    }
    /// A source edit takes effect independently of any later merge. Keep the
    /// original file intact while the author separates the two sources.
    fn source_hint(&self) -> String {
        let copy = if self.from.argument == "-" || obi::read_only(&self.from.argument) {
            "save the donor to a file of its own"
        } else {
            "work on a copy of the incoming file"
        };
        format!(
            "{copy}. In that copy, rename the source and update the bindings that name it. Preview the merge with --dry-run"
        )
    }
    /// A binding or source the two documents hold differently.
    fn differing(
        &self,
        map: &'static str,
        key: &str,
        old: JsonRef<'_>,
        new: JsonRef<'_>,
    ) -> Conflict {
        let members = differing_members(old, new);
        let names = members
            .iter()
            .map(|k| text::visible(k))
            .collect::<Vec<_>>()
            .join(", ");
        let mut conflict = self.both(Conflict::new(
            map,
            key,
            Reason::Differs,
            format!(
                "{} {} differs between {} and {} in {names}",
                noun(map),
                merge_key(key),
                text::visible(&self.ours.name),
                text::visible(&self.from.name)
            ),
        ));
        conflict.members = members;
        conflict
    }
    /// The whole command for --theirs.
    fn command(&self, ways: &Ways) -> String {
        let named = ways
            .named
            .iter()
            .map(|key| format!(" {}", option("--operation", key)));
        format!(
            "ob merge {} {}{} --theirs{} takes it",
            validate::operand(&self.ours.argument, "<obi>"),
            validate::operand(&self.from.argument, "<from>"),
            named.collect::<String>(),
            attach_options(&ways.attach)
        )
    }
    /// What `result` changes for whoever calls <obi>, in the words of every review of
    /// a new version, `when` it is there.
    fn review(
        &self,
        result: &ConformantDocument,
        keys: &BTreeSet<String>,
        when: &str,
    ) -> Vec<String> {
        let ours = &self.ours.doc;
        let mut of_document = vec![];
        if keys.is_empty() {
            let is_new = |name: &str| self.from.doc.operation_identified_by(name).is_none();
            let only: Vec<_> = (ours.operations().iter())
                .filter(|it| {
                    is_new(it.key()) && it.aliases().into_iter().flatten().all(|it| is_new(&it))
                })
                .map(|it| text::excerpt(it.key()))
                .collect();
            if !only.is_empty() {
                let (shown, more) = output::shown_items(&only);
                let shown = match more {
                    0 => text::series(shown, "and"),
                    _ => format!("{} and {} more", shown.join(", "), text::grouped(more)),
                };
                let from = text::visible(&self.from.name);
                of_document.push(format!("keeps {shown}, which {from} does not have"));
            }
        }
        let shows = format!(
            "ob show {}",
            validate::operand(&self.from.argument, "<from>")
        );
        let path = &self.ours.argument;
        let lines = review::of_file(path, (ours, result), &shows, of_document);
        let first = format!(
            "{when}, {} compares so with what it is now:",
            text::visible(&self.ours.name)
        );
        std::iter::once(first)
            .chain(lines.into_iter().map(|line| format!("  {line}")))
            .collect()
    }
    /// The sides that are ways through a conflict, in the help's words for the
    /// options.
    fn sides_hint(&self, ways: &Ways) -> Option<String> {
        let ours = format!(
            "keep what {} has with --ours{}",
            text::visible(&self.ours.name),
            attach_options(&ways.ours_attach)
        );
        let theirs = format!(
            "take what {} has with --theirs{}",
            text::visible(&self.from.name),
            attach_options(&ways.attach)
        );
        match (ways.ours, ways.theirs) {
            (true, true) => Some(format!("{ours}, or {theirs}")),
            (true, false) => Some(ours),
            (false, true) => Some(theirs),
            (false, false) => None,
        }
    }
    fn bind(&self, e: &mut Edits, incoming: &Operation, key: &str) -> Result<()> {
        if !self.bindings {
            return Ok(());
        }
        let local = self.ours.doc.operation(key);
        for binding in incoming.bindings() {
            let new = attached(&binding, key)?;
            let existing = self.ours.doc.binding(binding.key());
            let changed = self.changes(binding.key(), &new);
            let of_source = self.compared(e, &binding.source());
            // The same binding of the same operation, whose calls go where they did,
            // is a newer version of what the author has already. Three equal names
            // alone are not: two publishers can both use them.
            let is_newer = (existing.as_ref()).is_some_and(|old| {
                old.operation_key() == key
                    && old.source_key() == binding.source_key()
                    && (!(of_source.is_other || changed) || self.keeps_recipients(old, &binding))
            });
            let takes = self.choice == Choice::Theirs;
            if takes && of_source.is_other && !of_source.can_be_taken {
                self.source(e, &binding.source())?;
                continue;
            }
            if self.choice == Choice::Ours && of_source.is_other && existing.is_some() && !changed {
                // Its calls stay as they are.
                e.keep("sources", binding.source_key().as_ref());
                continue;
            }
            let differs = match takes {
                true => (changed || of_source.is_other) && !is_newer,
                false => changed,
            };
            let needs_choice = local.is_some() && differs && !self.attach.contains(binding.key());
            // Choosing a side settles collisions. Only the author can decide
            // that a donor binding implements an operation already here.
            if needs_choice && (!self.attach.is_empty() || self.choice == Choice::Ours) {
                if self.choice == Choice::Ours && existing.is_some() {
                    e.keep("bindings", binding.key());
                } else {
                    e.bindings_skipped
                        .push((entry("bindings", binding.key()), NOT_CHOSEN));
                }
                continue;
            }
            if let Some(old) = &existing
                && changed
            {
                match self.choice {
                    Choice::Ours => {
                        e.keep("bindings", binding.key());
                        continue;
                    }
                    Choice::Neither => {
                        let mut conflict =
                            self.differing("bindings", binding.key(), old.value(), new.view());
                        if needs_choice && !is_newer {
                            conflict.details.push(attach_hint(binding.key(), true));
                            conflict.attach = attach_keys(binding.key());
                        }
                        e.conflict(conflict.hint(Hint::Sides));
                    }
                    Choice::Theirs => {}
                }
            }
            if needs_choice && (existing.is_none() || self.choice == Choice::Theirs) {
                let source = binding.source();
                let mut conflict = Conflict::new(
                    "bindings",
                    binding.key(),
                    Reason::Rebinds,
                    format!(
                        "binding {} for {} in {} would let {} in {} call source {}",
                        merge_key(binding.key()),
                        merge_key(incoming.key()),
                        text::visible(&self.from.name),
                        merge_key(key),
                        text::visible(&self.ours.name),
                        merge_key(source.key())
                    ),
                )
                .at(self.from, [binding.key()]);
                conflict
                    .places
                    .extend(Location::new(self.ours, &entry("operations", key)));
                if local
                    .as_ref()
                    .is_some_and(|op| descriptions_differ(incoming, op))
                {
                    conflict
                        .details
                        .push("the two operations have different descriptions".into());
                }
                if takes && existing.is_some() {
                    conflict.details.push(
                        "ob cannot tell that its calls still go to the same servers or program"
                            .into(),
                    );
                }
                conflict.details.push(attach_hint(binding.key(), false));
                conflict.attach = attach_keys(binding.key());
                e.conflict(conflict.hint(Hint::Theirs).hint(Hint::Fixed(
                    "repeat --attach for each binding you choose for existing operations, or use --no-bindings to omit all bindings".into()
                )));
                continue;
            }
            e.from_bindings.insert(binding.key().to_owned());
            e.set(
                "bindings",
                binding.key(),
                new,
                existing.as_ref().map(Binding::value),
            );
            self.source(e, &binding.source())?;
        }
        Ok(())
    }
    fn keeps_recipients(&self, old: &Binding, new: &Binding) -> bool {
        let (was, is) = (old.value().get("data"), new.value().get("data"));
        carry::same_recipients((&old.source(), was), (&new.source(), is))
    }
    /// Compares an incoming source with <obi>'s, once.
    fn compared(&self, e: &mut Edits, source: &Source) -> Compared {
        if let Some(found) = e.sources.get(source.key()) {
            return found.clone();
        }
        let mut found = Compared::default();
        if let Some(old) = self.ours.doc.source(source.key())
            && !same_target(&old, source)
        {
            found.is_other = true;
            found.keeps_recipients = carry::same_recipients((&old, None), (source, None));
            // A newer version of the whole document is one of the service too. One
            // operation of it is no reason to change what the others call.
            let is_whole = e.named.is_empty();
            let brought = |binding: &Binding| {
                self.from
                    .doc
                    .binding(binding.key())
                    .is_some_and(|it| is_whole || e.named.contains(&*it.operation_key()))
            };
            let users: Vec<_> = (self.ours.doc.bindings().into_iter().flatten())
                .filter(|binding| binding.source_key() == source.key())
                .collect();
            let outside: BTreeSet<_> = (users.iter())
                .filter(|binding| !brought(binding) && !(is_whole && found.keeps_recipients))
                .map(|binding| binding.operation_key().into_owned())
                .collect();
            found.can_be_taken =
                outside.is_empty() && (found.keeps_recipients || !users.is_empty());
            found.outside = outside.into_iter().collect();
        }
        e.sources.insert(source.key().to_owned(), found.clone());
        found
    }
    fn source(&self, e: &mut Edits, source: &Source) -> Result<()> {
        let key = source.key();
        if !e.settled_sources.insert(key.to_owned()) {
            return Ok(());
        }
        let existing = self.ours.doc.source(key);
        let new = source.value().to_owned();
        if let Some(old) = &existing {
            let compared = self.compared(e, source);
            if !compared.is_other && old.value().to_owned().semantic_eq(&new) == Some(true) {
                return Ok(());
            }
            let takes = self.choice == Choice::Theirs && compared.can_be_taken;
            if compared.is_other && !takes {
                let is_newer = compared.keeps_recipients && compared.can_be_taken;
                let is_newer = is_newer && self.choice == Choice::Neither;
                let reason = if is_newer {
                    Reason::Differs
                } else {
                    Reason::Rebinds
                };
                let mut conflict = self
                    .both(Conflict::new(
                        "sources",
                        key,
                        reason,
                        format!(
                            "source {} has a different kind or data in {} than in {}",
                            text::visible(key),
                            text::visible(&self.from.name),
                            text::visible(&self.ours.name)
                        ),
                    ))
                    .hint(Hint::Sides);
                // A newer version of the source that is here needs no other way.
                if is_newer {
                    e.conflict(conflict);
                    return Ok(());
                }
                conflict = conflict
                    .hint(Hint::Separate(self.source_hint()))
                    .hint(Hint::Fixed(
                        "replacing a source can redirect or break existing bindings even if the next merge fails".into(),
                    ));
                if self.choice == Choice::Theirs && !e.named.is_empty() {
                    conflict.outside.clone_from(&compared.outside);
                }
                if !compared.outside.is_empty() && self.choice != Choice::Ours {
                    let outside: Vec<_> = (compared.outside.iter())
                        .map(|key| merge_key(key).into_owned())
                        .collect();
                    let uses = if outside.len() == 1 { "uses" } else { "use" };
                    conflict.details.push(format!(
                        "{} of {} {uses} it too, and this merge brings no new binding for that",
                        text::series(&outside, "and"),
                        text::visible(&self.ours.name)
                    ));
                }
                if old.kind() == source.kind()
                    && source.data().is_some()
                    && differing_members(old.value(), new.view())
                        .iter()
                        .any(|name| name != "kind" && name != "data")
                {
                    conflict = conflict.hint(Hint::Fixed(
                        "review the other source fields too, including any pull settings. Copying kind and data alone omits them".into(),
                    ));
                }
                e.conflict(conflict);
                return Ok(());
            }
            match self.choice {
                Choice::Ours => {
                    e.keep("sources", key);
                    return Ok(());
                }
                Choice::Neither => {
                    e.conflict(
                        self.differing("sources", key, old.value(), new.view())
                            .hint(Hint::Sides),
                    );
                    return Ok(());
                }
                Choice::Theirs => {}
            }
        }
        e.set("sources", key, new, existing.as_ref().map(|s| s.value()));
        Ok(())
    }
}
/// Keep a key distinct from an escape sequence or a list of keys, including
/// when showing which bindings were brought and which stayed out.
fn merge_key(key: &str) -> Cow<'_, str> {
    if key.contains(['\\', '"', ',']) || key.chars().any(text::needs_escape) {
        Cow::Owned(crate::json::quoted(key))
    } else {
        Cow::Borrowed(key)
    }
}

/// Whether two sources have the same kind and data, so that a binding calls the
/// same through either.
fn same_target(one: &Source, other: &Source) -> bool {
    let same_data = match (one.data(), other.data()) {
        (None, None) => true,
        (Some(a), Some(b)) => a.semantic_eq(&b) == Some(true),
        _ => false,
    };
    same_data && one.kind() == other.kind()
}
/// An option with a key as its value, for a command to copy.
fn option(name: &str, key: &str) -> String {
    let between = if key.starts_with('-') { '=' } else { ' ' };
    format!("{name}{between}{}", text::visible(&text::shell(key)))
}
fn attach_option(key: &str) -> String {
    option("--attach", key)
}
/// The options for these bindings, each after a space.
fn attach_options(keys: &[String]) -> String {
    let options = keys.iter().map(|key| format!(" {}", attach_option(key)));
    options.collect()
}
/// Whether a command line can hold the key.
fn can_attach(key: &str) -> bool {
    !key.contains('\0')
}
fn attach_keys(key: &str) -> Vec<String> {
    can_attach(key)
        .then(|| key.to_owned())
        .into_iter()
        .collect()
}
/// How to bring a binding that nobody has chosen. One that `replaces` a binding of
/// <obi> also needs that side.
fn attach_hint(key: &str, replaces: bool) -> String {
    if !can_attach(key) {
        return "this binding key contains a null character. Rename it in your editor before using --attach".into();
    }
    let option = attach_option(key);
    match replaces {
        true => format!("to replace your binding with this one, use --theirs {option}"),
        false => format!("to allow this binding, use {option}"),
    }
}
fn descriptions_differ(incoming: &Operation, local: &Operation) -> bool {
    matches!((incoming.description(), local.description()), (Some(a), Some(b)) if a != b)
}

/// The identifiers of `incoming`, its key then its aliases, that `local` has
/// neither as its key nor among its aliases: those --theirs adds to it
/// (choices 38, 77).
fn gained(incoming: &Operation, local: &Operation) -> Vec<String> {
    let mut known: HashSet<Cow<'_, str>> = local.aliases().into_iter().flatten().collect();
    known.insert(Cow::Borrowed(local.key()));
    let mut added: Vec<String> = Vec::new();
    for name in std::iter::once(Cow::Borrowed(incoming.key()))
        .chain(incoming.aliases().into_iter().flatten())
    {
        // Each once, at its first place, without copying what is known.
        if !known.contains(&*name) && !added.iter().any(|a| *a == *name) {
            added.push(name.into_owned());
        }
    }
    added
}
/// A binding of <from>, written to name <obi>'s operation `key`.
fn attached(binding: &Binding, key: &str) -> Result<JsonValue> {
    if binding.operation_key() == key {
        return Ok(binding.value().to_owned());
    }
    edit::with_field(binding.value(), "operation", crate::json::quoted(key))
}
fn guard(path: &str, incoming: &Side, doc: &Document) -> Result<ConformantDocument> {
    if incoming.doc.retains_native_chains() {
        return doc
            .assess(Vec::new(), Default::default())
            .ok()
            .and_then(|a| a.conformant())
            .filter(|proof| !proof.uses_native_references())
            .ok_or_else(|| refused("the merge requires a conformant by-value document"));
    }
    let validation = doc
        .validate()
        .map_err(|_| refused("the result declares an unsupported version"))?;
    if let Some(proof) = validation.conformant() {
        return Ok(proof);
    }
    let loaded = obi::Loaded {
        name: obi::name(path).into(),
        text: doc.as_bytes().into(),
        validation,
        within: None,
        origin: None,
        by: None,
    };
    // Both documents conform, so any rule the result does not meet is one
    // the merge broke: the guard's sentence (STYLE S4), without a code.
    let report = loaded.validation.report();
    let rules = |evidence: RuleStatus| {
        report
            .rules
            .iter()
            .filter(move |(_, e)| **e == evidence)
            .map(|(rule, _)| *rule)
            .collect::<Vec<_>>()
    };
    let mut effects = Vec::new();
    match rules(RuleStatus::Violated).as_slice() {
        [] => {}
        [rule] => effects.push(format!("introduces a violation of {rule}")),
        many => effects.push(format!("introduces violations of {}", many.join(", "))),
    }
    let undecided = rules(RuleStatus::Inconclusive);
    if !undecided.is_empty() {
        effects.push(format!("leaves {} undecided", undecided.join(", ")));
    }
    let mut error = format!(
        "the merge {}, so nothing was written",
        effects.join(" and ")
    );
    let shown = findings::shown(&loaded);
    for (line, hint) in findings::lines(&shown, &loaded.name) {
        error.push_str(&format!("\n  {line}"));
        if let Some(hint) = hint {
            error.push_str(&format!("\nhint: {hint}"));
        }
    }
    for item in &shown {
        let parts = item
            .place
            .as_ref()
            .and_then(|place| place.pointer.as_ref())
            .and_then(findings::segments);
        if let Some(parts) = parts
            && let [map, key, ..] = parts.as_slice()
            && map == "operations"
            && let Some(operation) = incoming.doc.operation(key)
        {
            error.push_str(&format!(
                "\nhint: check the $id of operation {} in {} before merging again",
                text::visible(operation.key()),
                text::visible(&incoming.name),
            ));
            break;
        }
    }
    Err(refused(error))
}
fn finish(
    args: &ArgMatches,
    merge: &Merge<'_>,
    e: &Edits,
    (result, review): (&Document, &[String]),
    warnings: &Warnings,
) -> Result<Status> {
    let path = arg(args, "obi");
    let dry = args.get_flag("dry-run");
    let json = arg(args, "format") == "json";
    let original = merge.ours.doc.document();
    let (old, new) = (original.as_bytes(), result.as_bytes());
    let changed = old != new;
    // Finish building the report before touching the file.
    let report = if json {
        Some(edit_report(e, merge, result, changed, !dry && changed)?)
    } else {
        None
    };
    let mut err = output::stderr();
    if !dry {
        if path == "-" {
            output::result(&new, warnings)?;
        } else if changed {
            crate::storage::replace(path, &old, &new)?;
        }
    }
    for warning in &e.warnings {
        warnings.add(warning.clone());
    }
    if let Some(report) = report {
        let wrote = !dry && changed && path != "-";
        let files = wrote.then(|| text::name(path));
        report::write(report, warnings)
            .map_err(|e| output::after(e, output::written(files.as_slice())))?;
    }
    // A dry run says what the merge would do, as the merge says what it did.
    crate::output::summary(
        &mut err,
        summary(e, changed, Tense::of(dry), &merge.from.name),
    )?;
    for line in review {
        writeln!(err, "{line}")?;
    }
    if dry && changed && !json {
        err.flush()?;
        let before = std::str::from_utf8(&old).map_err(|_| trouble("document is not UTF-8"))?;
        let after = std::str::from_utf8(&new).map_err(|_| trouble("document is not UTF-8"))?;
        crate::storage::diff(&text::visible(&merge.ours.name), before, after, warnings)?;
    }
    // Summary lines, then warnings, then hints (STYLE S2).
    warnings.print(&mut err)?;
    for hint in &e.hints {
        crate::output::diagnostic(&mut err, "hint", hint)?;
    }
    Ok(Status::Done)
}
/// A replaced operation, for its sentence in the summary: what replaced
/// it, from which document, what it kept and the aliases it gained.
struct Replaced {
    key: String,
    with: String,
    from: String,
    kept: &'static str,
    aliases: Vec<String>,
}
impl Replaced {
    fn sentence(&self, e: &Edits, tense: Tense) -> String {
        let added = match self.aliases.as_slice() {
            [] => String::new(),
            aliases => format!("; {}", aliases_added(aliases, &self.key, tense)),
        };
        let dropped = dropped(e, "operations", &self.key, tense);
        format!(
            "{} {} with {} from {}{}{added}{dropped}",
            tense.verb(output::REPLACE),
            text::visible(&self.key),
            text::visible(&self.with),
            text::visible(&self.from),
            self.kept
        )
    }
}
/// `added alias a to x`, `would add aliases a, b to x`.
fn aliases_added(aliases: &[String], key: &str, tense: Tense) -> String {
    format!(
        "{} {} {} to {}",
        tense.verb(output::ADD),
        if aliases.len() == 1 {
            "alias"
        } else {
            "aliases"
        },
        text::visible(&aliases.join(", ")),
        text::visible(key)
    )
}
/// The summary clause for the fields --theirs dropped from an entry it
/// replaced, which its replacement does not have; empty when none.
fn dropped(e: &Edits, map: &str, key: &str, tense: Tense) -> String {
    let Some(fields) = e.dropped.get(&entry(map, key)) else {
        return String::new();
    };
    format!(
        "; {} {} field{} of {}: {}",
        tense.verb(output::DROP),
        fields.len(),
        if fields.len() == 1 { "" } else { "s" },
        text::visible(key),
        text::visible(&fields.join(", "))
    )
}
/// One line in STYLE S7's form: each kind of change once, `<verb> <part>
/// <key>` for one entry or `<verb> <n> <parts>: <keys>` for several, so a
/// merge of twenty entries does not print twenty clauses. A dry run's says
/// the same in the conditional (STYLE S10).
fn summary(e: &Edits, changed: bool, tense: Tense, from: &str) -> String {
    let mut parts: Vec<String> = e
        .messages
        .iter()
        .map(|(_, m)| m.sentence(e, tense))
        .collect();
    if !changed {
        parts.insert(0, "no change".into());
    }
    // Entries of one part, one verb and one fact share a clause.
    let mut groups: Vec<(output::Verb, &str, String, Vec<String>)> = Vec::new();
    let mut dropped_clauses = Vec::new();
    let added = e
        .added
        .iter()
        .map(|path| (output::ADD, path, String::new()));
    let replaced = e
        .replaced
        .iter()
        .map(|path| (output::REPLACE, path, reached_by(e, path)));
    let left = e
        .bindings_skipped
        .iter()
        .map(|(path, why)| (output::SKIP, path, format!(" ({why})")));
    let kept = e
        .kept
        .iter()
        .map(|path| (output::KEEP, path, " in a conflict".to_owned()));
    for (action, path, fact) in added.chain(replaced).chain(left).chain(kept) {
        let (map, key) = path
            .trim_start_matches('/')
            .split_once('/')
            .expect("entry path");
        // A replaced operation has its own sentence among the messages.
        if map == "operations" && action == output::REPLACE {
            continue;
        }
        let key = key.replace("~1", "/").replace("~0", "~");
        dropped_clauses.push(
            dropped(e, map, &key, tense)
                .trim_start_matches("; ")
                .to_owned(),
        );
        match groups
            .iter_mut()
            .find(|(a, m, f, _)| *a == action && *m == map && *f == fact)
        {
            Some((_, _, _, keys)) => keys.push(key),
            None => groups.push((action, map, fact, vec![key])),
        }
    }
    let skipped = (
        output::SKIP,
        "operations",
        " as already compatible".to_owned(),
        e.skipped.clone(),
    );
    for (action, map, fact, keys) in groups.into_iter().chain([skipped]) {
        if keys.is_empty() {
            continue;
        }
        let part = noun(map);
        let keys_text = if map == "bindings" {
            keys.iter()
                .map(|key| merge_key(key))
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            text::visible(&keys.join(", ")).into_owned()
        };
        let action = tense.verb(action);
        parts.push(match keys.len() {
            1 => format!("{action} {part} {keys_text}{fact}"),
            n => format!("{action} {n} {part}s{fact}: {keys_text}"),
        });
    }
    parts.extend(differs(e, from, tense));
    parts.extend(dropped_clauses.into_iter().filter(|c| !c.is_empty()));
    parts.extend(e.identifiers.iter().map(|(path, aliases)| {
        let key = path.rsplit('/').next().expect("entry path");
        aliases_added(aliases, &key.replace("~1", "/").replace("~0", "~"), tense)
    }));
    parts.join("; ")
}
/// The clauses for the operations --theirs leaves differing from <from>,
/// those that differ in the same slots sharing one (STYLE S7):
/// `createPayment still differs from pay.obi.json in its input`.
fn differs(e: &Edits, from: &str, tense: Tense) -> Vec<String> {
    let mut groups: Vec<(&[&'static str], Vec<String>)> = Vec::new();
    for (key, slots) in &e.differs {
        let key = text::visible(key).into_owned();
        match groups.iter_mut().find(|(s, _)| *s == slots.as_slice()) {
            Some((_, keys)) => keys.push(key),
            None => groups.push((slots, vec![key])),
        }
    }
    groups
        .into_iter()
        .map(|(slots, keys)| {
            let one = keys.len() == 1;
            let verb = match (tense, one) {
                (Tense::Would, _) => "would still differ",
                (Tense::Done, true) => "still differs",
                (Tense::Done, false) => "still differ",
            };
            format!(
                "{} {verb} from {} in {} {}",
                text::series(&keys, "and"),
                text::visible(from),
                if one { "its" } else { "their" },
                slots.join(" and ")
            )
        })
        .collect()
}
/// The operations of <obi> that reach a replaced schema, so whose schemas
/// the replacement may change: `, which get and list reach`. Empty for an
/// entry none reaches, and for a part no operation reaches through schemas.
fn reached_by(e: &Edits, path: &str) -> String {
    let ops = match e.reach.get(path) {
        Some(ops) if path.starts_with("/schemas/") => ops,
        _ => return String::new(),
    };
    format!(
        ", which {} {}",
        text::visible(&text::series(ops, "and")),
        if ops.len() == 1 { "reaches" } else { "reach" }
    )
}
fn locations<'a>(doc: &Document, pointers: impl IntoIterator<Item = &'a String>) -> Result<Json> {
    let bytes = doc.as_bytes();
    let mut values = Vec::new();
    for p in pointers {
        let pointer = p
            .parse()
            .map_err(|_| refused("cannot locate a merge entry"))?;
        let at = doc
            .value()
            .locate(&pointer)
            .ok_or_else(|| refused("cannot locate a merge entry"))?;
        values.push(report::location(p, &at, &bytes));
    }
    Ok(Json::Array(values))
}
fn edit_report(
    e: &Edits,
    merge: &Merge<'_>,
    result: &Document,
    changed: bool,
    applied: bool,
) -> Result<Members> {
    let changes = changes::differences(merge.ours.doc.document(), result)?;
    Ok(crate::json::edit_report(
        &merge.ours.name,
        changed,
        applied,
        changes::patch(&changes),
        [
            ("added", locations(result, &e.added)?),
            (
                "skipped",
                report::strings(e.skipped.iter().map(String::as_str)),
            ),
            (
                "bindingsSkipped",
                locations(
                    merge.from.doc.document(),
                    e.bindings_skipped.iter().map(|(path, _)| path),
                )?,
            ),
            ("replaced", locations(result, &e.replaced)?),
            ("kept", locations(result, &e.kept)?),
            ("aliasesAdded", locations(result, &e.aliases)?),
            (
                "differs",
                Json::Array(
                    e.differs
                        .iter()
                        .map(|(key, slots)| {
                            Json::Object(vec![
                                ("entry", Json::string(&entry("operations", key)[1..])),
                                ("slots", report::strings(slots.iter().copied())),
                            ])
                        })
                        .collect(),
                ),
            ),
        ],
    ))
}
