//! PD-8 trial, disposable: the ordinary control's cases and suppliers, moved
//! here from `pair_ordinary.rs`, with only their visibility changed, so that
//! `second_pair.rs` can link the same ones. Each supplier is an in-memory leaf with a document and an invoker
//! of its own. Nothing here reads a graph.
use openbindings::{ConformantDocument, JsonValue};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CanActOnKind, CancellationToken, ContextChallenge,
    DefaultOperationInvoker, InvocationError, OperationRequest, OutputEvent, ProviderIo,
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    future::{Ready, ready},
    pin::Pin,
    rc::Rc,
};

const KIND: &str = "example.pair-ordinary@1";

/// The assignment's input: two lines and no final newline.
pub const TEXT: &str = "zulu has three\nalpha";

pub struct Case {
    pub text: &'static str,
    pub sorted: &'static str,
    /// The words of the first line once sorted, and as given.
    pub words: u64,
    pub unsorted: u64,
}

pub const CASES: [Case; 4] = [
    Case {
        text: TEXT,
        sorted: "alpha\nzulu has three\n",
        words: 1,
        unsorted: 3,
    },
    // Sorting raises the count, so the answer is not the shortest line's.
    Case {
        text: "b\na c d",
        sorted: "a c d\nb\n",
        words: 3,
        unsorted: 1,
    },
    // By bytes, capitals come first. Ignoring case would give 2.
    Case {
        text: "a b\nZ",
        sorted: "Z\na b\n",
        words: 1,
        unsorted: 2,
    },
    // Already in order: the count is the same either way, and only what the
    // counter was given shows that it came from the sorter.
    Case {
        text: "alpha\nzulu has three",
        sorted: "alpha\nzulu has three\n",
        words: 1,
        unsorted: 1,
    },
];

fn in_order(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort();
    lines.iter().map(|line| format!("{line}\n")).collect()
}

pub fn answers_sorted(text: &str) -> Value {
    json!({"sorted": in_order(text)})
}

pub fn answers_ordered(text: &str) -> Value {
    json!({"ordered": in_order(text)})
}

/// The right member, and the text as it was given.
pub fn answers_unsorted(text: &str) -> Value {
    json!({"sorted": text})
}

pub fn counts_first(text: &str) -> Value {
    let first = text.lines().next().unwrap_or_default();
    json!({"words": first.split_whitespace().count()})
}

/// The provider of one leaf, which records each text it is given.
pub struct Memory {
    pub answer: fn(&str) -> Value,
    pub received: Rc<RefCell<Vec<String>>>,
}

impl CanActOnKind for Memory {
    fn can_act_on(&self, kind: &str) -> bool {
        kind == KIND
    }
}

impl BindingInvoker for Memory {
    type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;

    fn handle_invoke(
        &self,
        _: BindingRequest,
        mut io: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'_> {
        Box::pin(async move {
            let input = io.next().await.ok_or_else(InvocationError::refused)?;
            io.close_input();
            let text = input
                .at("/text")
                .and_then(|text| text.as_str())
                .ok_or_else(InvocationError::refused)?
                .into_owned();
            let answer = (self.answer)(&text);
            self.received.borrow_mut().push(text);
            io.send(JsonValue::parse(answer.to_string()).unwrap()).await
        })
    }

    fn handle_preflight(&self, _: BindingRequest, _: CancellationToken) -> Self::Preflight<'_> {
        ready(Ok(None))
    }
}

/// One supplier: a document with one operation, and an invoker for it alone.
pub struct Leaf {
    pub operation: &'static str,
    pub document: ConformantDocument,
    invoker: DefaultOperationInvoker<Memory>,
    pub received: Rc<RefCell<Vec<String>>>,
}

impl Leaf {
    fn new(operation: &'static str, answer: fn(&str) -> Value) -> Self {
        let document = json!({
            "openbindings": "0.2.0",
            "operations": {(operation): {}},
            "sources": {"memory": {"kind": KIND}},
            "bindings": {"only": {"operation": operation, "source": "memory"}},
        });
        let validation = openbindings::validate_document(document.to_string()).unwrap();
        let received = Rc::<RefCell<Vec<String>>>::default();
        Self {
            operation,
            document: validation.conformant().unwrap(),
            invoker: DefaultOperationInvoker::new(Memory {
                answer,
                received: received.clone(),
            }),
            received,
        }
    }

    pub fn sorter(answer: fn(&str) -> Value) -> Self {
        Self::new("sortLines", answer)
    }

    pub fn counter() -> Self {
        Self::new("countFirst", counts_first)
    }

    /// One SDK invocation: its one answer, or the code of its error.
    pub async fn call(&self, input: Value) -> Result<Value, String> {
        let request = OperationRequest::operation(self.document.clone(), self.operation);
        let token = CancellationToken::new();
        let (mut sender, mut output) = self.invoker.invoke(request, token).unwrap().split();
        let input = JsonValue::parse(input.to_string()).unwrap();
        sender.send(input).await.unwrap();
        sender.close();

        let (mut answers, mut completed) = (Vec::new(), false);
        while let Some(frame) = output.next_frame().await {
            match frame.event {
                OutputEvent::Output(value) => {
                    answers.push(serde_json::from_str(&value.text()).unwrap());
                }
                OutputEvent::Error(error) => return Err(error.code().to_owned()),
                OutputEvent::Complete => completed = true,
                _ => {}
            }
        }
        assert!(completed, "{}", self.operation);
        assert_eq!(answers.len(), 1, "{}", self.operation);
        Ok(answers.remove(0))
    }

    /// The texts given since the last take.
    pub fn take(&self) -> Vec<String> {
        self.received.take()
    }
}
