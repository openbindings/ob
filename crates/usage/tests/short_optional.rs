//! A long optional declaration can also have a short alias. A short-only
//! declaration retains its existing exclusion pending separate review.
use ob_usage::{Binding, Class, read};
use openbindings::JsonValue;

#[test]
fn a_short_only_optional_value_is_still_excluded() {
    for setting in ["value_optional=#true", r#"default_missing="always""#] {
        let file = format!("bin \"t\"\nflag \"-c [word]\" {setting}\n");
        let cli = read(file.as_bytes()).unwrap();
        let binding = Binding::new(&cli, None).unwrap();
        let input = JsonValue::parse(r#"{"flags":{"c":""}}"#).unwrap();
        let Err(why) = binding.run(Some(&input), None) else {
            panic!("short-only optional flags remain excluded");
        };
        assert_eq!(why.class, Class::Excluded);
    }
}
