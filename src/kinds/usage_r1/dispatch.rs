//! The host chooses a file at the last possible moment. A real program
//! getting the wrong first word could run a different command successfully.
use super::*;
use ob_tool::{Outcome, Status};
use openbindings_invocation::{BindingInvokerExt, OutputEvent};
use std::{cell::Cell, ops::ControlFlow};

#[derive(Default)]
struct Host {
    chosen: RefCell<Option<PathBuf>>,
    // Simulate a change after a successful lookup. A new lookup could
    // select an applet. The first file is the one we agreed to run.
    change: Cell<bool>,
    lookups: Cell<usize>,
    previews: Cell<usize>,
    entries: RefCell<Vec<(PathBuf, Vec<String>, bool)>>,
}

fn path(name: &str) -> PathBuf {
    let root = if cfg!(windows) { "C:/tools" } else { "/tools" };
    Path::new(root).join(name)
}

impl Host {
    fn choose(&self, name: Option<&str>) {
        self.chosen.replace(name.map(path));
    }
    fn entry(&self, run: Run, lines: bool) -> Result<Outcome, NotStarted> {
        let (file, _) = self.place(&run)?;
        self.entries.borrow_mut().push((file, run.words, lines));
        Ok(Outcome {
            status: Status::Exit(0),
            output: Ok(if lines { Vec::new() } else { b"42".to_vec() }),
            messages: Tail::default(),
        })
    }
}

impl Programs for Host {
    fn place(&self, run: &Run) -> Result<(PathBuf, PathBuf), NotStarted> {
        let file = if let Some(file) = &run.tool.program {
            file.clone()
        } else {
            self.lookups.set(self.lookups.get() + 1);
            let file = self.chosen.borrow().clone().ok_or(NotStarted::NoTool)?;
            if self.change.replace(false) {
                self.choose(Some("a.com"));
            }
            file
        };
        Ok((file, path("folder")))
    }
    fn delivery(&self, _: &Run, _: &Path, _: &Path) -> Result<(), String> {
        self.previews.set(self.previews.get() + 1);
        Ok(())
    }
}

impl Deliver for Host {
    async fn deliver(&self, run: Run, _: &Limits) -> Result<Outcome, NotStarted> {
        self.entry(run, false)
    }
}
impl Stream for Host {
    async fn stream(
        &self,
        run: Run,
        _: &Limits,
        mut take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<Outcome, NotStarted> {
        let result = self.entry(run, true)?;
        assert!(take(b"42\n").await.is_continue());
        Ok(result)
    }
}

fn usage() -> Usage<Host> {
    Usage {
        programs: Host::default(),
        read: RefCell::default(),
        allowance: RefCell::default(),
    }
}

fn request(bin: &str, multi: bool, lines: bool) -> BindingRequest {
    let framing = if lines { "jsonl" } else { "json" };
    let doc = format!(
        r#"name "{bin}"
bin "{bin}"
multicall #{multi}
cmd "b" {{
  output "data" framing="{framing}" default=#true
}}
cmd "a.com" {{ arg "<word>"; }}
"#
    );
    let source = json!({
        "openbindings":"0.2.0","operations":{"go":{}},
        "sources":{"tool":{"kind":KIND,"data":{"document":doc}}},
        "bindings":{"b":{"source":"tool","operation":"go","data":{"command":"b"}}}
    });
    let checked = openbindings::validate_document(source.to_string()).unwrap();
    BindingRequest::new(checked.conformant().unwrap(), "b")
}

async fn observe(provider: &Usage<Host>, request: BindingRequest) -> (Vec<String>, String, String) {
    let call = provider.invoke(request, CancellationToken::new()).unwrap();
    let control = call.control();
    let (mut input, mut output) = call.split();
    input.close();
    let mut values = Vec::new();
    let end = loop {
        match output.next().await.unwrap() {
            OutputEvent::Output(value) => values.push(value.text().into_owned()),
            OutputEvent::InputClosed => {}
            OutputEvent::Complete => break "complete".to_owned(),
            OutputEvent::Error(error) => break error.code().to_owned(),
            _ => panic!("unexpected event"),
        }
    };
    assert!(output.next().await.is_none());
    let why = control
        .diagnostic()
        .map(|d| d.to_string())
        .unwrap_or_default();
    (values, end, why)
}

#[tokio::test]
async fn changed_dispatcher_whole() {
    check_changed(false).await;
}

#[tokio::test]
async fn changed_dispatcher_by_line() {
    check_changed(true).await;
}

async fn check_changed(lines: bool) {
    let provider = usage();
    let host = &provider.programs;
    let request = request("a", true, lines);
    host.choose(Some("a.exe"));
    let planned = provider.plan(&request, &[]).unwrap();
    assert_eq!(planned.file, path("a.exe"));
    assert_eq!(planned.words, ["b"]);
    assert_eq!(host.previews.get(), 1);
    host.choose(Some("a.com"));
    let binding = request.interface.binding("b").unwrap();
    let source = binding.source();
    let reached = provider.reach(
        source.value().get("data"),
        Some(&[binding.value().get("data").unwrap()]),
    );
    let preflight = provider
        .preflight(request.clone(), CancellationToken::new())
        .unwrap()
        .await;
    let planned = provider.plan(&request, &[]);
    let outline = provider.outlined(&request);
    let (values, end, why) = observe(&provider, request).await;
    assert_eq!(
        reached,
        Some(BTreeSet::from([Destination::Program {
            name: "a".into(),
            file: Some(path("a.com")),
            with: vec![],
        }]))
    );
    assert!(
        host.entries.borrow().is_empty(),
        "wrong command reached delivery: {:?}, end={end}, values={values:?}",
        host.entries.borrow()
    );
    assert!(values.is_empty());
    assert_eq!(end, "ERR_REFUSED");
    assert!(
        why.contains("a.com") && why.contains("program") && !why.contains("not found"),
        "{why}"
    );
    assert_eq!(preflight.unwrap_err().code(), "ERR_REFUSED");
    assert_eq!(planned.unwrap_err().0.code(), "ERR_REFUSED");
    assert!(outline.is_none());
    assert_eq!(host.previews.get(), 1);
}

#[tokio::test]
async fn the_checked_file_is_delivered_once_even_if_lookup_changes() {
    for lines in [false, true] {
        for (bin, multi, selected, explicit) in [
            ("a", true, "a.exe", false),
            ("a", true, "a", false),
            ("a", true, "a.com", true),
            ("a.com", true, "a.com", false),
            ("a", false, "a.com", false),
        ] {
            let provider = usage();
            let host = &provider.programs;
            host.choose(Some(selected));
            host.change.set(true);
            let mut req = request(bin, multi, lines);
            let file = if explicit {
                let file = path("a.exe");
                let ctx = JsonValue::from_serializable(&json!({"program":file})).unwrap();
                req.context = Some(Context::try_from(ctx).unwrap());
                file
            } else {
                path(selected)
            };
            let (values, end, why) = observe(&provider, req).await;
            assert_eq!(end, "complete", "{why}");
            assert_eq!(values, ["42"]);
            assert_eq!(
                host.entries.borrow().as_slice(),
                [(file, vec![String::from("b")], lines)]
            );
            assert_eq!(host.lookups.get(), usize::from(!explicit));
        }
    }
}

#[tokio::test]
async fn missing_dispatcher_still_requests_a_program() {
    let provider = usage();
    let req = request("a", true, false);
    assert!(
        provider
            .preflight(req.clone(), CancellationToken::new())
            .unwrap()
            .await
            .unwrap()
            .is_some()
    );
    let (values, end, _) = observe(&provider, req).await;
    assert_eq!(end, "CONTEXT_REQUIRED");
    assert!(values.is_empty() && provider.programs.entries.borrow().is_empty());
}
