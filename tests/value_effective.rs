//! Public API tests for the two resolved providers. Run beside the consumer tests.
//! Actual preflight, invocation, interruption and graph controls live in separate suites.
use openbindings::JsonValue;
use openbindings_invocation::InvocationError;
use openbindings_json_literal::{KIND as LITERAL, Literal, Refusal as L};
use openbindings_jsonata_binding::{Expression, Jsonata, KIND as EXPRESSION, Refusal as J};

fn json(text: &str) -> JsonValue {
    JsonValue::parse(text).unwrap()
}
fn call(source: &str) -> Expression {
    Jsonata::prepare(EXPRESSION, false, Some(json(source))).unwrap()
}

#[test]
fn failed_push_is_terminal_even_when_cleanup_finishes() {
    for expression in [r#""'ok'""#, r#""$""#, r#""$error('unreachable')""#] {
        for keep_sending in [false, true] {
            let mut service = call(expression);
            service.push(json("2")).unwrap();
            assert_eq!(service.push(json("3")), Err(J::SecondValue));
            if keep_sending {
                assert_eq!(service.push(json("null")), Err(J::SecondValue));
            }
            let refused = service.finish().unwrap_err();
            assert_eq!(refused, J::SecondValue);
            let error = InvocationError::from(refused);
            assert_eq!(error.code(), "ERR_REFUSED");
            assert_eq!(error.data().unwrap().text(), r#"{"reason":"input-value"}"#);
        }
    }
}

#[test]
fn effective_checks_preserve_error_order() {
    assert!(matches!(
        Literal::answer(EXPRESSION, true, None),
        Err(L::OtherKind)
    ));
    assert!(matches!(
        Jsonata::prepare(LITERAL, true, None),
        Err(J::OtherKind)
    ));
    assert!(matches!(
        Literal::answer(LITERAL, true, None),
        Err(L::SourceData)
    ));
    assert!(matches!(
        Jsonata::prepare(EXPRESSION, true, None),
        Err(J::SourceData)
    ));
    assert!(matches!(
        Literal::answer(LITERAL, false, None),
        Err(L::NoAnswer)
    ));
    assert!(matches!(
        Jsonata::prepare(EXPRESSION, false, None),
        Err(J::NoText)
    ));
    assert!(matches!(
        Jsonata::prepare(EXPRESSION, false, Some(json("null"))),
        Err(J::NoText)
    ));
    assert!(matches!(
        Jsonata::prepare(EXPRESSION, false, Some(json(r#""1 +""#))),
        Err(J::NoExpression)
    ));
}

#[test]
fn absence_null_and_exact_values() {
    assert!(call(r#""$""#).finish().unwrap().is_none());
    for (text, computed) in [
        ("null", "null"),
        ("[]", "[]"),
        ("9007199254740993", "9007199254740992"),
        ("0.123456789012345678901", "0.12345678901234568"),
    ] {
        let fixed = Literal::answer(LITERAL, false, Some(json(text))).unwrap();
        assert_eq!(fixed.semantic_eq(&json(text)), Some(true));
        let mut echo = call(r#""$""#);
        echo.push(fixed).unwrap();
        assert_eq!(
            echo.finish().unwrap().unwrap().semantic_eq(&json(computed)),
            Some(true)
        );
    }
    let mut sum = call(r#""$sum($)""#);
    sum.push(json("[2,3]")).unwrap();
    assert_eq!(sum.finish().unwrap().unwrap().text(), "5");
}
