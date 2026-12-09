//! The source CLI fixture supplies the rename evidence independently of the adapter pin.
use super::{Session, json};

#[test]
fn a_reported_rename_retains_its_omission_reason() {
    let s = Session::new();
    s.put_result(json!({"added":[], "exhaustive":true, "existing":[{
        "binding":"b","status":"unmatched","reasonCode":"target-absent","message":"target removed",
        "details":{"renameCandidates":["bindings/new.s"]}}], "omitted":[{
        "item":"operations/new","status":"conflict","existing":"operations/op","offered":{},
        "reasonCode":"shape-conflict","message":"The shapes differ."}]}), json!({}));
    let report = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert!(report.stderr.contains("for bindings/b, the source reports a possible rename"), "{}", report.stderr);
    assert!(report.stderr.contains("bindings/new.s was omitted at operations/op: The shapes differ. (shape-conflict)"), "{}", report.stderr);
}
