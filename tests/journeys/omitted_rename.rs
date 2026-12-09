//! The source CLI fixture supplies the rename evidence independently of the adapter pin.
use super::{Session, json};

#[test]
fn a_reported_rename_retains_its_omission_reason() {
    let s = Session::new();
    s.put_result(
        json!({"added":[], "exhaustive":true, "existing":[{
        "binding":"b","status":"unmatched","reasonCode":"target-absent","message":"target removed",
        "details":{"renameCandidates":["operations/new"]}}], "omitted":[{
        "item":"operations/new","status":"conflict","existing":"schemas/Item","offered":{},
        "reasonCode":"shape-conflict","message":"The shapes differ.\nRepair the schema."}]}),
        json!({}),
    );
    let mut doc = s.doc();
    doc["schemas"] = json!({"Item":{"type":"integer"}});
    s.put("doc", &doc.to_string());
    let report = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert!(
        report
            .stderr
            .contains("for bindings/b, resolve the omitted target before adding the proposed replacement binding"),
        "{}",
        report.stderr
    );
    assert!(
        report.stderr.contains(
            r"operations/new was omitted at schemas/Item: The shapes differ.\u000aRepair the schema. (shape-conflict)"
        ),
        "{}",
        report.stderr
    );
}
