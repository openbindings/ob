//! An MCP server that is a program, on each system that ob is built for: a call, a pull and a
//! stop. tests/mcp_kind.rs has the rest, for macOS and Linux.
use openbindings_cli::kinds::MCP_KIND;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::Duration,
};

const FILE: &str = "mine.obi.json";
const INPUT: &str = r#"{"title":"Plan"}"#;

/// A folder with the server as `notes-mcp`, and an interface that calls it.
struct Desk(tempfile::TempDir);
impl Desk {
    fn new(way: &str) -> Self {
        let desk = Self(tempfile::tempdir().unwrap());
        let server = format!("notes-mcp{}", env::consts::EXE_SUFFIX);
        // Cargo would build and pack a program of this package with ob itself.
        let compiler = format!("rustc{}", env::consts::EXE_SUFFIX);
        let compiler = Path::new(env!("CARGO")).with_file_name(compiler);
        let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/program/mcp_server.rs");
        let made = Command::new(&compiler)
            .args(["--edition", "2024", "-o", &server, source])
            .current_dir(desk.0.path())
            .output();
        let made = made.unwrap_or_else(|why| panic!("{}: {why}", compiler.display()));
        let said = String::from_utf8_lossy(&made.stderr);
        assert!(made.status.success(), "{said}");

        let document = json!({
            "openbindings": "0.2.0",
            "operations": {"say": {}},
            "sources": {"notes": {"kind": MCP_KIND, "data": {
                "server": {"command": "notes-mcp", "args": [way, "a \"b\" c", ""]},
                "revisions": ["2025-11-25"],
                "env": {"NOTES_TOKEN": "token"}
            }}},
            "bindings": {"say.notes": {"operation": "say", "source": "notes", "data": {
                "tool": "echo", "input": "arguments", "output": "structured"
            }}}
        });
        fs::write(desk.0.path().join(FILE), document.to_string()).unwrap();
        fs::write(desk.0.path().join("context.json"), r#"{"token":"made-up"}"#).unwrap();
        desk
    }
    fn ob(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ob"))
            .env("PATH", self.0.path())
            .env("OB_CONFIG_DIR", self.0.path().join("config"))
            .current_dir(self.0.path())
            .args(args)
            .args(["--context", "@context.json"])
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.path().join(name)).unwrap()
    }
    /// What the only start of the server wrote down.
    #[track_caller]
    fn log(&self, way: &str, asked: &[&str]) {
        let opened = ["initialize", "notifications/initialized"];
        let started = format!("started {way}|a \"b\" c|");
        let start = [&*started, "token made-up"];
        let all = [&start[..], &opened, asked, &["no more input"]].concat();
        assert_eq!(self.read("log").lines().collect::<Vec<_>>(), all);
    }
}

#[test]
fn a_call_starts_the_server_and_ends_it() {
    let desk = Desk::new("usual");
    let end = desk.ob(&["invoke", FILE, "say", "--input", INPUT]);
    assert_eq!(end.status.code(), Some(0), "{end:?}");
    let value: Value = serde_json::from_slice(&end.stdout).unwrap();
    assert_eq!(value, json!({"title": "Plan"}));
    desk.log("usual", &["tools/call"]);
}

#[test]
fn a_pull_starts_the_server_after_a_yes_and_ends_it() {
    let desk = Desk::new("usual");
    // A pull adds nothing for a tool that has a binding.
    let mut document: Value = serde_json::from_str(&desk.read(FILE)).unwrap();
    document["operations"] = json!({});
    document.as_object_mut().unwrap().remove("bindings");
    fs::write(desk.0.path().join(FILE), document.to_string()).unwrap();
    let end = desk.ob(&["source", "pull", FILE, "notes"]);
    assert_ne!(end.status.code(), Some(0), "{end:?}");
    assert!(!desk.0.path().join("log").exists(), "{end:?}");
    let end = desk.ob(&["source", "pull", FILE, "notes", "--yes"]);
    assert_eq!(end.status.code(), Some(0), "{end:?}");
    let pulled: Value = serde_json::from_str(&desk.read(FILE)).unwrap();
    assert_eq!(pulled["operations"]["echo"]["description"], "Says it again");
    desk.log("usual", &["tools/list"]);
}

/// This one goes on after the end of its input. It is told that nobody waits for the call any
/// more, and before ob ends, it is stopped.
#[test]
fn a_call_that_is_stopped_ends_a_server_that_stays() {
    let desk = Desk::new("stays");
    let end = desk.ob(&["invoke", FILE, "say", "--input", INPUT, "--timeout", "10s"]);
    let beats = desk.read("beats");
    thread::sleep(Duration::from_secs(1));
    assert_eq!(desk.read("beats"), beats);
    assert_eq!(end.status.code(), Some(1), "{end:?}");
    let said = String::from_utf8_lossy(&end.stderr);
    assert!(said.contains("may have taken effect"), "{said}");
    desk.log("stays", &["tools/call", "notifications/cancelled"]);
}

#[test]
fn caller_depth_value_reaches_stdio_without_setting_host_depth() {
    for (enclosing, value, context, can_start) in [
        ("7", "0", false, false),
        ("0", "8", true, true),
        ("7", "8", false, false),
    ] {
        let desk = Desk::new("outer");
        let mut doc: Value = serde_json::from_str(&desk.read(FILE)).unwrap();
        let data = &mut doc["sources"]["notes"]["data"];
        let key = if cfg!(windows) && context {
            "ob_program_depth"
        } else {
            "OB_PROGRAM_DEPTH"
        };
        if enclosing != "7" || value != "8" {
            data["env"][key] = if context {
                json!("number")
            } else {
                json!({"value":value})
            };
        }
        data["server"]["args"] = json!(["outer", env!("CARGO_BIN_EXE_ob")]);
        let root = desk.0.path();
        fs::write(root.join(FILE), doc.to_string()).unwrap();
        doc["sources"]["notes"]["data"]["server"]["args"] = json!(["inner"]);
        fs::write(root.join("inner.json"), doc.to_string()).unwrap();
        fs::write(
            root.join("context.json"),
            json!({"token":"made-up","number":value}).to_string(),
        )
        .unwrap();
        let end = Command::new(env!("CARGO_BIN_EXE_ob"))
            .env("PATH", root)
            .env("OB_CONFIG_DIR", root.join("config"))
            .env("OB_PROGRAM_DEPTH", enclosing)
            .current_dir(root)
            .args([
                "invoke",
                FILE,
                "say",
                "--input",
                INPUT,
                "--context",
                "@context.json",
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(end.status.success(), "{end:?}");
        assert_eq!(
            desk.read("nested-success"),
            can_start.to_string(),
            "{}",
            desk.read("nested-error")
        );
        if !can_start {
            assert!(
                desk.read("nested-error").contains("already inside 8"),
                "{}",
                desk.read("nested-error")
            );
        }
        let mut visits = format!("outer {value}\n");
        if can_start {
            visits.push_str(&format!("inner {value}\n"));
        }
        assert_eq!(desk.read("visits"), visits);
    }
}
