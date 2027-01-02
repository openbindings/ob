//! An MCP server for tests/mcp_program.rs, which compiles it, so it has no dependency. The
//! messages that it gets are small and written without spaces, so it only looks for the
//! parts that it needs.
//!
//! It writes what happens into `log`, and ends after two minutes whatever becomes of the
//! test.
use std::{
    env, fs,
    io::{self, BufRead, Write},
    process::exit,
    thread,
    time::Duration,
};

fn main() {
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(120));
        exit(99);
    });
    let words: Vec<_> = env::args().skip(1).collect();
    add("log", &format!("started {}\n", words.join("|")));
    let token = env::var("NOTES_TOKEN").unwrap_or_default();
    add("log", &format!("token {token}\n"));
    if words[0] == "outer" || words[0] == "inner" {
        let value = env::var("OB_PROGRAM_DEPTH").unwrap();
        add("visits", &format!("{} {value}\n", words[0]));
        if words[0] == "outer" {
            let next = std::process::Command::new(&words[1])
                .args([
                    "invoke",
                    "inner.json",
                    "say",
                    "--input",
                    r#"{"title":"Plan"}"#,
                    "--context",
                    "@context.json",
                ])
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            fs::write("nested-error", next.stderr).unwrap();
            fs::write("nested-success", next.status.success().to_string()).unwrap();
        }
    }
    let stays = words[0] == "stays";
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let method = after(&line, "\"method\":\"").split('"').next().unwrap();
        add("log", &format!("{method}\n"));
        let id: String = (after(&line, "\"id\":").chars())
            .take_while(char::is_ascii_digit)
            .collect();
        if id.is_empty() || stays && method == "tools/call" {
            continue;
        }
        let result = match method {
            "initialize" => {
                r#"{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"small","version":"1"}}"#.into()
            }
            "tools/list" => {
                r#"{"tools":[{"name":"echo","description":"Says it again","inputSchema":{"type":"object"},"outputSchema":{"type":"object"}}]}"#.into()
            }
            "tools/call" => {
                let given = after(&line, "\"arguments\":");
                let given = &given[..=given.find('}').unwrap()];
                format!(r#"{{"structuredContent":{given},"content":[]}}"#)
            }
            other => panic!("{other}"),
        };
        println!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#);
    }
    add("log", "no more input\n");
    while stays {
        add("beats", ".");
        thread::sleep(Duration::from_millis(20));
    }
}

/// What follows this part of the message, and nothing where it does not have it.
fn after<'a>(line: &'a str, part: &str) -> &'a str {
    line.split_once(part).map_or("", |(_, rest)| rest)
}
fn add(name: &str, text: &str) {
    let mut file = fs::OpenOptions::new();
    let file = file.create(true).append(true).open(name);
    file.unwrap().write_all(text.as_bytes()).unwrap();
}
