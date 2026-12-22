//! The resolver with typed native handlers: no CLI, no processes, no codecs.
use host13::registry::{Registry, conformant};

const OBI: &str = r#"{"openbindings":"0.2.0","operations":{
    "lookup":{"aliases":["find"]},
    "store":{}
}}"#;

type Handler = Box<dyn Fn(u32) -> u32>;

fn handler(f: impl Fn(u32) -> u32 + 'static) -> Handler {
    Box::new(f)
}

fn registry() -> Registry<Handler> {
    Registry::new(conformant(OBI.as_bytes()).unwrap())
}

#[test]
fn resolves_by_alias_to_the_canonical_key_and_dispatches_natively() {
    let mut registry = registry();
    registry
        .register("double", "find", handler(|n| n * 2))
        .unwrap();
    registry
        .register("inc", "store", handler(|n| n + 1))
        .unwrap();
    let double = registry.resolve("double").unwrap();
    assert_eq!(double.operation(), "lookup");
    assert_eq!((double.handler())(21), 42);
    assert_eq!((registry.resolve("inc").unwrap().handler())(1), 2);
    assert!(
        registry.resolve("lookup").is_none(),
        "exposure names, not operations, select"
    );
    assert_eq!(registry.len(), 2);
}

#[test]
fn refuses_duplicate_unknown_and_ambiguous_registrations() {
    let mut registry = registry();
    registry.register("a", "lookup", handler(|n| n)).unwrap();
    let again = registry.register("a", "store", handler(|n| n)).unwrap_err();
    assert!(again.contains("twice"), "{again}");
    let alias = registry.register("b", "find", handler(|n| n)).unwrap_err();
    assert!(alias.contains("already exposed"), "{alias}");
    let unknown = registry
        .register("c", "missing", handler(|n| n))
        .unwrap_err();
    assert!(unknown.contains("not declared"), "{unknown}");
    let empty = registry.register("", "store", handler(|n| n)).unwrap_err();
    assert!(empty.contains("empty"), "{empty}");
    assert_eq!(registry.len(), 1);
}

#[test]
fn empty_registry_exposes_nothing() {
    let registry = registry();
    assert!(registry.is_empty());
    assert!(registry.resolve("anything").is_none());
}

#[test]
fn only_conformant_documents_are_used() {
    for bad in [
        r#"{"openbindings":"0.2.0","operations":{"a":{},"a":{}}}"#,
        r#"{"openbindings":"0.2.0","operations":{"a":{"aliases":["b"]},"b":{}}}"#,
        r#"{"openbindings":"9.0.0","operations":{}}"#,
        "not json",
    ] {
        assert!(conformant(bad.as_bytes()).is_err(), "{bad}");
    }
}
