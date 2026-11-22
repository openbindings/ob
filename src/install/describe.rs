use super::{Answer, Result, table};
use crate::{json::Json, kinds};
use openbindings::{APPLIED_SPEC_RELEASE, APPLIED_SPEC_REVISION};
use openbindings_http_discovery::COMPANION_VERSION;
use openbindings_invocation::INVOKE_BINDING;
use openbindings_kind_description::{
    CHECK_SOURCE, CancellationToken, DescribeKindRequest, KindDescriptorExt,
};
use openbindings_schema_comparison::{PROFILE_IDENTIFIER, PROFILE_VERSION};
use openbindings_source_pull::PULL_SOURCE;

const DESCRIPTION: &str = "Work with OpenBindings interface documents.";
const HOMEPAGE: &str = "https://openbindings.com";
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const MAINTAINER: &str = "the OpenBindings maintainers";
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Built-in kinds that are previews: their design may still change (the
/// owner's ruling of 2026-11-20 for example.openapi@1). ob says so wherever
/// it describes them.
const PREVIEWS: [&str; 1] = ["example.openapi@1"];
/// Each interface and shared document ob follows or uses: its name, its
/// version as its authority spells it, and the directory of its contract in
/// the interfaces repository. A contract is addressed by its canonical URL,
/// `https://openbindings.com/interfaces/<directory>/<major>.<minor>.json`
/// (the interfaces README; a name is a label, not an identifier). The
/// context document is README-only: it has no contract and no such URL.
const INTERFACES: [(&str, &str, Option<&str>); 7] = [
    (
        "Operation Invoker",
        openbindings_invocation::INTERFACE_VERSION,
        Some("operation-invoker"),
    ),
    (
        "Binding Invoker",
        openbindings_invocation::INTERFACE_VERSION,
        Some("binding-invoker"),
    ),
    (
        "Source Puller",
        openbindings_source_pull::INTERFACE_VERSION,
        Some("source-puller"),
    ),
    (
        "Kind Descriptor",
        openbindings_kind_description::INTERFACE_VERSION,
        Some("kind-descriptor"),
    ),
    (
        "the context document",
        openbindings_context::CONTEXT_VERSION,
        None,
    ),
    ("Delegate Manager", "0.1.0", Some("delegate-manager")),
    ("Software Descriptor", "0.2.0", Some("software-descriptor")),
];
/// An interface's canonical URL: its contract file is named by the major
/// and minor parts of its version.
fn canonical_url(directory: &str, version: &str) -> String {
    let file = version.splitn(3, '.').take(2).collect::<Vec<_>>().join(".");
    format!("https://openbindings.com/interfaces/{directory}/{file}.json")
}
pub(super) fn run(json: bool) -> Result<Answer> {
    // Never open installation state while describing the build.
    super::runtime()?.block_on(describe(&kinds::registry(), json))
}
pub(super) async fn describe(registry: &kinds::Registry, json: bool) -> Result<Answer> {
    let mut rows = vec![vec!["KIND".into(), "SUPPORTS".into(), "PROVIDER".into()]];
    let mut reports = Vec::new();
    for p in registry.iter().filter(|p| p.origin() == "built-in") {
        let error = || super::trouble("cannot read a built-in kind description");
        let request = DescribeKindRequest::new(p.kind()).map_err(|_| error())?;
        let description = p
            .descriptor()
            .describe_kind(request, CancellationToken::new())
            .await
            .map_err(|_| error())?;
        let keys: Vec<_> = description
            .supports()
            .map(|k| k.as_str().map(str::to_owned).ok_or_else(error))
            .collect::<Result<_>>()?;
        let labels = [
            (CHECK_SOURCE, "check"),
            (PULL_SOURCE, "pull"),
            (INVOKE_BINDING, "invoke"),
        ]
        .into_iter()
        .filter_map(|(k, name)| keys.iter().any(|s| s == k).then_some(name))
        .collect::<Vec<_>>()
        .join(", ");
        let preview = PREVIEWS.contains(&p.kind());
        let provider = if preview {
            "built in (preview)"
        } else {
            "built in"
        };
        rows.push(vec![p.kind().to_owned(), labels, provider.into()]);
        let mut report = vec![
            ("kind", Json::string(p.kind())),
            (
                "supports",
                Json::Array(keys.into_iter().map(Json::string).collect()),
            ),
            ("provider", Json::string("built-in")),
        ];
        if preview {
            report.push(("preview", Json::Bool(true)));
        }
        reports.push(Json::Object(report));
    }
    let revision = &APPLIED_SPEC_REVISION[..7];
    if json {
        let named = |(name, version): (&str, &str)| {
            Json::Object(vec![
                ("name", Json::string(name)),
                ("version", Json::string(version)),
            ])
        };
        let interfaces = INTERFACES.map(|(name, version, directory)| {
            let mut fields = vec![
                ("name", Json::string(name)),
                ("version", Json::string(version)),
            ];
            if let Some(directory) = directory {
                fields.push(("url", Json::string(canonical_url(directory, version))));
            }
            Json::Object(fields)
        });
        return Ok(Answer::fields(vec![
            ("name", Json::string("ob")),
            ("version", Json::string(VERSION)),
            ("description", Json::string(DESCRIPTION)),
            ("homepage", Json::string(HOMEPAGE)),
            ("repository", Json::string(REPOSITORY)),
            ("maintainer", Json::string(MAINTAINER)),
            (
                "openbindings",
                Json::Object(vec![
                    ("line", Json::string("0.2")),
                    ("release", Json::string(APPLIED_SPEC_RELEASE)),
                    ("revision", Json::string(revision)),
                ]),
            ),
            ("httpDiscovery", Json::string(COMPANION_VERSION)),
            ("interfaces", Json::Array(interfaces.into())),
            (
                "profiles",
                Json::Array(vec![named((PROFILE_IDENTIFIER, PROFILE_VERSION))]),
            ),
            ("kinds", Json::Array(reports)),
        ]));
    }
    let kinds = if rows.len() == 1 {
        "Built-in kinds   none\n".to_owned()
    } else {
        table(&rows, &[3, 4])
    };
    let [
        operation,
        binding,
        pull,
        descriptor,
        context,
        manager,
        software,
    ] = INTERFACES.map(|(_, version, _)| version);
    let text = format!(
        "ob {VERSION}\n{DESCRIPTION}\n\n\
         Homepage         {HOMEPAGE}\n\
         Repository       {REPOSITORY}\n\
         Maintainer       {MAINTAINER}\n\
         OpenBindings     the 0.2 line; applies {APPLIED_SPEC_RELEASE}, revision {revision}\n\
         HTTP Discovery   {COMPANION_VERSION}\n\
         Interfaces       Operation Invoker {operation}, Binding Invoker {binding},\n\
         {indent}Source Puller {pull}, Kind Descriptor {descriptor}, the context\n\
         {indent}document {context}, Delegate Manager {manager},\n\
         {indent}Software Descriptor {software}\n\
         Profiles         {PROFILE_IDENTIFIER} {PROFILE_VERSION}\n\n{kinds}",
        indent = "                 "
    );
    Ok(Answer::text(text).hint("ob kind list shows current support, delegates included"))
}
