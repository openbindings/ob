//! The natives this ob registers. Each entry is a command, a runtime OBI
//! operation and an implementation at once. Those that are [native] read their
//! text from standard input, so a binding to one has to map it. `about` is
//! [input_free]: it is synthetic, and shows a call with no input.
use super::host::{Exit, Primitive, input_free, native};
use ob_validate::document_limits;
use openbindings::Conformance;
use openbindings_invocation::CancellationToken;
use serde_json::json;
use std::{future::poll_fn, task::Poll};

/// Lines counted before the call can be interrupted.
const LINES: usize = 1024;

pub fn primitives() -> Vec<Primitive> {
    vec![
        Primitive {
            command: "count-words",
            operation: "countWords",
            description: "Count the words of UTF-8 text",
            input: json!({"type": "string"}),
            output: json!({"type": "integer", "minimum": 0}),
            run: native(count_words),
        },
        Primitive {
            command: "sort-lines",
            operation: "sortLines",
            description: "Sort the lines of UTF-8 text by their bytes",
            input: json!({"type": "string"}),
            output: json!({"type": "string"}),
            run: native(sort_lines),
        },
        Primitive {
            command: "validate",
            operation: "validateDocument",
            description: "Judge the text of an OpenBindings document",
            input: json!({"type": "string"}),
            output: json!({
                "type": "object",
                "required": ["conclusion", "findings"],
                "properties": {
                    "conclusion": {
                        "enum": ["conformant", "non-conformant", "undetermined", "unsupported"]
                    },
                    "findings": {"type": "integer", "minimum": 0}
                }
            }),
            run: native(validate),
        },
        Primitive {
            command: "about",
            operation: "describeTrial",
            description: "Name this trial",
            // No value satisfies it, so a route serves only a call with no
            // input. The CLI kind does not check.
            input: json!(false),
            output: json!({
                "type": "object",
                "required": ["trial"],
                "properties": {"trial": {"type": "string"}}
            }),
            run: input_free(about),
        },
    ]
}

fn printed(line: impl std::fmt::Display) -> Exit {
    Exit {
        status: 0,
        stdout: format!("{line}\n").into_bytes(),
        stderr: String::new(),
    }
}

fn not_utf8() -> Exit {
    Exit {
        status: 2,
        stdout: Vec::new(),
        stderr: "standard input is not UTF-8".to_owned(),
    }
}

async fn about(_: CancellationToken) -> Exit {
    printed(json!({"trial": "PD-8"}))
}

async fn count_words(stdin: Vec<u8>, _: CancellationToken) -> Exit {
    let Ok(text) = std::str::from_utf8(&stdin) else {
        return not_utf8();
    };
    let mut words = 0;
    for (line, text) in text.lines().enumerate() {
        if line % LINES == LINES - 1 {
            rest().await;
        }
        words += text.split_whitespace().count();
    }
    printed(words)
}

/// The text that the groups trial's compiled `text.sort-lines` answers, as one
/// JSON string. It does not yield, so an interrupt waits for it.
async fn sort_lines(stdin: Vec<u8>, _: CancellationToken) -> Exit {
    let Ok(text) = std::str::from_utf8(&stdin) else {
        return not_utf8();
    };
    printed(json!(sorted_lines(text)))
}

/// The lines of `text` in the order of their bytes, each ended by a newline.
/// The groups trial's `text.sort-lines` answers with this too.
pub fn sorted_lines(text: &str) -> String {
    let mut lines: Vec<_> = text.lines().collect();
    lines.sort_unstable();
    lines.iter().flat_map(|line| [*line, "\n"]).collect()
}

/// Pending once, so that a cancelled call is dropped here.
async fn rest() {
    let mut rested = false;
    poll_fn(|cx| {
        if rested {
            return Poll::Ready(());
        }
        rested = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// The judgement `ob validate` starts from, under its limits. It does not
/// yield, so an interrupt waits for it.
async fn validate(stdin: Vec<u8>, _: CancellationToken) -> Exit {
    let (conclusion, findings) = match document_limits::validate(&stdin) {
        Err(_) => ("unsupported", 0),
        Ok(validation) => {
            let report = validation.report();
            let conclusion = match report.conclusion {
                Conformance::Conformant => "conformant",
                Conformance::NonConformant => "non-conformant",
                Conformance::Undetermined => "undetermined",
            };
            (
                conclusion,
                report.findings.len() + report.observations.len(),
            )
        }
    };
    printed(json!({"conclusion": conclusion, "findings": findings}))
}
