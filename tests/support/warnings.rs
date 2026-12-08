//! A run's warnings, as every test harness checks them: a JSON report ends
//! with one entry per `warning:` line its run printed, in order (section 5,
//! choice 76).
use openbindings::JsonValue;
use serde_json::{Value, json};

/// Checks the report a run printed, if it printed one, against its standard
/// error, and returns the message of each warning printed.
pub fn check(stdout: &[u8], stderr: &[u8]) -> Vec<String> {
    check_with_details(stdout, stderr, &[])
}

/// Warnings with a separate text layout supply their expected JSON details here.
pub fn check_with_details(
    stdout: &[u8],
    stderr: &[u8],
    expected: &[(&str, &[&str])],
) -> Vec<String> {
    let stderr = std::str::from_utf8(stderr).unwrap();
    let mut printed: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut within = false;
    for line in stderr.lines() {
        if let Some(message) = line.strip_prefix("warning: ") {
            printed.push((message, Vec::new()));
            within = true;
        } else if let Some(detail) = line.strip_prefix("  ").filter(|_| within) {
            printed.last_mut().unwrap().1.push(detail);
        } else {
            within = false;
        }
    }
    if stdout.starts_with(b"{\n  \"formatVersion\": 1,\n") {
        let report = JsonValue::parse(stdout).unwrap();
        let last = report.view().members().unwrap().last().unwrap();
        assert_eq!(last.name.as_str(), Some("warnings"), "{}", report.text());
        let entries: Vec<Value> = printed
            .iter()
            .map(|(message, lines)| {
                let details = expected
                    .iter()
                    .find(|(m, _)| m == message)
                    .map_or(lines.as_slice(), |(_, details)| *details);
                json!({"message": message, "details": details})
            })
            .collect();
        assert_eq!(
            serde_json::from_str::<Vec<Value>>(last.value.text()).unwrap(),
            entries,
            "{stderr}"
        );
    }
    printed
        .into_iter()
        .map(|(message, _)| message.to_owned())
        .collect()
}
