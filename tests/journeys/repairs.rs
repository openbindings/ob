use super::{
    http::{Reply, Wire},
    openapi::*,
    programs,
    runner::{DOC, Journey, Report},
};
use serde_json::{Value, json};

fn diagnostic(report: &Report) -> Value {
    serde_json::from_str(report.err.lines().last().unwrap()).unwrap()
}

#[test]
fn the_source_repair_command_keeps_the_recorded_location() {
    let j = Journey::new(
        "replace the description after a missing parameter reference",
        0,
    );
    let base = "http://127.0.0.1:19985";
    let location = format!("{base}/spec/openapi.json");
    let mut spec = api("3.1.0", base, json!({"/read":{"get":empty("read")}}));
    add(&j, &spec);
    j.file("corrected.json", spec.to_string());
    spec["paths"]["/read"]["get"]["parameters"] = json!([{"$ref":"parts.json#/Parameter"}]);
    let mut held = j.obi();
    held["sources"]["kiln"]["data"]["document"] = spec;
    held["sources"]["kiln"]["data"]["location"] = json!(location);
    j.file(DOC, held.to_string());

    let report = j.run(&["validate", DOC, "--kinds"], 0);
    report.says(&["needs a resource the source did not supply"]);
    let (_, command) = report
        .err
        .split_once("then replace the source with ob ")
        .unwrap();
    let command = command.lines().next().unwrap();
    assert!(
        command.contains(&format!("--location {location} ")),
        "{command}"
    );
    let operands: Vec<_> = command
        .split_whitespace()
        .map(|word| match word {
            "FILE" => "corrected.json",
            word => word.trim_matches('\''),
        })
        .collect();
    j.run(&operands, 0);
    assert_eq!(j.obi()["sources"]["kiln"]["data"]["location"], location);

    // A query can hold a token, so the command asks for the location instead.
    held["sources"]["kiln"]["data"]["location"] = json!(format!("{location}?token=in-query"));
    j.file(DOC, held.to_string());
    let report = j.run(&["validate", DOC, "--kinds"], 0);
    report.says(&["--location '<url>' --replace"]);
    assert!(!report.err.contains("in-query"), "{}", report.err);
    j.finish();
}

#[test]
#[ignore = "requires loopback to send the corrected credential"]
fn the_credential_repair_uses_the_printed_context_pointer() {
    let j = Journey::new("correct a stored credential of the wrong form", 1);
    let host = &j.servers[0];
    let mut spec = api("3.1.0", &host.url, json!({"/read":{"get":empty("read")}}));
    let scheme = "Key/~";
    spec["components"] =
        json!({"securitySchemes":{(scheme):{"type":"apiKey","in":"header","name":"X-Key"}}});
    spec["security"] = json!([{(scheme):[]}]);
    add(&j, &spec);
    let mut context = json!({"credentials":{(&host.url):{(scheme):5,"other":"preserved"}}});
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&context.to_string()),
        0,
    );

    let report = call(&j, "read", &["-Fjson"], 3);
    let error = diagnostic(&report);
    let pointer = error["diagnostic"]["remedy"]["target"].as_str().unwrap();
    assert_eq!(
        pointer,
        format!("/credentials/{}/Key~1~0", host.url.replace('/', "~1"))
    );
    let (_, hint) = report
        .err
        .split_once(&format!("hint: correct {pointer} in the replacement. ob "))
        .unwrap();
    let command = hint.split_once(" replaces the stored object").unwrap().0;
    let args: Vec<_> = command.split_whitespace().collect();
    let credential = "corrected-fixture-credential";
    *context.pointer_mut(pointer).unwrap() = json!(credential);
    j.input(&args, Some(&context.to_string()), 0);
    host.expect(
        Wire::new("GET", "/read", "*/*").field("x-key", credential),
        Reply::new(204, ""),
    );
    call(&j, "read", &[], 0);
    j.finish();
}

#[test]
#[ignore = "requires loopback to distinguish the file from a working stored credential"]
fn a_wrong_credential_in_an_explicit_file_is_repaired_in_that_file() {
    let mut j = Journey::new(
        "correct a supplied file without replacing the stored login",
        1,
    );
    let saved = "stored-fixture-key";
    let given = "file-fixture-key";
    j.protect(&[saved, given]);
    let host = &j.servers[0];
    let mut spec = api("3.1.2", &host.url, json!({"/read":{"get":empty("read")}}));
    let scheme = "Key/~";
    spec["components"] =
        json!({"securitySchemes":{(scheme):{"type":"apiKey","in":"header","name":"X-Key"}}});
    spec["security"] = json!([{(scheme):[]}]);
    add(&j, &spec);
    let context = |value: Value| json!({"credentials":{(&host.url):{(scheme):value}}});
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&context(json!(saved)).to_string()),
        0,
    );
    let mut file = context(json!({"value":given}));
    let pointer = format!("/credentials/{}/Key~1~0", host.url.replace('/', "~1"));
    j.file("first.json", file.to_string());
    let hint = format!("correct {pointer} in the file supplied with --context");
    let before = call(&j, "read", &["--preflight", "--context", "@first.json"], 3);
    before.says(&["credential-form-invalid", &hint]);
    assert!(!before.err.contains("ob context set"));

    std::fs::rename(j.path("first.json"), j.path("moved.json")).unwrap();
    let args = ["--context", "@moved.json", "-Fjson"];
    let refused = call(&j, "read", &args, 3);
    let error = diagnostic(&refused);
    assert_eq!(error["hints"], json!([hint]));
    assert_eq!(error["mayHaveTakenEffect"], false);
    let remedy = &error["diagnostic"]["remedy"];
    assert_eq!(remedy, &json!({"kind":"context","target":pointer}));

    // The same object on standard input gives no file to edit.
    let piped = j.input(
        &["invoke", DOC, "read", "--context", "-", "--no-input"],
        Some(&file.to_string()),
        3,
    );
    piped.says(&[&format!(
        "correct {pointer} in the context supplied with --context -"
    )]);
    assert!(!piped.err.contains("in the file supplied"));
    assert!(!piped.err.contains("ob context set"));

    *file
        .pointer_mut(remedy["target"].as_str().unwrap())
        .unwrap() = json!(given);
    j.file("moved.json", file.to_string());
    for (options, key) in [(&args[..], given), (&[][..], saved)] {
        host.expect(
            Wire::new("GET", "/read", "*/*").field("x-key", key),
            Reply::new(204, ""),
        );
        call(&j, "read", options, 0);
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback to send the string after applying the proposed input"]
fn the_printed_text_input_proposal_accepts_a_string_after_apply() {
    let j = Journey::new("apply the proposed string input and send it", 1);
    let host = &j.servers[0];
    let object = json!({"type":"object","properties":{"name":{"type":"string"}}});
    let mut post = empty("write");
    body(&mut post, "text/plain", object.clone());
    add(
        &j,
        &api("3.1.0", &host.url, json!({"/write":{"post":post}})),
    );
    let mut held = j.obi();
    let input = held["operations"]["write"]["input"].clone();
    held["operations"]["write"]["input"] = json!({"$ref":"#/schemas/HeldInput"});
    let mut held_input = input.clone();
    held_input["properties"]["payload"] = object.clone();
    held["schemas"]["HeldInput"] = held_input;
    j.file(DOC, held.to_string());

    let report = call(&j, "write", &["--input", r#"{"payload":{"name":"x"}}"#], 3);
    report.says(&["The operation's input schema excludes a string here."]);
    let (_, command) = report
        .err
        .split_once("hint: take the proposed input with ob ")
        .unwrap();
    let args: Vec<_> = command.lines().next().unwrap().split_whitespace().collect();
    assert_eq!(args.last(), Some(&"--apply=bindings/write.kiln"));
    j.run(&args, 0);
    host.expect(
        Wire::new("POST", "/write", "*/*").body("text/plain", "hello"),
        Reply::new(204, ""),
    );
    call(&j, "write", &["--input", r#"{"payload":"hello"}"#], 0);

    let mut native = j.obi();
    native["operations"]["write"]["input"] = json!({"type":"object","properties":{"body":object}});
    native["bindings"]["write.kiln"]["data"]
        .as_object_mut()
        .unwrap()
        .remove("input");
    j.file(DOC, native.to_string());
    let report = call(&j, "write", &["--input", r#"{"body":{"name":"x"}}"#], 3);
    report.says(&[
        r#"The operation's input schema excludes a string here. Correct the OBI document at "/operations/write/input"."#,
    ]);
    assert!(!report.err.contains("--apply"));
    j.finish();
}

/// How a person reads the login of [name_login_by_uri].
const LOGIN: &str = "https://docs.example/api.json?key=<masked>#/components/securitySchemes/apiKey";

/// The one login of the description, by a URI with userinfo and a query.
fn name_login_by_uri(spec: &mut Value) -> String {
    let own = "https://reader:hidden-word@docs.example/api.json?key=hidden-key";
    let scheme = format!("{own}#/components/securitySchemes/apiKey");
    spec["$self"] = json!(own);
    spec["components"] =
        json!({"securitySchemes":{"apiKey":{"type":"apiKey","in":"header","name":"X-Key"}}});
    spec["security"] = json!([{(&scheme):[]}]);
    scheme
}

fn hides_the_uri(report: &Report) {
    for text in [&report.out, &report.err] {
        let is_shown = text.contains("reader") || text.contains("hidden-");
        assert!(!is_shown, "{text}");
    }
}

/// What a person types is stored under the exact name, so the next call uses it.
#[test]
#[ignore = "requires a loopback socket and a terminal for credential prompts"]
fn the_question_for_a_login_named_by_a_uri_hides_what_can_be_secret() {
    let j = Journey::new("answer for a login named by a URI", 1);
    let host = &j.servers[0];
    let mut spec = api("3.2.0", &host.url, json!({"/read":{"get":empty("read")}}));
    let scheme = name_login_by_uri(&mut spec);
    add(&j, &spec);
    let key = "typed-fixture-credential";
    let used = || {
        host.expect(
            Wire::new("GET", "/read", "*/*").field("x-key", key),
            Reply::new(204, ""),
        );
    };
    let ask = format!("  {LOGIN} (not echoed):");
    used();
    let typed = j.terminal(
        &["invoke", DOC, "read"],
        &[(&ask, ""), (&ask, key), ("[Y/n] ", "y")],
        0,
    );
    typed.says(&[
        &format!("says of {LOGIN}: An API key"),
        &format!("  {LOGIN} needs a value"),
    ]);
    hides_the_uri(&typed);
    used();
    call(&j, "read", &[], 0);

    // The choice in force is no login here, and ob holds the one it would change to.
    spec["security"] = json!([{}, {(&scheme):[]}]);
    j.file("service.json", spec.to_string());
    let replace = ["source", "add", DOC, "kiln", "--from", "service.json"];
    j.run(&[&replace[..], &["--replace"]].concat(), 0);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&json!({"security":[],"credentials":{(&host.url):{(&scheme):key}}}).to_string()),
        0,
    );
    let anonymous = Wire::new("GET", "/read", "*/*");
    host.expect(anonymous, Reply::new(401, ""));
    used();
    let question =
        format!("refused the call without credentials. Send it again with {LOGIN}? [y/N] ");
    let changed = j.terminal(
        &["invoke", DOC, "read"],
        &[(&question, "y"), ("> ", "3")],
        0,
    );
    changed.says(&[&format!(
        "ob sent the request again with {LOGIN} after HTTP 401"
    )]);
    hides_the_uri(&changed);
    j.finish();
}

/// The sentence is the same in JSON, where it is one to show. A program finds the exact name in
/// the challenge.
#[test]
#[ignore = "requires loopback to refuse the credential"]
fn a_rejected_login_named_by_a_uri_is_told_without_what_can_be_secret() {
    let j = Journey::new("reject the credential of a login named by a URI", 1);
    let host = &j.servers[0];
    let mut spec = api("3.2.0", &host.url, json!({"/read":{"get":empty("read")}}));
    let scheme = name_login_by_uri(&mut spec);
    add(&j, &spec);
    let key = "rejected-fixture-credential";
    let give = |origin: &str| {
        let context = json!({"credentials":{(origin):{(&scheme):key}}});
        j.file("ctx.json", context.to_string());
    };
    let rejected = format!(
        "the server at {} rejected the credentials for {LOGIN}, answering 401",
        host.url
    );
    let read = |args: &[&str]| call(&j, "read", &[&["--context", "@ctx.json"], args].concat(), 3);
    give(&host.url);
    for args in [&[][..], &["-Fjson"]] {
        host.expect(
            Wire::new("GET", "/read", "*/*").field("x-key", key),
            Reply::new(401, ""),
        );
        let told = read(args);
        told.says(&[&rejected]);
        if args.is_empty() {
            hides_the_uri(&told);
            continue;
        }
        let report = diagnostic(&told);
        let details = report["details"].to_string();
        assert!(details.contains(&rejected) && !details.contains("hidden-"));
        let offered = &report["challenge"]["schema"]["properties"]["security"]["items"]["enum"];
        assert_eq!(offered, &json!([scheme]));
        assert_eq!(report["diagnostic"]["schemes"], json!([scheme]));
    }

    // One that was given for another origin is not sent.
    give("https://other.example");
    let elsewhere = read(&[]);
    elsewhere.says(&[&format!(
        "credentials for {LOGIN} are given for https://other.example"
    )]);
    hides_the_uri(&elsewhere);
    let report = diagnostic(&read(&["-Fjson"]));
    let origins = &report["diagnostic"]["credentialOrigins"];
    assert_eq!(origins[0]["scheme"], scheme);

    // The same credential stored: a new object would have to carry it forward.
    let stored = json!({"credentials":{"https://other.example":{(&scheme):key}}});
    let set = ["context", "set", DOC, "kiln", "-"];
    j.input(&set, Some(&stored.to_string()), 0);
    let carried = call(&j, "read", &[], 3);
    carried.says(&[&format!(
        "has stored credentials to carry forward: \"{LOGIN}\" for \"https://other.example\""
    )]);
    hides_the_uri(&carried);
    j.finish();
}

/// Two logins could fill two required parameters, and a call uses only one login.
#[test]
fn several_logins_named_by_a_uri_are_offered_without_what_can_be_secret() {
    let j = Journey::new(
        "leave out a value that a login named by a URI could fill",
        0,
    );
    let mut read = empty("read");
    let field =
        |name: &str| json!({"name":name,"in":"query","required":true,"schema":{"type":"string"}});
    read["parameters"] = json!([field("key"), field("token")]);
    let mut spec = api(
        "3.2.0",
        "https://api.example",
        json!({"/read":{"get":read}}),
    );
    let scheme = name_login_by_uri(&mut spec);
    let other = scheme.replace("apiKey", "other");
    let login = |name: &str| json!({"type":"apiKey","in":"query","name":name});
    spec["components"]["securitySchemes"] = json!({"apiKey":login("key"),"other":login("token")});
    spec["security"] = json!([{(&scheme):[]},{(&other):[]}]);
    hides_the_uri(&add(&j, &spec));
    let stopped = call(&j, "read", &[], 3);
    let second = LOGIN.replace("apiKey", "other");
    stopped.says(&[&format!(
        "offers several logins, and a call uses only one of them: {LOGIN}, or {second}"
    )]);
    hides_the_uri(&stopped);
    j.finish();
}

/// Swagger 2.0 lets the name of a login be any text, so two can be URIs that differ
/// only in what a person is not shown. Where both are named, each gets a number.
#[test]
#[ignore = "requires a loopback socket and a terminal for credential prompts"]
fn logins_that_look_the_same_are_told_apart() {
    let j = Journey::new("choose between logins that look the same", 1);
    let host = &j.servers[0];
    let login = |key: &str| format!("https://docs.example/api.json?key=hidden-{key}#/apiKey");
    let [one, two, three, four] = ["2", "1", "3", "4"].map(login);
    let shown = "https://docs.example/api.json?key=<masked>#/apiKey";
    let [first, second] = [1, 2].map(|n| format!("{shown} ({n} of 2)"));
    let [quoted, other] = [1, 2].map(|n| format!("\"{shown}\" ({n} of 2)"));
    let field = |name: &str| json!({"type":"apiKey","in":"header","name":name});
    let mut spec = json!({"swagger":"2.0","info":{"title":"Kiln ledger","version":"1"},
        "schemes":["http"],"host":host.url.trim_start_matches("http://"),
        "securityDefinitions":{(&two):field("X-Two"),(&one):field("X-One")},
        "security":[{(&one):[]},{(&two):[]}],"paths":{"/read":{"get":empty("read")}}});
    let read = |context: &Value, args: &[&str]| {
        j.file("ctx.json", context.to_string());
        let stopped = call(&j, "read", &[&["--context", "@ctx.json"], args].concat(), 3);
        if args.is_empty() {
            hides_the_uri(&stopped);
        }
        stopped
    };
    let credentials = |names: &[&String]| {
        let keys = names
            .iter()
            .map(|name| ((*name).clone(), json!("k-fixture")));
        json!({(&host.url):keys.collect::<serde_json::Map<_, _>>()})
    };
    add(&j, &spec);

    let open = read(&json!({"credentials":credentials(&[&two])}), &[]);
    let line = (open.err.lines()).find(|line| line.contains("possible logins"));
    let line = line.unwrap_or_else(|| panic!("{}", open.err));
    // The numbers follow the exact names, and the list follows the description.
    let logins = format!("{second} (no credential), {first} (has a credential)");
    assert!(line.ends_with(&logins), "{line}");
    // The one that is chosen stands alone, so it needs no number.
    let chosen = json!({"security":[(&two)],"credentials":credentials(&[&one])});
    read(&chosen, &[]).says(&[&format!(
        "missing login for operation read: {shown} (no credential)"
    )]);
    let exact = "The description has the exact name, and so has challenge.schema with -F json";
    read(&json!({"security":["other"]}), &[]).says(&[
        &format!("{{\"security\":[{quoted}]}}"),
        &format!("{{\"security\":[{other}]}}"),
        exact,
    ]);

    // What only the store has is never exact, and what the description declares is.
    // A number is for a person's question, so a value in JSON has none.
    let unknown = json!({"credentials":credentials(&[&three, &four])});
    let origin = "that this operation does not declare: ";
    read(&unknown, &[]).says(&[&format!("{origin}{quoted}, {other}")]);
    let report = diagnostic(&read(&unknown, &["-Fjson"]));
    let schemes = json!({"undeclared":[shown, shown],"declared":[two, one]});
    assert_eq!(report["diagnostic"]["credentialSchemes"], schemes);
    let set = |context: &Value| {
        let set = ["context", "set", DOC, "kiln", "-"];
        let done = j.input(&set, Some(&context.to_string()), 0);
        hides_the_uri(&done);
        done
    };
    set(&unknown).says(&[
        &format!("declares credential scheme {quoted}"),
        &format!("declares credential scheme {other}"),
    ]);
    let told = call(&j, "read", &[], 3);
    told.says(&[&format!("{quoted} for \"{}\"", host.url), &other]);
    hides_the_uri(&told);
    let pointer = shown.replace('/', "~1");
    set(&json!({})).says(&[
        &format!("{pointer} (1 of 2)"),
        &format!("{pointer} (2 of 2)"),
    ]);

    // The menu, a refusal of the choice of none, and two that go together.
    host.expect(
        Wire::new("GET", "/read", "*/*").field("x-two", "typed-key"),
        Reply::new(204, ""),
    );
    let typed = j.terminal(
        &["invoke", DOC, "read"],
        &[("> ", "2"), (" (not echoed):", "typed-key"), ("> ", "3")],
        0,
    );
    typed.says(&[&format!("1) {second}   2) {first}")]);
    hides_the_uri(&typed);
    let mut replace = |security: Value| {
        spec["security"] = security;
        j.file("next.json", spec.to_string());
        let from = ["source", "add", DOC, "kiln", "--from", "next.json"];
        j.run(&[&from[..], &["--replace"]].concat(), 0);
    };
    replace(json!([{(&one):[]},{(&two):[]},{}]));
    host.expect(Wire::new("GET", "/read", "*/*"), Reply::new(401, ""));
    let anonymous = json!({"security":[],"credentials":credentials(&[&one, &two])});
    read(&anonymous, &[]).says(&[&format!("set security to [{other}] or [{quoted}]"), exact]);
    replace(json!([{(&one):[],(&two):[]}]));
    host.expect(
        Wire::new("GET", "/read", "*/*")
            .field("x-one", "key-one")
            .field("x-two", "key-two"),
        Reply::new(204, ""),
    );
    // The kind asks for the credentials of one login in the order of their names.
    let [ask, ask_other] = [&first, &second].map(|name| format!("  {name} (not echoed):"));
    let typed = j.terminal(
        &["invoke", DOC, "read"],
        &[(&ask, "key-two"), (&ask_other, "key-one"), ("[Y/n] ", "n")],
        0,
    );
    hides_the_uri(&typed);

    // One number is one login in the list, in the menu and in the question after it,
    // also where an alternative has another login of the same look.
    replace(json!([{(&one):[]},{(&one):[],(&two):[]}]));
    read(&json!({}), &[]).says(&[&format!(
        "{second} (no credential), {first} and {second} (no credential)"
    )]);
    let menu = format!("1) {second}   2) {first} and {second}");
    let wire = || Wire::new("GET", "/read", "*/*").field("x-one", "key-one");
    let [first, second] = [(&*ask, "key-two"), (&*ask_other, "key-one")];
    for (pick, asked, wire) in [
        ("1", &[second][..], wire()),
        ("2", &[first, second], wire().field("x-two", "key-two")),
    ] {
        host.expect(wire, Reply::new(204, ""));
        let answers = [&[("> ", pick)], asked, &[("> ", "3")]].concat();
        let typed = j.terminal(&["invoke", DOC, "read"], &answers, 0);
        typed.says(&[&menu]);
        hides_the_uri(&typed);
    }
    j.finish();
}

/// An OpenAPI 3.2 requirement names a login by a URI (OA32-022), so the description
/// has that login, and what is said of it is no less than of a component's name.
#[test]
fn a_chosen_login_named_by_a_uri_is_one_that_the_description_has() {
    let j = Journey::new("choose a login named by a URI", 0);
    let mut spec = api(
        "3.2.0",
        "https://api.example",
        json!({"/read":{"get":empty("read")}}),
    );
    let scheme = name_login_by_uri(&mut spec);
    let other = scheme.replace("apiKey", "other");
    let schemes = &mut spec["components"]["securitySchemes"];
    schemes["other"] = schemes["apiKey"].clone();
    spec["security"] = json!([{(&scheme):[]},{(&other):[]}]);
    add(&j, &spec);
    let listed = || {
        let list = j.run(&["context", "list", DOC], 0);
        hides_the_uri(&list);
        list.out
    };
    let choose = |name: &str| {
        let choice = json!({"security":[name]}).to_string();
        let set = ["context", "set", DOC, "kiln", "--all-operations", "-"];
        j.input(&set, Some(&choice), 0);
    };
    choose(&scheme);
    // The list has no words around the name, so it keeps a name whole or not at all.
    assert!(!listed().contains("docs.example"));
    let one_less = |spec: &mut Value, left: &str| {
        spec["security"] = json!([{(left):[]}]);
        j.file("next.json", spec.to_string());
        let replace = ["source", "add", DOC, "kiln", "--from", "next.json"];
        let keep = ["--replace", "--keep-context"];
        let replaced = j.run(&[&replace[..], &keep].concat(), 0);
        hides_the_uri(&replaced);
        replaced
    };
    let second = LOGIN.replace("apiKey", "other");
    one_less(&mut spec, &other).says(&[&format!(
        "the kept login is \"{LOGIN}\", but the new description offers \"{second}\""
    )]);
    // The description names the first one no longer, so it can be anything now.
    let told = call(&j, "read", &[], 3);
    told.says(&["it names a login the API description does not declare"]);

    // Nothing is left out of this name, so the list has it.
    let plain = "https://docs.example/api.json#/components/securitySchemes/apiKey";
    spec["$self"] = json!("https://docs.example/api.json");
    one_less(&mut spec, plain);
    choose(plain);
    assert!(listed().contains(&format!("security [\"{plain}\"]")));
    j.finish();
}

/// Of a stored credential too, a person reads which login it is for and no more.
#[test]
fn replacing_a_source_hides_what_can_be_secret_in_the_uri_of_a_login() {
    let j = Journey::new("replace a source whose login is named by a URI", 0);
    let base = "https://api.example";
    let mut spec = api("3.2.0", base, json!({"/read":{"get":empty("read")}}));
    let scheme = name_login_by_uri(&mut spec);
    spec["components"]["securitySchemes"]["other"] =
        spec["components"]["securitySchemes"]["apiKey"].clone();
    let other = scheme.replace("apiKey", "other");
    spec["security"] = json!([{(&scheme):[],(&other):[]}]);
    add(&j, &spec);
    let set = |names: &[&String]| {
        let keys: serde_json::Map<_, _> = (names.iter())
            .map(|name| ((*name).clone(), json!("stored-fixture-credential")))
            .collect();
        let context = json!({"credentials":{(base):keys}}).to_string();
        j.input(&["context", "set", DOC, "kiln", "-"], Some(&context), 0)
    };
    set(&[&scheme, &other]);
    let removed = set(&[&other]);
    let pointer = LOGIN.replace('/', "~1");
    removed.says(&[&format!(
        "removed 1 credential: /credentials/https:~1~1api.example/{pointer}"
    )]);
    hides_the_uri(&removed);

    // A key that would be sent in the address stays behind.
    set(&[&scheme, &other]);
    spec["components"]["securitySchemes"]["apiKey"]["in"] = json!("query");
    j.file("next.json", spec.to_string());
    let replace = ["source", "add", DOC, "kiln", "--from", "next.json"];
    let replaced = j.run(
        &[&replace[..], &["--replace", "--keep-context", "-Fjson"]].concat(),
        0,
    );
    let warning =
        format!("the stored credential \"{LOGIN}\" for {base} of source kiln is not kept");
    replaced.says(&[&warning]);
    assert!(!replaced.err.contains("hidden-"), "{}", replaced.err);
    let warnings = replaced.json()["warnings"].to_string();
    assert!(warnings.contains(LOGIN) && !warnings.contains("hidden-"));
    j.finish();
}

/// The listing shows what is stored and gives none of it back, so its JSON hides the same.
#[test]
fn the_list_of_stored_context_masks_the_query_of_a_login_named_by_a_uri() {
    let j = Journey::new("list the credentials of logins named by a URI", 0);
    let base = "https://api.example";
    let spec = api("3.2.0", base, json!({"/read":{"get":empty("read")}}));
    add(&j, &spec);
    let name = |version: &str| format!("https://docs.example/a.json?key=hidden-{version}#/key");
    let context = json!({"credentials":{(base):{(name("one")):"k-1",(name("two")):"k-2"}}});
    let set = ["context", "set", DOC, "kiln", "-"];
    let warned = j.input(&set, Some(&context.to_string()), 0);
    warned.says(&["declares credential scheme \"https://docs.example/a.json?key=<masked>#/key\""]);
    hides_the_uri(&warned);
    hides_the_uri(&j.run(&["context", "list", DOC, "kiln"], 0));
    let list = j.run(&["context", "list", DOC, "kiln", "-Fjson"], 0);
    hides_the_uri(&list);
    let shown = "https://docs.example/a.json?key=<masked>#/key [query masked";
    assert_eq!(
        list.json()["contexts"][0]["context"]["credentials"][base],
        json!({
            (format!("{shown}]")): {"masked":true},
            (format!("{shown} 2]")): {"masked":true},
        })
    );
    j.finish();
}

/// An OpenAPI 3.2 requirement can name a login by a URI (OA32-022). A person reads it without its
/// userinfo and query. A program sets the credential at the target in the JSON report, which is
/// exact.
#[test]
#[ignore = "requires loopback to send the corrected credential"]
fn a_login_named_by_a_uri_is_exact_only_for_a_program() {
    let j = Journey::new("correct the credential of a login named by a URI", 1);
    let host = &j.servers[0];
    let mut spec = api("3.2.0", &host.url, json!({"/read":{"get":empty("read")}}));
    let scheme = name_login_by_uri(&mut spec);
    add(&j, &spec);
    let mut context = json!({"credentials":{(&host.url):{(&scheme):5}}});
    let origin = host.url.replace('/', "~1");
    let shown = format!(
        "/credentials/{origin}/https:~1~1docs.example~1api.json?key=<masked>#~1components~1securitySchemes~1apiKey"
    );
    j.file("ctx.json", context.to_string());
    let given = call(&j, "read", &["--context", "@ctx.json"], 3);
    given.says(&[
        &format!(
            "hint: correct {shown} in the file supplied with --context. The login's name is a URI"
        ),
        "remedy.target with -F json",
    ]);
    hides_the_uri(&given);

    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&context.to_string()),
        0,
    );
    let stored = call(&j, "read", &[], 3);
    stored.says(&[
        &format!("hint: correct {shown} in the replacement. ob "),
        "removes the stored object. The login's name is a URI",
    ]);
    hides_the_uri(&stored);

    let error = diagnostic(&call(&j, "read", &["-Fjson"], 3));
    // The same wrong value is now also stored. This call still takes the file.
    let explicit = call(&j, "read", &["--context", "@ctx.json", "-Fjson"], 3);
    explicit.says(&[&format!(
        "hint: correct {shown} in the file supplied with --context"
    )]);
    let supplied = diagnostic(&explicit);
    assert!(!supplied["hints"].to_string().contains("hidden-"));
    assert_eq!(
        supplied["diagnostic"]["remedy"],
        error["diagnostic"]["remedy"]
    );
    let pointer = error["diagnostic"]["remedy"]["target"].as_str().unwrap();
    *context.pointer_mut(pointer).unwrap() = json!("corrected-fixture-credential");
    j.file("ctx.json", context.to_string());
    host.expect(
        Wire::new("GET", "/read", "*/*").field("x-key", "corrected-fixture-credential"),
        Reply::new(204, ""),
    );
    call(&j, "read", &["--context", "@ctx.json"], 0);
    j.finish();
}

#[test]
#[ignore = "requires loopback to check which requests carry the credential"]
fn a_return_to_origin_reports_the_hop_that_dropped_the_credential() {
    let mut j = Journey::new("send a credential before redirecting away and back", 2);
    let key = "redirect-test-credential";
    j.protect(&[key]);
    let [first, second] = j.servers.as_slice() else {
        unreachable!()
    };
    let mut spec = api("3.1.0", &first.url, json!({"/start":{"get":empty("read")}}));
    spec["components"] =
        json!({"securitySchemes":{"auth":{"type":"apiKey","in":"header","name":"X-Example"}}});
    spec["security"] = json!([{"auth":[]}]);
    add(&j, &spec);
    j.file(
        "ctx.json",
        json!({"credentials":{(&first.url):{"auth":key}}}).to_string(),
    );
    first.expect(
        Wire::new("GET", "/start", "*/*").field("x-example", key),
        Reply::new(302, "").field("Location", format!("{}/away", second.url)),
    );
    second.expect(
        Wire::new("GET", "/away", "*/*"),
        Reply::new(302, "").field("Location", format!("{}/final", first.url)),
    );
    first.expect(Wire::new("GET", "/final", "*/*"), Reply::new(401, ""));
    let report = call(&j, "read", &["--context", "@ctx.json", "-Fjson"], 1);
    report.says(&[
        &format!(
            "no credential was sent on the final request to {}/final",
            first.url
        ),
        &format!(
            "The redirect from {} to {} crossed origins at request 2 (OA31-115)",
            first.url, second.url
        ),
        &format!("bind directly to {}/final", first.url),
    ]);
    assert!(!report.err.contains("and supply credentials for its origin"));
    assert_eq!(
        diagnostic(&report)["diagnostic"]["redirectedFrom"],
        json!([
            {"origin":first.url,"request":"GET /start","status":302},
            {"origin":second.url,"request":"GET /away","status":302}
        ])
    );
    j.finish();
}

#[test]
#[ignore = "requires loopback for the anonymous request and service challenge"]
fn an_anonymous_election_names_available_credentialed_alternatives() {
    let mut j = Journey::new("decline anonymous access at the service", 1);
    let key = "anonymous-test-credential";
    j.protect(&[key]);
    let host = &j.servers[0];
    let mut spec = api("3.1.0", &host.url, json!({"/read":{"get":empty("read")}}));
    spec["components"] =
        json!({"securitySchemes":{"auth":{"type":"apiKey","in":"header","name":"X-Example"}}});
    spec["security"] = json!([{},{"auth":[]}]);
    add(&j, &spec);
    j.file(
        "ctx.json",
        json!({"security":[],"credentials":{(&host.url):{"auth":key}}}).to_string(),
    );
    host.expect(Wire::new("GET", "/read", "*/*"), Reply::new(401, ""));
    let report = call(&j, "read", &["--context", "@ctx.json", "-Fjson"], 3);
    report.says(&[
        "refused the anonymous request with status 401",
        "choose a login that this context has credentials for: set security to [\"auth\"]",
    ]);
    assert_eq!(
        diagnostic(&report)["diagnostic"]["reason"],
        "openbindings.openapi.anonymous-unauthorized"
    );
    assert!(
        !report
            .err
            .contains("this call cannot take the login choice in the context")
    );
    j.finish();
}

/// No key is a choice like any other: one stored for an operation is never
/// replaced by a key ob holds, which would send the request twice.
#[test]
#[ignore = "requires loopback to count the requests an anonymous choice sends"]
fn a_stored_anonymous_choice_is_not_replaced_after_a_rejection() {
    let mut j = Journey::new("keep one operation anonymous beside a stored key", 1);
    let key = "stored-anonymous-credential";
    j.protect(&[key]);
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({"/items":{"get":empty("read"),"post":empty("write")}}),
    );
    spec["components"] =
        json!({"securitySchemes":{"auth":{"type":"apiKey","in":"header","name":"X-Example"}}});
    spec["security"] = json!([{},{"auth":[]}]);
    add(&j, &spec);
    let credentials = json!({"credentials":{(&host.url):{"auth":key}}});
    let store = |operation: &[&str], value: &serde_json::Value| {
        let args = [&["context", "set", DOC, "kiln"], operation, &["-"]].concat();
        j.input(&args, Some(&value.to_string()), 0);
    };
    let wire = |method: &str| Wire::new(method, "/items", "*/*");
    let refuse = |method: &str| host.expect(wire(method), Reply::new(401, ""));
    let accept = |method: &str| {
        host.expect(wire(method).field("x-example", key), Reply::new(204, ""));
    };
    store(&[], &credentials);
    for (operation, method) in [("read", "GET"), ("write", "POST")] {
        store(&["--operation", operation], &json!({"security":[]}));
        let replaces = format!(
            "ob context set {DOC} kiln --operation {operation} - replaces the stored choice for this operation"
        );
        // Without a terminal, one request and the way to switch. A second
        // request would fail the recorder's count.
        refuse(method);
        let refused = call(&j, operation, &["-Fjson"], 3);
        let report = diagnostic(&refused);
        assert_eq!(report["code"], "CONTEXT_REQUIRED");
        assert_eq!(
            report["diagnostic"]["reason"],
            "openbindings.openapi.anonymous-unauthorized"
        );
        assert_eq!(
            report["hints"],
            json!([
                replaces,
                "choose a login that this context has credentials for: set security to [\"auth\"]"
            ])
        );
        refused.says(&["refused the anonymous request with status 401"]);
        {
            let args = ["invoke", DOC, operation];
            let question =
                "the service refused the call without credentials. Send it again with auth? [y/N] ";
            // Anything but yes leaves the choice and sends nothing more.
            refuse(method);
            let kept = j.terminal(&args, &[(question, "")], 3);
            kept.says(&["  the call was not sent again\n", &replaces]);
            refuse(method);
            accept(method);
            let used = j.terminal(&args, &[(question, "y"), ("[Y/n] ", "y")], 0);
            used.says(&[&format!(
                "for operation {operation}: replaced 1 member: security"
            )]);
            accept(method);
            call(&j, operation, &[], 0);
        }
    }
    // One stored for every operation stands the same way, on each of them.
    j.run(&["context", "remove", DOC, "kiln"], 0);
    let mut shared = credentials.clone();
    shared["security"] = json!([]);
    store(&[], &shared);
    let every =
        format!("ob context set {DOC} kiln --all-operations - stores it for every operation");
    for (operation, method) in [("read", "GET"), ("write", "POST")] {
        refuse(method);
        let refused = call(&j, operation, &[], 3);
        refused.says(&["refused the anonymous request with status 401", &every]);
        assert!(!refused.err.contains("auth replaces"), "{}", refused.err);
    }
    {
        refuse("GET");
        accept("GET");
        let question =
            "the service refused the call without credentials. Send it again with auth? [y/N] ";
        let used = j.terminal(&["invoke", DOC, "read"], &[(question, "y"), ("> ", "1")], 0);
        used.says(&["replaced 1 member: security"]);
        assert!(!used.err.contains("for operation read:"), "{}", used.err);
        accept("POST");
        call(&j, "write", &[], 0);
    }
    j.finish();
}

#[test]
fn preflight_explains_why_a_declared_bearer_choice_is_unusable() {
    let j = Journey::new("a declared bearer scheme needs HTTPS", 0);
    let mut spec = api(
        "3.1.0",
        "http://api.test",
        json!({"/choose":{"get":empty("choose")}}),
    );
    spec["components"] = json!({"securitySchemes":{
        "b":{"type":"http","scheme":"bearer"},
        "k":{"type":"apiKey","in":"header","name":"X-Key"}
    }});
    spec["paths"]["/choose"]["get"]["security"] = json!([{"b":[]},{"k":[]}]);
    add(&j, &spec);
    j.input(
        &["context", "set", DOC, "kiln", "--operation", "choose", "-"],
        Some(r#"{"security":["b"]}"#),
        0,
    );
    let detail = r#"the stored security choice for this operation (["b"]) cannot be used for this call. The call was not sent"#;
    for format in ["text", "json"] {
        let result = call(&j, "choose", &["--preflight", "-F", format], 3);
        result.says(&["CONTEXT_REQUIRED", "requires HTTPS", "--operation choose -"]);
        assert!(!result.err.contains("not offered"));
        assert_eq!(result.json()["challenge"]["schema"]["title"], "k");
        if format == "json" {
            assert_eq!(diagnostic(&result)["details"][0], detail);
        } else {
            result.says(&[detail]);
        }
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback to verify that refused choices send nothing"]
fn an_unoffered_operation_choice_stops_before_sending_a_stored_key() {
    let mut j = Journey::new("honor an operation choice before dispatch", 1);
    let key = "stored-test-credential";
    j.protect(&[key]);
    let host = &j.servers[0];
    let mut spec = api("3.1.0", &host.url, json!({"/items":{"get":empty("read")}}));
    spec["components"] = json!({"securitySchemes":{
        "auth":{"type":"apiKey","in":"header","name":"X-Example"},
        "other":{"type":"http","scheme":"bearer"}
    }});
    spec["security"] = json!([{"auth":[]}]);
    add(&j, &spec);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&json!({"security":[],"credentials":{(&host.url):{"auth":key}}}).to_string()),
        0,
    );
    let accept = || {
        host.expect(
            Wire::new("GET", "/items", "*/*").field("x-example", key),
            Reply::new(204, ""),
        )
    };
    // The choice for the source counts as well: the only login is not taken.
    for args in [&["--preflight", "-Fjson"][..], &["-Fjson"][..]] {
        let report = diagnostic(&call(&j, "read", args, 3));
        let changes = report["diagnostic"]["credentialChanges"]
            .as_array()
            .unwrap();
        assert_eq!(changes.len(), 1);
        assert!(
            changes[0].as_str().unwrap().contains(
                "(no credentials) was not used, because this operation does not offer it"
            )
        );
    }
    let store = |choice: Value| {
        j.input(
            &["context", "set", DOC, "kiln", "--operation", "read", "-"],
            Some(&json!({"security":choice}).to_string()),
            0,
        );
    };
    for (choice, name) in [
        (json!([]), "no credentials"),
        (json!(["other"]), "other"),
        (
            json!([key]),
            "(it names a login the API description does not declare)",
        ),
    ] {
        store(choice);
        for args in [&["--preflight", "-Fjson"][..], &["-Fjson"][..], &[][..]] {
            let result = call(&j, "read", args, 3);
            result.says(&[
                "CONTEXT_REQUIRED",
                "stored security choice",
                name,
                "--operation read -",
            ]);
            if args.len() == 2 {
                assert!(result.json()["challenge"].is_object());
            }
        }
    }
    store(json!(["auth"]));
    accept();
    call(&j, "read", &[], 0);
    j.finish();
}

/// The choice a person stores by answering ob's menu is the same choice.
#[test]
#[ignore = "requires loopback to count the requests an anonymous choice sends"]
fn an_anonymous_choice_picked_from_the_menu_is_not_replaced_after_a_rejection() {
    let mut j = Journey::new("pick no credentials for one operation", 1);
    let (first, second) = ("menu-first-credential", "menu-second-credential");
    j.protect(&[first, second]);
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({"/items":{"post":empty("write")}}),
    );
    spec["components"] = json!({"securitySchemes":{
        "one":{"type":"apiKey","in":"header","name":"X-One"},
        "two":{"type":"apiKey","in":"header","name":"X-Two"}}});
    spec["security"] = json!([{"one":[]},{"two":[]},{}]);
    add(&j, &spec);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&json!({"credentials":{(&host.url):{"one":first,"two":second}}}).to_string()),
        0,
    );
    let wire = || Wire::new("POST", "/items", "*/*");
    host.expect(wire(), Reply::new(204, ""));
    j.terminal(&["invoke", DOC, "write"], &[("> ", "3"), ("> ", "2")], 0);
    host.expect(wire(), Reply::new(401, ""));
    call(&j, "write", &[], 3).says(&[
        "refused the anonymous request with status 401",
        &format!("ob context set {DOC} kiln --operation write - replaces the stored choice for this operation"),
    ]);
    j.finish();
}

/// What a person picks after a rejection governs the rest of the call. When
/// the service rejects that too, ob asks for its keys again and never sends
/// another alternative. A request more would fail the recorder's count.
#[test]
#[ignore = "requires loopback to count the requests after a choice is picked"]
fn a_choice_picked_after_a_rejection_governs_the_rest_of_the_call() {
    let mut j = Journey::new("pick a key the service rejects too", 1);
    let (one, two, fresh) = ("picked-one", "picked-two", "corrected-one");
    j.protect(&[one, two, fresh]);
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({"/items":{"get":empty("read"),"post":empty("write")}}),
    );
    spec["components"] = json!({"securitySchemes":{
        "one":{"type":"apiKey","in":"header","name":"X-One"},
        "two":{"type":"apiKey","in":"header","name":"X-Two"}}});
    let pull = |alternatives: Value| {
        let mut spec = spec.clone();
        spec["security"] = alternatives;
        j.file("service.json", spec.to_string());
        let add = ["source", "add", DOC, "kiln", "--from", "service.json"];
        j.run(&[&add[..], &["--pull", "--replace"]].concat(), 0);
    };
    add(&j, &spec);
    let keys = json!({"credentials":{(&host.url):{"one":one,"two":two}}});
    let store = |operation: &[&str], value: &Value| {
        let args = [&["context", "set", DOC, "kiln"], operation, &["-"]].concat();
        j.input(&args, Some(&value.to_string()), 0);
    };
    let reset = |operation: &str| {
        store(&[], &keys);
        store(&["--operation", operation], &json!({"security":[]}));
    };
    let wire = |method: &str, fields: &[(&'static str, &str)]| {
        (fields.iter()).fold(Wire::new(method, "/items", "*/*"), |wire, (name, value)| {
            wire.field(name, *value)
        })
    };
    let refuse = |wire| host.expect(wire, Reply::new(401, ""));
    let ask = "one (not echoed):";

    pull(json!([{},{"one":[]},{"two":[]}]));
    for (operation, method) in [("read", "GET"), ("write", "POST")] {
        let invoke = ["invoke", DOC, operation];
        for keep in ["n", "y"] {
            // Two empty answers end the call.
            reset(operation);
            refuse(wire(method, &[]));
            refuse(wire(method, &[("x-one", one)]));
            let stopped = j.terminal(
                &invoke,
                &[("> ", "1"), ("[Y/n] ", keep), (ask, ""), (ask, "")],
                3,
            );
            stopped.says(&["rejected the credentials for one", "CONTEXT_REQUIRED"]);
            assert!(!stopped.err.contains("two ("), "{}", stopped.err);

            reset(operation);
            refuse(wire(method, &[]));
            refuse(wire(method, &[("x-one", one)]));
            host.expect(wire(method, &[("x-one", fresh)]), Reply::new(204, ""));
            j.terminal(
                &invoke,
                &[("> ", "1"), ("[Y/n] ", keep), (ask, fresh), ("[Y/n] ", "n")],
                0,
            );
        }
    }

    // A choice ob was given with --context is the same, and no hint offers
    // to replace a stored choice where the call used none.
    j.run(&["context", "remove", DOC, "kiln"], 0);
    let mut given = keys.clone();
    given["security"] = json!([]);
    j.file("ctx.json", given.to_string());
    refuse(wire("POST", &[]));
    refuse(wire("POST", &[("x-one", one)]));
    // The new choice uses a key from the file. The entire answer stays
    // temporary, so there must be no second menu offering to store it.
    let stopped = j.terminal(
        &["invoke", DOC, "write", "--context", "@ctx.json"],
        &[("> ", "1"), (ask, ""), (ask, "")],
        3,
    );
    assert!(
        !stopped.err.contains("replaces the stored choice"),
        "{}",
        stopped.err
    );

    stopped.says(&[
        "ob could not separate this answer from context for this call alone",
        "the answer was not stored",
        "rejected the credentials for one",
        "CONTEXT_REQUIRED",
    ]);
    for unexpected in ["Store this", "3) do not store", "two ("] {
        assert!(!stopped.err.contains(unexpected), "{}", stopped.err);
    }
    let listed = j.run(&["context", "list", "-Fjson"], 0).json();
    assert_eq!(listed["contexts"], json!([]));
    assert!(std::fs::read(j.path("ctx.json")).unwrap() == given.to_string().as_bytes());

    // A successful retry reaches the delayed save point. The file and
    // the choice that used its key must still be temporary.
    refuse(wire("POST", &[]));
    host.expect(wire("POST", &[("x-one", one)]), Reply::new(204, ""));
    let success = j.terminal(
        &["invoke", DOC, "write", "--context", "@ctx.json"],
        &[("> ", "1")],
        0,
    );
    success.says(&["the answer was not stored"]);
    assert!(!success.err.contains("Store this"), "{}", success.err);
    let listed = j.run(&["context", "list", "-Fjson"], 0).json();
    assert_eq!(listed["contexts"], json!([]));
    assert!(std::fs::read(j.path("ctx.json")).unwrap() == given.to_string().as_bytes());

    // An alternative of two keys is asked about, and asked for, as one.
    pull(json!([{},{"one":[],"two":[]}]));
    let both = [("x-one", one), ("x-two", two)];
    reset("write");
    refuse(wire("POST", &[]));
    refuse(wire("POST", &both));
    j.terminal(
        &["invoke", DOC, "write"],
        &[
            (
                "the service refused the call without credentials. Send it again with one and two? [y/N] ",
                "y",
            ),
            ("[Y/n] ", "n"),
            (ask, ""),
            (ask, ""),
        ],
        3,
    )
    .says(&["rejected the credentials for one and two"]);

    // A choice of no credentials for every operation is replaced only by a
    // person too, though ob holds a key.
    pull(json!([{},{"one":[]},{"two":[]}]));
    store(
        &[],
        &json!({"credentials":{(&host.url):{"one":one}},"security":[]}),
    );
    refuse(wire("POST", &[]));
    host.expect(wire("POST", &[("x-one", one)]), Reply::new(204, ""));
    j.terminal(&["invoke", DOC, "write"], &[("> ", "1"), ("> ", "3")], 0);
    j.finish();
}

/// Empty input is refused before ob waits for context at a terminal, and a
/// value read ahead of that context is still the one sent.
#[test]
#[ignore = "requires loopback to receive the input read ahead of the context"]
fn empty_input_is_refused_before_context_is_read_from_the_terminal() {
    let j = Journey::new("give input from files and context at a terminal", 1);
    let host = &j.servers[0];
    let mut write = empty("write");
    write["requestBody"] = json!({"content":{JSON:{"schema":{"type":"object"}}}});
    // ob cannot call this server, so choosing the binding needs the context.
    add(
        &j,
        &api(
            "3.1.0",
            "ftp://kiln.example",
            json!({"/pots":{"post":write}}),
        ),
    );
    j.file("empty", "");
    j.file("blank", " \n");
    for files in [&["@empty"][..], &["@empty", "@blank"]] {
        let mut args = vec!["invoke", DOC, "write", "--context", "-"];
        args.extend(files.iter().flat_map(|file| ["--input", *file]));
        let refused = j.terminal(&args, &[], 2);
        refused.says(&["no JSON value", "leave --input out to call with no input"]);
        assert!(!refused.err.contains("context object"), "{}", refused.err);
    }
    let pipe = programs::Pipe::new(&j.path(""), "pipe");
    let input = format!("@{}", pipe.name);
    let writer = std::thread::spawn(move || pipe.gives(r#"{"payload":{"pot":1}}"#, || {}));
    host.expect(
        Wire::new("POST", "/pots", "*/*").body(JSON, r#"{"pot":1}"#),
        Reply::new(204, ""),
    );
    let context = json!({"server":{"baseUrl":host.url}}).to_string();
    j.terminal(
        &["invoke", DOC, "write", "--input", &input, "--context", "-"],
        &[("<paste until EOF>", &context)],
        0,
    );
    writer.join().unwrap();
    j.finish();
}

#[test]
#[ignore = "requires loopback during the redirected TLS connection setup"]
fn a_redirected_tls_deadline_keeps_the_earlier_dispatch() {
    use std::{net::TcpListener, thread, time::Duration};
    let j = Journey::new(
        "retain the request that received a redirect before a TLS deadline",
        1,
    );
    let host = &j.servers[0];
    let tls = TcpListener::bind("127.0.0.1:0").unwrap();
    tls.set_nonblocking(true).unwrap();
    let address = tls.local_addr().unwrap();
    let listener = thread::spawn(move || {
        let end = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            match tls.accept() {
                Ok((stream, _)) => {
                    thread::sleep(Duration::from_millis(850));
                    drop(stream);
                    return;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < end,
                        "TLS fixture received no connection"
                    );
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("{error}"),
            }
        }
    });
    add(
        &j,
        &api("3.1.0", &host.url, json!({"/start":{"get":empty("read")}})),
    );
    host.expect(
        Wire::new("GET", "/start", "*/*"),
        Reply::new(302, "").field("Location", format!("https://{address}/stall")),
    );
    let report = call(&j, "read", &["--timeout", "500ms", "-Fjson"], 1);
    listener.join().unwrap();
    report.says(&[
        "GET /stall",
        "was not sent",
        "earlier request GET /start",
        "a longer --timeout gives ob more time to set up the connection",
    ]);
    let d = diagnostic(&report);
    assert_eq!(d["diagnostic"]["request"], "GET /start");
    assert_eq!(d["diagnostic"]["origin"], host.url);
    assert_eq!(d["diagnostic"]["status"], 302);
    assert_eq!(
        d["diagnostic"]["redirectOrigin"],
        format!("https://{address}")
    );
    assert!(d["diagnostic"].get("redirectedFrom").is_none());
    assert_eq!(d["mayHaveTakenEffect"], false);
    j.finish();
}

#[test]
#[ignore = "requires loopback to follow the source repair and confirm the request destination"]
fn the_media_repair_keeps_the_recorded_location_and_stored_base_url() {
    let j = Journey::new(
        "repair the road weather response with the stored base URL",
        2,
    );
    let [declared, held] = j.servers.as_slice() else {
        unreachable!()
    };
    let location = format!("{}/weather/openapi.json", declared.url);
    let path = "/weather-sensors";
    let mut spec = api(
        "3.0.3",
        &declared.url,
        json!({(path):{"get":output("weatherSensors", JSON, json!({"type":"string"}))}}),
    );
    j.file("service.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "roads",
            "--from",
            "service.json",
            "--location",
            &location,
            "--pull",
        ],
        0,
    );
    j.input(
        &["context", "set", DOC, "roads", "-"],
        Some(&json!({"server":{"baseUrl":held.url}}).to_string()),
        0,
    );
    held.expect(
        Wire::new("GET", path, JSON),
        Reply::new(200, "sensor").field("Content-Type", "text/plain"),
    );
    let report = call(&j, "weatherSensors", &[], 1);
    report.says(&["OA31-105"]);
    let command = report
        .err
        .lines()
        .find(|line| line.starts_with("    ob source add "))
        .unwrap();
    assert!(command.ends_with("--replace --keep-context"), "{command}");
    spec["paths"][path]["get"]["responses"]["200"]["content"]["text/plain"] =
        json!({"schema":{"type":"string"}});
    j.file("corrected.json", spec.to_string());
    let command = command.replace("'<file>'", "corrected.json");
    let args: Vec<_> = command.split_whitespace().skip(1).collect();
    j.run(&args, 0);
    let mut obi = j.obi();
    assert_eq!(obi["sources"]["roads"]["data"]["location"], location);
    obi["bindings"]["weatherSensors.roads"]["data"]["responseMedia"] = json!("text/plain");
    j.file(DOC, obi.to_string());
    held.expect(
        Wire::new("GET", path, "text/plain"),
        Reply::new(200, "sensor").field("Content-Type", "text/plain"),
    );
    assert_eq!(call(&j, "weatherSensors", &[], 0).json(), "sensor");
    j.finish();
}

#[test]
#[ignore = "requires loopback to check both operation and source context after the repair"]
fn a_server_repair_replaces_the_operation_choice_only() {
    let j = Journey::new("replace a stored server choice at its own scope", 1);
    let host = &j.servers[0];
    let one = format!("{}/v1", host.url);
    let two = format!("{}/v2", host.url);
    let bad = format!("{}/v9", host.url);
    let spec = api(
        "3.1.0",
        &one,
        json!({
            "/read":{"get":{ "operationId":"read","servers":[{"url":one},{"url":two}],"responses":{"204":{"description":"ok"}} }},
            "/status":{"get":empty("status")}
        }),
    );
    add(&j, &spec);
    let choice = |url: &str| json!({"server":{"url":url}}).to_string();
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&choice(&one)),
        0,
    );
    j.input(
        &["context", "set", DOC, "kiln", "--operation", "read", "-"],
        Some(&choice(&bad)),
        0,
    );
    let report = call(&j, "read", &[], 3);
    let hint = format!("ob context set {DOC} kiln --operation read -");
    report.says(&["server.url", &hint]);
    let args: Vec<_> = hint.split_whitespace().skip(1).collect();
    j.input(&args, Some(&choice(&two)), 0);
    host.expect(Wire::new("GET", "/v2/read", "*/*"), Reply::new(204, ""));
    call(&j, "read", &[], 0);
    host.expect(Wire::new("GET", "/v1/status", "*/*"), Reply::new(204, ""));
    call(&j, "status", &[], 0);
    j.finish();
}

#[test]
fn a_context_update_counts_a_removed_subtree_once() {
    let j = Journey::new("replace a server context with fewer members", 0);
    add(
        &j,
        &api(
            "3.1.0",
            "http://127.0.0.1:19985",
            json!({"/read":{"get":empty("read")}}),
        ),
    );
    let set = ["context", "set", DOC, "kiln", "-"];
    j.input(&set, Some(r#"{"server":{"url":"http://127.0.0.1:{port}/{version}","variables":{"port":"19985","version":"v1"}}}"#),0);
    let report = j.input(
        &set,
        Some(r#"{"server":{"url":"http://127.0.0.1:19985"}}"#),
        0,
    );
    report.says(&["removed 1 member: /server/variables"]);
    assert!(!report.err.contains("/server/variables/"));
    j.finish();
}

#[test]
fn a_wide_document_path_leaves_room_for_context_members() {
    let j = Journey::new("list a record with a wide document path", 0);
    let scheme = "regionalWeatherServiceCredential";
    let mut spec = api(
        "3.1.0",
        "https://weather.example.test",
        json!({"/read":{"get":empty("read")}}),
    );
    spec["components"] =
        json!({"securitySchemes":{(scheme):{"type":"apiKey","in":"header","name":"X-Example"}}});
    add(&j, &spec);
    let copy = format!("{}/regional/weather.obi", "wide-document-path-".repeat(10));
    j.file(&copy, j.obi().to_string());
    j.input(
        &["context", "set", &copy, "kiln", "-"],
        Some(
            &json!({"credentials":{"https://weather.example.test":{(scheme):"weather-test-key"}}})
                .to_string(),
        ),
        0,
    );
    let report = j.at_columns(&["context", "list", &copy], "100");
    assert!(report.out.contains(scheme), "{}", report.out);
    assert!(
        report.out.lines().all(|line| line.chars().count() <= 100),
        "{}",
        report.out
    );
    j.finish();
}

#[test]
#[ignore = "requires a terminal and loopback for the metadata and token fallback"]
fn sign_in_names_the_metadata_url_before_the_token_fallback() {
    let mut j = Journey::new(
        "identify the metadata reply before prompting for a token",
        1,
    );
    j.protect(&["test-browser-token"]);
    let host = &j.servers[0];
    let metadata = format!("{}/issuer/metadata", host.url);
    let mut spec = api("3.0.3", &host.url, json!({"/read":{"get":empty("read")}}));
    spec["components"] = json!({"securitySchemes":{"identity":{"type":"openIdConnect","openIdConnectUrl":metadata}}});
    spec["security"] = json!([{"identity":[]}]);
    add(&j, &spec);
    for (body, cause) in [
        (String::new(), "holds no JSON value"),
        ("?".to_owned(), "is not JSON"),
        (
            format!("{}{}", "[".repeat(10_001), "]".repeat(10_001)),
            "nests deeper than the admission limit",
        ),
        ("[]".to_owned(), "expected a JSON object"),
        (
            "{}".to_owned(),
            "authorization_endpoint: the challenge needs",
        ),
        (
            r#"{"authorization_endpoint":"ftp://metadata.example.test/authorize"}"#.to_owned(),
            "authorization_endpoint: the challenge needs",
        ),
    ] {
        host.expect(
            Wire::new("GET", "/issuer/metadata", "*/*"),
            Reply::new(200, body).field("Content-Type", JSON),
        );
        host.expect(
            Wire::new("GET", "/read", "*/*").field("authorization", "Bearer test-browser-token"),
            Reply::new(204, ""),
        );
        let report = j.terminal(
            &["invoke", DOC, "read"],
            &[
                ("for identity? [y/N] ", "y"),
                ("(not echoed):", "test-browser-token"),
                ("[Y/n] ", "n"),
            ],
            0,
        );
        report.says(&[
            &format!("OAuth server metadata at {metadata}"),
            cause,
            "enter the token directly",
        ]);
    }
    j.finish();
}

#[test]
fn an_exact_source_omission_takes_priority_over_a_spelling_suggestion() {
    let j = Journey::new(
        "look up the omitted operation rather than a nearby spelling",
        0,
    );
    add(
        &j,
        &api(
            "3.1.0",
            "https://art.example.test",
            json!({
                "/artworks":{"get":empty("read")},
                "/artworks/{id}":{"get":empty("readDetails")}
            }),
        ),
    );
    let report = call(&j, "readDetails", &[], 2);
    report.says(&[
        "Source kiln omitted \"readDetails\"",
        &format!("ob source pull {DOC} kiln --check"),
    ]);
    assert!(!report.err.contains("did you mean"));
    j.finish();
}

#[test]
fn all_uncallable_bindings_report_their_own_problem_and_step() {
    let j = Journey::new("report why each binding cannot be called", 0);
    let document = api(
        "3.1.0",
        "https://kiln.example.test",
        json!({"/read":{"get":output("read", JSON, json!({}))}}),
    );
    let mut doc =
        json!({"openbindings":"0.2.0","operations":{"read":{}},"sources":{},"bindings":{}});
    let cases = [
        (
            "media",
            json!({"path":"/read","method":"get","responseMedia":"text/csv"}),
            "responseMedia",
            "OA31-105",
        ),
        (
            "missing",
            json!({"path":"/missing","method":"get"}),
            "path",
            "OA31-026",
        ),
        (
            "method",
            json!({"path":"/read","method":"GET"}),
            "method",
            "OA31-024",
        ),
    ];
    for (source, data, _, _) in &cases {
        doc["sources"][source] = json!({"kind":KIND31,"data":{"document":document}});
        doc["bindings"][format!("read.{source}")] =
            json!({"operation":"read","source":source,"data":data});
    }
    doc["sources"]["other"] = json!({"kind":"fixture.unknown"});
    doc["bindings"]["read.other"] = json!({"operation":"read","source":"other"});
    j.file(DOC, doc.to_string());
    let report = call(&j, "read", &["-Fjson"], 2);
    let error = diagnostic(&report);
    let problems = error["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 4, "{error}");
    for (source, _, member, rule) in cases {
        let binding = format!("read.{source}");
        let problem = problems.iter().find(|p| p["binding"] == binding).unwrap();
        assert_eq!(problem["source"], source);
        assert_eq!(
            problem["location"]["pointer"],
            format!("/bindings/{binding}/data/{member}")
        );
        assert!(problem["message"].as_str().unwrap().contains(rule));
        let command = format!("ob source pull {DOC} {source} --check");
        assert!(problem["step"].as_str().unwrap().starts_with(&command));
        report.says(&[&command]);
    }
    let named = call(&j, "read", &["--binding", "read.other", "-Fjson"], 2);
    let error = diagnostic(&named);
    let problems = error["problems"].as_array().unwrap();
    let names = problems
        .iter()
        .map(|problem| problem["binding"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        ["read.media", "read.method", "read.missing", "read.other"]
    );
    named.says(&["ob kind shows the kinds this ob supports, and for what"]);
    assert!(!named.err.contains("(at /responseMedia)"));
    j.finish();
}

#[test]
fn a_false_property_schema_has_one_keyword_in_both_formats() {
    let j = Journey::new("refuse a property constrained by a false schema", 0);
    let mut read = empty("read");
    read["parameters"] = json!([{"name":"range","in":"query","schema":{"type":"string"}}]);
    add(
        &j,
        &api(
            "3.1.0",
            "https://kiln.example.test",
            json!({"/read":{"get":read}}),
        ),
    );
    let mut doc = j.obi();
    doc["operations"]["read"]["input"] =
        json!({"properties":{"range":{"properties":{"rejected":false}}}});
    j.file(DOC, doc.to_string());
    let flags = [
        "validate",
        DOC,
        "--operation",
        "read",
        "--input",
        r#"{"range":{"rejected":42}}"#,
    ];
    j.run(&flags, 1)
        .says(&[r#"at /range/rejected: properties: member "rejected" is not allowed"#]);
    j.run(&[&flags[..], &["-Fjson"]].concat(), 1)
        .says(&["properties", "/range/rejected"]);
    j.finish();
}

#[test]
#[ignore = "requires loopback for a nested output"]
fn a_nullable_reference_repair_keeps_the_schema_at_its_use() {
    let j = Journey::new("repair a null only at the satellite's planet reference", 1);
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({
            "/planet":{"get":output("read", JSON, json!({"$ref":"#/components/schemas/Planet"}))}
        }),
    );
    spec["components"] = json!({"schemas":{
        "Planet":{"type":"object","properties":{"satellites":{"type":"array","items":{"$ref":"#/components/schemas/Satellite"}}}},
        "Satellite":{"type":"object","properties":{"diam":{"type":"number"},"orbit":{"type":"object","properties":{"planet":{"$ref":"#/components/schemas/Planet"}}}}}
    }});
    j.file("service.json", spec.to_string());
    let location = format!("{}/description", host.url);
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--location",
            &location,
            "--pull",
        ],
        0,
    );
    let value = json!({"satellites":[{"diam":null,"orbit":{"planet":null}}]});
    let wire = || Wire::new("GET", "/planet", JSON);
    host.expect(wire(), json_reply(&value));
    let report = call(&j, "read", &[], 0);
    assert_eq!(report.json(), value);
    assert!(!report.err.contains("warning:"));
    j.run(
        &[
            "validate",
            DOC,
            "--operation",
            "read",
            "--output",
            &value.to_string(),
        ],
        1,
    )
    .says(&["/satellites/0/orbit/planet", "/satellites/0/diam"]);
    let mut doc = j.obi();
    doc["schemas"]["Satellite"]["properties"]["diam"]["type"] = json!(["number", "null"]);
    doc["schemas"]["Satellite"]["properties"]["orbit"]["properties"]["planet"] = json!({
        "anyOf":[{"$ref":"#/schemas/Planet"},{"type":"null"}]
    });
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "kiln", "--check"], 1)
        .says(&["schemas/Satellite"]);
    assert_eq!(j.obi(), doc);
    host.expect(wire(), json_reply(&value));
    let repaired = call(&j, "read", &[], 0);
    assert_eq!(repaired.json(), value);
    assert!(!repaired.err.contains("warning:"));
    j.finish();
}

#[test]
#[ignore = "requires loopback to exceed the redirect ceiling"]
fn the_redirect_ceiling_gives_one_concrete_step() {
    let j = Journey::new("report the redirect ceiling once", 1);
    let host = &j.servers[0];
    add(
        &j,
        &api("3.1.0", &host.url, json!({"/loop":{"get":empty("read")}})),
    );
    for _ in 0..21 {
        host.expect(
            Wire::new("GET", "/loop", "*/*"),
            Reply::new(302, "").field("Location", "/loop"),
        );
    }
    let report = call(&j, "read", &[], 1);
    report.says(&[
        "more than 20 redirects (OA31-112). This is ob's limit.",
        "hint: bind directly to the final URI or ask the service to shorten its redirect chain",
    ]);
    assert_eq!(
        report
            .err
            .lines()
            .filter(|line| line.starts_with("hint: "))
            .count(),
        1
    );
    j.finish();
}

#[test]
#[ignore = "requires loopback to apply output repairs and replay the same responses"]
fn a_reference_to_a_container_does_not_explain_its_members() {
    let j = Journey::new("repair the member schemas inside referenced containers", 1);
    let host = &j.servers[0];
    let pet = json!({"$ref":"#/components/schemas/Pet"});
    let list = json!({"type":"array","items":pet});
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({
            "/pets":{"get":output("pets", JSON, list.clone())},
            "/page":{"get":output("page", JSON, json!({"$ref":"#/components/schemas/Page"}))},
            "/map":{"get":output("map", JSON, json!({"type":"object","additionalProperties":pet}))}
        }),
    );
    spec["components"]["schemas"] = json!({
        "Pet":{"type":"object","properties":{
            "name":{"type":"string"},
            "owner":{"$ref":"#/components/schemas/Owner"}
        }},
        "Owner":{"type":"object","properties":{"email":{"type":"string"}}},
        "Page":{"type":"object","properties":{"items":list}}
    });
    add(&j, &spec);
    let original = j.obi();
    for (op, value, pointer, schema, member, wrong_type) in [
        (
            "pets",
            json!([{"name":null}]),
            "/0/name",
            "Pet",
            "name",
            false,
        ),
        ("pets", json!([{"name":5}]), "/0/name", "Pet", "name", true),
        (
            "page",
            json!({"items":[{"name":null}]}),
            "/items/0/name",
            "Pet",
            "name",
            false,
        ),
        (
            "page",
            json!({"items":[{"name":5}]}),
            "/items/0/name",
            "Pet",
            "name",
            true,
        ),
        (
            "page",
            json!({"items":[{"owner":{"email":null}}]}),
            "/items/0/owner/email",
            "Owner",
            "email",
            false,
        ),
        (
            "map",
            json!({"chosen":{"name":null}}),
            "/chosen/name",
            "Pet",
            "name",
            false,
        ),
    ] {
        j.file(DOC, original.to_string());
        let wire = || Wire::new("GET", format!("/{op}"), JSON);
        host.expect(wire(), json_reply(&value));
        let report = call(&j, op, &[], 0);
        assert_eq!(report.json(), value);
        assert!(!report.err.contains("warning:"));
        j.run(
            &[
                "validate",
                DOC,
                "--operation",
                op,
                "--output",
                &value.to_string(),
            ],
            1,
        )
        .says(&[&format!("  at {pointer}: ")]);
        let mut repaired = original.clone();
        let admitted = if wrong_type { "integer" } else { "null" };
        repaired["schemas"][schema]["properties"][member]["type"] = json!(["string", admitted]);
        j.file(DOC, repaired.to_string());
        j.run(&["source", "pull", DOC, "kiln", "--check"], 1)
            .says(&[&format!("schemas/{schema}")]);
        assert_eq!(j.obi(), repaired);
        host.expect(wire(), json_reply(&value));
        let after = call(&j, op, &[], 0);
        assert_eq!(after.json(), value);
        assert!(!after.err.contains("warning:"));
        j.run(
            &[
                "validate",
                DOC,
                "--operation",
                op,
                "--output",
                &value.to_string(),
            ],
            0,
        );
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback to see the same-origin credential loss before crossing origins"]
fn a_redirected_query_credential_reports_its_hop_and_a_short_repair_address() {
    let mut j = Journey::new("drop the query credential before crossing origins", 2);
    let key = "test-query-secret";
    j.protect(&[key]);
    let [first, last] = j.servers.as_slice() else {
        unreachable!()
    };
    let mut spec = api("3.1.0", &first.url, json!({"/start":{"get":empty("read")}}));
    spec["components"]["securitySchemes"]["key"] =
        json!({"type":"apiKey","in":"query","name":"key"});
    spec["security"] = json!([{"key":[]}]);
    add(&j, &spec);
    j.file(
        "ctx.json",
        json!({"credentials":{(&first.url):{"key":key}}}).to_string(),
    );
    let query = (0..400)
        .map(|i| format!("p{i}=value{i:06}"))
        .collect::<Vec<_>>()
        .join("&");
    let final_uri = format!("{}/final", last.url);
    first.expect(
        Wire::new("GET", format!("/start?key={key}"), "*/*"),
        Reply::new(302, "").field("Location", "/middle"),
    );
    first.expect(
        Wire::new("GET", "/middle", "*/*"),
        Reply::new(302, "").field("Location", format!("{final_uri}?{query}")),
    );
    last.expect(
        Wire::new("GET", format!("/final?{query}"), "*/*"),
        Reply::new(401, ""),
    );
    let report = call(&j, "read", &["--context", "@ctx.json"], 1);
    report.says(&[
        &format!("The redirect from {0} to {0} dropped the query credential at request 2 (OA31-115)", first.url),
        &format!("hint: bind directly to {final_uri} (query omitted) and supply credentials for its origin"),
    ]);
    assert!(!report.err.contains("p399"));
    assert!(report.err.len() < 2400);
    j.finish();
}

#[test]
#[ignore = "requires loopback to report an anonymous request received by a different origin"]
fn a_redirected_anonymous_election_offers_credentials_for_the_final_origin() {
    let mut j = Journey::new("decline anonymous access after a redirect", 2);
    let key = "final-test-credential";
    j.protect(&[key, "initial-test-credential"]);
    let [first, last] = j.servers.as_slice() else {
        unreachable!()
    };
    let mut spec = api("3.1.0", &first.url, json!({"/read":{"get":empty("read")}}));
    spec["components"]["securitySchemes"] = json!({
        "initial":{"type":"apiKey","in":"header","name":"X-Initial"},
        "final":{"type":"apiKey","in":"header","name":"X-Final"}
    });
    spec["security"] = json!([{},{"initial":[]},{"final":[]},{"initial":[],"final":[]}]);
    add(&j, &spec);
    j.file(
        "ctx.json",
        json!({"security":[],"credentials":{
            (&first.url):{"initial":"initial-test-credential"},
            (&last.url):{"final":key}
        }})
        .to_string(),
    );
    j.run(&["context", "set", DOC, "kiln", "@ctx.json"], 0);
    for (answer, offered, unavailable) in [(first, "initial", "final"), (last, "final", "initial")]
    {
        first.expect(
            Wire::new("GET", "/read", "*/*"),
            Reply::new(302, "").field("Location", format!("{}/final", answer.url)),
        );
        answer.expect(Wire::new("GET", "/final", "*/*"), Reply::new(401, ""));
        let report = call(&j, "read", &["-Fjson"], 1);
        report.says(&[
            &format!("the service at {} refused the anonymous request with status 401", answer.url),
            &format!(r#"choose a login that this context has credentials for: set security to ["{offered}"]"#),
        ]);
        assert!(!report.err.contains(&format!(r#"["{unavailable}"]"#)));
        // Credentials do not follow the redirect to the other origin.
        let direct = format!("bind directly to {}/final and choose a login", answer.url);
        assert_eq!(report.err.contains(&direct), answer.url == last.url);
        assert_eq!(
            diagnostic(&report)["diagnostic"]["reason"],
            "openbindings.openapi.anonymous-unauthorized"
        );
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback to exercise mixed-case redirect hosts"]
fn redirect_reports_mask_case_folded_credentials_in_each_echoing_host() {
    let mut j = Journey::new("mask a credential echoed in both redirect hosts", 3);
    let key = "LoCaLhOsT";
    j.protect(&[key]);
    let [first, middle, last] = j.servers.as_slice() else {
        unreachable!()
    };
    let mut spec = api("3.1.0", &first.url, json!({"/start":{"get":empty("read")}}));
    spec["components"]["securitySchemes"]["key"] =
        json!({"type":"apiKey","in":"header","name":"X-Key"});
    spec["security"] = json!([{"key":[]}]);
    add(&j, &spec);
    j.file(
        "ctx.json",
        json!({"credentials":{(&first.url):{"key":key}}}).to_string(),
    );
    let origin = |url: &str| url.replace("127.0.0.1", "<masked>");
    for flags in [
        &["--context", "@ctx.json"][..],
        &["--context", "@ctx.json", "-Fjson"][..],
    ] {
        first.expect(
            Wire::new("GET", "/start", "*/*").field("x-key", key),
            Reply::new(302, "").field(
                "Location",
                format!("{}/middle", middle.url.replace("127.0.0.1", "LOCALHost")),
            ),
        );
        middle.expect(
            Wire::new("GET", "/middle", "*/*"),
            Reply::new(302, "").field(
                "Location",
                format!("{}/final", last.url.replace("127.0.0.1", "LoCALHost")),
            ),
        );
        last.expect(Wire::new("GET", "/final", "*/*"), Reply::new(403, ""));
        let report = call(&j, "read", flags, 1);
        report.says(&[&origin(&middle.url), &origin(&last.url), &first.url]);
        assert!(!report.err.to_ascii_lowercase().contains("localhost"));
        if flags.contains(&"-Fjson") {
            let error = diagnostic(&report);
            let route = &error["diagnostic"];
            assert_eq!(route["origin"], origin(&last.url));
            assert_eq!(route["status"], 403);
            assert_eq!(route["request"], "GET /final");
            assert_eq!(
                route["redirectedFrom"],
                json!([
                    {"origin":first.url,"request":"GET /start","status":302},
                    {"origin":origin(&middle.url),"request":"GET /middle","status":302},
                ])
            );
        }
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback to check the corrected header and the unaffected stored value"]
fn an_omitted_header_is_repaired_where_the_call_got_its_value() {
    let mut j = Journey::new("the mapped input cannot correct this header", 1);
    let saved = "saved-header-fixture";
    let supplied = "supplied-header-fixture";
    j.protect(&[saved, supplied]);
    let host = &j.servers[0];
    let mut op = empty("read");
    op["parameters"] = json!([
        {"name":"Token","in":"header","schema":{"type":"string"}},
        {"name":"page","in":"query","schema":{"type":"string"}}
    ]);
    let mut spec = api("3.1.2", &host.url, json!({"/read":{"get":op}}));
    let scheme = "Key/~";
    spec["components"] =
        json!({"securitySchemes":{(scheme):{"type":"apiKey","in":"header","name":"Token"}}});
    spec["security"] = json!([{(scheme):[]}]);
    let doc = json!({
        "openbindings":"0.2.0","operations":{"read":{}},
        "sources":{"kiln":{"kind":"local.openapi-3.1.r3","data":{"document":spec}}},
        "bindings":{"read.kiln":{"source":"kiln","operation":"read","data":{
            "method":"get","path":"/read","input":{"query":{"page":"optional"}}
        }}}
    });
    j.file(DOC, doc.to_string());
    let context = |key: &str| json!({"credentials":{(&host.url):{(scheme):key}}});
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&context(saved).to_string()),
        0,
    );
    let mut file = context(&format!("{supplied}é"));
    j.file("given.json", file.to_string());
    let pointer = format!("/credentials/{}/Key~1~0", host.url.replace('/', "~1"));
    let opts = ["--context", "@given.json", "-Fjson"];
    let from_file = call(&j, "read", &opts, 3);
    let piped = j.input(
        &[
            "invoke",
            DOC,
            "read",
            "--no-input",
            "--context",
            "-",
            "-Fjson",
        ],
        Some(&file.to_string()),
        3,
    );
    for (report, where_from) in [
        (from_file, "in the file supplied with --context"),
        (piped, "in the context supplied with --context -"),
    ] {
        let err = diagnostic(&report);
        assert_eq!(
            err["diagnostic"]["reason"],
            "openbindings.openapi.parameter-value-unsendable"
        );
        assert_eq!(
            err["diagnostic"]["remedy"],
            json!({"kind":"context","target":pointer})
        );
        assert!(err["diagnostic"].get("remedyTargetShortened").is_none());
        assert_eq!(err["mayHaveTakenEffect"], false);
        assert_eq!(
            err["hints"],
            json!([format!("correct {pointer} {where_from}")])
        );
        assert!(!report.err.contains("ob context set"));
    }
    *file.pointer_mut(&pointer).unwrap() = json!(supplied);
    j.file("given.json", file.to_string());
    for (args, key) in [(&opts[..], supplied), (&[][..], saved)] {
        host.expect(
            Wire::new("GET", "/read", "*/*").field("token", key),
            Reply::new(204, ""),
        );
        call(&j, "read", args, 0);
    }
    j.finish();
}

/// A direct shared header has to stay private even when its text occurs
/// in the description of how to fix an unrelated field.
fn masked_fields(j: &Journey, query: bool) {
    let url = &j.servers[0].url;
    let mut op = empty("read");
    let form = "application/x-www-form-urlencoded";
    let other = if query {
        json!({"in":"querystring","name":"filter","content":{(form):{
            "schema":{"type":"object","properties":{"from":{"type":"object","properties":{"a":{"type":"string"}}}}},
            "encoding":{"from":{"contentType":form}}
        }}})
    } else {
        json!({"in":"header","name":"Other","schema":{"type":"string"}})
    };
    op["parameters"] = json!([{"name":"Token","in":"header","schema":{"type":"string"}},other]);
    let mut api = api("3.2.1", url, json!({"/read":{"get":op}}));
    let scheme = if query {
        json!({"type":"apiKey","in":"query","name":"from"})
    } else {
        json!({"type":"apiKey","in":"header","name":"Other"})
    };
    api["components"] = json!({"securitySchemes":{"First":{"type":"apiKey","in":"header","name":"Token"},"Second":scheme}});
    api["security"] = json!([{"First":[],"Second":[]}]);
    j.file(DOC,json!({"openbindings":"0.2.0","operations":{"read":{}},
        "sources":{"kiln":{"kind":"local.openapi-3.2.r4","data":{"document":api}}},
        "bindings":{"read.kiln":{"source":"kiln","operation":"read","data":{"method":"get","path":"/read"}}}
    }).to_string());
}

#[test]
#[ignore = "requires an isolated loopback origin"]
fn a_masked_context_root_has_a_readable_file_hint() {
    let mut j = Journey::new("a masked credential pointer", 1);
    j.protect(&["second-marker"]);
    masked_fields(&j, false);
    let url = &j.servers[0].url;
    j.file(
        "file.json",
        json!({"credentials":{(url):{"Second":"second-markeré"}}}).to_string(),
    );
    let report = call(
        &j,
        "read",
        &[
            "--context",
            "@file.json",
            "--input",
            r#"{"header":{"Token":"credentials"}}"#,
            "-Fjson",
        ],
        3,
    );
    let err = diagnostic(&report);
    assert_eq!(
        err["diagnostic"]["reason"],
        "openbindings.openapi.parameter-value-unsendable"
    );
    assert_eq!(
        err["diagnostic"]["remedy"],
        json!({"kind":"context","target":""})
    );
    assert_eq!(
        err["hints"],
        json!(["correct the context object in the file supplied with --context"])
    );
    assert_eq!(err["diagnostic"]["remedyTargetShortened"], true);
    assert_eq!(err["mayHaveTakenEffect"], false);
    j.finish();
}

#[test]
#[ignore = "requires an isolated loopback origin and synthetic store"]
fn a_masked_rule_never_suggests_replacing_a_stored_key() {
    let mut j = Journey::new("an unrelated field cannot change the type a query needs", 1);
    j.protect(&["second-marker"]);
    masked_fields(&j, true);
    let url = &j.servers[0].url;
    let context = json!({"credentials":{(url):{"Second":"second-marker"}}});
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&context.to_string()),
        0,
    );
    for token in ["ordinary", "OA32", "OA32-030"] {
        let input = json!({"header":{"Token":token},"querystring":{"filter":{}}});
        let report = call(&j, "read", &["--input", &input.to_string(), "-Fjson"], 3);
        let err = diagnostic(&report);
        assert_eq!(
            err["diagnostic"]["reason"],
            "openbindings.openapi.credential-unsendable"
        );
        assert_eq!(err["mayHaveTakenEffect"], false);
        assert_eq!(
            err["diagnostic"]["remedy"],
            json!({"kind":"ruledLimit","target":"OA32-030"}),
            "{err}"
        );
        assert_eq!(
            err["hints"],
            json!(["keep the call within OpenBindings rule OA32-030"])
        );
        assert!(
            !report.err.contains("ob context set") && !report.err.contains("ob context remove")
        );
    }
    j.finish();
}

/// A literal <masked> is also a possible key. A redaction must never
/// redirect an edit from one credential to another.
#[test]
#[ignore = "requires an isolated loopback origin"]
fn a_masked_name_never_sends_the_reader_to_a_sibling() {
    let mut j = Journey::new("repair a key whose name is another credential", 1);
    let hidden = "PrivateOverlap573";
    let marker = "<masked>";
    let corrected = "FixedValue778";
    // The document intentionally names a scheme after the second
    // value. Check this overlap in output separately.
    j.protect(&[corrected, "InvalidValue834"]);
    let host = &j.servers[0];
    let url = &host.url;
    let mut op = empty("read");
    op["parameters"] = json!([
        {"in":"header","name":"Token","schema":{"type":"string"}},
        {"in":"header","name":"Other","schema":{"type":"string"}}
    ]);
    let mut api = api("3.2.1", url, json!({"/read":{"get":op}}));
    api["components"] = json!({"securitySchemes":{
        (hidden):{"type":"apiKey","in":"header","name":"Token"},
        (marker):{"type":"apiKey","in":"header","name":"Other"}
    }});
    api["security"] = json!([{(hidden):[],(marker):[]}]);
    j.file(DOC,json!({"openbindings":"0.2.0","operations":{"read":{}},
        "sources":{"kiln":{"kind":"local.openapi-3.2.r4","data":{"document":api}}},
        "bindings":{"read.kiln":{"source":"kiln","operation":"read","data":{"method":"get","path":"/read"}}}
    }).to_string());
    let mut file = json!({"credentials":{(url):{(hidden):"InvalidValue834é",(marker):hidden}}});
    let opts = ["--context", "@file.json", "-Fjson"];
    j.file("file.json", file.to_string());
    let doc = std::fs::read(j.path(DOC)).unwrap();
    let run = |expected: String, status| {
        let report = call(&j, "read", &opts, status);
        assert!(!report.err.contains(hidden) && !report.out.contains(hidden));
        assert!(std::fs::read(j.path(DOC)).unwrap() == doc);
        assert!(std::fs::read_to_string(j.path("file.json")).unwrap() == expected);
        report
    };
    let err = diagnostic(&run(file.to_string(), 3));
    assert_eq!(
        err["diagnostic"]["reason"],
        "openbindings.openapi.parameter-value-unsendable"
    );
    assert_eq!(err["mayHaveTakenEffect"], false);
    let remedy = &err["diagnostic"]["remedy"];
    let at = format!("/credentials/{}", url.replace('/', "~1"));
    assert_eq!(remedy["kind"], "context");
    let reported = remedy["target"].as_str().unwrap();
    assert!(
        file.pointer(reported) != file.pointer(&format!("{at}/{marker}")),
        "the suggested edit targets the other credential"
    );
    assert_eq!(reported, at);
    assert_eq!(
        err["hints"],
        json!([format!(
            "correct the affected member under {at} in the file supplied with --context"
        )])
    );
    file["credentials"][url][hidden] = json!(corrected);
    j.file("file.json", file.to_string());
    host.expect(
        Wire::new("GET", "/read", "*/*")
            .field("token", corrected)
            .field("other", hidden),
        Reply::new(204, ""),
    );
    run(file.to_string(), 0);
    j.finish();
}

#[test]
#[ignore = "requires an isolated loopback origin"]
fn a_hidden_context_name_does_not_become_an_instruction_to_edit_another_key() {
    let mut j = Journey::new("the mask is also a real scheme name", 1);
    let hidden = "OverlapName573";
    let other = "<masked>";
    let corrected = "CorrectedOnly571";
    j.protect(&[corrected, "BadForm574"]);
    let host = &j.servers[0];
    let url = &host.url;
    let mut spec = api("3.1.2", url, json!({"/read":{"get":empty("read")}}));
    spec["components"] = json!({"securitySchemes":{
        (hidden):{"type":"apiKey","in":"header","name":"X-One"},
        (other):{"type":"apiKey","in":"header","name":"X-Other"}
    }});
    spec["security"] = json!([{(hidden):[],(other):[]}]);
    add(&j, &spec);
    let mut file = json!({"credentials":{(url):{(hidden):{"value":"BadForm574"},(other):hidden}}});
    j.file("file.json", file.to_string());
    let parent = format!("/credentials/{}", url.replace('/', "~1"));
    let opts = ["--context", "@file.json", "-Fjson"];
    for options in [
        &opts[..],
        &["--preflight", "--context", "@file.json", "-Fjson"][..],
    ] {
        let report = call(&j, "read", options, 3);
        let error = diagnostic(&report);
        assert!(!report.err.contains(hidden) && !report.out.contains(hidden));
        assert_eq!(
            error["diagnostic"]["reason"],
            "openbindings.openapi.credential-form-invalid"
        );
        assert_eq!(
            error["diagnostic"]["remedy"],
            json!({"kind":"context","target":parent})
        );
        assert_eq!(error["diagnostic"]["remedyTargetShortened"], true);
        assert_eq!(error["mayHaveTakenEffect"], false);
        assert_eq!(
            error["hints"],
            json!([format!(
                "correct the affected member under {parent} in the file supplied with --context"
            )])
        );
        let message = error["message"].as_str().unwrap();
        assert!(!message.contains(&format!("{parent}/{other}")));
        assert!(!message.contains("Set context at "));
    }
    file["credentials"][url][hidden] = json!(corrected);
    j.file("file.json", file.to_string());
    host.expect(
        Wire::new("GET", "/read", "*/*")
            .field("x-one", corrected)
            .field("x-other", hidden),
        Reply::new(204, ""),
    );
    call(&j, "read", &opts, 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback origin to name the context"]
fn a_hidden_uri_does_not_direct_a_repair_to_its_display_name() {
    let j = Journey::new("a displayed URI is also a context member", 1);
    let host = &j.servers[0];
    let mut spec = api("3.2.0", &host.url, json!({"/read":{"get":empty("read")}}));
    let scheme = name_login_by_uri(&mut spec);
    add(&j, &spec);
    let context = json!({"credentials":{(&host.url):{(&scheme):5,(LOGIN):"hidden-key"}}});
    j.file("ctx.json", context.to_string());
    let report = call(&j, "read", &["--context", "@ctx.json", "-Fjson"], 3);
    hides_the_uri(&report);
    let error = diagnostic(&report);
    let origin = format!("/credentials/{}", host.url.replace('/', "~1"));
    assert_eq!(
        error["diagnostic"]["remedy"],
        json!({"kind":"context","target":origin})
    );
    assert_eq!(error["diagnostic"]["remedyTargetShortened"], true);
    assert_eq!(error["mayHaveTakenEffect"], false);
    assert!(
        !error["message"]
            .as_str()
            .unwrap()
            .contains("Set context at ")
    );
    assert!(!error["hints"].to_string().contains("<masked>"));
    j.finish();
}

/// A URI's shortened form can name a real sibling even when none
/// of its text matches a credential. The machine address stays exact.
#[test]
#[ignore = "requires an isolated loopback origin"]
fn a_displayed_uri_cannot_redirect_a_person_to_another_key() {
    let j = Journey::new("a URI and its display name both exist", 1);
    let host = &j.servers[0];
    let mut spec = api("3.2.0", &host.url, json!({"/read":{"get":empty("read")}}));
    let scheme = name_login_by_uri(&mut spec);
    add(&j, &spec);
    let context = json!({"credentials":{(&host.url):{(&scheme):5,(LOGIN):"other-fixture"}}});
    j.file("ctx.json", context.to_string());
    let report = call(&j, "read", &["--context", "@ctx.json", "-Fjson"], 3);
    let error = diagnostic(&report);
    let parent = format!("/credentials/{}", host.url.replace('/', "~1"));
    let pointer = error["diagnostic"]["remedy"]["target"].as_str().unwrap();
    assert!(context.pointer(pointer) == Some(&json!(5)));
    assert!(error["diagnostic"].get("remedyTargetShortened").is_none());
    assert_eq!(error["mayHaveTakenEffect"], false);
    assert!(
        !error["message"]
            .as_str()
            .unwrap()
            .contains("Set context at ")
    );
    let hints = error["hints"].to_string();
    assert!(hints.contains(&format!("affected member under {parent}")));
    assert!(hints.contains("matches another context member"));
    assert!(hints.contains("remedy.target"));
    assert!(!hints.contains("<masked>") && !hints.contains("hidden-"));
    j.finish();
}

#[test]
#[ignore = "requires an isolated loopback origin"]
fn an_empty_uri_query_and_a_second_mask_keep_the_original_machine_address() {
    for empty_query in [true, false] {
        let j = Journey::new("check the final displayed context address", 1);
        let host = &j.servers[0];
        let mut spec = api("3.2.0", &host.url, json!({"/read":{"get":empty("read")}}));
        let mut scheme = name_login_by_uri(&mut spec);
        let (other, value) = if empty_query {
            scheme = scheme.replace("hidden-key", "");
            spec["$self"] = json!(scheme.split_once('#').unwrap().0);
            spec["security"] = json!([{(&scheme):[]}]);
            (LOGIN.to_owned(), "other-fixture")
        } else {
            (LOGIN.replace("<masked>", "<<masked>>"), "masked")
        };
        add(&j, &spec);
        let context = json!({"credentials":{(&host.url):{(&scheme):5,(&other):value}}});
        j.file("ctx.json", context.to_string());
        let report = call(&j, "read", &["--context", "@ctx.json", "-Fjson"], 3);
        let error = diagnostic(&report);
        let pointer = error["diagnostic"]["remedy"]["target"].as_str().unwrap();
        assert!(context.pointer(pointer) == Some(&json!(5)));
        assert_eq!(error["mayHaveTakenEffect"], false);
        assert!(
            !error["message"]
                .as_str()
                .unwrap()
                .contains("Set context at ")
        );
        let hints = error["hints"].to_string();
        assert!(!hints.contains(&other.replace('/', "~1")));
        if !empty_query {
            assert!(hints.contains("affected member under"));
            assert!(hints.contains("remedy.target"));
        }
        j.finish();
    }
}
