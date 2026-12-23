//! Maintenance under every OpenAPI edition: a changed source followed by a pull, and a
//! changed contract followed by a check. What an author wrote is compared entry by entry
//! with what the document holds afterwards.
use super::{
    openapi::JSON,
    runner::{DOC, Journey},
};
use serde_json::{Value, json};

const EDITIONS: [(&str, &str); 4] = [
    ("2.0", "local.openapi-2.0.r3"),
    ("3.0.4", "local.openapi-3.0.r3"),
    ("3.1.2", "local.openapi-3.1.r3"),
    ("3.2.0", "local.openapi-3.2.r4"),
];

/// The orders service in one edition's own vocabulary. The next release gives an order a
/// currency, withdraws `/legacy` and offers `/invoices`.
fn orders(edition: &str, next: bool) -> Value {
    let swagger = edition == "2.0";
    let reply = |schema: Value| {
        let mut ok = json!({"description": "OK"});
        if swagger {
            ok["schema"] = schema;
        } else {
            ok["content"] = json!({(JSON): {"schema": schema}});
        }
        json!({"200": ok})
    };
    let text = |name: &str, place: &str| {
        let mut parameter = json!({"name": name, "in": place, "required": place == "path"});
        if swagger {
            parameter["type"] = json!("string");
        } else {
            parameter["schema"] = json!({"type": "string"});
        }
        parameter
    };
    let mut order = json!({"type": "object", "required": ["id"],
        "properties": {"id": {"type": "string"}, "total": {"type": "integer"}}});
    let place = match swagger {
        true => "#/definitions/Order",
        false => "#/components/schemas/Order",
    };
    let names = json!({"type": "array", "items": {"type": "string"}});
    let mut paths = json!({
        "/orders/{id}": {"get": {"operationId": "getOrder",
            "parameters": [text("id", "path"), text("view", "query")],
            "responses": reply(json!({"$ref": place}))}},
        "/orders": {"get": {"operationId": "listOrders",
            "parameters": [text("status", "query")], "responses": reply(names.clone())}}
    });
    if next {
        order["properties"]["currency"] = json!({"type": "string"});
        paths["/invoices"] =
            json!({"get": {"operationId": "listInvoices", "responses": reply(names)}});
    } else {
        paths["/legacy"] = json!({"get": {"operationId": "readLegacy",
            "responses": reply(json!({"type": "string"}))}});
    }
    let info = json!({"title": "Orders", "version": if next { "2" } else { "1" }});
    if swagger {
        json!({"swagger": edition, "info": info, "host": "orders.example.test",
            "schemes": ["https"], "produces": [JSON], "paths": paths,
            "definitions": {"Order": order}})
    } else {
        json!({"openapi": edition, "info": info, "paths": paths,
            "servers": [{"url": "https://orders.example.test"}],
            "components": {"schemas": {"Order": order}}})
    }
}

fn add(j: &Journey, description: &Value, extra: &[&str]) {
    j.file("orders.json", description.to_string());
    let add = ["source", "add", DOC, "orders", "--from", "orders.json"];
    j.run(&[&add[..], extra].concat(), 0);
}

fn pull(j: &Journey, extra: &[&str], code: i32) -> super::runner::Report {
    j.run(
        &[&["source", "pull", DOC, "orders"][..], extra].concat(),
        code,
    )
}

/// Every operation, binding, schema and dependency of `before` is in the document as it was,
/// apart from the entries named in `except`.
#[track_caller]
fn keeps(j: &Journey, before: &Value, except: &[&str]) {
    let after = j.obi();
    for section in ["operations", "bindings", "schemas", "dependencies"] {
        for (key, entry) in before[section].as_object().into_iter().flatten() {
            let name = format!("{section}/{key}");
            if !except.contains(&name.as_str()) {
                assert_eq!(&after[section][key], entry, "{name}");
            }
        }
    }
}

/// The status a report gives each existing binding or schema.
fn statuses(report: &Value) -> Vec<(String, String)> {
    let mut rows: Vec<_> = report["sources"][0]["report"]["existing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let entry = row.get("binding").or_else(|| row.get("schema"));
            (
                entry.unwrap().as_str().unwrap().to_owned(),
                row["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    rows.sort();
    rows
}
fn row(entry: &str, status: &str) -> (String, String) {
    (entry.to_owned(), status.to_owned())
}

#[test]
fn a_changed_source_then_a_pull_replaces_nothing_authored() {
    for (edition, kind) in EDITIONS {
        let j = Journey::new(format!("pull a changed {edition} source"), 0);
        add(&j, &orders(edition, false), &["--pull"]);
        let mut doc = j.obi();
        assert_eq!(doc["sources"]["orders"]["kind"], kind);
        // A public name of the author's own, mapped to the publisher's parameter.
        let read = &mut doc["operations"]["getOrder"];
        read["description"] = json!("The order a customer asked about");
        let properties = read["input"]["properties"].as_object_mut().unwrap();
        let id = properties.remove("id").unwrap();
        properties.insert("orderNumber".into(), id);
        read["input"]["required"] = json!(["orderNumber"]);
        doc["bindings"]["getOrder.orders"]["data"]["input"]["path"] = json!({"id": "orderNumber"});
        doc["bindings"]["getOrder.orders"]["preference"] = json!(3);
        doc["schemas"]["Order"]["description"] = json!("What the shop shows");
        doc["operations"]["auditOrder"] = json!({"description": "Kept by hand"});
        j.file(DOC, doc.to_string());
        pull(&j, &["--check"], 0);

        add(&j, &orders(edition, true), &["--replace"]);
        keeps(&j, &doc, &[]);
        pull(&j, &[], 0);
        keeps(&j, &doc, &[]);
        // The new operation arrived, and nothing else did.
        let pulled = j.obi();
        for (section, added) in [
            ("operations", "listInvoices"),
            ("bindings", "listInvoices.orders"),
        ] {
            assert!(pulled[section].get(added).is_some(), "{edition} {added}");
            let counts = [&pulled, &doc].map(|d| d[section].as_object().unwrap().len());
            assert_eq!(counts[0], counts[1] + 1, "{edition} {section}");
        }
        // The withdrawn operation and the changed schema are reported, not acted on.
        let report = pull(&j, &["--check", "-Fjson"], 1).json();
        assert_eq!(
            statuses(&report),
            [
                row("Order", "stale"),
                row("getOrder.orders", "current"),
                row("listInvoices.orders", "current"),
                row("listOrders.orders", "current"),
                row("readLegacy.orders", "unmatched"),
            ],
            "{edition}"
        );
        assert_eq!(j.obi(), pulled, "a check writes nothing");
        j.finish();
    }
}

#[test]
fn a_changed_contract_then_a_check_replaces_nothing_authored() {
    for (edition, kind) in EDITIONS {
        let j = Journey::new(format!("check a changed contract against {edition}"), 0);
        // The contract exists first. Its author then binds it to the service by hand.
        let mut doc = j.obi();
        doc["operations"] = json!({"fetchOrder": {
            "description": "Look up one order",
            "input": {"type": "object", "additionalProperties": false,
                "required": ["orderNumber"],
                "properties": {"orderNumber": {"type": "string"}, "view": {"type": "string"}}},
            "output": {"$ref": "#/schemas/Order"}
        }});
        if edition == "2.0" {
            // Swagger 2.0 admits an empty query value only where it says so (§6.4.9).
            doc["operations"]["fetchOrder"]["input"]["properties"]["view"]["minLength"] = json!(1);
        }
        doc["schemas"] = json!({"Order": {"type": "object", "required": ["id"],
            "properties": {"id": {"type": "string"}, "total": {"type": "integer"}}}});
        j.file(DOC, doc.to_string());
        add(&j, &orders(edition, false), &[]);
        let mut doc = j.obi();
        assert_eq!(doc["sources"]["orders"]["kind"], kind);
        doc["bindings"] = json!({"byHand": {
            "operation": "fetchOrder", "source": "orders",
            "data": {"path": "/orders/{id}", "method": "get", "responseMedia": JSON,
                "input": {"path": {"id": "orderNumber"}, "query": {"view": "view"}}}
        }});
        j.file(DOC, doc.to_string());
        let report = pull(&j, &["--check", "-Fjson"], 0).json();
        assert_eq!(
            statuses(&report),
            [row("Order", "current"), row("byHand", "current")],
            "{edition}"
        );

        // The contract now requires a value the service has no place for.
        let input = &mut doc["operations"]["fetchOrder"]["input"];
        input["properties"]["region"] = json!({"type": "string"});
        input["required"] = json!(["orderNumber", "region"]);
        j.file(DOC, doc.to_string());
        let report = pull(&j, &["--check", "-Fjson"], 1).json();
        assert_eq!(
            statuses(&report),
            [row("Order", "current"), row("byHand", "stale")],
            "{edition}"
        );
        let unusable = &report["sources"][0]["unusableBindings"];
        assert_eq!(
            unusable.as_array().unwrap().len(),
            1,
            "{edition} {unusable}"
        );
        assert_eq!(unusable[0]["entry"], "bindings/byHand");
        assert_eq!(
            unusable[0]["code"],
            "openbindings.openapi.input-member-unplaced"
        );
        assert!(
            unusable[0]["message"].as_str().unwrap().contains("region"),
            "{edition} {unusable}"
        );
        assert_eq!(j.obi(), doc, "a check writes nothing");
        // A plain pull offers what is new and still leaves the contract to its author.
        pull(&j, &[], 0);
        keeps(&j, &doc, &[]);
        j.finish();
    }
}

/// A dependency is the author's alone. One consumes an operation the source goes on
/// offering, one an operation it withdraws, and one an operation no source offers.
#[test]
fn an_authored_dependency_survives_a_refresh() {
    let j = Journey::new("refresh a source whose operations are depended on", 0);
    add(&j, &orders("3.1.2", false), &["--pull"]);
    let mut doc = j.obi();
    doc["operations"]["auditOrder"] = json!({"description": "Kept by hand"});
    doc["dependencies"] = json!({
        "reader": {"operation": "getOrder", "description": "Read before shipping"},
        "archive": {"operation": "readLegacy", "kinds": ["example.archive"]},
        "auditor": {"operation": "auditOrder"}
    });
    j.file(DOC, doc.to_string());
    pull(&j, &["--check"], 0);

    add(&j, &orders("3.1.2", true), &["--replace"]);
    keeps(&j, &doc, &[]);
    pull(&j, &[], 0);
    keeps(&j, &doc, &[]);
    // Unnamed proposals do not change an operation a dependency consumes.
    pull(&j, &["--apply"], 0);
    keeps(&j, &doc, &[]);
    // Accepting the change by name, and pruning, still leave every dependency and the
    // operation it consumes.
    pull(&j, &["--apply=schemas/Order"], 0);
    keeps(&j, &doc, &["schemas/Order"]);
    pull(&j, &["--prune"], 0);
    keeps(&j, &doc, &["schemas/Order", "bindings/readLegacy.orders"]);
    let refreshed = j.obi();
    assert_eq!(refreshed["dependencies"], doc["dependencies"]);
    assert_eq!(
        refreshed["schemas"]["Order"]["properties"]["currency"],
        json!({"type": "string"})
    );
    assert!(refreshed["bindings"].get("readLegacy.orders").is_none());
    pull(&j, &["--check"], 0);
    super::openapi::validate(&j);
    j.finish();
}
