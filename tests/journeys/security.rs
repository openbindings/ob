use super::{
    http::{Reply, Wire},
    openapi::*,
    programs,
    runner::{DOC, Journey, Report},
};
use serde_json::{Value, json};

const TOKEN: &str = "journey-test-bearer";
const HEADER: &str = "journey-test-label";
const QUERY: &str = "journey-test-query";
const COOKIE: &str = "journey-test-cookie";
const BASIC: &str = "journey-pass";
const ENCODED: &str = "dXNlcjpqb3VybmV5LXBhc3M=";

#[test]
#[ignore = "requires loopback for a redirect that drops the query credential"]
fn a_same_origin_redirect_explains_a_dropped_query_credential() {
    let mut j = Journey::new("explain the query credential omitted on a redirect", 1);
    j.protect(&[QUERY, TOKEN]);
    let host = &j.servers[0];
    let mut spec = api("3.1.0", &host.url, json!({"/read":{"get":empty("read")}}));
    spec["components"] = json!({"securitySchemes":{
        "key":{"type":"apiKey","in":"query","name":"key"},
        "bear":{"type":"http","scheme":"bearer"}
    }});
    for send_bearer in [false, true] {
        spec["security"] = if send_bearer {
            json!([{"key":[],"bear":[]}])
        } else {
            json!([{"key":[]}])
        };
        let doc = if send_bearer { "both.obi.json" } else { DOC };
        if send_bearer {
            j.run(&["init", doc], 0);
        }
        j.file("service.json", spec.to_string());
        j.run(
            &[
                "source",
                "add",
                doc,
                "kiln",
                "--from",
                "service.json",
                "--pull",
            ],
            0,
        );
        j.input(
            &["context", "set", doc, "kiln", "-"],
            Some(&json!({"credentials":{(&host.url):{"key":QUERY,"bear":TOKEN}}}).to_string()),
            0,
        );
        let add_bearer = |wire: Wire| {
            if send_bearer {
                wire.field("authorization", format!("Bearer {TOKEN}"))
            } else {
                wire
            }
        };
        for flags in [&[][..], &["-Fjson"][..]] {
            host.expect(
                add_bearer(Wire::new("GET", format!("/read?key={QUERY}"), "*/*")),
                Reply::new(302, "").field("Location", "/next"),
            );
            host.expect(
                add_bearer(Wire::new("GET", "/next", "*/*")),
                Reply::new(401, ""),
            );
            let result = j.run(&[&["invoke", doc, "read", "--no-input"], flags].concat(), 1);
            let what = if send_bearer {
                "no query credential"
            } else {
                "no credential"
            };
            let detail = format!(
                "{what} was sent on the final request to {0}/next (request 2). The redirect from {0} to {0} dropped the query credential at request 2 (OA31-115)",
                host.url
            );
            let step = "Use a binding for the redirect's destination";
            assert_eq!(result.err.matches(step).count(), 1, "{}", result.err);
            assert!(!result.err.contains("Correct binding data"));
            if flags.is_empty() {
                result.says(&[
                    &detail,
                    "Query credentials are not sent again after a redirect (OA31-115)",
                ]);
            } else {
                let report: serde_json::Value =
                    serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
                assert!(
                    report["details"]
                        .as_array()
                        .unwrap()
                        .contains(&json!(detail))
                );
                assert_eq!(report["diagnostic"]["credentialSent"], send_bearer);
                assert_eq!(
                    report["diagnostic"]["remedy"],
                    json!({"kind":"service", "target":"the redirect that dropped the query credential"})
                );
            }
        }
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback for two credentialed attempts"]
fn a_second_rejection_masks_the_first_attempts_credential() {
    let mut j = Journey::new("mask both credentials across a retry", 1);
    let next = "second-rejected-key";
    j.protect(&[HEADER, TOKEN, next]);
    let service = &j.servers[0];
    let mut spec = api(
        "3.1.0",
        &service.url,
        json!({"/read":{"get":empty("read")}}),
    );
    spec["components"] = json!({"securitySchemes":{
        "tag":{"type":"apiKey","in":"header","name":"X-Kiln-Key"},
        "bear":{"type":"http","scheme":"bearer"}
    }});
    spec["security"] = json!([{"tag":[]},{"bear":[]}]);
    add(&j, &spec);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(
            &json!({"security":["tag"],"credentials":{(&service.url):{"tag":HEADER,"bear":TOKEN}}})
                .to_string(),
        ),
        0,
    );
    let ask = "tag (not echoed):";
    for options in [&[][..], &["-Fjson", "--frames"][..]] {
        for (key, content) in [
            (HEADER, format!("rejected {HEADER}")),
            (next, format!("rejected {HEADER} and {next}")),
        ] {
            service.expect(
                Wire::new("GET", "/read", "*/*").field("x-kiln-key", key),
                Reply::new(401, content),
            );
        }
        let result = j.terminal(
            &[&["invoke", DOC, "read"][..], options].concat(),
            &[(ask, next), ("[Y/n] ", "n"), (ask, ""), (ask, "")],
            3,
        );
        assert!(!result.err.contains("content: rejected"));
        assert!(!result.err.contains("rejected <masked>"));
        // The other login's credential is held, and neither asked for nor sent.
        assert!(!result.err.contains("bear (not echoed)"), "{}", result.err);
        if !options.is_empty() {
            let report: Value = serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
            assert!(report["diagnostic"].get("content").is_none());
            assert_eq!(report["diagnostic"]["status"], 401);
            let frame: Value = serde_json::from_str(result.out.lines().last().unwrap()).unwrap();
            assert_eq!(frame["error"]["code"], "CONTEXT_REQUIRED");
        }
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback for a rejection of a stored operation choice"]
fn a_rejected_operation_choice_does_not_switch_credentials() {
    let mut j = Journey::new(
        "keep the operation's election after a rejected credential",
        1,
    );
    const REPLACEMENT: &str = "journey-test-new-key";
    j.protect(&[HEADER, TOKEN, REPLACEMENT]);
    let service = &j.servers[0];
    let mut spec = api(
        "3.1.0",
        &service.url,
        json!({"/pets/{petId}":{"get":empty("getPetById")}}),
    );
    spec["paths"]["/pets/{petId}"]["get"]["parameters"] =
        json!([{"name":"petId","in":"path","required":true,"schema":{"type":"integer"}}]);
    spec["components"] = json!({"securitySchemes":{
        "api_key":{"type":"apiKey","in":"header","name":"api_key"},
        "petstore_auth":{"type":"http","scheme":"bearer"}
    }});
    spec["security"] = json!([{"petstore_auth":[]},{"api_key":[]}]);
    add(&j, &spec);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(
            &json!({
                "server":{"baseUrl":service.url},
                "security":["petstore_auth"],
                "credentials":{(&service.url):{"api_key":HEADER,"petstore_auth":TOKEN}}
            })
            .to_string(),
        ),
        0,
    );
    j.input(
        &[
            "context",
            "set",
            DOC,
            "kiln",
            "--operation",
            "getPetById",
            "-",
        ],
        Some(r#"{"security":["api_key"]}"#),
        0,
    );
    let request = ["invoke", DOC, "getPetById", "--input", r#"{"petId":3}"#];
    let reject = || {
        service.expect(
            Wire::new("GET", "/pets/3", "*/*").field("api_key", HEADER),
            Reply::new(401, format!("rejected {HEADER}")),
        );
    };
    let check_repairs = |result: super::runner::Report| {
        result.says(&[
            "CONTEXT_REQUIRED",
            "rejected the credentials for api_key",
            &format!("ob context set {DOC} kiln - replaces the stored object"),
            &format!(
                "ob context set {DOC} kiln --operation getPetById - replaces the stored choice"
            ),
        ]);
        assert!(!result.err.contains("content: rejected"));
        assert!(
            !result
                .err
                .contains("rejected the credentials for petstore_auth")
        );
    };
    reject();
    let result = j.run(&[&request[..], &["-Fjson", "--frames"]].concat(), 3);
    let report: serde_json::Value =
        serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["diagnostic"]["schemes"], json!(["api_key"]));
    assert_eq!(
        report["challenge"]["schema"]["oneOf"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let frame: serde_json::Value =
        serde_json::from_str(result.out.lines().last().unwrap()).unwrap();
    assert_eq!(frame["error"]["code"], "CONTEXT_REQUIRED");
    check_repairs(result);

    j.file(
        "explicit.json",
        json!({
            "security":["api_key"],
            "credentials":{(&service.url):{"api_key":HEADER,"petstore_auth":TOKEN}}
        })
        .to_string(),
    );
    reject();
    let explicit = j.run(
        &[&request[..], &["--context", "@explicit.json"]].concat(),
        3,
    );
    explicit.says(&[
        "rejected the credentials for api_key",
        "correct the object in explicit.json",
    ]);
    assert!(!explicit.err.contains("ob context set"));

    {
        reject();
        check_repairs(j.terminal(&[&request[..], &["--no-input"]].concat(), &[], 3));
        reject();
        service.expect(
            Wire::new("GET", "/pets/3", "*/*").field("api_key", REPLACEMENT),
            Reply::new(204, ""),
        );
        let result = j.terminal(
            &request,
            &[
                ("api_key (not echoed):", REPLACEMENT),
                ("once used? [Y/n] ", "y"),
            ],
            0,
        );
        result.says(&["rejected the credentials for api_key", "stored context"]);
        assert!(!result.err.contains("1) "));
        assert!(!result.err.contains("petstore_auth (not echoed):"));
        service.expect(
            Wire::new("GET", "/pets/3", "*/*").field("api_key", REPLACEMENT),
            Reply::new(204, ""),
        );
        j.run(&request, 0);
    }
    j.finish();
}

fn add_bearer_read(j: &Journey) {
    let mut spec = api(
        "3.1.0",
        &j.servers[0].url,
        json!({"/read":{"get":empty("read")}}),
    );
    spec["components"] = json!({"securitySchemes":{"bear":{"type":"http","scheme":"bearer"}}});
    spec["security"] = json!([{"bear":[]}]);
    add(j, &spec);
}

#[test]
#[ignore = "requires a terminal and a loopback origin for bearer credentials"]
fn an_unsendable_terminal_answer_reports_it_was_not_stored() {
    let mut j = Journey::new("refuse an unsendable terminal credential", 1);
    j.protect(&[TOKEN]);
    add_bearer_read(&j);
    let invalid = format!("{TOKEN} ");
    j.terminal(
        &["invoke", DOC, "read"],
        &[("not echoed):", &invalid), ("once used? [Y/n] ", "y")],
        3,
    )
    .says(&[
        "credential-unsendable",
        "the answer was not stored because no request carried it",
    ]);
    let report = j.run(&["context", "list", DOC, "kiln", "-Fjson"], 0).json();
    assert_eq!(report["contexts"], json!([]));
    j.finish();
}

#[test]
#[ignore = "requires loopback to verify the repaired context reaches the stored destination"]
fn the_stored_credential_repair_keeps_other_members() {
    let mut j = Journey::new(
        "repair a stored credential and preserve the server choice",
        1,
    );
    j.protect(&[TOKEN]);
    add_bearer_read(&j);
    let service = &j.servers[0];
    let invalid = format!("{TOKEN} ");
    let args = ["context", "set", DOC, "kiln", "-"];
    let stored = |token: &str| {
        json!({
            "server":{"baseUrl":format!("{}/override", service.url)},
            "credentials":{(&service.url):{"bear":token}},
        })
        .to_string()
    };
    j.input(&args, Some(&stored(&invalid)), 0);
    let repair = call(&j, "read", &[], 3);
    repair.says(&[
        "credential-unsendable",
        &format!(
            "correct /credentials/{}/bear in the replacement",
            service.url.replace('/', "~1")
        ),
        &format!("ob context set {DOC} kiln - replaces the stored object"),
        r#"Carry forward the parts of "credentials" and "server" the replacement should keep"#,
        &format!("ob context remove {DOC} kiln removes the stored object"),
    ]);
    j.input(&args, Some(&stored(TOKEN)), 0);
    service.expect(
        Wire::new("GET", "/override/read", "*/*").field("authorization", format!("Bearer {TOKEN}")),
        Reply::new(204, ""),
    );
    call(&j, "read", &[], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for credentialed operations"]
fn context_and_schemes() {
    let mut j = Journey::new("store credentials and choose security per operation", 1);
    j.protect(&[TOKEN, HEADER, QUERY, COOKIE, BASIC, ENCODED]);
    let service = &j.servers[0];
    let mut schemes = json!({"bear":{"type":"http","scheme":"bearer"},"basic":{"type":"http","scheme":"basic"},
      "tag":{"type":"apiKey","in":"header","name":"X-Kiln-Key"},"ticket":{"type":"apiKey","in":"query","name":"key"},
      "jar":{"type":"apiKey","in":"cookie","name":"jar"},"cert":{"type":"mutualTLS"}});
    let authority = service.url.replace("http:", "https:");
    let token_url = format!("{authority}/token");
    schemes["machine"] =
        json!({"type":"oauth2","flows":{"clientCredentials":{"tokenUrl":token_url,"scopes":{}}}});
    schemes["password"] =
        json!({"type":"oauth2","flows":{"password":{"tokenUrl":token_url,"scopes":{}}}});
    schemes["identity"] =
        json!({"type":"openIdConnect","openIdConnectUrl":format!("{authority}/issuer")});
    let mut paths = json!({});
    for scheme in [
        "bear", "basic", "tag", "ticket", "jar", "machine", "password", "identity", "cert",
    ] {
        let mut op = empty(scheme);
        op["security"] = json!([{(scheme):[]}]);
        paths[format!("/{scheme}")] = json!({"get":op});
    }
    let mut public = empty("public");
    public["security"] = json!([]);
    public["parameters"] =
        json!([{"name":"page","in":"query","required":true,"schema":{"type":"integer"}}]);
    paths["/public"] = json!({"get":public});
    let mut alt = empty("choose");
    alt["security"] = json!([{"cert":[]},{"missing":[]},{"bear":[]},{"tag":[]}]);
    paths["/choose"] = json!({"get":alt});
    let mut spec = api("3.1.0", &service.url, paths);
    spec["components"] = json!({"securitySchemes":schemes});
    spec["security"] = json!([{"bear":[]}]);
    add(&j, &spec).says(&[
        "cert",
        "mutualTLS",
        "a client certificate this implementation does not hold (OA31-098)",
    ]);
    assert!(j.obi()["operations"].get("cert").is_none());
    // This preflight sends nothing and needs no operation input or credentials.
    j.file(
        "remote.json",
        r#"{"server":{"baseUrl":"http://remote.invalid"}}"#,
    );
    let refused = call(&j, "bear", &["--preflight", "--context", "@remote.json"], 3);
    refused.says(&[
        "bear.kiln would refuse the call: security-unusable:",
        "requires HTTPS",
        "set server.baseUrl in context to the service's HTTPS base URL",
        "ERR_REFUSED",
    ]);
    assert!(!refused.err.contains("source pull"));
    let refused = call(&j, "bear", &["--context", "@remote.json", "-Fjson"], 3);
    let report: serde_json::Value =
        serde_json::from_str(refused.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["code"], "ERR_REFUSED");
    assert_eq!(report["diagnostic"]["kind"], KIND31);
    assert_eq!(report["diagnostic"]["method"], "GET");
    assert!(report["diagnostic"].get("request").is_none());
    assert!(report.get("method").is_none());
    let pre = call(&j, "machine", &["--preflight"], 3);
    assert_eq!(pre.json()["binding"], "machine.kiln");
    pre.says(&["machine", "CONTEXT_REQUIRED"]);
    assert!(!pre.err.contains("open a browser"));
    {
        let report = j.terminal(
            &["invoke", DOC, "machine", "--preflight"],
            &[("not echoed):", TOKEN), ("[Y/n] ", "n")],
            0,
        );
        assert!(!report.err.contains("Sign in through your browser"));
        let report = j.terminal(
            &["invoke", DOC, "identity", "--preflight"],
            &[("[y/N] ", "n"), ("not echoed):", TOKEN), ("[Y/n] ", "n")],
            0,
        );
        report.says(&["Sign in through your browser"]);
    }
    let context = json!({"credentials":{(&service.url):{"bear":TOKEN,"basic":{"username":"user","password":BASIC},"tag":HEADER,
      "ticket":QUERY,"jar":COOKIE,"machine":TOKEN,"password":TOKEN,"identity":TOKEN}}});
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&context.to_string()),
        0,
    );
    let choice = call(&j, "choose", &["--preflight", "-Fjson"], 3);
    let report: serde_json::Value =
        serde_json::from_str(choice.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        report["diagnostic"]["reason"],
        "openbindings.openapi.security-choice"
    );
    let list = j.run(&["context", "list", DOC, "-F", "json"], 0).json();
    assert_eq!(
        list["contexts"][0]["context"]["credentials"][&service.url]["bear"],
        json!({"masked":true})
    );
    for (scheme, header, value) in [
        ("bear", "authorization", format!("Bearer {TOKEN}")),
        ("basic", "authorization", format!("Basic {ENCODED}")),
        ("tag", "x-kiln-key", HEADER.into()),
        ("jar", "cookie", format!("jar={COOKIE}")),
        ("ticket", "", "".into()),
        ("machine", "authorization", format!("Bearer {TOKEN}")),
        ("password", "authorization", format!("Bearer {TOKEN}")),
        ("identity", "authorization", format!("Bearer {TOKEN}")),
    ] {
        let path = if scheme == "ticket" {
            format!("/ticket?key={QUERY}")
        } else {
            format!("/{scheme}")
        };
        let mut wire = Wire::new("GET", path, "*/*");
        if !header.is_empty() {
            wire = wire.field(header, value);
        }
        service.expect(wire, Reply::new(204, ""));
        assert!(call(&j, scheme, &[], 0).out.is_empty());
    }
    j.input(
        &["context", "set", DOC, "kiln", "--operation", "choose", "-"],
        Some(r#"{"security":["tag"]}"#),
        0,
    );
    service.expect(
        Wire::new("GET", "/choose", "*/*").field("x-kiln-key", HEADER),
        Reply::new(204, ""),
    );
    call(&j, "choose", &[], 0);
    let mut wrong = context.clone();
    wrong["security"] = json!(["ticket"]);
    j.file("wrong.json", wrong.to_string());
    call(&j, "choose", &["--context", "@wrong.json"], 3).says(&["security", "alternative"]);
    j.file("page.json", r#"{"page":3}"#);
    for from in ["@page.json", "-"] {
        service.expect(
            Wire::new("GET", "/public?page=3", "*/*"),
            Reply::new(204, ""),
        );
        let result = j.input(
            &["invoke", DOC, "public", "--no-input", "--input", from],
            Some(r#"{"page":3}"#),
            0,
        );
        assert!(!result.err.contains("anonymous alternative replaces"));
    }
    service.expect(
        Wire::new("GET", "/bear", "*/*").field("authorization", format!("Bearer {TOKEN}")),
        Reply::new(401, "renew"),
    );
    let refused = call(&j, "bear", &[], 3);
    refused.says(&["401", "bear", "context set"]);
    assert!(!refused.err.contains("--preflight"));
    let mut shared = context.clone();
    shared["security"] = json!(["bear", "tag"]);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&shared.to_string()),
        0,
    );
    // Two logins together are another choice than one of them alone.
    let both = "the security choice stored for source kiln ([\"bear\",\"tag\"]) was not used, because this operation does not offer it";
    for args in [&["--preflight"][..], &[]] {
        let report = call(&j, "tag", args, 3);
        report.says(&["CONTEXT_REQUIRED"]);
        assert_eq!(report.err.matches(both).count(), 1, "{}", report.err);
    }
    let report = call(&j, "public", &["--preflight"], 0);
    assert!(!report.err.contains("needs"), "{}", report.err);
    service.expect(
        Wire::new("GET", "/public?page=3", "*/*"),
        Reply::new(204, ""),
    );
    call(&j, "public", &["--input", "@page.json"], 0);
    j.input(
        &["context", "set", DOC, "kiln", "--operation", "public", "-"],
        Some(r#"{"security":["tag"]}"#),
        0,
    );
    call(&j, "public", &["--preflight"], 3)
        .says(&["stored security choice", "--operation public -"]);
    j.file("shared.json", shared.to_string());
    let refused = call(&j, "tag", &["--context", "@shared.json"], 3);
    refused.says(&["CONTEXT_REQUIRED"]);
    assert!(!refused.err.contains(both));
    j.run(&["context", "remove", DOC, "kiln"], 0);
    call(&j, "bear", &[], 3).says(&["CONTEXT_REQUIRED"]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback origin for OpenAPI credentials"]
fn context_lists_short_rows_and_names_noncanonical_credential_keys() {
    let mut j = Journey::new(
        "inspect stored context without padding or credential leaks",
        1,
    );
    j.protect(&[TOKEN, "private-user", "private-password"]);
    let host = &j.servers[0];
    let mut spec = api("3.1.2", &host.url, json!({"/read":{"get":empty("read")}}));
    spec["components"] = json!({
        "securitySchemes":{"bear":{"type":"http","scheme":"bearer"}}
    });
    spec["security"] = json!([{"bear":[]}]);
    add(&j, &spec);
    let mut doc = j.obi();
    doc["sources"]["tiny"] = doc["sources"]["kiln"].clone();
    j.file(DOC, doc.to_string());

    let slash = format!("{}/", host.url);
    let private = host.url.replace("://", "://private-user:private-password@");
    for (key, expected) in [(&slash, &slash), (&private, &host.url)] {
        let value = json!({"credentials":{(key):{"bear":TOKEN}}}).to_string();
        let saved = j.input(&["context", "set", DOC, "kiln", "-"], Some(&value), 0);
        saved.says(&[&format!(
            r#"credentials key "{expected}" is not a canonical origin"#
        )]);
        assert!(!saved.err.contains("private-"));
        let refused = call(&j, "read", &["-Fjson"], 3);
        refused.says(&["credentials-origin-invalid", expected]);
        let report: serde_json::Value =
            serde_json::from_str(refused.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["diagnostic"]["credentialOrigin"], *expected);
        assert!(!refused.err.contains("private-"));
    }

    let mut schemes = json!({});
    for i in 0..6 {
        schemes[format!("member-{i}-with-a-long-name")] = json!(TOKEN);
    }
    let long = "x".repeat(240);
    schemes[&long] = json!(TOKEN);
    for (source, input) in [
        ("kiln", json!({"credentials":{(&host.url):schemes}})),
        ("tiny", json!({"server":{}})),
    ] {
        j.input(
            &["context", "set", DOC, source, "-"],
            Some(&input.to_string()),
            0,
        );
    }
    let list = ["context", "list", DOC];
    let wide = j.at_columns(&list, "1000").out;
    let member_column = wide.lines().next().unwrap().find("MEMBERS").unwrap();
    let members = &wide.lines().nth(1).unwrap()[member_column..];
    assert!(members.contains(&long));
    assert!(members.contains("member-5-with-a-long-name"));
    let mut counts = Vec::new();
    for (columns, width) in [("80", 80), ("", 160)] {
        let listing = j.at_columns(&list, columns).out;
        let lines: Vec<_> = listing.lines().collect();
        assert!(
            lines.iter().all(|line| line.chars().count() <= width),
            "{listing}"
        );
        assert_eq!(lines[0], wide.lines().next().unwrap());
        assert!(lines.last().unwrap().ends_with("server {}"));
        let continuation = " ".repeat(member_column);
        assert!(
            lines[2..lines.len() - 1]
                .iter()
                .all(|s| s.starts_with(&continuation))
        );
        let joined: String = lines[1..lines.len() - 1]
            .iter()
            .map(|s| &s[member_column..])
            .collect();
        assert_eq!(joined.replace(' ', ""), members.replace(' ', ""));
        counts.push(lines.len());
    }
    assert!(counts[0] > counts[1]);
    let json = ["context", "list", DOC, "-Fjson"];
    assert_eq!(
        j.at_columns(&json, "50").out,
        j.at_columns(&json, "1000").out
    );
    j.finish();
}

#[test]
#[ignore = "requires two loopback origins for redirect chains"]
fn redirected_operations() {
    for version in ["3.0.4", "3.1.2"] {
        let mut j = Journey::new(format!("redirect a local bearer call on {version}"), 2);
        j.protect(&[TOKEN, HEADER]);
        let start = &j.servers[0];
        let other = &j.servers[1];
        let mut read = empty("read");
        read["parameters"] = json!([{"in":"header","name":"X-Label","schema":{"type":"string"}}]);
        let mut post = empty("write");
        body(&mut post, JSON, json!({"type":"integer"}));
        let mut doc = api(
            version,
            &start.url.replace("127.0.0.1", "localhost"),
            json!({"/items":{"get":read,"post":post}}),
        );
        let origin = doc["servers"][0]["url"].as_str().unwrap().to_owned();
        doc["components"] = json!({"securitySchemes":{"bear":{"type":"http","scheme":"bearer"}}});
        doc["security"] = json!([{"bear":[]}]);
        add(&j, &doc);
        j.input(
            &["context", "set", DOC, "kiln", "-"],
            Some(&json!({"credentials":{(&origin):{"bear":TOKEN}}}).to_string()),
            0,
        );
        let bearer = |r: Wire| r.field("authorization", format!("Bearer {TOKEN}"));
        let moved = |status, target: String| Reply::new(status, "").field("Location", target);
        // The destination echoes a value from the first request into its host.
        let shown = other.url.replace("127.0.0.1", "<masked>");
        for (status, format) in [(401, ""), (401, "-Fjson"), (403, "-Fjson")] {
            start.expect(
                bearer(Wire::new("GET", "/items", "*/*")).field("x-label", "127.0.0.1"),
                moved(302, format!("{}/private", other.url)),
            );
            other.expect(Wire::new("GET", "/private", "*/*"), Reply::new(status, ""));
            let mut args = vec!["--input", r#"{"X-Label":"127.0.0.1"}"#];
            if !format.is_empty() {
                args.push(format);
            }
            let result = call(&j, "read", &args, 1);
            assert!(!result.err.contains(&other.url), "{}", result.err);
            let line = format!(
                "no credential was sent on the final request to {shown}/private (request 2). The redirect from {origin} to {shown} crossed origins at request 2 (OA31-115)"
            );
            if format.is_empty() {
                result.says(&[
                    &format!("{shown} answered with status 401"),
                    &format!("\n  {line}\n"),
                    &format!(
                        "bind directly to {shown}/private and supply credentials for its origin"
                    ),
                ]);
            } else {
                let error: serde_json::Value =
                    serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
                assert_eq!(error["code"], "openbindings.openapi.status");
                assert_eq!(error["diagnostic"]["origin"], shown);
                assert_eq!(
                    error["diagnostic"]["redirectedFrom"],
                    json!([{"origin":origin,"request":"GET /items","status":302}])
                );
                assert!(error["diagnostic"].get("redirectOrigin").is_none());
                assert_eq!(
                    error["diagnostic"]["credentialSent"].as_bool(),
                    (status == 401).then_some(false)
                );
                let present = error["details"]
                    .as_array()
                    .is_some_and(|lines| lines.contains(&json!(line)));
                assert_eq!(present, status == 401);
                let remedy = if status == 401 {
                    json!({"kind":"service", "target":"the redirect across origins"})
                } else {
                    json!({"kind":"service", "target":"the response with status 403"})
                };
                assert_eq!(error["diagnostic"]["remedy"], remedy);
            }
        }
        for status in [301, 302, 303, 307, 308] {
            // Check the grant at the source, a same-origin hop, another origin
            // and a return to the original origin in a single call.
            let read = |target| bearer(Wire::new("GET", target, "*/*")).field("x-label", HEADER);
            start.expect(read("/items"), moved(status, "/next".into()));
            start.expect(read("/next"), moved(status, format!("{}/read", other.url)));
            other.expect(
                Wire::new("GET", "/read", "*/*"),
                moved(status, format!("{origin}/back")),
            );
            start.expect(Wire::new("GET", "/back", "*/*"), Reply::new(204, ""));
            let returned = call(
                &j,
                "read",
                &["--input", &json!({"X-Label":HEADER}).to_string()],
                0,
            );
            assert!(!returned.err.contains("content from"));
            start.expect(
                bearer(Wire::new("POST", "/items", "*/*").body(JSON, "8")),
                moved(status, format!("{}/new", other.url)),
            );
            if matches!(status, 307 | 308) {
                if status == 307 {
                    let ended = j.terminal(
                        &["invoke", DOC, "write", "--input", r#"{"payload":8}"#],
                        &[(" [y/N] ", "<Ctrl-D>")],
                        1,
                    );
                    ended.says(&[
                        "terminal input ended before you confirmed resending the request body",
                        "received status 307",
                        "hint: answer at a terminal to resend the body, refresh the source, or set server.baseUrl to the new base URL in context",
                    ]);
                    start.expect(
                        bearer(Wire::new("POST", "/items", "*/*").body(JSON, "8")),
                        moved(status, format!("{}/new", other.url)),
                    );
                    let cancelled = j.terminal(
                        &[
                            "invoke",
                            DOC,
                            "write",
                            "--input",
                            r#"{"payload":8}"#,
                            "-Fjson",
                        ],
                        &[(" [y/N] ", "<Ctrl-C>")],
                        130,
                    );
                    let report: serde_json::Value =
                        serde_json::from_str(cancelled.err.lines().last().unwrap()).unwrap();
                    assert_eq!(report["mayHaveTakenEffect"], true);
                    assert_eq!(report["code"], "ERR_CANCELLED");
                    start.expect(
                        bearer(Wire::new("POST", "/items", "*/*").body(JSON, "8")),
                        moved(status, format!("{}/new", other.url)),
                    );
                }
                let args = ["--yes", "--input", r#"{"payload":8}"#];
                let text = call(&j, "write", &args, 1);
                text.says(&["confirmation at a terminal"]);
                assert!(!text.err.contains("TransportFailure") && !text.err.contains("NotSent"));
                start.expect(
                    bearer(Wire::new("POST", "/items", "*/*").body(JSON, "8")),
                    moved(status, format!("{}/new", other.url)),
                );
                let json = call(&j, "write", &[&args[..], &["-Fjson"]].concat(), 1);
                let error: serde_json::Value =
                    serde_json::from_str(json.err.lines().last().unwrap()).unwrap();
                let headline = error["message"].as_str().unwrap();
                assert!(
                    text.err
                        .contains(&format!("error: {headline} (ERR_EXECUTION_FAILED)"))
                );
                assert_eq!(
                    error["diagnostic"]["clientCause"]["reason"],
                    "body-resend-needs-confirmation"
                );
                assert_eq!(
                    error["diagnostic"]["clientCause"]["code"],
                    "RedirectResendNotConfirmed"
                );
                assert_eq!(error["diagnostic"]["status"], status);
                assert_eq!(error["diagnostic"]["origin"], origin);
                assert_eq!(error["diagnostic"]["redirectOrigin"], other.url);
            } else {
                other.expect(Wire::new("GET", "/new", "*/*"), Reply::new(204, ""));
                let report = call(&j, "write", &["--input", r#"{"payload":8}"#], 0);
                let note = format!(
                    "content from {}, where a redirect from {origin} led",
                    other.url
                );
                assert_eq!(report.err.lines().filter(|line| *line == note).count(), 1);
                assert!(!report.out.contains(&note));
            }
        }
        j.finish();
    }
}

#[test]
#[ignore = "requires a loopback socket and a terminal for credential prompts"]
fn terminal_credential() {
    let mut j = Journey::new("answer a real terminal credential challenge", 1);
    j.protect(&[TOKEN]);
    let service = &j.servers[0];
    let mut spec = api(
        "3.1.1",
        &service.url,
        json!({"/tags":{"get":empty("tags")}}),
    );
    spec["components"] =
        json!({"securitySchemes":{"tag":{"type":"apiKey","in":"header","name":"X-Kiln-Key"}}});
    spec["security"] = json!([{"tag":[]}]);
    add(&j, &spec);
    let args = ["invoke", DOC, "tags"];
    j.terminal(&args, &[("not echoed):", ""), ("not echoed):", "")], 3)
        .says(&["press Enter again to stop", "no value was given"]);
    let wire = || Wire::new("GET", "/tags", "*/*").field("x-kiln-key", TOKEN);
    for _ in 0..3 {
        service.expect(wire(), Reply::new(401, "expired"));
    }
    j.terminal(
        &args,
        &[("not echoed):", TOKEN), ("[Y/n] ", "n")].repeat(3),
        3,
    )
    .says(&["401", "asked 3 times"]);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&json!({"credentials":{(&service.url):{"typo":"unused-value"}}}).to_string()),
        0,
    );
    for _ in 0..2 {
        service.expect(wire(), Reply::new(401, "expired"));
    }
    let repeated = j.terminal(
        &args,
        &[
            ("not echoed):", TOKEN),
            ("[Y/n] ", "n"),
            ("not echoed):", TOKEN),
            ("[Y/n] ", "n"),
            ("not echoed):", "<Ctrl-D>"),
        ],
        3,
    );
    assert_eq!(
        repeated
            .err
            .matches("stored credential scheme names for this origin")
            .count(),
        1
    );
    j.run(&["context", "remove", DOC, "kiln"], 0);
    service.expect(wire(), Reply::new(401, "expired"));
    j.terminal(
        &args,
        &[
            ("not echoed):", TOKEN),
            ("once used? [Y/n] ", "y"),
            ("not echoed):", "<Ctrl-C>"),
        ],
        130,
    );
    let report = j.run(&["context", "list", DOC, "kiln", "-Fjson"], 0).json();
    assert_eq!(report["contexts"], json!([]));
    j.terminal(
        &["invoke", DOC, "tags", "--preflight"],
        &[("not echoed):", TOKEN), ("[Y/n] ", "y")],
        0,
    )
    .says(&["stored context"]);
    j.run(&["context", "remove", DOC, "kiln"], 0);
    service.expect(wire(), Reply::new(204, ""));
    j.terminal(&args, &[("not echoed):", TOKEN), ("[Y/n] ", "y")], 0);
    service.expect(wire(), Reply::new(204, ""));
    call(&j, "tags", &[], 0);
    j.finish();
}

fn answer_stored_choice(wrong_origin: bool) {
    const STAFF: &str = "private-staff-key";
    const LEGACY: &str = "private-legacy-key";
    const PARKED: &str = "private-other-origin-key";
    const ELSEWHERE: &str = "https://elsewhere.test";
    let mut j = Journey::new("answer the teams challenge and use both stored keys", 1);
    j.protect(&[STAFF, LEGACY, PARKED]);
    let host = &j.servers[0];
    let mut doc: serde_json::Value = serde_json::from_str(
        &include_str!("../fixtures/keys.obi.json").replace("http://127.0.0.1:19800", &host.url),
    )
    .unwrap();
    let mut stored =
        json!({"security":["staffKey"],"credentials":{(&host.url):{"staffKey":STAFF}}});
    if wrong_origin {
        stored["credentials"][ELSEWHERE] = json!({"legacyKey":PARKED});
        // People also offers the new key, which no rejection of the stored choice may elect.
        doc["sources"]["api"]["data"]["document"]["paths"]["/people"]["get"]["security"] =
            json!([{"staffKey":[]},{"legacyKey":[]}]);
    }
    j.file(DOC, doc.to_string());
    j.input(
        &["context", "set", DOC, "api", "-"],
        Some(&stored.to_string()),
        0,
    );
    let preflight = call(&j, "listTeams", &["--preflight", "-Fjson"], 3);
    let report: serde_json::Value =
        serde_json::from_str(preflight.err.lines().last().unwrap()).unwrap();
    let reason = if wrong_origin {
        "credential-origin"
    } else {
        "missing"
    };
    assert_eq!(
        report["diagnostic"]["reason"],
        format!("openbindings.openapi.{reason}")
    );
    let challenge = &preflight.json()["challenge"];
    assert_eq!(challenge, &report["challenge"]);
    assert_eq!(challenge["schema"]["title"], "legacyKey");
    let message = format!(
        "Supply the credentials of one security alternative for {}.",
        host.url
    );
    assert_eq!(challenge["message"], message);
    let hint = preflight
        .err
        .lines()
        .find(|line| line.starts_with("hint:"))
        .unwrap();
    assert!(hint.contains(&format!(r#""staffKey" for "{}""#, host.url)));
    if wrong_origin {
        assert!(hint.contains(&format!(r#""legacyKey" for "{ELSEWHERE}""#)));
        assert_eq!(
            report["diagnostic"]["credentialOrigins"],
            json!([{"scheme":"legacyKey","givenFor":[ELSEWHERE],"neededFor":host.url}])
        );
    }

    let teams = || Wire::new("GET", "/api/teams", JSON).field("x-legacy-key", LEGACY);
    let reply = || json_reply(&json!({"ok":true}));
    host.expect(teams(), reply());
    let terminal = j.terminal(
        &["invoke", DOC, "listTeams"],
        &[
            ("legacyKey (not echoed):", LEGACY),
            ("3) do not store", "2"),
        ],
        0,
    );
    terminal.says(&[
        "listTeams.api needs more context",
        &message,
        "stored context",
    ]);
    assert_eq!(terminal.json(), json!({"ok":true}));
    if wrong_origin {
        terminal.says(&[&format!(
            "credentials for legacyKey are given for {ELSEWHERE}. This request needs {}",
            host.url
        )]);
    }

    // Answering chose the other login, here for Teams alone: the source-wide
    // choice is as it was, and Teams uses the one that was given for it.
    let held = j.run(&["context", "list", DOC, "api", "-Fjson"], 0).json();
    assert_eq!(
        held["contexts"][0]["choices"]["listTeams"]["security"],
        json!(["legacyKey"]),
        "{held}"
    );
    assert_eq!(
        held["contexts"][0]["context"]["security"],
        json!(["staffKey"])
    );
    host.expect(teams(), reply());
    assert_eq!(call(&j, "listTeams", &[], 0).json(), json!({"ok":true}));
    let people = Wire::new("GET", "/api/people", JSON).field("x-staff-key", STAFF);
    if wrong_origin {
        // One request: the recorder's count catches a second.
        host.expect(people, Reply::new(401, ""));
        let refused = call(&j, "listPeople", &[], 3);
        refused.says(&["rejected the credentials for staffKey"]);
        assert!(
            !refused.err.contains("replaces staffKey"),
            "{}",
            refused.err
        );
    } else {
        host.expect(people, reply());
        assert_eq!(call(&j, "listPeople", &[], 0).json(), json!({"ok":true}));
    }
    j.finish();
}

#[test]
#[ignore = "answers a stored choice's missing credential at a terminal on loopback"]
fn a_source_choice_stays_after_answering_the_teams_challenge() {
    answer_stored_choice(false);
}

#[test]
#[ignore = "answers an origin-specific credential challenge at a terminal on loopback"]
fn a_stored_choice_needs_a_credential_for_the_request_origin() {
    answer_stored_choice(true);
}

#[test]
#[ignore = "requires loopback origins for declared server choices"]
fn elect_servers() {
    let j = Journey::new("choose a declared server and repair a bad base URL", 2);
    let host = &j.servers[0];
    let second = &j.servers[1];
    let url = format!("{}/{{batch}}", host.url);
    let mut spec = api("3.1.2", &url, json!({"/read":{"get":empty("read")}}));
    spec["servers"] = json!([{"url":url,"description":"Primary kiln","variables":{"batch":{"enum":["red","blue"],"default":"red"}}},{"url":second.url,"description":"Backup kiln"}]);
    add(&j, &spec);
    let help = j.run(&["help", "openapi"], 0);
    assert!(
        help.out
            .contains("ob show DOC sources/SRC -F json | jq .data.document.servers")
    );
    assert!(help.out.contains(
        "Set server.baseUrl alone to replace the whole server URL, even an unusable\n\
             one. Give an absolute http or https URL without userinfo, query or fragment."
    ));
    let original = j.obi();
    let mut single = original.clone();
    single["sources"]["kiln"]["data"]["document"]["servers"] = json!([spec["servers"][0]]);
    j.file(DOC, single.to_string());
    let source = j.run(&["show", DOC, "sources/kiln", "-Fjson"], 0).json();
    assert_eq!(
        source["data"]["document"]["servers"],
        json!([spec["servers"][0]])
    );
    let shown = j.run(&["show", DOC, "sources/kiln"], 0);
    assert!(
        shown.out.contains("variables") && shown.out.contains("red"),
        "{}",
        shown.out
    );
    assert!(call(&j, "read", &["--preflight"], 0).json()["challenge"].is_null());
    host.expect(Wire::new("GET", "/red/read", "*/*"), Reply::new(204, ""));
    call(&j, "read", &[], 0);
    j.file(DOC, original.to_string());
    let pre = call(&j, "read", &["--preflight", "-Fjson"], 3);
    let server_error: serde_json::Value =
        serde_json::from_str(pre.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        server_error["diagnostic"]["reason"],
        "openbindings.openapi.server-choice"
    );
    pre.says(&[
        &format!("ob context set {DOC} kiln --operation read - stores the choice"),
        &format!("ob context set {DOC} kiln --all-operations - stores it for every operation"),
    ]);
    let challenge = pre.json()["challenge"].to_string();
    assert!(challenge.find("Primary kiln").unwrap() < challenge.find("Backup kiln").unwrap());
    assert!(challenge.contains("variables") && challenge.contains("blue"));
    j.file(
        "unmatched.json",
        json!({"server":{"url":"absent"}}).to_string(),
    );
    call(
        &j,
        "read",
        &["--context", "@unmatched.json", "--preflight"],
        3,
    )
    .says(&[
        "needs different context",
        "the context gives a server.url the binding does not accept",
    ]);
    j.run(&["context", "set", DOC, "kiln", "@unmatched.json"], 0);
    let detail = "the context gives a server.url the binding does not accept, and ob does not choose another in its place";
    for options in [&[][..], &["--preflight"][..]] {
        call(&j, "read", options, 3).says(&["needs different context", detail]);
    }
    for preflight in [true, false] {
        let mut args = vec!["invoke", DOC, "read"];
        if preflight {
            args.push("--preflight");
        } else {
            second.expect(Wire::new("GET", "/read", "*/*"), Reply::new(204, ""));
        }
        let prompted = j.terminal(&args, &[("> ", "2"), ("> ", "3")], 0);
        let (_, menu) = prompted
            .err
            .split_once(detail)
            .expect("reason before the menu");
        assert!(
            menu.contains(&format!("server: 1) {url}   2) {}", second.url)),
            "{menu}"
        );
    }
    j.run(&["context", "remove", DOC, "kiln"], 0);
    for (context, code, parts) in [
        (
            json!({"server":{"url":url,"variables":{"batch":"white"}}}),
            3,
            vec!["batch", "red", "blue"],
        ),
        (
            json!({"server":{"url":format!("{}/absent",host.url)}}),
            3,
            vec![
                "needs different context",
                "the context gives a server.url the binding does not accept",
                "bad.json",
                "--preflight",
            ],
        ),
    ] {
        j.file("bad.json", context.to_string());
        call(&j, "read", &["--context", "@bad.json"], code).says(&parts);
    }
    let ctx = json!({"server":{"url":url,"variables":{"batch":"blue"}}});
    j.input(
        &["context", "set", DOC, "kiln", "--operation", "read", "-"],
        Some(&ctx.to_string()),
        0,
    );
    host.expect(Wire::new("GET", "/blue/read", "*/*"), Reply::new(204, ""));
    call(&j, "read", &[], 0);
    // A bound, non-listening socket reserves an address for the refusal.
    let closed = tokio::net::TcpSocket::new_v4().unwrap();
    closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    spec["servers"] = json!([{"url":format!("http://{}",closed.local_addr().unwrap())}]);
    j.file("new.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "new.json",
            "--replace",
        ],
        0,
    )
    .says(&["--keep-context"]);
    call(&j, "read", &[], 2).says(&["server.baseUrl", "the call was not sent"]);
    j.file(
        "bad-base.json",
        json!({"server":{"baseUrl":format!("http://{}",closed.local_addr().unwrap())}}).to_string(),
    );
    // A reserved port can meet a connect limit on some hosts. The closed
    // port in the error-report journey tests the refused-destination hint.
    let refused = call(&j, "read", &["--context", "@bad-base.json"], 2);
    refused.says(&["the call was not sent"]);
    assert!(
        !refused.err.contains("if the service is elsewhere"),
        "{}",
        refused.err
    );
    j.file(
        "override.json",
        json!({"server":{"baseUrl":format!("{}/v1", second.url)}}).to_string(),
    );
    second.expect(Wire::new("GET", "/v1/read", "*/*"), Reply::new(204, ""));
    call(&j, "read", &["--context", "@override.json"], 0);
    j.finish();
}

#[test]
#[ignore = "requires loopback origins for context-bound destinations"]
fn an_unsafe_call_names_its_destination_when_stored_context_does_not_apply() {
    let j = Journey::new(
        "call a copied or changed source at its declared destination",
        2,
    );
    let declared = &j.servers[0];
    let chosen = &j.servers[1];
    add(
        &j,
        &api(
            "3.1.0",
            &declared.url,
            json!({"/items":{"post":empty("write"),"get":empty("read")}}),
        ),
    );
    let ctx = json!({"server":{"baseUrl":chosen.url}}).to_string();
    j.input(&["context", "set", DOC, "kiln", "-"], Some(&ctx), 0);
    j.file("copy.obi.json", j.obi().to_string());
    j.file("context.json", &ctx);
    let notice = format!(
        "about to send POST to {}, the description's server. No context is stored or given for source kiln in this document.",
        declared.url
    );
    declared.expect(Wire::new("POST", "/items", "*/*"), Reply::new(204, ""));
    let copied = j.run(&["invoke", "copy.obi.json", "write", "--no-input"], 0);
    copied.says(&[&format!(
        "using binding write.kiln\n{notice} Context for this entry is stored for {DOC}."
    )]);
    declared.expect(Wire::new("GET", "/items", "*/*"), Reply::new(204, ""));
    assert!(
        !j.run(&["invoke", "copy.obi.json", "read"], 0)
            .err
            .contains("about to send GET")
    );
    for args in [
        vec![DOC, "write"],
        vec!["copy.obi.json", "write", "--context", "@context.json"],
    ] {
        chosen.expect(Wire::new("POST", "/items", "*/*"), Reply::new(204, ""));
        assert!(
            !j.run(&[&["invoke"][..], &args].concat(), 0)
                .err
                .contains("about to send POST")
        );
    }
    assert!(
        !j.run(&["invoke", "copy.obi.json", "write", "--preflight"], 0)
            .err
            .contains("about to send POST")
    );
    std::fs::rename(j.path(DOC), j.path("moved.obi.json")).unwrap();
    declared.expect(Wire::new("POST", "/items", "*/*"), Reply::new(204, ""));
    j.run(&["invoke", "moved.obi.json", "write", "--no-input"], 0)
        .says(&[&format!(
            "{notice} Context for this entry is stored for {DOC}."
        )]);
    std::fs::rename(j.path("moved.obi.json"), j.path(DOC)).unwrap();
    j.file("second.obi.json", j.obi().to_string());
    j.input(
        &["context", "set", "second.obi.json", "kiln", "-"],
        Some(&ctx),
        0,
    );
    declared.expect(Wire::new("POST", "/items", "*/*"), Reply::new(204, ""));
    let several = j.run(&["invoke", "copy.obi.json", "write"], 0);
    assert!(several.err.lines().any(|line| line == notice));
    std::fs::remove_file(j.path("second.obi.json")).unwrap();
    declared.expect(Wire::new("POST", "/items", "*/*"), Reply::new(204, ""));
    let one_current = j.run(&["invoke", "copy.obi.json", "write"], 0);
    one_current.says(&[&format!("Context for this entry is stored for {DOC}.")]);
    let mut changed = j.obi();
    // A change to reader-facing metadata leaves the server choice in force.
    changed["sources"]["kiln"]["data"]["document"]["info"]["version"] = json!("2");
    j.file(DOC, changed.to_string());
    chosen.expect(Wire::new("POST", "/items", "*/*"), Reply::new(204, ""));
    assert!(!call(&j, "write", &[], 0).err.contains("about to send POST"));
    // A different kind cannot inherit the stored destination.
    changed["sources"]["kiln"]["kind"] = json!("local.openapi-3.0.r4");
    changed["sources"]["kiln"]["data"]["document"]["openapi"] = json!("3.0.4");
    j.file(DOC, changed.to_string());
    declared.expect(Wire::new("POST", "/items", "*/*"), Reply::new(204, ""));
    let changed = call(&j, "write", &[], 0);
    changed.says(&[&format!(
        "using binding write.kiln\nabout to send POST to {}, the description's server. The context stored for source kiln was for an earlier version of this source entry and is not used.",
        declared.url
    )]);
    assert!(!changed.err.contains("No context is stored"));
    // A read says so too: its answer may come from a server the caller no
    // longer meant. The copy's read above, with nothing stored, says nothing.
    let stale = format!(
        "about to send GET to {}, the description's server. The context stored for source kiln was for an earlier version of this source entry and is not used.",
        declared.url
    );
    for args in [&[][..], &["-Fjson"]] {
        declared.expect(Wire::new("GET", "/items", "*/*"), Reply::new(204, ""));
        let read = call(&j, "read", args, 0);
        assert_eq!(
            read.err.lines().filter(|line| *line == stale).count(),
            1,
            "{}",
            read.err
        );
    }
    assert!(
        !call(&j, "read", &["--preflight"], 0)
            .err
            .contains("about to send")
    );
    j.input(&["context", "set", DOC, "kiln", "-"], Some(&ctx), 0);
    chosen.expect(Wire::new("GET", "/items", "*/*"), Reply::new(204, ""));
    assert!(!call(&j, "read", &[], 0).err.contains("about to send"));
    j.finish();
}

/// Credentials that are parts of ob's own words are hidden in every value that
/// repeats them, and nowhere else.
#[test]
#[ignore = "requires loopback sockets for refused calls"]
fn a_credential_of_one_letter_leaves_the_words_whole() {
    let j = Journey::new("read a report when the user name is one letter", 1);
    let host = &j.servers[0];
    let mut read = empty("read");
    read["parameters"] =
        json!([{"name":"limit","in":"query","required":true,"schema":{"type":"integer"}}]);
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({"/read":{"get":read},"/put":{"get":empty("put")}}),
    );
    spec["components"] = json!({"securitySchemes":{"put":{"type":"http","scheme":"basic"}}});
    spec["security"] = json!([{"put":[]}]);
    add(&j, &spec);
    let account = json!({"username":"u","password":"e"});
    let context = json!({"credentials":{(&host.url):{"put":account}}});
    let set = ["context", "set", DOC, "kiln", "-"];
    j.input(&set, Some(&context.to_string()), 0);
    let sent = || Wire::new("GET", "/put", "*/*").field("authorization", "Basic dTpl");
    let answered = |status| {
        host.expect(
            sent(),
            Reply::new(status, "a queue").field("Content-Type", "text/plain"),
        );
        call(&j, "put", &[], if status == 401 { 3 } else { 1 })
    };
    let failed = answered(500);
    failed.says(&[
        "GET /p<masked>t: ",
        " answered with status 500, so the call did not succeed",
        "content: a q<masked>",
    ]);
    assert!(!failed.err.contains("queue"), "{}", failed.err);
    let rejected = answered(401);
    rejected.says(&[" rejected the credentials for p<masked>t, answering 401"]);
    assert!(!rejected.err.contains("content:"));
    assert!(!rejected.err.contains("queue"));
    // A refusal before any request, in the adapter's words. It gives where the
    // parameter goes as a value, so only that word is not whole.
    let refused = call(&j, "read", &[], 3);
    refused.says(&[
        "parameter-required-absent: The ",
        r#" parameter "limit" is required, and the request gives it no value"#,
        "hint: correct /limit in the call input supplied with --input",
    ]);
    for report in [&failed, &rejected, &refused] {
        for word in ["stat<", "answ<", "req<", "th<", "<masked>s "] {
            assert!(!report.err.contains(word), "{word}: {}", report.err);
        }
    }
}

#[test]
#[ignore = "requires loopback sockets for credential redirects"]
fn combined_credentials() {
    let mut j = Journey::new("follow redirects with a compound security requirement", 2);
    j.protect(&[BASIC, ENCODED, HEADER, QUERY, COOKIE]);
    let api_host = &j.servers[0];
    let archive = &j.servers[1];
    let mut spec = api(
        "3.1.0",
        &api_host.url,
        json!({"/press":{"get":empty("press")}}),
    );
    spec["components"] = json!({"securitySchemes":{
        "account":{"type":"http","scheme":"basic"},
        "seal":{"type":"apiKey","in":"header","name":"X-Seal"},
        "serial":{"type":"apiKey","in":"query","name":"serial"},
        "session":{"type":"apiKey","in":"cookie","name":"session"}
    }});
    spec["security"] = json!([{"account":[],"seal":[],"serial":[],"session":[]}]);
    add(&j, &spec);
    let ctx = json!({"credentials":{(&api_host.url):{"account":{"username":"user","password":BASIC},"seal":HEADER,"serial":QUERY,"session":COOKIE}}});
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&ctx.to_string()),
        0,
    );
    let credentials = |path: String| {
        Wire::new("GET", path, "*/*")
            .field("authorization", format!("Basic {ENCODED}"))
            .field("x-seal", HEADER)
            .field("cookie", format!("session={COOKIE}"))
    };
    let start = || credentials(format!("/press?serial={QUERY}"));
    api_host.expect(start(), Reply::new(302, "").field("Location", "/archive"));
    api_host.expect(
        credentials("/archive".into()),
        Reply::new(307, "").field("Location", format!("{}/finish", archive.url)),
    );
    archive.expect(Wire::new("GET", "/finish", "*/*"), Reply::new(204, ""));
    call(&j, "press", &[], 0);
    // A query credential explicitly present in a Location still needs its grant.
    api_host.expect(
        start(),
        Reply::new(302, "").field("Location", format!("{}/finish?serial={QUERY}", archive.url)),
    );
    let refused = call(&j, "press", &["-Fjson"], 1);
    let report: serde_json::Value =
        serde_json::from_str(refused.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["diagnostic"]["status"], 302);
    assert_eq!(report["diagnostic"]["redirectOrigin"], archive.url);
    assert_eq!(
        report["diagnostic"]["clientCause"]["code"],
        "CredentialOrigin"
    );
    refused.says(&[
        "if the publisher confirms the service moved there, refresh the source",
        "set server.baseUrl to its new base URL",
        "Credentials in context are specific to that origin",
    ]);
    // Back at the origin the key was given for, the service's own Location is
    // followed as written. The chain has left that origin, so ob adds no
    // credential of its own again (OA31-113, OA31-115).
    api_host.expect(
        start(),
        Reply::new(302, "").field("Location", format!("{}/away", archive.url)),
    );
    archive.expect(
        Wire::new("GET", "/away", "*/*"),
        Reply::new(302, "").field("Location", format!("{}/back?serial={QUERY}", api_host.url)),
    );
    api_host.expect(
        Wire::new("GET", format!("/back?serial={QUERY}"), "*/*"),
        Reply::new(204, ""),
    );
    call(&j, "press", &["-Fjson"], 0);
    api_host.expect(
        start(),
        Reply::new(307, "").field("Location", "mailto:user@example.com"),
    );
    let malformed = call(&j, "press", &[], 1);
    malformed.says(&[
        "OA31-113",
        "the service needs to correct the redirect it sent",
    ]);
    assert!(!malformed.err.contains("set server.baseUrl"));
    // An unusable Location can also have a tuple origin. Its userinfo
    // does not turn it into a stopped credential grant.
    api_host.expect(
        start(),
        Reply::new(302, "").field("Location", "http://user@redirect.test/next"),
    );
    let unusable = call(&j, "press", &["-Fjson"], 1);
    let error: serde_json::Value =
        serde_json::from_str(unusable.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        error["diagnostic"]["redirectOrigin"],
        "http://redirect.test"
    );
    unusable.says(&["the service needs to correct the redirect it sent"]);
    assert!(!unusable.err.contains("set server.baseUrl"));
    for reply in [
        Reply::new(302, ""),
        Reply::new(302, "")
            .field("Location", "/a")
            .field("Location", "/b"),
    ] {
        api_host.expect(start(), reply);
        let final_status = call(&j, "press", &[], 1);
        assert!(!final_status.err.contains("correct the redirect"));
        assert!(!final_status.err.contains("set server.baseUrl"));
    }
    assert!(
        report["message"]
            .as_str()
            .unwrap()
            .contains("would carry a credential")
    );
    api_host.expect(
        start(),
        Reply::new(
            403,
            format!("denied {BASIC} {ENCODED} {COOKIE} {QUERY} {HEADER}"),
        ),
    );
    call(&j, "press", &[], 1).says(&["403", "denied"]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for calls with path-bound stored context"]
fn move_and_refresh_context() {
    let mut j = Journey::new("copy, move and refresh a catalogue with stored context", 1);
    j.protect(&[TOKEN]);
    let host = &j.servers[0];
    let mut spec = api("3.1.0", &host.url, json!({"/seal":{"get":empty("seal")}}));
    spec["components"] = json!({"securitySchemes":{"token":{"type":"http","scheme":"bearer"}}});
    spec["security"] = json!([{"token":[]}]);
    add(&j, &spec);
    let location = format!("{}/description", host.url);
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--replace",
            "--location",
            &location,
        ],
        0,
    );
    let refresh = ["source", "pull", DOC, "kiln"];
    let plain = j.run(&refresh, 0);
    assert!(!plain.err.contains("--keep-context"));
    let ctx = json!({"credentials":{(&host.url):{"token":TOKEN}}});
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&ctx.to_string()),
        0,
    );
    j.input(
        &["context", "set", DOC, "kiln", "--operation", "seal", "-"],
        Some(r#"{"security":["token"]}"#),
        0,
    );
    j.run(&refresh, 0).says(&[
        "--replace --pull --keep-context",
        "--keep-context carries the stored context",
        "without it removes the record",
    ]);
    j.run(&[&refresh[..], &["--check"]].concat(), 0)
        .says(&["--replace --dry-run --keep-context"]);
    let wire =
        || Wire::new("GET", "/seal", "*/*").field("authorization", format!("Bearer {TOKEN}"));
    std::fs::copy(j.path(DOC), j.path("copy.obi")).unwrap();
    for flags in [&[][..], &["--preflight", "-Fjson"][..]] {
        let args = [&["invoke", "copy.obi", "seal", "--no-input"][..], flags].concat();
        let missing = j.run(&args, 3);
        let warning = format!(
            "warning: context for this entry is stored for {DOC}. Invoke the original document or use ob context set to store context for this copy"
        );
        assert!(
            missing.err.find(&warning).unwrap() < missing.err.find("CONTEXT_REQUIRED").unwrap()
        );
        if !flags.is_empty() {
            let report: serde_json::Value =
                serde_json::from_str(missing.err.lines().last().unwrap()).unwrap();
            assert!(!report.to_string().contains(DOC));
        }
    }
    {
        let warning = format!(
            "warning: context for this entry is stored for {DOC}. Invoke the original document or use ob context set to store context for this copy"
        );
        for (steps, code) in [
            (vec![("not echoed):", "<Ctrl-D>")], 3),
            (vec![("not echoed):", TOKEN), ("[Y/n] ", "n")], 0),
        ] {
            let answer = j.terminal(&["invoke", "copy.obi", "seal", "--preflight"], &steps, code);
            assert_eq!(answer.err.matches(&warning).count(), 1, "{}", answer.err);
            assert!(answer.err.find(&warning).unwrap() < answer.err.find("not echoed):").unwrap());
        }
    }
    host.expect(wire(), Reply::new(204, ""));
    call(&j, "seal", &[], 0);
    #[cfg(unix)]
    {
        use std::{fs, os::unix::fs::PermissionsExt};
        let records = j.path("config/contexts");
        let record = fs::read_dir(&records)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.is_file() && p.file_name().unwrap() != ".lock")
            .unwrap();
        assert_eq!(
            fs::metadata(&records).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&record).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&record, fs::Permissions::from_mode(0o644)).unwrap();
        call(&j, "seal", &[], 2).says(&["chmod 600"]);
        fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(j.path(DOC), j.path("moved.obi")).unwrap();
        let stale = j.run(&["context", "list", "-F", "json"], 0).json();
        assert_eq!(stale["contexts"][0]["stale"], true);
        j.run(&["invoke", "moved.obi", "seal", "--no-input"], 3)
            .says(&["CONTEXT_REQUIRED"]);
        j.terminal(
            &["invoke", "moved.obi", "seal"],
            &[("Move it to moved.obi? [y/N] ", "<Ctrl-D>")],
            3,
        )
        .says(&["terminal input ended", "answer at a terminal to move it, or supply context with --context @FILE or ob context set"]);
        host.expect(wire(), Reply::new(204, ""));
        j.terminal(
            &["invoke", "moved.obi", "seal"],
            &[("Move it to moved.obi? [y/N] ", "y")],
            0,
        );
        fs::rename(j.path("moved.obi"), j.path(DOC)).unwrap();
        host.expect(wire(), Reply::new(204, ""));
        j.terminal(
            &["invoke", DOC, "seal"],
            &[("Move it to journey.obi.json? [y/N] ", "y")],
            0,
        );
    }
    spec["info"]["version"] = json!("2");
    j.file("next.json", spec.to_string());
    let replace = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "next.json",
        "--replace",
        "--keep-context",
    ];
    let dry = [&replace[..replace.len() - 1], &["--dry-run"]].concat();
    let preview = j.merged(&dry, 0);
    let warning = preview.find("would be removed").unwrap();
    let hint = preview.find("hint: --keep-context").unwrap();
    let count = preview
        .find("1 binding of source kiln would need context because the replacement would remove stored context")
        .unwrap();
    assert!(preview.starts_with("would replace source kiln") && warning < hint && hint < count);
    j.terminal(
        &replace[..replace.len() - 1],
        &[("for the new entry? [y/N]", "<Ctrl-D>")],
        3,
    )
    .says(&["terminal input ended", "hint: give --keep-context"]);
    j.run(&replace, 0);
    let record = &j.run(&["context", "list", DOC, "-F", "json"], 0).json()["contexts"][0];
    assert_eq!(record["stale"], false);
    assert_eq!(record["choices"]["seal"]["security"], json!(["token"]));
    assert_eq!(
        record["context"]["credentials"][&host.url]["token"],
        json!({"masked":true})
    );
    // The replacement omitted the old description location. Keeping the
    // credential does not give it for a changed call, even at the same host.
    assert!(j.obi()["sources"]["kiln"]["data"].get("location").is_none());
    call(&j, "seal", &[], 3).says(&[
        "the call was not sent (ERR_REFUSED)",
        "GET /seal",
        "its source is not what it was",
    ]);
    host.expect(wire(), Reply::new(204, ""));
    j.terminal(
        &["invoke", DOC, "seal"],
        &[(
            "Send it, and remember this call for the sign-in? [y/N] ",
            "y",
        )],
        0,
    );
    host.expect(wire(), Reply::new(204, ""));
    call(&j, "seal", &[], 0);
    spec["openapi"] = json!("3.0.4");
    spec["components"]["securitySchemes"]["cert"] = json!({"type":"mutualTLS"});
    spec["security"] = json!([{"cert":[]},{"token":[]}]);
    let mut cert = empty("certOnly");
    cert["security"] = json!([{"cert":[]}]);
    spec["paths"]["/cert"] = json!({"get":cert});
    j.file("next.json", spec.to_string());
    j.run(&replace, 0)
        .says(&["only for a source whose kind stays the same", "removed"]);
    call(&j, "seal", &[], 3).says(&["CONTEXT_REQUIRED"]);
    j.run(&["source", "pull", DOC, "kiln"], 0)
        .says(&["certOnly", "OA30-024"]);
    assert!(j.obi()["bindings"].get("certOnly.kiln").is_none());
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&ctx.to_string()),
        0,
    );
    host.expect(wire(), Reply::new(204, ""));
    call(&j, "seal", &[], 0);
    j.finish();
}

#[test]
fn replacement_consent_eof_preserves_the_json_refusal() {
    let j = Journey::new("read a replacement refusal in JSON", 0);
    let mut spec = api(
        "3.1.0",
        "https://example.test",
        json!({"/read":{"get":empty("read")}}),
    );
    add(&j, &spec);
    spec["info"]["version"] = json!("2");
    j.file("service.json", spec.to_string());
    let before = j.obi();
    let stop = j.terminal(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "-Fjson",
        ],
        &[("Replace source kiln? [y/N]", "<Ctrl-D>")],
        3,
    );
    assert!(stop.out.is_empty());
    let report: serde_json::Value = serde_json::from_str(stop.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["code"], "ERR_REFUSED");
    assert_eq!(report["message"], "terminal input ended");
    assert_eq!(
        report["hints"],
        json!(["give --replace to replace this source"])
    );
    assert_eq!(j.obi(), before);
    j.finish();
}

/// OpenAPI allows both names, so there is nothing to correct in the description.
#[test]
fn a_query_key_that_cannot_be_sent_has_one_useful_step() {
    let j = Journey::new("explain a query key that no call can send", 0);
    let mut spec = api(
        "3.1.0",
        "https://kiln.example.test",
        json!({
            "/odd":{"get":empty("odd")},
            "/taken?key=fixed":{"get":empty("taken")}
        }),
    );
    spec["components"] = json!({"securitySchemes":{
        "odd":{"type":"apiKey","in":"query","name":"api key"},
        "taken":{"type":"apiKey","in":"query","name":"key"}
    }});
    for (path, scheme) in [("/odd", "odd"), ("/taken?key=fixed", "taken")] {
        spec["paths"][path]["get"]["security"] = json!([{(scheme):[]}]);
    }
    let hint = "ob cannot send an API key in the query under this name. The service would have to offer another login or another name for the key";
    let remedy = json!({"kind":"ruledLimit","target":"OA31-098"});
    let once = |text: &str| {
        assert_eq!(
            text.matches(&format!("hint: {hint}\n")).count(),
            1,
            "{text}"
        );
        assert!(!text.contains(" within OpenBindings rule"), "{text}");
    };
    once(&add(&j, &spec).err);
    let mut doc = j.obi();
    assert!(doc["operations"].get("odd").is_some());
    assert_eq!(doc["bindings"]["odd.kiln"]["operation"], "odd");
    assert!(doc["operations"].get("taken").is_none());
    once(&j.run(&["source", "pull", DOC, "--check"], 0).err);
    let check = j.run(&["source", "pull", DOC, "--check", "-Fjson"], 0);
    once(&check.err);
    let report = check.json();
    let omitted = report["sources"][0]["report"]["omitted"]
        .as_array()
        .unwrap();
    assert_eq!(omitted.len(), 1);
    assert_eq!(omitted[0]["item"], "operations/taken");
    assert_eq!(omitted[0]["details"]["remedy"], remedy);

    doc["operations"]["taken"] = json!({});
    doc["bindings"]["taken.kiln"] = json!({"operation":"taken","source":"kiln","data":{"path":"/taken?key=fixed","method":"get"}});
    j.file(DOC, doc.to_string());
    for flags in [&[][..], &["--frames"], &["-Fjson"]] {
        let refused = call(&j, "taken", flags, 3);
        once(&refused.err);
        let missing = call(&j, "odd", flags, 3);
        assert!(!missing.err.contains(hint));
        assert!(missing.err.contains("ob context set"));
        if flags == ["-Fjson"] {
            let report: Value = serde_json::from_str(refused.err.lines().last().unwrap()).unwrap();
            assert_eq!(report["hints"], json!([hint]));
            assert_eq!(report["diagnostic"]["remedy"], remedy);
            let needed: Value = serde_json::from_str(missing.err.lines().last().unwrap()).unwrap();
            assert_eq!(needed["code"], "CONTEXT_REQUIRED");
        } else if flags == ["--frames"] {
            for (out, code) in [
                (&refused.out, "ERR_REFUSED"),
                (&missing.out, "CONTEXT_REQUIRED"),
            ] {
                let frame: Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
                assert_eq!(frame["kind"], "error");
                assert_eq!(frame["error"]["code"], code);
            }
        } else {
            assert!(missing.err.contains("needs more context for kiln"));
        }
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback for the query key on the wire"]
fn a_query_key_with_a_space_is_encoded_once() {
    let mut j = Journey::new("query key with a space", 1);
    j.protect(&[QUERY]);
    let host = &j.servers[0];
    let mut spec = api("3.1.0", &host.url, json!({"/odd":{"get":empty("odd")}}));
    spec["components"] =
        json!({"securitySchemes":{"odd":{"type":"apiKey","in":"query","name":"api key"}}});
    spec["paths"]["/odd"]["get"]["security"] = json!([{"odd":[]}]);
    add(&j, &spec);
    call(&j, "odd", &[], 3);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&json!({"credentials":{(&host.url):{"odd":QUERY}}}).to_string()),
        0,
    );
    host.expect(
        Wire::new("GET", format!("/odd?api%20key={QUERY}"), "*/*"),
        Reply::new(204, ""),
    );
    call(&j, "odd", &[], 0);
    j.finish();
}

/// OA31-098. The same fixed pair as in the refusal case now supplies a parameter.
#[test]
#[ignore = "requires loopback for the fixed pair on the wire"]
fn a_query_key_supplied_by_a_parameter_keeps_the_held_credential_off_the_wire() {
    let mut j = Journey::new("fixed query supplies a declared parameter", 1);
    j.protect(&[QUERY]);
    let host = &j.servers[0];
    let path = "/provided?key=fixed";
    let mut operation = empty("provided");
    operation["parameters"] = json!([{
        "in":"query","name":"key","required":true,"schema":{"type":"string"}
    }]);
    operation["security"] = json!([{"provided":[]}]);
    let mut spec = api("3.1.0", &host.url, json!({(path):{"get":operation}}));
    spec["components"] =
        json!({"securitySchemes":{"provided":{"type":"apiKey","in":"query","name":"key"}}});
    add(&j, &spec);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&json!({"credentials":{(&host.url):{"provided":QUERY}}}).to_string()),
        0,
    );
    host.expect(Wire::new("GET", path, "*/*"), Reply::new(204, ""));
    call(&j, "provided", &[], 0);
    j.finish();
}

#[test]
fn replacing_context_gives_the_shared_command_and_keeps_other_warnings_after_the_diff() {
    let j = Journey::new(
        "restore one answer for twelve bindings after a replacement",
        0,
    );
    let origin = "https://kiln.example";
    let mut paths = json!({});
    for n in 0..12 {
        let name = format!("read{n:02}");
        paths[format!("/{name}")] = json!({"get":empty(&name)});
    }
    let mut spec = api("3.1.0", origin, paths);
    spec["components"] =
        json!({"securitySchemes":{"key":{"type":"apiKey","in":"header","name":"X-Key"}}});
    spec["security"] = json!([{"key":[]}]);
    add(&j, &spec);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&json!({"credentials":{(origin):{"key":"test-key"}}}).to_string()),
        0,
    );
    spec["paths"]["/extra"] = json!({"$ref":"extra.json"});
    j.file("service.json", spec.to_string());
    let replace = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "service.json",
        "--replace",
    ];
    let preview = j.merged(&[&replace[..], &["--dry-run"]].concat(), 0);
    let lines = [
        "would replace source",
        "warning: the context stored",
        "hint: --keep-context",
        "12 bindings of source kiln would need context because the replacement would remove stored context: read00.kiln",
        "read09.kiln, and 2 more. Supply it with ob context set",
        "@@",
        "warning: the description refers to a resource it does not hold",
    ]
    .map(|line| {
        preview
            .find(line)
            .unwrap_or_else(|| panic!("{line}: {preview}"))
    });
    assert!(lines.windows(2).all(|p| p[0] < p[1]), "{preview}");
    let applied = j.run(&[&replace[..], &["-Fjson"]].concat(), 0);
    let command = format!("ob context set {DOC} kiln -");
    applied.says(&[
        "12 bindings of source kiln need context because the replacement removed stored context: read00.kiln",
        &format!("read09.kiln, and 2 more. Supply it with {command}"),
    ]);
    assert!(!applied.err.contains("-F json lists each binding"));
    assert_eq!(applied.err.matches(&command).count(), 1);
    let report = applied.json();
    let changes = report["contextChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 12);
    for change in changes {
        assert_eq!(change["command"], command);
    }
    j.finish();
}

#[test]
#[ignore = "requires a terminal and a loopback service for credential prompts"]
fn pulled_sign_in_and_basic_prompts() {
    let mut j = Journey::new(
        "answer the Basic and OAuth challenges of a pulled source",
        1,
    );
    j.protect(&[BASIC, ENCODED, TOKEN, "fixture-authorization-code"]);
    let kind_help = j.run(&["help", "openapi"], 0).out;
    for detail in [
        "under oauth-client-ids in its per-user config",
        "OB_CONFIG_DIR sets the config directory",
        "the exact authorization endpoint and the same token server origin",
        "Press Enter to accept it",
        "ob context remove leaves these",
    ] {
        assert!(kind_help.contains(detail), "missing {detail:?}");
    }
    let invoking_help = j.run(&["help", "invoking"], 0).out;
    assert!(invoking_help.contains("the kind's help for how sign-in uses remembered client IDs"));
    assert!(!invoking_help.contains("oauth-client-ids"));
    let host = &j.servers[0];
    let mut basic = empty("account");
    basic["security"] = json!([{"basic":[]}]);
    let mut oauth = empty("login");
    oauth["security"] = json!([{"login":[]}]);
    let mut rotate = empty("rotate");
    rotate["security"] = json!([{"login":[]}, {"basic":[]}]);
    let mut signed = empty("signed");
    signed["security"] = json!([{"login":[]}]);
    body(&mut signed, JSON, json!({"type":"object"}));
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({"/account":{"get":basic},"/login":{"get":oauth},"/rotate":{"get":rotate},
            "/signed":{"post":signed}}),
    );
    spec["components"] = json!({"securitySchemes":{
        "basic":{"type":"http","scheme":"basic"},
        "login":{"type":"oauth2","flows":{"authorizationCode":{
            "authorizationUrl":format!("{}/authorize",host.url),"tokenUrl":format!("{}/token",host.url),"scopes":{}
        }}}
    }});
    add(&j, &spec);
    host.expect(
        Wire::new("GET", "/account", "*/*").field("authorization", format!("Basic {ENCODED}")),
        Reply::new(204, ""),
    );
    j.terminal(
        &["invoke", DOC, "account"],
        &[
            ("username: ", "user"),
            ("password (not echoed):", BASIC),
            ("[Y/n] ", "n"),
        ],
        0,
    )
    .says(&["username: user", "password (not echoed):"]);
    host.expect(
        Wire::new("GET", "/login", "*/*").field("authorization", format!("Bearer {TOKEN}")),
        Reply::new(204, ""),
    );
    j.terminal(
        &["invoke", DOC, "login"],
        &[
            ("for login? [y/N] ", "n"),
            ("not echoed):", TOKEN),
            ("[Y/n] ", "n"),
        ],
        0,
    )
    .says(&["Sign in through your browser at 127.0.0.1"]);
    let browser = format!("{} browser.py", programs::PYTHON);
    j.file(
        "browser.py",
        r#"import http.client
import os
import sys
from urllib.parse import parse_qs, urlencode, urlsplit

start = urlsplit(sys.argv[1])
connection = http.client.HTTPConnection(start.netloc, timeout=5)
connection.request("GET", start.path)
reply = connection.getresponse()
assert reply.status == 302
authorization = parse_qs(urlsplit(reply.getheader("Location")).query)
reply.read()
callback = urlsplit(authorization["redirect_uri"][0])
state = authorization["state"][0]
if expected := os.environ.get("JOURNEY_OAUTH_CLIENT"):
    assert authorization["client_id"] == [expected]
    query = urlencode(dict(state=state, code="fixture-authorization-code"))
else:
    query = urlencode(dict(state=state, error="access_denied",
                           error_description="The resource owner declined.\nFixture denial."))
connection.close()
connection = http.client.HTTPConnection(callback.netloc, timeout=5)
connection.request("GET", callback.path + "?" + query)
assert connection.getresponse().status == 200
"#,
    );
    j.terminal_with_env(
        &["invoke", DOC, "login"],
        &[
            ("for login? [y/N] ", "y"),
            ("(Enter to cancel): ", "journey-public-client"),
        ],
        3,
        &[("BROWSER", &browser)],
    )
    .says(&[
        r#"authorization was declined ("access_denied")"#,
        r#"The resource owner declined.\nFixture denial."#,
    ]);
    for (prompt, answer, id) in [
        ("(Enter to cancel): ", "journey-client", "journey-client"),
        (r#"(Enter to use "journey-client"): "#, "", "journey-client"),
        (
            r#"(Enter to use "journey-client"): "#,
            "other-client",
            "other-client",
        ),
        (r#"(Enter to use "other-client"): "#, "", "other-client"),
    ] {
        host.expect(
            Wire::new("POST", "/token", "*/*").form(&[
                ("grant_type", "authorization_code"),
                ("code", "fixture-authorization-code"),
                ("client_id", id),
            ]),
            json_reply(&json!({"access_token": TOKEN})),
        );
        host.expect(
            Wire::new("GET", "/login", "*/*").field("authorization", format!("Bearer {TOKEN}")),
            Reply::new(204, ""),
        );
        j.terminal_with_env(
            &["invoke", DOC, "login"],
            &[
                ("for login? [y/N] ", "y"),
                (prompt, answer),
                ("once used? [Y/n] ", "n"),
            ],
            0,
            &[("BROWSER", &browser), ("JOURNEY_OAUTH_CLIENT", id)],
        );
    }

    // The sign-in sent requests before the input was refused, so ob speaks of
    // the call alone.
    host.expect(
        Wire::new("POST", "/token", "*/*").form(&[("code", "fixture-authorization-code")]),
        json_reply(&json!({"access_token": TOKEN})),
    );
    j.file("bad.json", "{}");
    let refused = j.terminal_with_env(
        &["invoke", DOC, "signed", "--input", "@bad.json"],
        &[
            ("for login? [y/N] ", "y"),
            (r#"(Enter to use "other-client"): "#, ""),
            ("once used? [Y/n] ", "n"),
        ],
        3,
        &[
            ("BROWSER", &browser),
            ("JOURNEY_OAUTH_CLIENT", "other-client"),
        ],
    );
    refused.says(&["signed.kiln refused the call", "  the call was not sent"]);
    assert!(!refused.err.contains("nothing was sent"), "{}", refused.err);

    host.expect(
        Wire::new("POST", "/token", "*/*").form(&[
            ("grant_type", "authorization_code"),
            ("code", "fixture-authorization-code"),
            ("client_id", "other-client"),
        ]),
        Reply::new(200, ""),
    );
    host.expect(
        Wire::new("GET", "/login", "*/*").field("authorization", format!("Bearer {TOKEN}")),
        Reply::new(204, ""),
    );
    j.terminal_with_env(
        &["invoke", DOC, "login"],
        &[
            ("for login? [y/N] ", "y"),
            (r#"(Enter to use "other-client"): "#, ""),
            ("login (not echoed):", TOKEN),
            ("once used? [Y/n] ", "n"),
        ],
        0,
        &[
            ("BROWSER", &browser),
            ("JOURNEY_OAUTH_CLIENT", "other-client"),
        ],
    )
    .says(&[&format!(
        "token exchange at {}/token failed: the OAuth response holds no JSON value",
        host.url
    )]);

    host.expect(
        Wire::new("POST", "/token", "*/*").form(&[("code", "fixture-authorization-code")]),
        Reply::new(
            400,
            json!({
                "error":"invalid_grant",
                "error_description":"The code fixture-authorization-code expired.\nTry again."
            })
            .to_string(),
        )
        .field("Content-Type", JSON),
    );
    j.terminal_with_env(
        &["invoke", DOC, "login"],
        &[
            ("for login? [y/N] ", "y"),
            (r#"(Enter to use "other-client"): "#, ""),
            ("login (not echoed):", "<Ctrl-D>"),
        ],
        3,
        &[("BROWSER", &browser), ("JOURNEY_OAUTH_CLIENT", "other-client")],
    )
    .says(&[r#"answered HTTP 400; error="invalid_grant"; error_description="The code <masked> expired.\nTry again.""#]);

    // A rejected token is replaced while its operation's election is reused.
    let new_token = "journey-replacement-token";
    let origin = host.url.clone();
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&json!({"credentials":{(&origin):{"login":TOKEN}}}).to_string()),
        0,
    );
    j.input(
        &["context", "set", DOC, "kiln", "--operation", "rotate", "-"],
        Some(r#"{"security":["login"]}"#),
        0,
    );
    let host = &j.servers[0];
    host.expect(
        Wire::new("GET", "/rotate", "*/*").field("authorization", format!("Bearer {TOKEN}")),
        Reply::new(401, ""),
    );
    host.expect(
        Wire::new("POST", "/token", "*/*").form(&[
            ("grant_type", "authorization_code"),
            ("code", "fixture-authorization-code"),
            ("client_id", "other-client"),
        ]),
        json_reply(&json!({"access_token": new_token})),
    );
    host.expect(
        Wire::new("GET", "/rotate", "*/*").field("authorization", format!("Bearer {new_token}")),
        Reply::new(204, ""),
    );
    let updated = j.terminal_with_env(
        &["invoke", DOC, "rotate"],
        &[
            ("for login? [y/N] ", "y"),
            (r#"(Enter to use "other-client"): "#, ""),
            ("once used? [Y/n] ", "y"),
        ],
        0,
        &[
            ("BROWSER", &browser),
            ("JOURNEY_OAUTH_CLIENT", "other-client"),
        ],
    );
    updated.says(&["updated 1 member: credentials"]);
    assert!(!updated.err.contains(new_token));
    host.expect(
        Wire::new("GET", "/rotate", "*/*").field("authorization", format!("Bearer {new_token}")),
        Reply::new(204, ""),
    );
    call(&j, "rotate", &[], 0);
    j.run(&["context", "remove", DOC, "kiln"], 0);

    // A different endpoint on the same server, or the same endpoint
    // paired with a different token origin, gets no remembered ID.
    let original = j.obi();
    for (key, endpoint) in [
        (
            "authorizationUrl",
            format!("{}/authorize?tenant=other", host.url),
        ),
        ("tokenUrl", "http://127.0.0.1:1/token".into()),
    ] {
        let mut doc = original.clone();
        doc["sources"]["kiln"]["data"]["document"]["components"]["securitySchemes"]["login"]["flows"]
            ["authorizationCode"][key] = json!(endpoint);
        j.file(DOC, doc.to_string());
        j.terminal_with_env(
            &["invoke", DOC, "login"],
            &[("for login? [y/N] ", "y"), ("(Enter to cancel): ", "")],
            3,
            &[("BROWSER", &browser)],
        )
        .says(&["browser sign-in was cancelled"]);
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a bearer challenge"]
fn a_forbidden_response_names_the_elected_operations_scopes() {
    let mut j = Journey::new("read an insufficient scope challenge", 1);
    j.protect(&[TOKEN]);
    let host = &j.servers[0];
    let mut open = empty("open");
    open["security"] = json!([]);
    let mut spec = api(
        "3.1.1",
        &host.url,
        json!({"/items":{"get":empty("items")}, "/open":{"get":open}}),
    );
    spec["components"] = json!({"securitySchemes":{
        "apiKey":{"type":"apiKey","in":"header","name":"X-Api-Key"},
        "oidc":{"type":"openIdConnect","openIdConnectUrl":"https://issuer.test/openid"},
        "unused":{"type":"openIdConnect","openIdConnectUrl":"https://other.test/openid"}
    }});
    spec["security"] = json!([{"apiKey":[],"oidc":["items:read","list"]},{"unused":["admin"]}]);
    add(&j, &spec);
    j.file(
        "ctx",
        json!({"security":["apiKey","oidc"],"credentials":{(&host.url):{"apiKey":HEADER,"oidc":TOKEN}}})
            .to_string(),
    );
    let preflight = call(&j, "items", &["--context", "@ctx", "--preflight"], 0);
    assert!(preflight.json()["challenge"].is_null());
    for (status, field, matched) in [
        (
            403,
            Some(
                r#"Bearer realm="journey-test-bearer", error="insufficient_scope", scope="admin""#,
            ),
            true,
        ),
        (403, None, false),
        (403, Some(r#"Basic error="insufficient_scope""#), false),
        (503, Some(r#"Bearer error="insufficient_scope""#), false),
    ] {
        let mut reply = Reply::new(status, "");
        if let Some(header) = field {
            reply = reply.field("WWW-Authenticate", header);
        }
        host.expect(
            Wire::new("GET", "/items", "*/*")
                .field("authorization", format!("Bearer {TOKEN}"))
                .field("x-api-key", HEADER),
            reply,
        );
        let result = call(&j, "items", &["--context", "@ctx", "-Fjson"], 1);
        let report: serde_json::Value =
            serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["code"], "openbindings.openapi.status");
        let d = &report["diagnostic"];
        assert_eq!(report["mayHaveTakenEffect"], false);
        if let Some(field) = field {
            let shown = field.replace(TOKEN, "<masked>");
            assert_eq!(d["wwwAuthenticate"], json!([shown]));
            assert!(
                report["details"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(format!("WWW-Authenticate: {shown}")))
            );
        } else {
            assert!(d.get("wwwAuthenticate").is_none());
        }
        if matched {
            assert_eq!(d["bearerError"], "insufficient_scope");
            assert_eq!(d["scopes"], json!(["items:read", "list"]));
            assert_eq!(
                d["remedy"],
                json!({"kind":"context", "target":format!("/credentials/{}/oidc", host.url.replace('/', "~1"))})
            );
            assert_eq!(
                result
                    .err
                    .matches("Supply a credential with the required scopes")
                    .count(),
                1
            );
            assert_eq!(
                result
                    .err
                    .lines()
                    .filter(|line| line.starts_with("hint: "))
                    .collect::<Vec<_>>(),
                [
                    "hint: --context @FILE supplies context for one call. ob context set stores it for later calls"
                ]
            );
            assert!(
                report["details"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|s| s.as_str().unwrap().contains("items:read"))
            );
        } else {
            assert!(d.get("bearerError").is_none() && d.get("scopes").is_none());
            assert_eq!(
                d["remedy"],
                json!({"kind":"service", "target":format!("the response with status {status}")})
            );
        }
    }
    host.expect(
        Wire::new("GET", "/open", "*/*"),
        Reply::new(403, "").field("WWW-Authenticate", r#"Bearer error="insufficient_scope""#),
    );
    let result = call(&j, "open", &["-Fjson"], 1);
    let report: serde_json::Value =
        serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        report["diagnostic"]["remedy"],
        json!({"kind":"service", "target":"the response with status 403"})
    );
    assert_eq!(report["diagnostic"]["bearerError"], "insufficient_scope");
    assert!(!result.err.contains("--context @FILE"));
    assert!(!result.err.contains("Supply a credential"));
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for authentication response fields"]
fn www_authenticate_keeps_public_scheme_names_and_masks_credentials() {
    let mut j = Journey::new(
        "display the challenges on ordinary and credentialed 401s",
        1,
    );
    j.protect(&[TOKEN]);
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.1",
        &host.url,
        json!({
            "/basic":{"get":empty("basic")},
            "/bearer":{"get":empty("bearer")},
            "/public":{"get":empty("public")}
        }),
    );
    for (scheme, op) in [("Basic", "/basic"), ("Bearer", "/bearer")] {
        spec["paths"][op]["get"]["security"] = json!([{(scheme):[]}]);
        spec["components"]["securitySchemes"][scheme] =
            json!({"type":"apiKey","in":"header","name":"X-Key"});
    }
    add(&j, &spec);
    let challenge = || {
        Reply::new(401, "")
            .field("WWW-Authenticate", r#"Basic realm="one""#)
            .field("WWW-Authenticate", r#"Bearer realm="two""#)
    };
    host.expect(Wire::new("GET", "/public", "*/*"), challenge());
    call(&j, "public", &[], 1).says(&[
        r#"WWW-Authenticate: Basic realm="one""#,
        r#"WWW-Authenticate: Bearer realm="two""#,
    ]);
    host.expect(Wire::new("GET", "/public", "*/*"), challenge());
    let report = call(&j, "public", &["-Fjson"], 1);
    let error: serde_json::Value =
        serde_json::from_str(report.err.lines().last().unwrap()).unwrap();
    assert_eq!(error["code"], "openbindings.openapi.status");
    assert_eq!(
        error["diagnostic"]["wwwAuthenticate"],
        json!([r#"Basic realm="one""#, r#"Bearer realm="two""#])
    );
    for (scheme, operation) in [("Basic", "basic"), ("Bearer", "bearer")] {
        j.file(
            "ctx",
            json!({
                "security":[scheme],
                "credentials":{(&host.url):{(scheme):TOKEN}}
            })
            .to_string(),
        );
        host.expect(
            Wire::new("GET", format!("/{operation}"), "*/*").field("x-key", TOKEN),
            Reply::new(401, "").field("WWW-Authenticate", format!(r#"{scheme} realm="{TOKEN}""#)),
        );
        let report = call(&j, operation, &["--context", "@ctx", "-Fjson"], 3);
        let error: serde_json::Value =
            serde_json::from_str(report.err.lines().last().unwrap()).unwrap();
        assert_eq!(error["code"], "CONTEXT_REQUIRED");
        assert!(error["diagnostic"].get("wwwAuthenticate").is_none());
        assert!(!report.err.contains("realm="));
    }
    j.finish();
}

#[test]
fn replacement_keeps_a_credential_only_for_the_use_it_had() {
    let mut j = Journey::new("warn about credentials for the previous origin", 0);
    j.protect(&[TOKEN]);
    let old = "https://old.example";
    let next = "https://new.example/v2";
    let mut spec = api("3.1.1", old, json!({"/seal":{"post":empty("seal")}}));
    let staff = json!({"type":"apiKey","in":"header","name":"X-Key"});
    spec["components"] = json!({"securitySchemes":{"staff":staff}});
    spec["security"] = json!([{"staff":[]}]);
    add(&j, &spec);
    let credentials = json!({(old):{"staff":TOKEN}});
    j.file(
        "ctx.json",
        json!({"credentials":credentials, "server":{"baseUrl":old}}).to_string(),
    );
    j.run(&["context", "set", DOC, "kiln", "@ctx.json"], 0);
    spec["servers"] = json!([{"url":"https://{region}.example/v2", "variables":{"region":{"default":"new", "enum":["new","old"]}}}]);
    let replace = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "next.json",
        "--keep-context",
        "--replace",
    ];
    j.file("next.json", spec.to_string());
    let same = j.run(&[&replace[..], &["--dry-run"]].concat(), 0);
    assert!(!same.err.contains("is not kept"), "{}", same.err);
    same.says(&["the kept server.baseUrl"]);
    spec["servers"] = json!([{"url": next}]);
    j.file("next.json", spec.to_string());
    let preview = [&replace[..], &["--dry-run"]].concat();
    let report = j.run(&preview, 0);
    report.says(&["the kept server.baseUrl", "holds credentials and server"]);
    assert!(!report.err.contains("is not kept"), "{}", report.err);

    // A caller's own destination stays in effect across replacements.
    let stage = "https://staging.example";
    spec["servers"] = json!([{"url":old},{"url":format!("{stage}/v1")}]);
    j.file("next.json", spec.to_string());
    j.run(&replace, 0);
    spec["servers"] = json!([{"url":next}]);
    j.file("next.json", spec.to_string());
    for server in [
        json!({"baseUrl":format!("{stage}/v1")}),
        json!({"url":"https://{env}.example/v1","variables":{"env":"staging"}}),
        json!({"url":"https://{env}.example/{version}","variables":{"env":"staging"}}),
    ] {
        j.file(
            "ctx.json",
            json!({"server":server,"credentials":{(stage):{"staff":TOKEN}}}).to_string(),
        );
        j.run(&["context", "set", DOC, "kiln", "@ctx.json"], 0);
        assert!(!j.run(&preview, 0).err.contains("is not kept"));
    }
    // Of three, the one for a server that is still called is kept.
    let second = "https://second.example";
    spec["servers"] = json!([{"url":old},{"url":second}]);
    j.file("next.json", spec.to_string());
    j.run(&replace, 0);
    let all = json!({(old):{"staff":TOKEN},(second):{"staff":TOKEN},(stage):{"staff":TOKEN}});
    let all = json!({"credentials":all}).to_string();
    j.file("ctx.json", &all);
    let set = ["context", "set", DOC, "kiln", "@ctx.json"];
    let listed = |j: &Journey| {
        let list = j.run(&["context", "list", DOC, "-Fjson"], 0).json();
        list["contexts"].as_array().unwrap().clone()
    };
    j.run(&set, 0);
    spec["servers"] = json!([{"url":next},{"url":second}]);
    j.file("next.json", spec.to_string());
    let of = |origin: &str| {
        format!(
            "the stored credential \"staff\" for {origin} of source kiln is not kept: calls go to other servers now"
        )
    };
    for flags in [&["--dry-run"][..], &[]] {
        let report = j.run(&[&replace[..], flags].concat(), 0);
        report.says(&[&of(old), &of(stage), "a part of its stored context"]);
        assert!(!report.err.contains(&of(second)), "{}", report.err);
        assert!(!report.err.contains(TOKEN));
    }
    let left = listed(&j);
    let left = left[0]["context"]["credentials"].as_object().unwrap();
    assert_eq!(left.keys().collect::<Vec<_>>(), [second]);
    // A key that would newly be sent in an address is not kept, and neither is
    // one of which nothing can be told.
    let mut address = spec.clone();
    address["components"]["securitySchemes"]["staff"]["in"] = json!("query");
    let refers = |to: &str| {
        let mut spec = spec.clone();
        spec["components"]["securitySchemes"]["staff"] = json!({"$ref":to});
        spec
    };
    // With no base, the reference leads nowhere. ob could be given the other file.
    let incomplete = refers("other.json#/staff");
    let unreadable = refers("https://files.example/other.json#/staff");
    for (next, why) in [
        (
            address,
            "it would be sent in an address, which services often keep",
        ),
        (
            incomplete,
            "the source asks for an incompletely described login there now",
        ),
        (unreadable, "ob cannot tell where it would be sent"),
    ] {
        j.run(&["context", "set", DOC, "kiln", "@ctx.json"], 0);
        j.file("next.json", next.to_string());
        let report = j.run(&[&replace[..], &["-Fjson"]].concat(), 0);
        let why = format!("the context stored for source kiln is not kept: {why}");
        let set = format!("ob context set {DOC} kiln - stores context for the new entry");
        report.says(&[&why, &set]);
        let said = report.json();
        assert!(said.get("contextKept").is_none(), "{said}");
        assert_eq!(said["contextRemoved"], true, "{said}");
        assert_eq!(listed(&j).len(), 0);
        j.file("next.json", spec.to_string());
        j.run(&replace, 0);
    }
    // A call that ob cannot read is no reason against the others, and other
    // scopes are only told.
    j.run(&["context", "set", DOC, "kiln", "@ctx.json"], 0);
    spec["components"]["securitySchemes"]["gone"] =
        json!({"$ref":"https://files.example/other.json#/gone"});
    spec["paths"]["/broken"] = json!({"get":empty("broken")});
    spec["paths"]["/broken"]["get"]["security"] = json!([{"gone":[]}]);
    spec["security"] = json!([{"staff":["admin"]}]);
    j.file("next.json", spec.to_string());
    let report = j.run(&replace, 0);
    let scopes = "calls with \"staff\" of the source \"kiln\" need the scope \"admin\" now";
    report.says(&["kept a part of its stored context", scopes]);
    let left = listed(&j);
    let left = left[0]["context"]["credentials"].as_object().unwrap();
    assert_eq!(left.keys().collect::<Vec<_>>(), [second]);
    j.finish();
}

#[test]
#[ignore = "replays source replacement with a private context store"]
fn replacement_checks_kept_source_and_operation_servers() {
    let j = Journey::new("replace a source with stored server choices", 1);
    let host = &j.servers[0];
    let mut spec = api("3.0.3", &host.url, json!({"/seal":{"post":empty("seal")}}));
    add(&j, &spec);
    let set = ["context", "set", DOC, "kiln"];
    j.file(
        "base.json",
        json!({"server":{"baseUrl":host.url}}).to_string(),
    );
    j.run(&[&set[..], &["@base.json"]].concat(), 0);
    j.file(
        "choice.json",
        json!({"server":{"url":host.url}}).to_string(),
    );
    j.run(
        &[&set[..], &["--operation", "seal", "@choice.json"]].concat(),
        0,
    );
    let next = format!("{}/v2", host.url);
    spec["servers"] = json!([{"url":next}]);
    j.file("next.json", spec.to_string());
    let replace = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "next.json",
        "--replace",
        "--keep-context",
    ];
    let mut no_paths = spec.clone();
    no_paths["paths"] = json!({});
    j.file("next.json", no_paths.to_string());
    let preview_args = [&replace[..], &["--dry-run", "-Fjson"]].concat();
    let empty = j.run(&preview_args, 0).json();
    let warnings = empty["keptContextWarnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0]["message"].as_str().unwrap().contains(&next));
    let mut still_offered = spec.clone();
    still_offered["servers"] = json!([{"url":next},{"url":host.url}]);
    j.file("next.json", still_offered.to_string());
    assert!(
        j.run(&preview_args, 0)
            .json()
            .get("keptContextWarnings")
            .is_none()
    );
    j.file("next.json", spec.to_string());
    let preview = j.run(&preview_args, 0).json();
    let warnings = preview["keptContextWarnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2);
    assert!(warnings[0]["message"].as_str().unwrap().contains(&next));
    assert!(
        warnings[1]["hint"]
            .as_str()
            .unwrap()
            .contains("--operation seal - replaces the stored object, which holds server")
    );
    j.run(&replace, 0).says(&[
        "kept server.baseUrl",
        "kept server.url",
        &host.url,
        &next,
        "ob context set",
    ]);
    j.finish();
}

/// A login that one operation still offers is lost to the other all the same.
#[test]
#[ignore = "replays source replacement with a private context store"]
fn replacement_names_the_operations_that_lose_a_kept_login() {
    let j = Journey::new("replace a source with a login that some calls lose", 1);
    let mut seal = empty("seal");
    seal["security"] = json!([{"user":[]}]);
    let mut open = seal.clone();
    open["operationId"] = json!("open");
    let host = &j.servers[0];
    let paths = json!({"/seal":{"get":seal},"/open":{"get":open}});
    let mut spec = api("3.1.1", &host.url, paths);
    let scheme = |name: &str| json!({"type":"apiKey","in":"header","name":name});
    spec["components"] =
        json!({"securitySchemes":{"user":scheme("X-User"),"admin":scheme("X-Admin")}});
    add(&j, &spec);
    let set = ["context", "set", DOC, "kiln", "-"];
    j.input(&set, Some(&json!({"security":["user"]}).to_string()), 0);
    spec["paths"]["/seal"]["get"]["security"] = json!([{"admin":[]}]);
    j.file("next.json", spec.to_string());
    let replace = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "next.json",
        "--replace",
        "--keep-context",
        "--dry-run",
        "-Fjson",
    ];
    let report = j.run(&replace, 0).json();
    let warnings = report["keptContextWarnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let said = "the kept login is \"user\", but the new description offers \"admin\": \"seal\"";
    assert_eq!(warnings[0]["message"], said);
    let hint = warnings[0]["hint"].as_str().unwrap();
    let ends = " kiln --operation seal - stores another choice for operation \"seal\"";
    assert!(hint.ends_with(ends), "{hint}");

    // Where several operations lose it, the command stands for the one it names.
    for (more, ends) in [
        (&["glaze"][..], ". \"seal\" needs one too"),
        (&["glaze", "fire"], ". The other 2 need one too"),
    ] {
        for name in more {
            let mut other = spec["paths"]["/seal"]["get"].clone();
            other["operationId"] = json!(name);
            spec["paths"][format!("/{name}")] = json!({"get":other});
        }
        let mut doc = j.obi();
        for name in more {
            let mut binding = doc["bindings"]["seal.kiln"].clone();
            binding["operation"] = json!(name);
            binding["data"]["path"] = json!(format!("/{name}"));
            doc["operations"][name] = json!({});
            let paths = &mut doc["sources"]["kiln"]["data"]["document"]["paths"];
            paths[format!("/{name}")] = paths["/seal"].clone();
            doc["bindings"][format!("{name}.kiln")] = binding;
        }
        j.file(DOC, doc.to_string());
        j.input(&set, Some(&json!({"security":["user"]}).to_string()), 0);
        j.file("next.json", spec.to_string());
        let report = j.run(&replace, 0).json();
        let warnings = report["keptContextWarnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let hint = warnings[0]["hint"].as_str().unwrap();
        assert!(hint.ends_with(ends), "{hint}");
        let first = more.last().unwrap();
        let named =
            format!("--operation {first} - stores another choice for operation \"{first}\"");
        assert!(hint.contains(&named), "{hint}");
    }
    j.finish();
}

#[test]
#[ignore = "requires a terminal and loopback OpenID discovery"]
fn failed_discovery_offers_the_token_prompt() {
    let mut j = Journey::new("enter a token after OpenID discovery fails", 1);
    j.protect(&[TOKEN]);
    let host = &j.servers[0];
    let path = "/missing/.well-known/openid-configuration";
    let metadata = format!("{}{path}", host.url);
    let mut op = empty("read");
    op["security"] = json!([{"oidc":[]}]);
    let mut spec = api("3.0.3", &host.url, json!({"/read":{"get":op}}));
    spec["components"] =
        json!({"securitySchemes":{"oidc":{"type":"openIdConnect","openIdConnectUrl":metadata}}});
    add(&j, &spec);
    host.expect(Wire::new("GET", path, "*/*"), Reply::new(404, ""));
    host.expect(
        Wire::new("GET", "/read", "*/*").field("authorization", format!("Bearer {TOKEN}")),
        Reply::new(204, ""),
    );
    j.terminal(
        &["invoke", DOC, "read"],
        &[
            ("for oidc? [y/N] ", "y"),
            ("not echoed):", TOKEN),
            ("[Y/n] ", "n"),
        ],
        0,
    )
    .says(&[&format!(
        "OAuth server metadata at {metadata} answered HTTP 404"
    )]);
    j.finish();
}

#[test]
fn replacement_groups_bindings_that_share_a_context_command() {
    let j = Journey::new("supply context after a source replacement", 0);
    let mut paths = json!({});
    for n in 0..12 {
        let name = format!("read{n:02}");
        paths[format!("/{name}")] = json!({"get":empty(&name)});
    }
    let mut spec = api("3.1.0", "https://example.test", paths);
    add(&j, &spec);
    spec["components"] =
        json!({"securitySchemes":{"key":{"type":"apiKey","in":"header","name":"X-Key"}}});
    spec["security"] = json!([{"key":[]}]);
    j.file("service.json", spec.to_string());
    for (flags, verb) in [
        (vec!["--dry-run"], "would newly need"),
        (vec![], "newly need"),
    ] {
        let report = j.run(
            &[
                &[
                    "source",
                    "add",
                    DOC,
                    "kiln",
                    "--from",
                    "service.json",
                    "--replace",
                    "-Fjson",
                ][..],
                &flags,
            ]
            .concat(),
            0,
        );
        let line = report
            .err
            .lines()
            .find(|line| line.contains("context according to preflight"))
            .unwrap();
        let command = format!("ob context set {DOC} kiln -");
        assert!(line.starts_with(&format!("12 bindings of source kiln {verb} context according to preflight: read00.kiln, read01.kiln")), "{line}");
        assert!(
            line.ends_with(&format!(
                "read09.kiln, and 2 more. Supply it with {command}"
            )),
            "{line}"
        );
        assert_eq!(report.err.matches(&command).count(), 1);
        let json = report.json();
        let changes = json["contextChanges"].as_array().unwrap();
        assert_eq!(changes.len(), 12);
        assert!(changes.iter().all(|entry| entry["command"] == command));
    }
    j.finish();
}

/// A server or login chosen for one operation serves that one alone, even
/// where every sibling agrees on it. Chosen for every operation, it serves
/// them all, and says nothing on each call.
#[test]
#[ignore = "records requests and credentials at each server offered by sibling operations"]
fn a_choice_for_siblings_sends_nothing_until_it_is_made_for_every_operation() {
    let mut j = Journey::new("choose a server and login for every operation", 2);
    let credential = "sibling-server-pin";
    j.protect(&[credential]);
    let [first, second] = &j.servers[..] else {
        unreachable!()
    };
    let mut spec = api(
        "3.1.0",
        &first.url,
        json!({"/a":{"get":empty("a")},"/b":{"get":empty("b")},"/read":{"get":empty("read")}}),
    );
    spec["servers"] = json!([{"url": first.url}, {"url": second.url}]);
    spec["components"] = json!({"securitySchemes":{
        "pin":{"type":"apiKey","in":"header","name":"X-Pin"},
        "spare":{"type":"apiKey","in":"header","name":"X-Spare"}}});
    spec["security"] = json!([{"pin":[]},{"spare":[]}]);
    add(&j, &spec);
    let held = json!({"credentials":{(&second.url):{"pin":credential,"spare":credential}}});
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&held.to_string()),
        0,
    );
    let choice = json!({"server":{"url":second.url},"security":["pin"]}).to_string();
    let set = |scope: &[&str]| {
        let args = [&["context", "set", DOC, "kiln"], scope, &["-"]].concat();
        j.input(&args, Some(&choice), 0)
    };
    set(&["--operation", "a"]);
    set(&["--operation", "b"]);
    // With no expected requests, the recorder checks that neither server
    // received anything, including the one holding the PIN.
    let refused = call(&j, "read", &[], 3);
    refused.says(&["Choose the operation server"]);
    set(&["--all-operations"]).says(&["2 operations keep their own choices: a, b"]);
    second.expect(
        Wire::new("GET", "/read", "*/*").field("x-pin", credential),
        Reply::new(204, ""),
    );
    let used = call(&j, "read", &[], 0);
    assert!(!used.err.contains("warning"), "{}", used.err);
    j.finish();
}

/// The error for an open choice names each login and which of them has a
/// credential, says that the call was not sent, and gives both commands that
/// store a choice. It never shows a value.
#[test]
#[ignore = "requires loopback to check that nothing is sent"]
fn the_choice_error_names_each_login_and_no_value() {
    let mut j = Journey::new("say which logins an operation offers", 1);
    let (one, two) = ("named-first-credential", "named-second-credential");
    j.protect(&[one, two]);
    let host = &j.servers[0];
    let mut spec = api("3.1.0", &host.url, json!({"/read":{"get":empty("read")}}));
    let key = |header: &str| json!({"type":"apiKey","in":"header","name":header});
    spec["components"] = json!({"securitySchemes":{
        "one":key("X-One"),"two":key("X-Two"),"three":key("X-Three"),"four":key("X-Four")}});
    spec["security"] = json!([{"one":[]},{"two":[]},{"three":[]},{"four":[],"one":[]},{}]);
    add(&j, &spec);
    let held = json!({"credentials":{(&host.url):{"one":one,"two":two}}});
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&held.to_string()),
        0,
    );
    let logins = "possible logins for operation read: one (has a credential), two (has a credential), three (no credential), four and one (no credential for four), no login";
    for options in [&[][..], &["--preflight"]] {
        let refused = call(&j, "read", options, 3);
        refused.says(&[
            logins,
            "the call was not sent, because having a credential does not choose the login",
            &format!("ob context set {DOC} kiln --operation read - stores the choice for this operation"),
            &format!("ob context set {DOC} kiln --all-operations - stores it for every operation of source kiln"),
        ]);
        assert_eq!(refused.err.matches(logins).count(), 1, "{}", refused.err);
    }
    let report = call(&j, "read", &["-Fjson"], 3);
    let report: Value = serde_json::from_str(report.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["code"], "CONTEXT_REQUIRED");
    assert_eq!(
        report["diagnostic"]["reason"],
        "openbindings.openapi.security-choice"
    );
    // A choice made leaves nothing open, so only the login that is lacking is named,
    // with the one command that stores its credential.
    j.input(
        &["context", "set", DOC, "kiln", "--all-operations", "-"],
        Some(r#"{"security":["three"]}"#),
        0,
    );
    for options in [&[][..], &["--preflight"]] {
        let refused = call(&j, "read", options, 3);
        let store = format!("ob context set {DOC} kiln -");
        let missing = "missing login for operation read: three (no credential)\n";
        refused.says(&[missing, &store]);
        assert!(!refused.err.contains("possible logins"), "{}", refused.err);
        for once in [missing, "ob context set "] {
            assert_eq!(refused.err.matches(once).count(), 1, "{}", refused.err);
        }
    }
    j.finish();
}

/// Of two logins, the one with a stored credential is not thereby chosen: the
/// call ends without a request until a choice is stored.
#[test]
#[ignore = "requires loopback to check that nothing is sent"]
fn one_stored_credential_does_not_choose_between_two_logins() {
    for edition in ["3.0.4", "3.1.1", "3.2.0"] {
        let mut j = Journey::new(format!("hold one of two logins under {edition}"), 1);
        let credential = "only-stored-credential";
        j.protect(&[credential]);
        let host = &j.servers[0];
        let mut spec = api(edition, &host.url, json!({"/read":{"get":empty("read")}}));
        spec["components"] = json!({"securitySchemes":{
            "one":{"type":"apiKey","in":"header","name":"X-One"},
            "two":{"type":"apiKey","in":"header","name":"X-Two"}}});
        spec["security"] = json!([{"one":[]},{"two":[]}]);
        add(&j, &spec);
        j.input(
            &["context", "set", DOC, "kiln", "-"],
            Some(&json!({"credentials":{(&host.url):{"one":credential}}}).to_string()),
            0,
        );
        for options in [&["--preflight"][..], &[]] {
            call(&j, "read", options, 3).says(&[
                "possible logins for operation read: one (has a credential), two (no credential)",
                "the call was not sent",
                "CONTEXT_REQUIRED",
            ]);
        }
        assert!(!host.has_received(), "{edition}");
        j.input(
            &["context", "set", DOC, "kiln", "--operation", "read", "-"],
            Some(r#"{"security":["one"]}"#),
            0,
        );
        host.expect(
            Wire::new("GET", "/read", "*/*").field("x-one", credential),
            Reply::new(204, ""),
        );
        call(&j, "read", &[], 0);
        j.finish();
    }
}

/// A login chosen for every operation is set aside where an operation does
/// not offer it and needs none: the call carries no credential, and ob
/// says that it did not use the choice.
#[test]
#[ignore = "requires loopback to check that no credential is sent"]
fn a_source_choice_is_set_aside_where_no_login_is_needed() {
    let mut j = Journey::new("call an operation whose optional login is another", 1);
    let credential = "set-aside-credential";
    j.protect(&[credential]);
    let host = &j.servers[0];
    let mut open = empty("open");
    open["security"] = json!([{},{"other":[]}]);
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({"/open":{"get":open},"/read":{"get":empty("read")}}),
    );
    spec["components"] = json!({"securitySchemes":{
        "auth":{"type":"apiKey","in":"header","name":"X-Example"},
        "other":{"type":"apiKey","in":"header","name":"X-Other"}}});
    spec["security"] = json!([{"auth":[]}]);
    add(&j, &spec);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(
            &json!({"security":["auth"],"credentials":{(&host.url):{"auth":credential}}})
                .to_string(),
        ),
        0,
    );
    let note = "the security choice stored for source kiln ([\"auth\"]) was not used, because this operation does not offer it";
    let ready = call(&j, "open", &["--preflight"], 0);
    assert!(ready.json()["challenge"].is_null());
    assert_eq!(ready.err.matches(note).count(), 1, "{}", ready.err);
    host.expect(Wire::new("GET", "/open", "*/*"), Reply::new(204, ""));
    let sent = call(&j, "open", &[], 0);
    assert_eq!(sent.err.matches(note).count(), 1, "{}", sent.err);
    // The choice is as it was where it is offered.
    host.expect(
        Wire::new("GET", "/read", "*/*").field("x-example", credential),
        Reply::new(204, ""),
    );
    assert!(!call(&j, "read", &[], 0).err.contains(note));
    // A login the description does not declare may be a credential put in the
    // wrong place, so ob says that much and not its name.
    let undeclared = "undeclared-login-name";
    j.protect(&[undeclared]);
    j.input(
        &["context", "set", DOC, "kiln", "--all-operations", "-"],
        Some(&json!({"security":[undeclared]}).to_string()),
        0,
    );
    let note = "the security choice stored for source kiln (it names a login the API description does not declare) was not used, because this operation does not offer it";
    let ready = call(&j, "open", &["--preflight"], 0);
    assert_eq!(ready.err.matches(note).count(), 1, "{}", ready.err);
    // The key of the optional login is no choice of it.
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(
            &json!({"security":["auth"],"credentials":{(&j.servers[0].url):{"other":credential}}})
                .to_string(),
        ),
        0,
    );
    for options in [&["--preflight"][..], &[]] {
        call(&j, "open", options, 3).says(&["CONTEXT_REQUIRED"]);
    }
    j.finish();
}

/// The same operation where something is stored for the login that it offers:
/// that was not chosen, so nothing is sent before a person chooses, and one who
/// chooses to have no login gets that. A login of more or fewer schemes than the
/// chosen one is another login too.
#[test]
#[ignore = "requires loopback to count the requests and what they carry"]
fn a_source_choice_is_replaced_by_no_optional_login() {
    let (user, admin) = ("chosen-user-credential", "stored-admin-credential");
    for edition in ["3.0.4", "3.1.1", "3.2.0"] {
        let mut j = Journey::new(format!("offer another login or none under {edition}"), 1);
        j.protect(&[user, admin]);
        let host = &j.servers[0];
        let mut both = empty("both");
        both["security"] = json!([{"user":[]},{"user":[],"admin":[]}]);
        let paths = json!({"/open":{"get":empty("open")},"/both":{"get":both}});
        let mut spec = api(edition, &host.url, paths);
        let scheme = |name: &str| json!({"type":"apiKey","in":"header","name":name});
        spec["components"] =
            json!({"securitySchemes":{"user":scheme("X-User"),"admin":scheme("X-Admin")}});
        add(&j, &spec);
        let first = j.obi();
        let pull = |offered: &Value| {
            let mut doc = first.clone();
            doc["sources"]["kiln"]["data"]["document"]["paths"]["/open"]["get"]["security"] =
                offered.clone();
            j.file(DOC, doc.to_string());
        };
        let store = |chosen: &Value, origin: &str, names: &[&str]| {
            let of = |name: &&str| (*name).to_owned();
            let secret = |name: &str| if name == "user" { user } else { admin };
            let keys: serde_json::Map<_, _> = (names.iter())
                .map(|name| (of(name), json!(secret(name))))
                .collect();
            let context = json!({"security":chosen,"credentials":{(origin):keys}});
            let set = ["context", "set", DOC, "kiln", "-"];
            j.input(&set, Some(&context.to_string()), 0);
        };
        let note = "was not used, because this operation does not offer it";
        let (one, two) = (json!(["user"]), json!(["user", "admin"]));
        let either = json!([{},{"admin":[]}]);
        let together = json!([{},{"user":[],"admin":[]}]);
        let elsewhere = "https://elsewhere.test";
        for (offered, chosen, origin, names) in [
            (&either, &one, &*host.url, &["user", "admin"][..]),
            // For another server, which is stored all the same.
            (&either, &one, elsewhere, &["admin"]),
            (&together, &one, &host.url, &["user", "admin"]),
            // Only a part of it.
            (&together, &one, &host.url, &["user"]),
            (&either, &two, &host.url, &["user", "admin"]),
        ] {
            pull(offered);
            store(chosen, origin, names);
            for options in [&[][..], &["--preflight"]] {
                let stopped = call(&j, "open", options, 3);
                stopped.says(&["CONTEXT_REQUIRED"]);
                assert_eq!(stopped.err.matches(note).count(), 1, "{}", stopped.err);
            }
            assert!(!host.has_received(), "{edition} {offered} {chosen}");
        }
        // One given for this call is not set aside either.
        let given = json!({"security":["user"],"credentials":{(&host.url):{"admin":admin}}});
        j.file("given.json", given.to_string());
        for offered in [&either, &json!([{}])] {
            pull(offered);
            let stopped = call(&j, "open", &["--context", "@given.json"], 3);
            stopped.says(&["in its place: [\"user\"]", "given.json"]);
            says_what_it_can_take(&stopped, offered);
            assert!(!host.has_received(), "{edition} {offered}");
        }
        // The only other one is no answer for it, and what was given is named.
        let given = json!({"security":["user"],"credentials":{(&host.url):{"user":user}}});
        j.file("given.json", given.to_string());
        let only = json!([{"admin":[]}]);
        pull(&only);
        let stopped = call(&j, "open", &["--context", "@given.json"], 3);
        stopped.says(&["in its place: [\"user\"]", "given.json"]);
        says_what_it_can_take(&stopped, &only);
        assert!(!host.has_received(), "{edition}");
        // One for this operation stops it too, also where no login is needed.
        // What it says is enough to go on.
        let own = |login: &Value| {
            let own = ["context", "set", DOC, "kiln", "--operation", "open", "-"];
            j.input(&own, Some(&json!({"security":login}).to_string()), 0);
        };
        for offered in [&either, &json!([{}]), &json!([{"admin":[]}])] {
            pull(offered);
            store(&one, &host.url, &["user"]);
            own(&one);
            for options in [&[][..], &["--preflight"]] {
                let stopped = call(&j, "open", options, 3);
                stopped.says(&[
                    "choice for this operation ([\"user\"])",
                    "--operation open -",
                ]);
                says_what_it_can_take(&stopped, offered);
            }
            assert!(!host.has_received(), "{edition} {offered}");
        }
        pull(&either);
        store(&one, &host.url, &["user"]);
        own(&json!([]));
        host.expect(Wire::new("GET", "/open", "*/*"), Reply::new(204, ""));
        call(&j, "open", &[], 0);
        j.run(
            &["context", "remove", DOC, "kiln", "--operation", "open"],
            0,
        );
        // The only login offered is named too where one for the source is set aside.
        pull(&json!([{"admin":[]}]));
        store(&one, &host.url, &["user"]);
        for options in [&[][..], &["--preflight"]] {
            let stopped = call(&j, "open", options, 3);
            says_what_it_can_take(&stopped, &json!([{"admin":[]}]));
        }
        assert!(!host.has_received(), "{edition}");
        // Without a login: nothing is stored for another one, or there is none.
        for (offered, names, refused) in [
            (&either, &["user"][..], 3),
            // There is no login to ask for, so the answer of the service stands.
            (&json!([{}]), &["user", "admin"], 1),
            (&json!([]), &["user", "admin"], 1),
        ] {
            pull(offered);
            store(&one, &host.url, names);
            host.expect(Wire::new("GET", "/open", "*/*"), Reply::new(204, ""));
            let sent = call(&j, "open", &[], 0);
            assert_eq!(sent.err.matches(note).count(), 1, "{}", sent.err);
            // Where the service wants one, that chooses none either.
            host.expect(Wire::new("GET", "/open", "*/*"), Reply::new(401, ""));
            let refused = j.run(&["invoke", DOC, "open", "--no-input"], refused);
            assert!(!refused.err.contains(admin), "{}", refused.err);
        }
        {
            pull(&either);
            store(&one, &host.url, &["user", "admin"]);
            host.expect(Wire::new("GET", "/open", "*/*"), Reply::new(204, ""));
            let menu = [("> ", "1"), ("> ", "2")];
            j.terminal(&["invoke", DOC, "open"], &menu, 0)
                .says(&[
                    "No credentials",
                    "1) for every operation of this API, in place of the choice stored now   2) only for open",
                ]);
            // It is stored for this operation, and for no other one.
            host.expect(Wire::new("GET", "/open", "*/*"), Reply::new(204, ""));
            assert!(!call(&j, "open", &[], 0).err.contains(note));
            host.expect(
                Wire::new("GET", "/both", "*/*").field("x-user", user),
                Reply::new(204, ""),
            );
            call(&j, "both", &[], 0);
        }
        j.finish();
    }
}

/// A required parameter says that its field needs a value, and no more: it chooses
/// no login, and takes no credential of another login than the chosen one. In
/// Swagger 2.0 that is also `Authorization` beside a Basic login.
#[test]
#[ignore = "requires loopback to see what each call sends"]
fn a_required_parameter_never_chooses_or_borrows_a_login() {
    let (borrowed, chosen, given) = ("key-of-another-login", "key-of-this-login", "own-value");
    let basic = json!({"username":"kiln","password":borrowed});
    // The edition, the shared field, and whether a Basic login fills it.
    for (edition, place, name, is_basic) in [
        ("2.0", "query", "api_key", false),
        ("2.0", "header", "X-Api-Key", false),
        ("2.0", "header", "Authorization", true),
        ("3.0.4", "query", "api_key", false),
        ("3.0.4", "header", "X-Api-Key", false),
        ("3.1.1", "query", "api_key", false),
        ("3.1.1", "header", "X-Api-Key", false),
        ("3.2.0", "query", "api_key", false),
        ("3.2.0", "header", "X-Api-Key", false),
    ] {
        let case = format!("{edition} {place} {name}");
        let mut j = Journey::new(format!("share a field with a login: {case}"), 1);
        j.protect(&[borrowed, chosen, given]);
        let host = &j.servers[0];
        let key = |place: &str, name: &str| json!({"type":"apiKey","in":place,"name":name});
        let shared = if is_basic {
            json!({"type":"basic"})
        } else {
            key(place, name)
        };
        let schemes = json!({"shared":shared,"user":key("header", "X-User"),"other":key("header", "X-Other")});
        let mut parameter = json!({"in":place,"name":name,"required":true});
        let mut read = empty("read");
        read["security"] = json!([{"user":[]},{"shared":[]}]);
        // The other login is one that the API has and this operation does not.
        let mut write = empty("write");
        write["security"] = json!([{"other":[]}]);
        let spec = if edition == "2.0" {
            parameter["type"] = json!("string");
            read["parameters"] = json!([parameter]);
            json!({"swagger":"2.0","info":{"title":"Kiln ledger","version":"1"},
                "host":host.url.strip_prefix("http://").unwrap(),"schemes":["http"],
                "securityDefinitions":schemes,
                "paths":{"/read":{"get":read},"/write":{"get":write}}})
        } else {
            parameter["schema"] = json!({"type":"string"});
            read["parameters"] = json!([parameter]);
            let paths = json!({"/read":{"get":read},"/write":{"get":write}});
            let mut spec = api(edition, &host.url, paths);
            spec["components"] = json!({"securitySchemes":schemes});
            spec
        };
        add(&j, &spec);
        let secret = if is_basic {
            basic.clone()
        } else {
            json!(borrowed)
        };
        let context = |security: Option<Value>, names: &[&str]| {
            let of = |name: &&str| match *name {
                "shared" => ("shared".to_owned(), secret.clone()),
                name => (name.to_owned(), json!(chosen)),
            };
            let held: serde_json::Map<_, _> = names.iter().map(of).collect();
            let mut context = json!({"credentials":{(&host.url):held}});
            if let Some(security) = security {
                context["security"] = security;
            }
            j.file("given.json", context.to_string());
        };
        let input = json!({(name):given}).to_string();
        let (without, with) = (
            ["--context", "@given.json"],
            ["--context", "@given.json", "--input", &input],
        );
        let user = || Some(json!(["user"]));

        // Another login is chosen, and only the shared one has a credential, or both.
        for names in [&["shared"][..], &["shared", "user"]] {
            context(user(), names);
            let stopped = call(&j, "read", &without, 3);
            stopped.says(&[name]);
            assert!(!stopped.err.contains("possible logins"), "{}", stopped.err);
            assert!(!host.has_received(), "{case} {names:?}");
        }
        // None is chosen. Having the only credential does not choose its login.
        for (names, state) in [
            (&["shared"][..], "has a credential"),
            (&["user"], "no credential"),
            (&["user", "shared"], "has a credential"),
            (&[], "no credential"),
        ] {
            context(None, names);
            let stopped = call(&j, "read", &without, 3);
            let open = format!("possible logins for operation read: shared ({state})");
            stopped.says(&["CONTEXT_REQUIRED", name, &open]);
            assert!(!stopped.err.contains("missing login"), "{}", stopped.err);
            assert!(!host.has_received(), "{case} {names:?}");
        }
        // A login that the operation does not offer is named, and none takes its place.
        for names in [&["shared", "other"][..], &["other"]] {
            context(Some(json!(["other"])), names);
            for options in [&without[..], &with] {
                let stopped = call(&j, "read", options, 3);
                stopped.says(&["does not choose another in its place: [\"other\"]"]);
                assert!(!host.has_received(), "{case} {names:?} {options:?}");
            }
        }
        // The same choice stored for the whole source is set aside. What the call can
        // take then is told for this input, which already gives the value.
        let stored = json!({"security":["other"],"credentials":{(&host.url):{"other":chosen}}});
        let set = ["context", "set", DOC, "kiln", "-"];
        j.input(&set, Some(&stored.to_string()), 0);
        let stopped = call(&j, "read", &with[2..], 3);
        stopped.says(&[
            "was not used",
            "possible logins for operation read: user (no credential), shared (needs no credential)",
        ]);
        assert!(!host.has_received(), "{case}");
        let remove = ["context", "remove", DOC, "kiln"];
        j.run(&remove, 0);

        // The chosen login goes with the parameter's own value, and with no other key.
        let sent = |value: &str| {
            let path = if place == "query" {
                format!("/read?{name}={value}")
            } else {
                "/read".into()
            };
            let wire = Wire::new("GET", &path, "*/*");
            if place == "header" {
                wire.field(
                    match name {
                        "Authorization" => "authorization",
                        _ => "x-api-key",
                    },
                    value,
                )
            } else {
                wire
            }
        };
        context(user(), &["shared", "user"]);
        host.expect(sent(given).field("x-user", chosen), Reply::new(204, ""));
        call(&j, "read", &with, 0);
        // Its own credential fills the field once.
        context(Some(json!(["shared"])), &["shared", "user"]);
        let own = if is_basic {
            // "kiln:key-of-another-login"
            "Basic a2lsbjprZXktb2YtYW5vdGhlci1sb2dpbg==".into()
        } else {
            borrowed.to_owned()
        };
        host.expect(sent(&own), Reply::new(204, ""));
        call(&j, "read", &without, 0);
        j.finish();
    }
}

/// Where no login that is left can give a required parameter its value, the call is
/// refused, and not asked about. A chosen login that the operation does not have is
/// named there too.
#[test]
#[ignore = "requires loopback to see that nothing is sent"]
fn a_refusal_names_a_chosen_login_that_the_operation_does_not_have() {
    let secret = "key-of-another-login";
    let mut j = Journey::new("choose a login that the operation does not have", 1);
    j.protect(&[secret]);
    let host = &j.servers[0];
    let key = |place: &str, name: &str| json!({"type":"apiKey","in":place,"name":name});
    let mut read = empty("read");
    // The login that shares the field also needs a certificate, which no call can give.
    read["security"] = json!([{"user":[]},{"shared":[],"cert":[]}]);
    read["parameters"] =
        json!([{"in":"query","name":"api_key","required":true,"schema":{"type":"string"}}]);
    let mut spec = api("3.1.1", &host.url, json!({"/read":{"get":read}}));
    spec["components"] = json!({"securitySchemes":{"user":key("header", "X-User"),
        "shared":key("query", "api_key"),"other":key("header", "X-Other"),
        "cert":{"type":"mutualTLS"}}});
    add(&j, &spec);
    let unknown = "the context chooses a login that this operation does not have";
    let context = |login: &str| {
        let context = json!({"security":[login],"credentials":{(&host.url):{(login):secret}}});
        j.file("given.json", context.to_string());
        call(&j, "read", &["--context", "@given.json"], 3)
    };
    context("other").says(&[
        "parameter-required-absent",
        &format!("{unknown}: [\"other\"]"),
    ]);
    // One that the description does not have can be a key in the wrong place.
    let stray = context("stray-name");
    stray.says(&[&format!(
        "{unknown}: it names a login the API description does not declare"
    )]);
    assert!(!stray.err.contains("stray-name"), "{}", stray.err);
    // The operation has this one, which leaves the parameter without a value.
    let known = context("user");
    known.says(&["parameter-required-absent", "api_key"]);
    assert!(!known.err.contains(unknown), "{}", known.err);
    // The refusal points to the value in another way where the binding takes the
    // native request, and where its input map has no place for the value.
    for map in [None, Some(json!({}))] {
        let mut doc = j.obi();
        let data = &mut doc["bindings"]["read.kiln"]["data"];
        match map {
            Some(map) => data["input"] = map,
            None => drop(data.as_object_mut().unwrap().remove("input")),
        }
        j.file(DOC, doc.to_string());
        context("other").says(&[
            "parameter-required-absent",
            &format!("{unknown}: [\"other\"]"),
        ]);
    }
    assert!(!host.has_received());
    j.finish();
}

/// Where the missing value has nothing to do with a login, a refusal says nothing of
/// one: the stored login is right for the rest of the API, and this operation is open.
#[test]
#[ignore = "requires loopback to see the call that goes out"]
fn a_missing_value_that_no_login_fills_says_nothing_of_logins() {
    let secret = "key-for-the-rest-of-the-api";
    let mut j = Journey::new("leave out a value of an open operation", 1);
    j.protect(&[secret]);
    let host = &j.servers[0];
    let mut item = empty("item");
    item["security"] = json!([]);
    item["parameters"] =
        json!([{"in":"path","name":"id","required":true,"schema":{"type":"string"}}]);
    let paths = json!({"/items/{id}":{"get":item},"/read":{"get":empty("read")}});
    let mut spec = api("3.0.4", &host.url, paths);
    spec["security"] = json!([{"user":[]}]);
    spec["components"] =
        json!({"securitySchemes":{"user":{"type":"apiKey","in":"header","name":"X-User"}}});
    add(&j, &spec);
    let stored = json!({"security":["user"],"credentials":{(&host.url):{"user":secret}}});
    let set = ["context", "set", DOC, "kiln", "-"];
    j.input(&set, Some(&stored.to_string()), 0);
    for format in [&[][..], &["-Fjson"]] {
        let stopped = call(&j, "item", format, 3);
        stopped.says(&["parameter-required-absent", "correct /id in the call input"]);
        for word in ["login", "security"] {
            assert!(!stopped.err.contains(word), "{word}: {}", stopped.err);
        }
    }
    // The same context goes with the value, and carries nothing.
    host.expect(Wire::new("GET", "/items/7", "*/*"), Reply::new(204, ""));
    call(&j, "item", &["--input", r#"{"id":"7"}"#], 0);
    j.finish();
}

/// A preflight does not know the input. A call that stops names it only where it
/// answers with the challenge that stopped the call: this runs what is named, and
/// what is not. It can find nothing missing, and it can ask for more.
#[test]
#[ignore = "requires loopback to see that nothing is sent"]
fn a_call_names_a_preflight_only_where_it_answers_the_same() {
    let (key, token) = ("stored-key", "stored-token");
    for edition in ["2.0", "3.0.4", "3.1.1", "3.2.0"] {
        let mut j = Journey::new(format!("follow the named preflight under {edition}"), 1);
        j.protect(&[key, token]);
        let host = &j.servers[0];
        let scheme = |place: &str, name: &str| json!({"type":"apiKey","in":place,"name":name});
        let schemes = json!({"api_key":scheme("query", "key"),
            "api_token":scheme("query", "token"),"other":scheme("header", "X-Other")});
        let parameter = |name: &str| {
            let mut one = json!({"in":"query","name":name,"required":true});
            match edition {
                "2.0" => one["type"] = json!("string"),
                _ => one["schema"] = json!({"type":"string"}),
            }
            one
        };
        let operation = |id: &str, security: Value, names: &[&str]| {
            let mut one = empty(id);
            one["security"] = security;
            one["parameters"] = names.iter().map(|name| parameter(name)).collect();
            json!({"get":one})
        };
        let either = json!([{"api_key":[]},{"api_token":[]}]);
        let paths = json!({
            "/board":operation("board", either, &["key", "token"]),
            "/open":operation("open", json!([{},{"api_token":[]}]), &["token"]),
            "/plain":operation("plain", json!([{"api_key":[]}]), &[]),
            "/elsewhere":operation("elsewhere", json!([{"other":[]}]), &[])});
        let spec = if edition == "2.0" {
            json!({"swagger":"2.0","info":{"title":"Kiln ledger","version":"1"},
                "host":host.url.strip_prefix("http://").unwrap(),"schemes":["http"],
                "securityDefinitions":schemes,"paths":paths})
        } else {
            let mut spec = api(edition, &host.url, paths);
            spec["components"] = json!({"securitySchemes":schemes});
            spec
        };
        add(&j, &spec);
        let both = json!({"credentials":{(&host.url):{"api_key":key,"api_token":token}}});
        let other = json!({"security":["other"]});
        let own = Some(r#"{"token":"own-value"}"#);
        for (name, context, input, is_same) in [
            // Without the input no one login makes the call, so nothing is asked for.
            ("board", json!({}), own, false),
            ("board", both, own, false),
            // The input makes the call possible without a login.
            ("open", other.clone(), own, false),
            ("open", other.clone(), None, true),
            ("plain", json!({}), None, true),
            ("plain", other, None, true),
        ] {
            j.file("given.json", context.to_string());
            for is_stored in [true, false] {
                let case = format!("{edition} {name} {context} {input:?} {is_stored}");
                let set = ["context", "set", DOC, "kiln", "-"];
                let given = ["--context", "@given.json"];
                let mut args = vec!["-Fjson"];
                // What is stored would answer otherwise than what is given.
                if is_stored {
                    j.input(&set, Some(&context.to_string()), 0);
                } else {
                    let stored = json!({"security":[]});
                    j.input(&set, Some(&stored.to_string()), 0);
                    args.extend(given);
                }
                args.extend(input.iter().flat_map(|input| ["--input", input]));
                let stopped = call(&j, name, &args, 3);
                let stopped: Value =
                    serde_json::from_str(stopped.err.lines().last().unwrap()).unwrap();
                assert_eq!(stopped["code"], "CONTEXT_REQUIRED", "{case}");
                let hint = stopped["hints"][0].as_str().unwrap();
                let named = hint.split_once(" prints what to supply; ").map(|it| it.0);
                assert_eq!(named.is_some(), is_same, "{case}: {hint}");
                assert_eq!(hint.contains("--preflight"), is_same, "{case}: {hint}");
                let supplies = ["ob context set", "correct the object in given.json"];
                let supplies = supplies[usize::from(!is_stored)];
                assert!(hint.contains(supplies), "{case}: {hint}");

                let mut unnamed = vec!["invoke", DOC, name, "--no-input", "--preflight"];
                unnamed.extend(given.iter().filter(|_| !is_stored));
                // PowerShell needs quotes around `@given.json`, so ob writes them on Windows.
                let command = match named {
                    Some(named) => named
                        .split(' ')
                        .skip(1)
                        .map(|word| word.trim_matches('\''))
                        .collect(),
                    None => unnamed,
                };
                let has_nothing = name == "board";
                let answer = j.run(&command, if has_nothing { 0 } else { 3 });
                let answer = &answer.json()["challenge"];
                let schema = &stopped["challenge"]["schema"];
                assert_eq!(answer.is_null(), has_nothing, "{case}: {answer}");
                assert_eq!(answer.get("schema") == Some(schema), is_same, "{case}");
            }
        }
        assert!(!host.has_received(), "{edition}");
        j.finish();
    }
}

/// Whatever else a description lists beside it, a call never goes to a server
/// that has no use for the chosen variable: ob does not answer for a person that
/// it may. This looks at the calls alone, and at no words.
#[test]
#[ignore = "requires loopback to see that nothing is sent"]
fn no_call_goes_to_a_server_that_leaves_out_what_was_chosen() {
    let credential = "key-of-the-other-server";
    for edition in ["3.0.4", "3.1.1", "3.2.0"] {
        let mut j = Journey::new(format!("choose a server variable under {edition}"), 1);
        j.protect(&[credential]);
        let host = &j.servers[0];
        let mut spec = api(edition, &host.url, json!({"/read":{"get":empty("read")}}));
        spec["components"] =
            json!({"securitySchemes":{"one":{"type":"apiKey","in":"header","name":"X-One"}}});
        spec["security"] = json!([{"one":[]}]);
        add(&j, &spec);
        let first = j.obi();
        let (_, port) = host.url.rsplit_once(':').unwrap();
        let with = |url: &str| json!({"url":url,"variables":{"p":{"default":"a"}}});
        let other = json!({"url":"http://127.0.0.1:{q}",
            "variables":{"p":{"default":"a"},"q":{"default":port}}});
        let beside = [
            None,
            Some(with("ws://{p}.example")),
            Some(with("/{p}")),
            Some(with("https://{p}.example/{undeclared}")),
            Some(with("https://{p}.example/?query")),
        ];
        for (at, unused) in [with(&host.url), other].iter().enumerate() {
            for more in &beside {
                for turned in [false, true] {
                    let mut servers: Vec<_> = [Some(unused.clone()), more.clone()]
                        .into_iter()
                        .flatten()
                        .collect();
                    if turned {
                        servers.reverse();
                    }
                    let mut doc = first.clone();
                    let data = &mut doc["sources"]["kiln"]["data"];
                    data["document"]["servers"] = servers.into();
                    data.as_object_mut().unwrap().remove("location");
                    j.file(DOC, doc.to_string());
                    let context = json!({"security":["one"],"server":{"variables":{"p":"b"}},
                        "credentials":{(&host.url):{"one":credential}}});
                    j.file("given.json", context.to_string());
                    let set = ["context", "set", DOC, "kiln", "-"];
                    j.input(&set, Some(&context.to_string()), 0);
                    for options in [&["--preflight"][..], &[], &["--context", "@given.json"]] {
                        call(&j, "read", options, 3);
                        assert!(!host.has_received(), "{edition} {at} {more:?} {options:?}");
                    }
                    j.terminal(&["invoke", DOC, "read"], &[], 3);
                    assert!(!host.has_received(), "{edition} {at} {more:?}");
                }
            }
        }
        // Of two variables, the one without effect is named.
        let mut doc = first.clone();
        let of = json!({"default":"a"});
        doc["sources"]["kiln"]["data"]["document"]["servers"] = json!([
            {"url":format!("{}/{{r}}", host.url),"variables":{"p":of,"r":of}}]);
        j.file(DOC, doc.to_string());
        let context = json!({"server":{"variables":{"p":"b","r":"c"}}});
        j.file("given.json", context.to_string());
        call(&j, "read", &["--context", "@given.json"], 3)
            .says(&["because the server variable \"p\" as \"b\" was chosen"]);
        assert!(!host.has_received(), "{edition}");
        j.finish();
    }
}

/// The text, and not only the JSON, names each login that a call can take.
fn says_what_it_can_take(stopped: &Report, offered: &Value) {
    let line = (stopped.err.lines()).find(|line| line.contains("this call can take "));
    let line = line.unwrap_or_else(|| panic!("{}", stopped.err));
    for login in offered.as_array().unwrap() {
        let names: Vec<_> = login.as_object().unwrap().keys().collect();
        let said = json!({"security":names}).to_string();
        assert!(line.contains(&said), "{said}: {line}");
        assert!(!names.is_empty() || line.contains("(no login)"), "{line}");
    }
}

/// Where no login was chosen, the one that is optional is used when all of it is
/// stored, and none when nothing is. A part of it is no answer, so ob asks. The
/// rule for a choice that is not offered changes none of this.
#[test]
#[ignore = "requires loopback to see what each call carries"]
fn an_optional_login_without_a_choice_is_used_when_all_of_it_is_stored() {
    let (one, two) = ("optional-first-credential", "optional-second-credential");
    for edition in ["3.0.4", "3.1.1", "3.2.0"] {
        let mut j = Journey::new(format!("use an optional login under {edition}"), 1);
        j.protect(&[one, two]);
        let host = &j.servers[0];
        let mut spec = api(edition, &host.url, json!({"/read":{"get":empty("read")}}));
        let scheme = |name: &str| json!({"type":"apiKey","in":"header","name":name});
        spec["components"] =
            json!({"securitySchemes":{"one":scheme("X-One"),"two":scheme("X-Two")}});
        spec["security"] = json!([{},{"one":[],"two":[]}]);
        add(&j, &spec);
        let wire = || Wire::new("GET", "/read", "*/*");
        host.expect(wire(), Reply::new(204, ""));
        call(&j, "read", &[], 0);
        let store = |keys: Value| {
            let context = json!({"credentials":{(&host.url):keys}});
            let set = ["context", "set", DOC, "kiln", "-"];
            j.input(&set, Some(&context.to_string()), 0);
        };
        store(json!({"one":one}));
        for options in [&["--preflight"][..], &[]] {
            call(&j, "read", options, 3).says(&["CONTEXT_REQUIRED"]);
        }
        assert!(!host.has_received(), "{edition}");
        store(json!({"one":one,"two":two}));
        let both = wire().field("x-one", one).field("x-two", two);
        host.expect(both, Reply::new(204, ""));
        call(&j, "read", &[], 0);
        j.finish();
    }
}

/// An answer about a server settles no login: the call goes on with the one that
/// was chosen, and asks where one is only stored, also where none is needed.
#[test]
#[ignore = "requires loopback to see what the call carries"]
fn a_server_that_is_asked_for_leaves_the_login_as_it_was() {
    let mut j = Journey::new("choose a server beside an optional login", 2);
    let credential = "optional-login-credential";
    j.protect(&[credential]);
    let (host, second) = (&j.servers[0], &j.servers[1]);
    let mut spec = api("3.1.0", &host.url, json!({"/read":{"get":empty("read")}}));
    spec["servers"] = json!([{"url":host.url},{"url":second.url}]);
    spec["components"] =
        json!({"securitySchemes":{"one":{"type":"apiKey","in":"header","name":"X-One"}}});
    spec["security"] = json!([{},{"one":[]}]);
    add(&j, &spec);
    let context = json!({"security":["one"],"credentials":{(&host.url):{"one":credential}}});
    let set = ["context", "set", DOC, "kiln", "-"];
    j.input(&set, Some(&context.to_string()), 0);
    host.expect(
        Wire::new("GET", "/read", "*/*").field("x-one", credential),
        Reply::new(204, ""),
    );
    let server = [("> ", "1"), ("> ", "3")];
    j.terminal(&["invoke", DOC, "read"], &server, 0);
    assert!(!second.has_received());
    j.finish();
}

const ELSEWHERE: &str = "the security choice stored for source kiln ([\"elsewhere\"]) was not used, because this operation does not offer it";

/// An operation `read` whose other login has no document here, beside `usable`.
/// The login `elsewhere` is another operation's. A pull offers no such
/// operation, so it is bound before ([add_beside_a_missing_login]).
fn beside_a_missing_login(edition: &str, servers: &[&str], usable: &Value) -> Value {
    let mut read = empty("read");
    read["security"] = json!([{"gone":[]}, usable]);
    let mut spec = api(
        edition,
        servers[0],
        json!({"/read":{"get":read},"/other":{"get":empty("other")}}),
    );
    spec["servers"] = servers.iter().map(|url| json!({"url":url})).collect();
    spec["components"] = json!({"securitySchemes":{
        "gone":{"$ref":"https://docs.example/schemes.json#/gone"},
        "one":{"type":"apiKey","in":"header","name":"X-One"},
        "elsewhere":{"type":"apiKey","in":"header","name":"X-Elsewhere"}}});
    spec["security"] = json!([{"elsewhere":[]}]);
    spec
}

fn add_beside_a_missing_login(j: &Journey, spec: &Value, usable: &Value) {
    let mut complete = spec.clone();
    complete["paths"]["/read"]["get"]["security"] = json!([usable]);
    add(j, &complete);
    let mut doc = j.obi();
    doc["sources"]["kiln"]["data"]["document"] = spec.clone();
    j.file(DOC, doc.to_string());
}

/// A login stored for the whole source that an operation does not offer is no
/// choice of that operation's: where the document of another login is missing,
/// ob asks for the one that can be used, or stops and sends nothing.
#[test]
#[ignore = "requires loopback to count the requests that are sent"]
fn a_source_choice_that_is_set_aside_chooses_no_other_login() {
    for edition in ["3.0.4", "3.1.1", "3.2.0"] {
        for usable in [json!({"one":[]}), json!({})] {
            let name = format!("set a source choice aside under {edition} beside {usable}");
            let mut j = Journey::new(name, 1);
            let credential = "only-stored-credential";
            j.protect(&[credential]);
            let host = &j.servers[0];
            let spec = beside_a_missing_login(edition, &[&host.url], &usable);
            add_beside_a_missing_login(&j, &spec, &usable);
            let anonymous = usable == json!({});
            let mut held = match anonymous {
                true => json!({}),
                false => json!({"credentials":{(&host.url):{"one":credential}}}),
            };
            let store = |scope: &[&str], value: &Value| {
                let args = [&["context", "set", DOC, "kiln"], scope, &["-"]].concat();
                j.input(&args, Some(&value.to_string()), 0)
            };
            store(&[], &held);
            store(&["--all-operations"], &json!({"security":["elsewhere"]}));
            for options in [&[][..], &["--preflight"]] {
                let stopped = call(&j, "read", options, 3);
                stopped.says(&["CONTEXT_REQUIRED", "one security scheme is not supplied"]);
                assert_eq!(stopped.err.matches(ELSEWHERE).count(), 1, "{}", stopped.err);
            }
            let stopped = call(&j, "read", &["-Fjson"], 3);
            let report: Value = serde_json::from_str(stopped.err.lines().last().unwrap()).unwrap();
            assert_eq!(report["code"], "CONTEXT_REQUIRED");
            assert_eq!(
                report["diagnostic"]["credentialChanges"],
                json!([ELSEWHERE])
            );
            // A choice for this one call stands, and is refused where not offered.
            held["security"] = json!(["elsewhere"]);
            j.file("elsewhere.json", held.to_string());
            let refused = call(&j, "read", &["--context", "@elsewhere.json"], 3);
            refused.says(&["CONTEXT_REQUIRED"]);
            assert!(!refused.err.contains(ELSEWHERE), "{}", refused.err);
            {
                let question = "Use it? [y/N]";
                let ask = ["invoke", DOC, "read"];
                let left = j.terminal(&ask, &[(question, "")], 3);
                assert_eq!(left.err.matches(ELSEWHERE).count(), 1, "{}", left.err);
                assert!(!host.has_received(), "{edition} {usable}");
                let wire = Wire::new("GET", "/read", "*/*");
                host.expect(
                    match anonymous {
                        true => wire,
                        false => wire.field("x-one", credential),
                    },
                    Reply::new(204, ""),
                );
                let steps = [(question, "y"), ("3) do not store", "3")];
                let sent = j.terminal(&ask, &steps, 0);
                assert_eq!(sent.err.matches(ELSEWHERE).count(), 1, "{}", sent.err);
            }
            j.finish();
        }
    }
}

/// The same after a server was asked for, whose answer carries no login: a
/// source's choice is set aside, and an operation's own is still refused.
#[test]
#[ignore = "requires loopback to check that nothing is sent"]
fn a_choice_not_offered_is_no_choice_after_a_server_is_chosen() {
    for edition in ["3.0.4", "3.1.1", "3.2.0"] {
        let mut j = Journey::new(format!("choose a server, then a login under {edition}"), 2);
        let credential = "only-stored-credential";
        j.protect(&[credential]);
        let servers = [&*j.servers[0].url, &*j.servers[1].url];
        let usable = json!({"one":[]});
        let spec = beside_a_missing_login(edition, &servers, &usable);
        add_beside_a_missing_login(&j, &spec, &usable);
        let store = |scope: &[&str], value: Value| {
            let args = [&["context", "set", DOC, "kiln"], scope, &["-"]].concat();
            j.input(&args, Some(&value.to_string()), 0);
        };
        store(
            &[],
            json!({"credentials":{(servers[0]):{"one":credential}}}),
        );
        let elsewhere = json!({"security":["elsewhere"]});
        store(&["--all-operations"], elsewhere.clone());
        let ask = ["invoke", DOC, "read"];
        let server = [("> ", "1"), ("3) do not store", "3")];
        let steps = [&server[..], &[("Use it? [y/N]", "")]].concat();
        let left = j.terminal(&ask, &steps, 3);
        assert_eq!(left.err.matches(ELSEWHERE).count(), 1, "{}", left.err);
        store(&["--operation", "read"], elsewhere);
        j.terminal(&ask, &server, 3).says(&[
            "the stored security choice for this operation ([\"elsewhere\"]) cannot be used for this call. The call was not sent",
        ]);
        assert!(
            !j.servers.iter().any(|host| host.has_received()),
            "{edition}"
        );
        j.finish();
    }
}

/// A person who chose a login for the whole source did not choose the only one
/// that this operation takes, whose credential is there: the call stops, or
/// asks at a terminal, and sends nothing before a yes. The same goes where a
/// server is to be chosen first.
#[test]
#[ignore = "requires loopback to check that nothing is sent before a choice"]
fn a_source_choice_not_offered_is_no_choice_of_the_only_login() {
    for (edition, hosts) in [("3.0.4", 1), ("3.1.1", 1), ("3.2.0", 1), ("3.1.1", 2)] {
        let name = format!("ask for the only login under {edition} of {hosts} servers");
        let mut j = Journey::new(name, hosts);
        let credential = "only-stored-credential";
        j.protect(&[credential]);
        let servers: Vec<_> = j.servers.iter().map(|host| &*host.url).collect();
        let mut spec = beside_a_missing_login(edition, &servers, &json!({}));
        spec["paths"]["/read"]["get"]["security"] = json!([{"one":[]}]);
        add(&j, &spec);
        let held = json!({"security":["elsewhere"],
            "credentials":{(servers[0]):{"one":credential}}});
        j.input(
            &["context", "set", DOC, "kiln", "-"],
            Some(&held.to_string()),
            0,
        );
        let stops = |options: &[&str]| {
            let stopped = call(&j, "read", options, 3);
            stopped.says(&["CONTEXT_REQUIRED"]);
            // Which server a login is for is asked first.
            let told = usize::from(hosts == 1);
            assert_eq!(
                stopped.err.matches(ELSEWHERE).count(),
                told,
                "{}",
                stopped.err
            );
        };
        stops(&[]);
        stops(&["--preflight"]);
        {
            let question = "Use it? [y/N]";
            let ask = ["invoke", DOC, "read"];
            let server = [("> ", "1"), ("3) do not store", "3")];
            let server = if hosts == 2 { &server[..] } else { &[] };
            let left = j.terminal(&ask, &[server, &[(question, "")]].concat(), 3);
            assert_eq!(left.err.matches(ELSEWHERE).count(), 1, "{}", left.err);
            assert!(!j.servers[0].has_received(), "{edition}");
            j.servers[0].expect(
                Wire::new("GET", "/read", "*/*").field("x-one", credential),
                Reply::new(204, ""),
            );
            // Kept for this operation, and the choice for the others stays.
            let steps = [server, &[(question, "y"), ("3) do not store", "2")]].concat();
            j.terminal(&ask, &steps, 0);
        }
        if cfg!(unix) && hosts == 1 {
            j.servers[0].expect(
                Wire::new("GET", "/read", "*/*").field("x-one", credential),
                Reply::new(204, ""),
            );
            let sent = call(&j, "read", &[], 0);
            assert!(!sent.err.contains(ELSEWHERE), "{}", sent.err);
        }
        j.finish();
    }
}

/// A server that a person chose and the description does not list is not
/// replaced by the only one that it lists, also beside a login that is offered.
#[test]
#[ignore = "requires loopback to check that nothing is sent"]
fn a_chosen_server_that_is_not_offered_stops_the_call() {
    for scope in [&["--all-operations"][..], &["--operation", "read"]] {
        let mut j = Journey::new(format!("choose a server that is gone {scope:?}"), 1);
        let credential = "only-stored-credential";
        j.protect(&[credential]);
        let host = &j.servers[0];
        let mut spec = beside_a_missing_login("3.1.1", &[&host.url], &json!({}));
        spec["paths"]["/read"]["get"]["security"] = json!([{"one":[]}]);
        add(&j, &spec);
        let held = json!({"security":["one"],"credentials":{(&host.url):{"one":credential}}});
        j.input(
            &["context", "set", DOC, "kiln", "-"],
            Some(&held.to_string()),
            0,
        );
        let choose = [&["context", "set", DOC, "kiln"], scope, &["-"]].concat();
        let server = json!({"server":{"url":format!("{}/before", host.url)},"security":["one"]});
        j.input(&choose, Some(&server.to_string()), 0);
        for options in [&[][..], &["--preflight"]] {
            call(&j, "read", options, 3).says(&["CONTEXT_REQUIRED", "server.url"]);
        }
        assert!(!host.has_received());
        j.finish();
    }
}

/// Where a refresh brings a login whose document is missing, ob says that the
/// binding now needs a choice. A choice for the whole source that the
/// operation does not offer stopped the call before too, so nothing is new.
#[test]
fn a_refresh_counts_a_source_choice_that_the_operation_does_not_offer() {
    for (edition, chosen) in ["3.0.4", "3.1.1", "3.2.0"]
        .into_iter()
        .flat_map(|edition| [(edition, false), (edition, true)])
    {
        let j = Journey::new(format!("refresh beside a source choice under {edition}"), 0);
        let origin = "https://kiln.example";
        let spec = beside_a_missing_login(edition, &[origin], &json!({"one":[]}));
        let mut before = spec.clone();
        before["paths"]["/read"]["get"]["security"] = json!([{"one":[]}]);
        add(&j, &before);
        let mut held = json!({"credentials":{(origin):{"one":"held","elsewhere":"held"}}});
        if chosen {
            held["security"] = json!(["elsewhere"]);
        }
        j.input(
            &["context", "set", DOC, "kiln", "-"],
            Some(&held.to_string()),
            0,
        );
        j.file("service.json", spec.to_string());
        let replace = ["source", "add", DOC, "kiln", "--from", "service.json"];
        let more = ["--replace", "--keep-context"];
        let replaced = j.run(&[&replace[..], &more].concat(), 0);
        let newly = "read through read.kiln newly needs context according to preflight";
        assert_eq!(replaced.err.contains(newly), !chosen, "{}", replaced.err);
        j.finish();
    }
}

#[test]
#[ignore = "requires a loopback socket for HTTP Basic credentials"]
fn basic_credentials_decode_escaped_names_and_handle_colons() {
    const COLON_PASS: &str = "journey:pass";
    // user:journey:pass
    const COLON_ENCODED: &str = "dXNlcjpqb3VybmV5OnBhc3M=";
    const COLON_USER: &str = "journey:user";
    // journey:user:journey-pass, which no request may carry.
    const UNSENT: &str = "am91cm5leTp1c2VyOmpvdXJuZXktcGFzcw==";
    let mut j = Journey::new("send HTTP Basic from escaped names and with colons", 1);
    j.protect(&[
        BASIC,
        ENCODED,
        COLON_PASS,
        COLON_ENCODED,
        COLON_USER,
        UNSENT,
    ]);
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({"/account":{"get":empty("account")}}),
    );
    spec["components"] = json!({"securitySchemes":{"basic":{"type":"http","scheme":"basic"}}});
    spec["security"] = json!([{"basic":[]}]);
    add(&j, &spec);
    let basic = |encoded: &str| {
        Wire::new("GET", "/account", "*/*").field("authorization", format!("Basic {encoded}"))
    };
    let context = |username: &str, password: &str| {
        json!({"credentials":{(&host.url):{"basic":{"username":username,"password":password}}}})
            .to_string()
    };
    // Both member names are JSON escapes that decode to username and password.
    // The backslash is built from its code point so the escapes stay literal.
    let backslash = char::from(92u8);
    let username = format!("{backslash}u0075sername");
    let password = format!("{backslash}u0070assword");
    let escaped = format!(
        r#"{{"credentials":{{"{}":{{"basic":{{"{username}":"user","{password}":"{BASIC}"}}}}}}}}"#,
        host.url
    );
    assert!(!escaped.contains("username"));
    assert!(!escaped.contains("password"));
    assert_eq!(
        serde_json::from_str::<Value>(&escaped).unwrap(),
        serde_json::from_str::<Value>(&context("user", BASIC)).unwrap()
    );
    j.file("escaped.json", &escaped);
    host.expect(basic(ENCODED), Reply::new(204, ""));
    call(&j, "account", &["--context", "@escaped.json"], 0);

    // Only the username ends at the first colon. The password is sent whole.
    j.file("colon-password.json", context("user", COLON_PASS));
    host.expect(basic(COLON_ENCODED), Reply::new(204, ""));
    call(&j, "account", &["--context", "@colon-password.json"], 0);

    // A colon in the username would change the split, so nothing is sent.
    // The recorder expects no request and fails the journey on any.
    j.file("colon-username.json", context(COLON_USER, BASIC));
    // The refusal names the Basic credential, not a context that failed to parse.
    let target = format!("/credentials/{}/basic", host.url.replace('/', "~1"));
    for flags in [&[][..], &["-Fjson"][..]] {
        let args = [&["--context", "@colon-username.json"][..], flags].concat();
        let refused = call(&j, "account", &args, 3);
        assert!(!refused.err.contains(COLON_USER), "{}", refused.err);
        assert!(!refused.out.contains(COLON_USER), "{}", refused.out);
        assert!(!refused.err.contains("CONTEXT_REQUIRED"), "{}", refused.err);
        if flags.is_empty() {
            refused.says(&[
                "account.kiln refused the call: credential-unsendable:",
                &target,
                "(ERR_REFUSED)",
            ]);
        } else {
            let report: serde_json::Value =
                serde_json::from_str(refused.err.lines().last().unwrap()).unwrap();
            assert_eq!(report["code"], "ERR_REFUSED", "{report}");
            assert_eq!(
                report["diagnostic"]["reason"],
                "openbindings.openapi.credential-unsendable"
            );
            assert_eq!(
                report["diagnostic"]["remedy"],
                json!({"kind":"context","target":target})
            );
            assert_eq!(report["diagnostic"]["method"], "GET");
            assert!(report["diagnostic"].get("request").is_none());
            assert!(report["diagnostic"].get("status").is_none());
            assert_ne!(report["mayHaveTakenEffect"], true);
        }
    }

    // Stored context with the escaped names is read the same way.
    j.input(&["context", "set", DOC, "kiln", "-"], Some(&escaped), 0);
    host.expect(basic(ENCODED), Reply::new(204, ""));
    call(&j, "account", &[], 0);
    j.finish();
}

/// A description with these logins, whose GETs of `/read` and `/list` need `login`.
fn with_login(edition: &str, server: &str, login: &Value) -> Value {
    let paths = json!({"/read":{"get":empty("read")},"/list":{"get":empty("list")}});
    let mut spec = api(edition, server, paths);
    if edition == "2.0" {
        let host = server.strip_prefix("http://").unwrap();
        spec = json!({"swagger":edition,"info":spec["info"],"host":host,"schemes":["http"],
            "securityDefinitions":{"login":login},"paths":spec["paths"]});
    } else {
        spec["components"] = json!({"securitySchemes":{"login":login}});
    }
    spec["security"] = json!([{"login":[]}]);
    spec
}

/// Nobody can sign in as the description says, and a token from elsewhere works all the
/// same. Without one nothing is sent, and what to give is said where the token goes.
#[test]
#[ignore = "requires loopback to count the calls that go out"]
fn a_token_is_enough_where_the_description_breaks_its_sign_in() {
    let swagger = json!({"type":"oauth2","flow":"implicit",
        "authorizationUrl":"https://login.example.test/authorize"});
    let two = json!({"type":"oauth2","flows":{
        "accessCode":{"scopes":{}},"implicit":{"scopes":{}}}});
    let unnamed = json!({"type":"openIdConnect"});
    let whole = "/components/securitySchemes/login";
    let at = "/components/securitySchemes/login/flows";
    for (edition, login, places) in [
        ("3.0.4", unnamed.clone(), vec![whole.to_owned()]),
        ("3.1.2", unnamed.clone(), vec![whole.to_owned()]),
        ("3.2.0", unnamed, vec![whole.to_owned()]),
        (
            "2.0",
            swagger,
            vec!["/securityDefinitions/login".to_owned()],
        ),
        (
            "3.0.4",
            two.clone(),
            vec![format!("{at}/accessCode"), format!("{at}/implicit")],
        ),
        (
            "3.1.2",
            two.clone(),
            vec![format!("{at}/accessCode"), format!("{at}/implicit")],
        ),
        (
            "3.2.0",
            two,
            vec![format!("{at}/accessCode"), format!("{at}/implicit")],
        ),
    ] {
        let (code, broken) = match login["type"].as_str() {
            Some("openIdConnect") => ("openid-url-unreadable", "OpenID Connect login"),
            _ => ("oauth-flow-unreadable", "OAuth flow"),
        };
        let broken = format!("Nobody can sign in through the {broken} at");
        let mut j = Journey::new(format!("call past a broken sign-in, {edition}"), 1);
        j.protect(&[TOKEN]);
        let host = &j.servers[0];
        let added = add(&j, &with_login(edition, &host.url, &login));
        added.says(&[code, "2 bindings"]);
        for place in &places {
            // Once for both operations, with what is wrong and what a call can do.
            let said = format!("{broken} \"{place}\": ");
            assert_eq!(added.err.matches(&said).count(), 1, "{}", added.err);
        }
        added.says(&["A call takes a token obtained another way."]);
        validate(&j);

        for options in [&[][..], &["-Fjson"], &["--preflight"]] {
            let stopped = call(&j, "read", options, 3);
            stopped.says(&["CONTEXT_REQUIRED"]);
            if options.is_empty() {
                stopped.says(&["missing login for operation read: login (no credential)"]);
                continue;
            }
            let said = format!("{}{}", stopped.out, stopped.err);
            for part in places
                .iter()
                .map(|it| &**it)
                .chain([&*broken, "Supply a token obtained another way."])
            {
                assert!(said.contains(part), "{edition} {options:?} {part}: {said}");
            }
            assert!(!said.contains("login.example.test"), "{said}");
        }
        {
            let asked = ["invoke", DOC, "read"];
            let shown = j.terminal(&asked, &[("not echoed):", "<Ctrl-C>")], 130);
            shown.says(&["Supply a token obtained another way.", &places[0]]);
        }
        assert!(!host.has_received(), "{edition}");

        let context = json!({"credentials":{(&host.url):{"login":TOKEN}}}).to_string();
        j.file("given.json", &context);
        let sent = |path: &str| {
            let wire = Wire::new("GET", path, "*/*");
            let wire = wire.field("authorization", format!("Bearer {TOKEN}"));
            host.expect(wire, Reply::new(204, ""));
        };
        sent("/read");
        call(&j, "read", &["--context", "@given.json"], 0);
        j.run(&["context", "set", DOC, "kiln", "@given.json"], 0);
        for (path, operation) in [("/read", "read"), ("/list", "list")] {
            sent(path);
            call(&j, operation, &[], 0);
        }
        j.finish();
    }
}

/// A key that is put where the name of a login belongs is in nothing that ob says: not when
/// it is given or stored, for the source or one operation, and not in a review.
#[test]
#[ignore = "requires loopback to see that nothing is sent"]
fn a_key_in_the_place_of_a_login_name_is_never_shown() {
    let stray = "sk-live-4f1b9c7e2d";
    let mut j = Journey::new("put a key where a login name belongs", 1);
    // The journey itself fails where a command shows it.
    j.protect(&[stray]);
    let host = &j.servers[0];
    let key = |name: &str| json!({"type":"apiKey","in":"header","name":name});
    let mut read = empty("read");
    read["security"] = json!([{"one":[]},{"two":[]}]);
    let mut open = empty("open");
    open["security"] = json!([{"one":[]},{}]);
    let paths = json!({"/read":{"get":read},"/open":{"get":open}});
    let mut spec = api("3.1.2", &host.url, paths);
    spec["components"] = json!({"securitySchemes":{"one":key("X-One"),"two":key("X-Two")}});
    add(&j, &spec);
    j.run(&["shortcut", "add", "kilns", DOC], 0);
    let interface = "kilns";
    let all = [&[][..], &["-Fjson"]];
    let counted = "holds 1 name this operation has no usable login for";
    for (count, chosen) in [json!([stray]), json!(["one", stray])].iter().enumerate() {
        j.file("given.json", json!({"security":chosen}).to_string());
        for operation in ["read", "open"] {
            for more in [&[][..], &["--preflight"]] {
                for format in all {
                    let options = [&["--context", "@given.json"], more, format].concat();
                    call(&j, operation, &options, 3).says(&[counted]);
                }
            }
        }
        for scope in [&[][..], &["--operation", "read"]] {
            for doc in [DOC, interface] {
                j.run(
                    &[&["context", "set", doc, "kiln", "@given.json"], scope].concat(),
                    0,
                );
                for format in all {
                    let listed = j.run(&[&["context", "list", doc], format].concat(), 0);
                    assert!(listed.out.contains("security"), "{}", listed.out);
                    call(&j, "read", format, 3);
                    j.run(
                        &[&["source", "pull", DOC, "kiln", "--check"], format].concat(),
                        0,
                    );
                }
            }
            for format in all {
                j.run(&[&["--no-input"], format, &["kilns", "read"]].concat(), 3);
            }
        }
        // The next version of the description, with one login less.
        spec["info"]["version"] = json!(format!("next {count}"));
        spec["paths"]["/read"]["get"]["security"] = json!([{"two":[]}]);
        j.file("next.json", spec.to_string());
        let mut next = j.obi();
        next["sources"]["kiln"]["data"]["document"] = spec.clone();
        j.file("next.obi", next.to_string());
        for format in all {
            let replace = [
                "source",
                "add",
                DOC,
                "kiln",
                "--from",
                "next.json",
                "--replace",
                "--keep-context",
                "--dry-run",
            ];
            let before = j.obi();
            let review = j.run(&[&replace[..], format].concat(), 0);
            assert_eq!(j.obi(), before);
            assert!(!review.out.is_empty());
            if format.is_empty() {
                review.says(&["would replace source kiln"]);
            } else {
                let _: serde_json::Value = serde_json::from_str(&review.out).unwrap();
            }
        }
    }
    // A name that the description has is still shown.
    j.file("given.json", json!({"security":["one"]}).to_string());
    j.run(&["context", "set", DOC, "kiln", "@given.json"], 0);
    let listed = j.run(&["context", "list", DOC], 0);
    assert!(listed.out.contains(r#"security ["one"]"#), "{}", listed.out);
    assert!(!host.has_received());
    j.finish();
}

#[test]
#[ignore = "requires a terminal to distinguish the supplied file from a later answer"]
fn a_later_credential_answer_is_not_attributed_to_the_initial_file() {
    let mut j = Journey::new("the refused value came from the answer", 1);
    j.protect(&[TOKEN]);
    add_bearer_read(&j);
    j.file("initial.json", "{}");
    let invalid = format!("{TOKEN} ");
    let refusal = j.terminal(
        &["invoke", DOC, "read", "--context", "@initial.json"],
        &[("not echoed):", &invalid), ("once used? [Y/n] ", "n")],
        3,
    );
    refusal.says(&[
        "credential-unsendable",
        "supply context member /credentials/",
    ]);
    for channel in [&refusal.out, &refusal.err] {
        assert!(!channel.contains("in the file supplied with --context"));
    }
    assert_eq!(std::fs::read(j.path("initial.json")).unwrap(), b"{}");
    let stored = j.run(&["context", "list", DOC, "kiln", "-Fjson"], 0).json();
    assert_eq!(stored["contexts"], json!([]));
    j.finish();
}
