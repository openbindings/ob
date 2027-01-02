use openbindings::JsonValue;
use openbindings_jsonata_binding::{Jsonata, KIND, Refusal};

#[test]
fn versioned_entry_and_prior_refusal() {
    let text = || Some(JsonValue::string("$").unwrap());
    assert_eq!(KIND, "local.jsonata.r2");
    assert!(matches!(
        Jsonata::prepare("local.jsonata.r1", false, text()),
        Err(Refusal::OtherKind)
    ));
    let root = JsonValue::parse("9007199254740993").unwrap();
    let mut call = Jsonata::prepare(KIND, false, text()).unwrap();
    call.push(root.clone()).unwrap();
    assert_eq!(call.finish().unwrap().unwrap().text(), "9007199254740992");
    assert_eq!(root.text(), "9007199254740993");
    let mut call = Jsonata::prepare(KIND, false, text()).unwrap();
    call.push(root.clone()).unwrap();
    assert_eq!(call.push(root), Err(Refusal::SecondValue));
    assert!(matches!(call.finish(), Err(Refusal::SecondValue)));
}

#[test]
fn undefined_null_and_failure() {
    let prepare = |s| Jsonata::prepare(KIND, false, Some(JsonValue::string(s).unwrap())).unwrap();
    assert!(prepare("$").finish().unwrap().is_none());
    let mut call = prepare("$");
    call.push(JsonValue::parse("null").unwrap()).unwrap();
    assert_eq!(call.finish().unwrap().unwrap().text(), "null");
    let mut call = prepare("($ + 0; $error('later'))");
    call.push(JsonValue::parse("9007199254740993").unwrap())
        .unwrap();
    assert!(matches!(call.finish(), Err(Refusal::Failed(Some(_)))));
    let mut call = prepare("$");
    call.push(JsonValue::parse("[1e400]").unwrap()).unwrap();
    assert!(matches!(call.finish(), Err(Refusal::Failed(None))));
}

#[test]
fn groups_and_aliases_use_a_private_root() {
    let root = JsonValue::parse(r#"{"L":[]}"#).unwrap();
    let run = |s: &str| {
        let mut call = Jsonata::prepare(KIND, false, Some(JsonValue::string(s).unwrap())).unwrap();
        call.push(root.clone()).unwrap();
        call.finish()
    };
    let grouped = run(r#"($a:=$$.L;$a{"k":1};$count($$.L))"#);
    assert_eq!(grouped.unwrap().unwrap().text(), "1");
    assert_eq!(run("$count(L)").unwrap().unwrap().text(), "0");
    assert!(matches!(
        run(r#"($$.L{"k":1};$$.L)"#),
        Err(Refusal::Failed(None))
    ));
    assert!(matches!(
        run(r#"($$.L{"k":1};$error("after"))"#),
        Err(Refusal::Failed(Some(_)))
    ));
    assert_eq!(run("$count(L)").unwrap().unwrap().text(), "0");
    assert_eq!(root.text(), r#"{"L":[]}"#);
}

#[test]
fn browser_byte_encoding_fails_only_when_reached() {
    let run = |s: &str| {
        Jsonata::prepare(KIND, false, Some(JsonValue::string(s).unwrap()))
            .unwrap()
            .finish()
    };
    for s in [
        "$base64encode('€')",
        "$base64encode('Ā')",
        "($f := $base64encode; $f('€'))",
        r#"$eval('$base64encode("€")')"#,
        "($base64encode('€'); $error('later'))",
    ] {
        assert!(matches!(run(s), Err(Refusal::Failed(None))), "{s}");
    }
    assert_eq!(
        run("$base64encode('¬')").unwrap().unwrap().text(),
        r#""rA==""#
    );
    assert_eq!(
        run("$base64encode('ÿ')").unwrap().unwrap().text(),
        r#""/w==""#
    );
    assert_eq!(
        run("false ? $base64encode('€') : 7")
            .unwrap()
            .unwrap()
            .text(),
        "7"
    );
    assert!(run("$base64encode($)").unwrap().is_none());
}

#[test]
fn omission_is_visible_only_when_the_author_message_cannot_cross() {
    use openbindings_invocation::{InvocationError, InvocationLimits};
    use openbindings_jsonata_binding::AuthorMessage;
    let data = |refusal: Refusal| {
        let error: InvocationError = refusal.into();
        error.data().unwrap().text().into_owned()
    };
    let unavailable = r#"{"reason":"failed","messageOmitted":true}"#;
    let plain = r#"{"reason":"failed"}"#;
    assert_eq!(data(Refusal::Failed(None)), plain);
    assert_eq!(data(Refusal::Failed(Some(AuthorMessage::new("")))), plain);
    let long = "x".repeat(InvocationLimits::default().max_error_bytes);
    assert_eq!(
        data(Refusal::Failed(Some(AuthorMessage::new(long)))),
        unavailable
    );
    let too_long = format!("$error('{}')", "x".repeat(16385));
    for s in [
        r#"$error("\ud800")"#,
        r#"$assert(false,"\udfff")"#,
        too_long.as_str(),
    ] {
        let refusal = Jsonata::prepare(KIND, false, Some(JsonValue::string(s).unwrap()))
            .unwrap()
            .finish()
            .unwrap_err();
        assert!(
            matches!(refusal, Refusal::MessageOmitted),
            "{s} {refusal:?}"
        );
        assert_eq!(data(refusal), unavailable);
    }
}

#[test]
fn prepare_and_evaluation_use_the_same_reference_profile() {
    let run = |expr: &str| {
        Jsonata::prepare(KIND, false, Some(JsonValue::string(expr).unwrap()))?.finish()
    };
    assert_eq!(
        run("($f := $base64encode(?); $f(42))")
            .unwrap()
            .unwrap()
            .text(),
        r#""NDI=""#
    );
    assert_eq!(run("false ? $sum(?) : 5").unwrap().unwrap().text(), "5");
    assert!(matches!(
        run("false ? $sum(?,) : 5"),
        Err(Refusal::NoExpression)
    ));
    assert!(matches!(
        run("($error('before'); $sum(?))"),
        Err(Refusal::Failed(Some(_)))
    ));
    assert!(matches!(
        run("$base64encode(42)"),
        Err(Refusal::Failed(None))
    ));
    assert!(matches!(
        run("($f := $base64encode(?); $f('€'))"),
        Err(Refusal::Failed(None))
    ));
}

#[test]
fn reapplied_byte_encoder_checks_the_resolved_call_and_evaluates_extras() {
    let run = |source: &str| {
        Jsonata::prepare(KIND, false, Some(JsonValue::string(source).unwrap()))
            .unwrap()
            .finish()
    };
    let ok = r#"($f:=$base64encode(?);$g:=$f(?);$g("a"))"#;
    assert_eq!(run(ok).unwrap().unwrap().text(), r#""YQ==""#);
    let wide = r#"($f:=$base64encode(?);$g:=$f(?);$g("€"))"#;
    assert!(matches!(run(wide), Err(Refusal::Failed(None))));
    let extra = r#"($f:=$base64encode("a",?);$g:=$f($error("stop"),?);$g())"#;
    assert_eq!(
        run(extra).unwrap_err(),
        Refusal::Failed(Some(openbindings_jsonata_binding::AuthorMessage::new(
            "stop"
        )))
    );
}

#[test]
fn byte_partial_on_a_supplied_object_checks_the_actual_member() {
    let run = |root: &str, expression: &str| {
        let source = JsonValue::string(expression).unwrap();
        let mut call = Jsonata::prepare(KIND, false, Some(source)).unwrap();
        call.push(JsonValue::parse(root).unwrap()).unwrap();
        call.finish()
    };
    let partial = "($f:=$base64encode(?);$f($))";
    let plain = run(r#"{"a":1}"#, partial).unwrap().unwrap();
    assert_eq!(plain.text(), r#""W29iamVjdCBPYmplY3Rd""#);
    for value in ["null", "false", r#""""#] {
        let root = format!(r#"{{"toString":{value}}}"#);
        assert_eq!(run(&root, partial).unwrap_err(), Refusal::Failed(None));
    }
    let list = r#"($f:=$base64encode(?);$f(["\ud800",bad]))"#;
    assert_eq!(
        run(r#"{"bad":{"toString":false}}"#, list).unwrap_err(),
        Refusal::Failed(None)
    );
    assert_eq!(
        run("{}", "$base64encode($)").unwrap_err(),
        Refusal::Failed(None)
    );
}

#[test]
fn partial_encoder_distinguishes_objects_by_construction_before_coercion() {
    let run = |argument: &str| {
        let source = format!("($f:=$base64encode(?);$f({argument}))");
        let mut call =
            Jsonata::prepare(KIND, false, Some(JsonValue::string(&source).unwrap())).unwrap();
        call.push(JsonValue::parse(r#"{"o":{}}"#).unwrap()).unwrap();
        call.finish()
    };
    for ordinary in [
        "$clone($).o",
        r#"$clone({"a":1})"#,
        r#"$clone([1,2]{"k":1})"#,
    ] {
        assert_eq!(
            run(ordinary).unwrap().unwrap().text(),
            r#""W29iamVjdCBPYmplY3Rd""#,
            "{ordinary}"
        );
    }
    for dictionary in [r#"{"a":1}"#, r#"[1,2]{"k":1}"#, r#"($ ~> |$|{"o":{}}|).o"#] {
        assert_eq!(
            run(dictionary).unwrap_err(),
            Refusal::Failed(None),
            "{dictionary}"
        );
    }
}
