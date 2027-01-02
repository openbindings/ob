//! Build the command interface from the compiled Usage description.
//! Export does not dispatch commands, look up ob on PATH, register
//! interfaces, read profiles or run operations.
use super::own_bindings::{FILE, FILE_BINDINGS};
use crate::error::{Error, Result};
use serde_json::{Value, json};

mod inputs;
mod outputs;
#[cfg(test)]
mod selections;

pub(crate) fn document() -> Result<Vec<u8>> {
    let mut doc = json!({
        "openbindings": "0.2.0",
        "operations": {},
        "bindings": {},
        "sources": {"ob": {"kind": "local.usage-7.7.r2", "data": {"document": FILE}}}
    });
    for (name, binding) in FILE_BINDINGS {
        let mut data: Value = serde_json::from_str(binding)
            .map_err(|_| Error::usage("cannot read a built-in command binding"))?;
        outputs::for_command(&mut data);
        if doc["operations"].get(name).is_some() {
            return Err(Error::usage("duplicate built-in operation"));
        }
        doc["operations"][name] = inputs::operation(name, &mut data)?;
        // Preserve existing operation references without accepting an old CLI spelling.
        if let Some(alias) = match name {
            "addProvider" => Some("addDelegate"),
            "listProviders" => Some("listDelegates"),
            "removeProvider" => Some("removeDelegate"),
            _ => None,
        } {
            doc["operations"][name]["aliases"] = json!([alias]);
        }
        doc["bindings"][name] = json!({"operation":name, "source":"ob", "data":data});
    }
    for text in crate::install::contracts() {
        let interface: Value = serde_json::from_str(text)
            .map_err(|_| Error::usage("cannot read the built-in provider contract"))?;
        for section in ["operations", "schemas"] {
            let entries = interface[section]
                .as_object()
                .ok_or_else(|| Error::usage("incomplete built-in provider contract"))?;
            for (key, value) in entries {
                if let Some(existing) = doc[section].get(key)
                    && (section == "operations" || existing != value)
                {
                    return Err(Error::usage("conflicting built-in provider definitions"));
                }
                doc[section][key] = value.clone();
            }
        }
    }
    for (name, operation, description) in crate::install::uses() {
        doc["dependencies"][name] = json!({"operation":operation, "description":description});
    }
    doc.sort_all_objects();
    // File descriptions also print one multi-line JSON document. A caller
    // generated for an older command at this path reads one value per line.
    // Its first line must not be a successful answer from a different command.
    let mut bytes = serde_json::to_vec_pretty(&doc)
        .map_err(|_| Error::usage("cannot encode the command interface"))?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Caller supplies a literal file name. No replacement, append or fallback.
#[cfg(test)]
fn write_new(path: &str) -> Result<()> {
    crate::storage::create(path, &document()?, false)
}

#[test]
fn an_ordinary_command_interface_can_be_written_offline() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("local.obi.json");
    let name = path.to_str().unwrap();
    write_new(name).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(bytes, document().unwrap());
    let text = std::str::from_utf8(&bytes).unwrap();
    let draft = openbindings::Document::parse(text).unwrap();
    assert!(draft.validate().unwrap().conformant().is_some());
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let first = text.lines().next().unwrap();
    assert!(serde_json::from_str::<Value>(first).is_err());
    assert_eq!(value["sources"]["ob"]["data"]["document"], FILE);
    let operations = value["operations"].as_object().unwrap();
    let bindings = value["bindings"].as_object().unwrap();
    assert_eq!(bindings.len(), 22);
    assert_eq!(operations.len(), 28);
    let uses = value["dependencies"].as_object().unwrap();
    assert_eq!(uses.len(), crate::install::uses().len());
    for text in crate::install::contracts() {
        let source: Value = serde_json::from_str(text).unwrap();
        for (name, operation) in source["operations"].as_object().unwrap() {
            assert_eq!(&operations[name], operation);
            assert!(uses.values().any(|u| u["operation"] == *name));
            assert!(!bindings.contains_key(name));
        }
        for (name, shape) in source["schemas"].as_object().unwrap() {
            assert_eq!(&value["schemas"][name], shape);
        }
    }
    assert_eq!(bindings["describeInterface"]["data"]["command"], "describe");

    for (key, binding) in bindings {
        assert!(operations.contains_key(key));
        assert_eq!(binding["operation"].as_str(), Some(key.as_str()));
        assert_eq!(binding["source"], "ob");
        let data = &binding["data"];
        let command = data["command"].as_str().unwrap();
        assert!(!command.starts_with("runtime "));
        assert_ne!(command, "context set");
        for flag in ["context", "profile", "accept", "approve"] {
            assert!(data["input"]["flags"].get(flag).is_none());
        }
    }
    let other = folder.path().join("renamed.json");
    std::fs::rename(&path, &other).unwrap();
    assert_eq!(std::fs::read(&other).unwrap(), bytes);
    std::fs::write(&path, b"unrelated").unwrap();
    assert!(write_new(name).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"unrelated");
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn a_link_occupies_the_destination_even_when_its_target_does_not_exist() {
    use std::os::unix::fs::symlink;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("local.obi.json");
    let target = folder.path().join("other");
    symlink(&target, &path).unwrap();
    assert!(write_new(path.to_str().unwrap()).is_err());
    assert!(!target.exists());
    std::fs::write(&target, b"unchanged").unwrap();
    assert!(write_new(path.to_str().unwrap()).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"unchanged");
    assert!(path.is_symlink());
}

#[test]
fn one_nested_value_is_json_on_stdin_and_absence_is_no_input() {
    use openbindings::JsonValue;
    let cli = ob_usage::read(FILE.as_bytes()).unwrap();
    let doc: Value = serde_json::from_slice(&document().unwrap()).unwrap();
    let data = &doc["bindings"]["callOperation"]["data"];
    assert_eq!(data["stdinFraming"], "json");
    let parsed = JsonValue::parse(data.to_string()).unwrap();
    let binding = ob_usage::Binding::new(&cli, Some(parsed.view())).unwrap();
    let no_value = JsonValue::parse(r#"{"file":"a","operation":"b"}"#).unwrap();
    let absent = binding.run(Some(&no_value), None).unwrap();
    assert_eq!(absent.input, None);
    assert!(absent.words.iter().any(|s| s == "--no-input"));
    assert!(!absent.words.iter().any(|s| s.starts_with("--input")));
    for text in [
        "null",
        "false",
        "0",
        "9007199254740993",
        "944197078768878.5",
        r#""false""#,
        r#""@probe.json""#,
        r#""-""#,
        r#""""#,
        "[]",
        "[1]",
        "[1,2]",
        r#"{"operation":"nested","preflight":false,"unrelated":true}"#,
        r#"{"outer":[9007199254740993,{"preflight":null}]}"#,
    ] {
        let value =
            JsonValue::parse(format!(r#"{{"file":"a","operation":"b","input":{text}}}"#)).unwrap();
        let run = binding.run(Some(&value), None).unwrap();
        assert_eq!(run.input.as_deref(), Some(text.as_bytes()));
        let mut words = run.words;
        let at = words.iter().position(|s| s.starts_with("--input")).unwrap();
        match words.remove(at).as_str() {
            "--input=-" => (),
            "--input" => assert_eq!(words.remove(at), "-"),
            other => panic!("unexpected input flag {other}"),
        }
        assert_eq!(words, absent.words);
    }
}
