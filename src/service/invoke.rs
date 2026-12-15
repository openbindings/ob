use super::{evaluator, *};
use crate::{
    kinds::{self, CallHints, InvocationBindingCheck, Provider, Registry, Rejected},
    output::{Warning, display},
    validate,
};
use openbindings::{Binding, ConformantDocument, Detail, ExternalSchemas, JsonValue, Operation};
use openbindings_context::{Context, ContextChallenge};
use openbindings_invocation::{
    BindingRequest, CanActOnKind, CancellationToken, DefaultOperationInvoker, Invocation,
    InvocationError, OperationAddress, OperationRequest, OutputEvent, ValidationEvidence,
    ValidationFailure,
};
use openbindings_json_schema_evaluator::DefaultEvaluator;
use openbindings_kind_description::{DescribeKindRequest, KindDescriptorExt};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, hash_map::Entry},
    future::Future,
    rc::Rc,
    time::{Duration, Instant},
};

struct Options<'a> {
    draft: Option<&'a ArgMatches>,
    native_hops: Cell<bool>,
    doc: &'a str,
    operation: &'a str,
    bindings: Vec<String>,
    inputs: Vec<String>,
    context: Option<&'a str>,
    frames: bool,
    terminal_sent: Cell<bool>,
    json: bool,
    /// Selected binding until the first caller-visible frame, including across retries.
    first_binding: Cell<Option<String>>,
    selected_binding: Cell<Option<SelectedBinding>>,
    preflight: bool,
    yes: bool,
    /// Ask nothing, even at a terminal (choice 79).
    no_input: bool,
    context_note_printed: Cell<bool>,
    credential_changes: RefCell<Vec<String>>,
    timeout: Option<&'a str>,
}

struct SelectedBinding {
    key: String,
    source: String,
    diagnostic: Option<serde_json::Map<String, serde_json::Value>>,
}

impl<'a> Options<'a> {
    fn report_changes(&self, diagnostic: &mut Option<serde_json::Map<String, serde_json::Value>>) {
        let changes = self.credential_changes.take();
        if !changes.is_empty() {
            diagnostic
                .get_or_insert_with(Default::default)
                .insert("credentialChanges".into(), changes.into());
        }
    }

    fn new(m: &'a ArgMatches) -> Self {
        let many = |arg| {
            m.get_many::<String>(arg)
                .into_iter()
                .flatten()
                .cloned()
                .collect()
        };
        Self {
            draft: crate::native::enabled(m).then_some(m),
            native_hops: Cell::new(false),
            doc: arg(m, "obi"),
            operation: arg(m, "operation"),
            bindings: many("binding"),
            inputs: many("input"),
            context: m.get_one::<String>("context").map(String::as_str),
            first_binding: Cell::default(),
            selected_binding: Cell::default(),
            frames: m.get_flag("frames"),
            terminal_sent: Cell::default(),
            json: arg(m, "format") == "json",
            preflight: m.get_flag("preflight"),
            yes: m.get_flag("yes"),
            no_input: m.get_flag("no-input"),
            context_note_printed: Cell::default(),
            credential_changes: RefCell::default(),
            timeout: m.get_one::<String>("timeout").map(String::as_str),
        }
    }
    /// Whether ob may ask a person: at a terminal, unless --no-input says
    /// never. What a question would supply is otherwise refused, as where
    /// standard input is not a terminal.
    fn may_ask(&self) -> bool {
        !self.native_hops.get() && !self.no_input && prompt::interactive()
    }
    fn context_note<'s>(&self, note: Option<&'s String>) -> Option<&'s String> {
        note.filter(|_| !self.context_note_printed.replace(true))
    }
    fn command(&self, binding: Option<&str>) -> String {
        let mut cmd = format!(
            "ob invoke {} {}",
            copyable(self.doc),
            text::shell(self.operation)
        );
        if let Some(b) = binding {
            cmd.push_str(&format!(" --binding {}", text::shell(b)));
        }
        cmd
    }
    /// The `i`th --input as a command ob prints gives it: a file or standard
    /// input as given, and an inline value as a placeholder, since it may
    /// hold a secret, such as a password, that a hint would copy into a log
    /// (`'<value>'`, or with several, `'<value 2>'`).
    fn input<'s>(&self, i: usize, input: &'s str) -> std::borrow::Cow<'s, str> {
        if input == "-" || crate::values::file(input).is_some() {
            return text::shell(input);
        }
        match crate::values::position(i, self.inputs.len()) {
            Some(n) => format!("'<value {n}>'").into(),
            None => "'<value>'".into(),
        }
    }
    /// The call again through `binding`, with every other option as given, so
    /// a hint never turns a preflight into a call (STYLE S6).
    fn retry(&self, binding: &Binding) -> String {
        self.again(binding, true)
    }
    /// The call again after one that named or used `sources`: through another
    /// source it leaves out --context, which could hand a credential to a
    /// service it was not given for, and --yes, which confirmed another call.
    fn retry_after<'b>(
        &self,
        binding: &Binding,
        mut sources: impl Iterator<Item = &'b str>,
    ) -> String {
        self.again(binding, sources.any(|s| s == binding.source_key()))
    }
    fn again(&self, binding: &Binding, same_source: bool) -> String {
        let mut cmd = self.command(Some(binding.key()));
        for (i, input) in self.inputs.iter().enumerate() {
            cmd.push_str(&format!(" --input {}", self.input(i, input)));
        }
        if let Some(context) = self.context.filter(|_| same_source) {
            cmd.push_str(&format!(" --context {}", text::shell(context)));
        }
        for (given, flag) in [
            (self.yes && same_source, " --yes"),
            (self.no_input, " --no-input"),
            (self.frames, " --frames"),
            (self.json, " -F json"),
            (self.preflight, " --preflight"),
        ] {
            if given {
                cmd.push_str(flag);
            }
        }
        if let Some(timeout) = self.timeout {
            cmd.push_str(&format!(" --timeout {}", text::shell(timeout)));
        }
        cmd
    }
}
async fn conformant(
    name: &str,
    deadline: &Deadline,
    warnings: &Warnings,
) -> Result<ConformantDocument> {
    let loaded = load_within(name, deadline.remaining(), warnings)
        .await
        .map_err(|mut e| {
            // An origin that publishes no OBI is a definite answer (R1, exit
            // 1), which for invoke otherwise means a call that may have taken
            // effect: say that this one sent nothing.
            if e.status == 1 {
                e.message.push_str(", so nothing was sent");
            }
            e
        })?;
    if let Some(proof) = loaded.validation.conformant() {
        return Ok(proof);
    }
    let (code, state) = match loaded.validation.report().conclusion {
        Conformance::NonConformant => ("ERR_DOCUMENT_NON_CONFORMANT", "non-conformant"),
        _ => ("ERR_DOCUMENT_UNDETERMINED", "of undetermined conformance"),
    };
    let mut error = Error::new(
        3,
        code,
        format!(
            "{} is {state} ({}), so nothing was sent",
            text::visible(&loaded.name),
            rules(&loaded.validation)
        ),
    )
    .hint(format!("ob validate {} lists the findings", copyable(name)));
    error.details = crate::findings::first(&loaded);
    error.hints.extend(loaded.limit_hint());
    Err(error)
}
/// `kinds` gives the registry the call selects from, for the kinds of the
/// operation's bindings; asking delegates for it is part of what the
/// deadline and Ctrl-C cover.
pub(super) fn run(
    m: &ArgMatches,
    warnings: &Warnings,
    kinds: impl AsyncFn(Vec<String>) -> Result<Registry>,
) -> Result<u8> {
    let opts = Options::new(m);
    let duration = opts
        .timeout
        .map(|v| {
            match crate::syntax::duration_nanos(v) {
                Ok(n) if n > 0 => Ok(Duration::from_nanos(n as u64)),
                Ok(_) => Err(Error::usage(
                    "--timeout takes a positive duration, such as 30s",
                )),
                Err(e) => Err(Error::usage(e)),
            }
            .map_err(|e| e.hint("ob invoke --help shows the syntax"))
        })
        .transpose()?;
    let control = CancellationToken::new();
    // The deadline and Ctrl-C cover the whole call: asking delegates and
    // reading the document included.
    let deadline = Rc::new(Deadline::new(duration));
    runtime()?
        .block_on(async {
            let mut work = Box::pin(INVOKE_DEADLINE.scope(
                deadline.clone(),
                kinds::observe_call(
                    opts.may_ask(), None, async {
                        let result = call(&opts, &deadline, kinds, &control, warnings).await;
                        // Include synchronous errors. Never replace a published terminal answer.
                        if !opts.terminal_sent.get() {
                            deadline.checkpoint().await;
                        }
                        result
                    },
                ),
            ));
            // The losing call future is dropped before an interruption reads its dispatch evidence.
            tokio::select! { biased;
                signal = cancellation_signal(&deadline) => {
                    let status = signal?;
                    control.cancel();
                    drop(work);
                    deadline.dispatches.interrupted();
                    // The signal's own status (129, 130, 143), as shells expect, whether or not
                    // a request left; the message says which.
                    let signal = match status { 129 => "SIGHUP", 143 => "SIGTERM", _ => "SIGINT" };
                    let effect = if deadline.dispatches.may_have_taken_effect() {
                        TAKEN_EFFECT
                    } else if deadline.dispatches.any() {
                        "; nothing took effect"
                    } else {
                        deadline.nothing_sent()
                    };
                    let mut error = Error::new(status, "ERR_CANCELLED", format!("cancelled by {signal}{effect}"));
                    if !deadline.dispatches.any() {
                        error.hints.push("run the command again to send the call".into());
                    }
                    error.report.diagnostic = deadline.reprompt_diagnostic.take();
                    deadline.describe_in_flight(&mut error, None);
                    Err(error)
                }
                _ = deadline.passed() => {
                    if deadline.dispatches.finish_on_deadline() {
                        // Let the native transport recover the headers it
                        // had already received. It stops at the transport.
                        std::future::poll_fn(|cx| {
                            let _ = std::future::Future::poll(work.as_mut(), cx);
                            std::task::Poll::Ready(())
                        }).await;
                    }
                    control.cancel();
                    drop(work);
                    deadline.dispatches.interrupted();
                    Err(if deadline.reading.get() {
                        deadline.read_error(opts.doc)
                    } else {
                        deadline_error(&opts, &deadline)
                    })
                }
                result = &mut work => result,
            }
        })
        .map_err(|mut error| {
            opts.report_changes(&mut error.report.diagnostic);
            error.frame.binding = opts.first_binding.take();
            error.frame.ended = opts.terminal_sent.get();
            if let Some(binding) = opts.selected_binding.take() {
                error.report.binding = Some(binding.key);
                error.report.source = Some(binding.source);
                if let Some(fields) = binding.diagnostic {
                    error
                        .report
                        .diagnostic
                        .get_or_insert_with(Default::default)
                        .extend(fields);
                }
            }
            error.report.may_have_taken_effect.get_or_insert(
                deadline.dispatches.may_have_taken_effect()
                    && !opts.preflight
                    && !matches!(error.code.as_str(), "ERR_REFUSED" | "CONTEXT_REQUIRED"),
            );
            error
        })
}
async fn cancellation_signal(deadline: &Deadline) -> io::Result<u8> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        struct Hook(signal_hook_registry::SigId);
        impl Drop for Hook {
            fn drop(&mut self) {
                signal_hook_registry::unregister(self.0);
            }
        }
        async fn caught(deadline: &Deadline, kind: SignalKind, status: u8) -> io::Result<u8> {
            if crate::signals::default_action(kind.as_raw_value()).is_none() {
                return std::future::pending().await;
            }
            let mut listener = signal(kind)?;
            // Tokio wakes the supervisor when the reactor runs again. Record
            // the signal immediately, even while the call monopolizes a poll.
            let pending = deadline.signal_pending.clone();
            // SAFETY: the handler performs only a lock-free atomic store.
            let _hook = Hook(unsafe {
                signal_hook_registry::register(kind.as_raw_value(), move || {
                    pending.store(true, std::sync::atomic::Ordering::Relaxed);
                })?
            });
            listener.recv().await;
            Ok(status)
        }
        tokio::select! {
            status = caught(deadline, SignalKind::interrupt(), 130) => status,
            status = caught(deadline, SignalKind::terminate(), 143) => status,
            status = caught(deadline, SignalKind::hangup(), 129) => status,
        }
    }
    #[cfg(windows)]
    {
        // Windows broadcasts directly. Keep a second listener for checks
        // during a poll so they never consume the supervisor's wakeup.
        let mut listener = tokio::signal::windows::ctrl_c()?;
        deadline
            .ctrl_c
            .replace(Some(tokio::signal::windows::ctrl_c()?));
        listener.recv().await;
        Ok(130)
    }
    #[cfg(not(any(unix, windows)))]
    tokio::signal::ctrl_c().await.map(|()| 130)
}

async fn call(
    opts: &Options<'_>,
    deadline: &Deadline,
    kinds: impl AsyncFn(Vec<String>) -> Result<Registry>,
    control: &CancellationToken,
    warnings: &Warnings,
) -> Result<u8> {
    // A deadline that passes now is a document ob could not read in time.
    deadline.reading.set(true);
    let proof = if let Some(args) = opts.draft {
        let args = args.clone();
        read_on_worker(move || Ok(crate::native::proof(&args, arg(&args, "obi"), false)?)).await
    } else {
        conformant(opts.doc, deadline, warnings).await
    };
    let mut proof = match proof {
        Err(error)
            if error
                .report
                .unread
                .as_ref()
                .is_some_and(|read| read.reason == obi::Unread::Deadline)
                && deadline.remaining() == Some(Duration::ZERO) =>
        {
            return Err(deadline.read_error(opts.doc));
        }
        other => other?,
    };
    deadline.checkpoint().await;
    deadline.reading.set(false);
    opts.native_hops.set(proof.uses_native_references());
    // A source replacement can win between reading the document and
    // looking up its context. Reselect and check the inputs against the
    // document read with the kept record before opening the call.
    let mut announced: Option<String> = None;
    let mut context = StartingContext::new(opts, deadline, control);
    loop {
        let op = identify(opts, &proof, control)?;
        references::check(&op, opts.doc)?;
        let bindings = ordered_bindings(&op);
        let mut wanted: Vec<_> = bindings
            .iter()
            .map(|b| b.source().kind().to_owned())
            .collect();
        wanted.sort();
        wanted.dedup();
        let registry = Rc::new(if proof.uses_native_references() {
            local_registry(&op, &bindings, opts)?
        } else {
            kinds(wanted).await?
        });
        let invoker = DefaultOperationInvoker::new(
            registry.as_ref(),
            DefaultEvaluator::new(),
            ExternalSchemas::default(),
        )
        .with_preparation_limits(crate::document_limits::preparation())
        .with_validation_detail(Detail::Explain);
        let mut call =
            match select(&op, bindings, &registry, &invoker, &mut context, warnings).await {
                Ok(call) => call,
                Err(SelectionError::Failed(error)) => return Err(error),
                Err(SelectionError::Replaced(new)) => {
                    proof = context.replaced(*new);
                    continue;
                }
            };
        let read = std::mem::take(&mut context.inputs);
        let prepared = input::prepare(&opts.inputs, &op, read, opts.json, |outcome, value| {
            call.explain_input_problems(outcome, Some(value), control);
        })
        .await
        .map_err(|mut e| {
            if e.code.is_empty() {
                e.report.code = Some("ERR_INPUT_UNREADABLE");
            }
            // A hint that says how to write the value is the next step already.
            if e.code == "ERR_OPERATION_VALIDATION_FAILED" && e.hints.is_empty() {
                e.hints.extend(input_hint(opts, &op));
            }
            if matches!(
                e.code.as_str(),
                "ERR_OPERATION_VALIDATION_FAILED" | "ERR_SCHEMA_UNRESOLVED"
            ) {
                e.details = listed(opts, &op, "input", &e.details).into_owned();
            }
            e
        })?;
        let Some(inputs) = prepared else {
            return Err(empty_input(opts, &op).await);
        };
        context.inputs = inputs;
        if !opts.preflight {
            // A deprecated operation or binding is warned of before the call
            // (choice 79): the document says it may go away.
            if op.deprecated() == Some(true) {
                let key = text::visible(op.key());
                warnings.warn(format!("operation {key} is deprecated"));
            }
            if call.binding.deprecated() == Some(true) {
                let key = text::visible(call.binding.key());
                warnings.warn(format!("binding {key} is deprecated"));
            }
        }
        if (!opts.preflight || !call.passed_over.is_empty())
            && announced.as_deref() != Some(call.binding.key())
        {
            writeln!(
                crate::output::stderr(),
                "using binding {}{}",
                text::visible(call.binding.key()),
                call.passed_over
            )?;
            announced = Some(call.binding.key().to_owned());
        }
        if !opts.preflight {
            call.confirm(control).await?;
        }
        if opts.context.is_none() && call.provider.origin() == "built-in" {
            call.lookup_key = context.key_for_lookup(&call.binding).await?;
        }
        let stored = if let Some(key) = &call.lookup_key {
            match context.lookup(key).await {
                Ok(_) => context
                    .stored
                    .remove(&key.source)
                    .expect("context was looked up"),
                Err(SelectionError::Failed(error)) => return Err(error),
                Err(SelectionError::Replaced(new)) => {
                    proof = context.replaced(*new);
                    opts.selected_binding.take();
                    opts.first_binding.take();
                    continue;
                }
            }
        } else {
            store::Lookup::Absent
        };
        let initial = call.context(stored, &mut context).await?;
        let inputs = context.inputs;
        let result = execute(&call, &op, &registry, &invoker, inputs, initial, control).await;
        if result.as_ref().is_err_and(|e| e.code == "CONTEXT_REQUIRED") {
            call.warn_on_copy();
        }
        return result;
    }
}

// Never ask delegates to advertise, encode an opening, or look up stored
// context for a proof whose owners the voluntary protocol cannot carry.
fn local_registry(op: &Operation, bindings: &[Binding], opts: &Options<'_>) -> Result<Registry> {
    let registry = crate::installed_kinds::builtins();
    let named = named_bindings(&registry, op, bindings, opts)?;
    for b in bindings
        .iter()
        .filter(|b| named.is_empty() || named.iter().any(|key| key == b.key()))
    {
        if !registry
            .for_invoke(b.source().kind())
            .is_some_and(Provider::preflight_sends_nothing)
        {
            let key = text::visible(b.key());
            let message = format!(
                "binding {key} needs a provider that cannot receive this native snapshot, nothing sent"
            );
            return Err(crate::native::unsupported(message).into());
        }
    }
    if !crate::install::resolve::built_in_invocation_is_known() {
        let message = "provider selection may require delegation, which cannot carry native \
                       references, nothing sent";
        return Err(crate::native::unsupported(message.into()).into());
    }
    Ok(registry)
}

fn identify(
    opts: &Options<'_>,
    proof: &ConformantDocument,
    control: &CancellationToken,
) -> Result<Operation> {
    if opts.operation.is_empty() {
        let mut e = Error::usage("ob invoke needs <operation>");
        // What there is to call, then the command that calls one.
        listing(&mut e, &obi::shown_name(opts.doc), opts.doc, proof);
        let keys = operation_keys(proof);
        if keys.iter().all(|key| unbound(proof, key)) {
            // No call can reach one yet: the hints bind them, as compat's
            // do, the first saying why (choice 74; STYLE S6).
            let mut bind = crate::compare::bind(opts.doc, &keys).into_iter();
            let none = if keys.len() == 1 {
                "it cannot be called"
            } else {
                "none can be called"
            };
            e.hints.extend(
                bind.next()
                    .map(|first| format!("{none} until it has a binding: {first}")),
            );
            e.hints.extend(bind);
        } else {
            e.hints.push(format!(
                "ob invoke {} '<operation>' calls one of them",
                copyable(opts.doc)
            ));
        }
        return Err(e);
    }
    let op = match validate::identified(proof, opts.operation, opts.doc) {
        Ok(operation) => operation,
        Err(problem) => {
            if proof.uses_native_references() {
                return Err(problem.into());
            }
            let mut e = Error::from(problem);
            let lookup = kinds::openapi_operation_lookup(proof, opts.operation, control);
            let split = !lookup.split.is_empty();
            if split {
                e.message.push_str(&format!(
                    ". The upstream operationId {} is shared by several operations",
                    quoted(opts.operation)
                ));
                e.hints.clear();
                e.report.suggestion = None;
                let lines = lookup.split.iter().map(|(key, method, path)| {
                    format!("{}: {method} {}", quoted(key), text::visible(path))
                });
                operation_lookup_details(&mut e, opts, lines);
                if opts.json {
                    for (key, _, _) in lookup.split {
                        if !e.report.candidates.contains(&key) {
                            e.report.candidates.push(key);
                        }
                    }
                }
                e.hints
                    .push("choose an operation key for the intended method and path".into());
            } else if let Some(source) = &lookup.omitted {
                e.message.push_str(&format!(
                    ". Source {} omitted {}",
                    text::visible(source),
                    quoted(opts.operation)
                ));
                e.hints.clear();
                e.report.suggestion = None;
                e.hints
                    .push(crate::sources::check_source_hint(opts.doc, source));
            } else if e.hints.is_empty() {
                // With no close match, the error lists what there is to call.
                listing(&mut e, "it", opts.doc, proof);
            }
            let has_unread = !lookup.unread.is_empty();
            let unread = lookup.unread.iter().flat_map(|(source, paths)| {
                paths.iter().map(move |path| {
                    format!(
                        "source {} has an unread Path Item at {path}",
                        quoted(source)
                    )
                })
            });
            operation_lookup_details(&mut e, opts, unread);
            for (source, _) in lookup.unread {
                let command = crate::sources::source_check_command(opts.doc, &source);
                e.hints
                    .push(format!("{command} -F json shows what the source left out"));
            }
            if !split
                && !has_unread
                && lookup.omitted.is_none()
                && proof
                    .document()
                    .value()
                    .get("sources")
                    .and_then(|s| s.members())
                    .is_some_and(|mut sources| sources.next().is_some())
            {
                e.hints.push(format!(
                    "ob source pull {} --check lists anything the sources leave out",
                    copyable(opts.doc)
                ));
            }
            if e.hints.is_empty() {
                e.hints.push(if proof.bindings().is_none_or(|bindings| bindings.is_empty()) {
                    "add a binding for a listed operation or choose a document that binds the intended operation".into()
                } else {
                    crate::names::CHOOSE_OPERATION.into()
                });
            }
            return Err(e);
        }
    };
    Ok(op)
}
fn operation_lookup_details(
    error: &mut Error,
    opts: &Options<'_>,
    lines: impl Iterator<Item = String>,
) {
    if opts.json {
        error.details.extend(lines);
        return;
    }
    let mut lines = lines;
    error.details.extend(lines.by_ref().take(output::SHOWN));
    let remaining = lines.count();
    if remaining > 0 {
        error
            .details
            .push(format!("and {remaining} more; -F json lists them all"));
    }
}

/// The keys of the dependencies that consume the operation, in document order.
fn consumers(op: &Operation) -> Vec<String> {
    let root = op.document().document().value().view();
    root.get("dependencies")
        .and_then(|deps| deps.members())
        .into_iter()
        .flatten()
        .filter_map(|m| op.document().dependency(m.name.as_str()?))
        .filter(|d| d.operation_key() == op.key())
        .map(|d| text::visible(d.key()).into_owned())
        .collect()
}
/// The operation's bindings in document order (STYLE S12), as ob show lists
/// them; the SDK keeps them by key.
fn ordered_bindings(op: &Operation) -> Vec<Binding> {
    let bindings = op.bindings();
    if bindings.len() < 2 {
        return bindings;
    }
    let root = op.document().document().value().view();
    root.get("bindings")
        .and_then(|bindings| bindings.members())
        .into_iter()
        .flatten()
        .filter_map(|m| op.document().binding(m.name.as_str()?))
        .filter(|b| b.operation_key() == op.key())
        .collect()
}
/// The operations an error lists, in the one form every name that identifies
/// nothing takes (ob help documents, Names; crate::names): what `holder`
/// has, then each key on a detail line, marking each operation no binding
/// realizes, which no call can reach (item 49). A close name was already
/// offered, by key or alias, so none is looked for here.
fn listing(e: &mut Error, holder: &str, doc: &str, proof: &ConformantDocument) {
    let fallback = crate::names::There {
        holder,
        noun: ("operation", "operations"),
        names: &operation_keys(proof),
        list: Some(format!("ob show {}", copyable(doc))),
    }
    .fallback_marked(|key| unbound(proof, key).then_some("no binding"));
    e.message.push_str(&fallback.clause);
    e.details.extend(fallback.details);
    e.hints.extend(fallback.hint);
}
/// Whether no binding realizes the operation `key`, so no call can reach it.
fn unbound(proof: &ConformantDocument, key: &str) -> bool {
    proof
        .operation(key)
        .is_none_or(|op| op.bindings().is_empty())
}
/// Each operation's key, in document order, as spelled.
fn operation_keys(proof: &ConformantDocument) -> Vec<&str> {
    let root = proof.document().value().view();
    root.get("operations")
        .and_then(|ops| ops.members())
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
        .collect()
}
/// The deadline passed after ob read the document. It names the duration
/// as it was given, and, once the call had opened, that it may have taken
/// effect (choice 79).
fn deadline_error(opts: &Options<'_>, deadline: &Deadline) -> Error {
    let given = opts
        .timeout
        .map(|timeout| format!("{} ", text::visible(timeout)))
        .unwrap_or_default();
    if deadline.waiting_for_lock.get() {
        return context_locked(deadline, &given);
    }
    let (status, effect) = if opts.preflight {
        (4, "")
    } else if !deadline.dispatches.any() {
        (2, deadline.nothing_sent())
    } else if deadline.dispatches.may_have_taken_effect() {
        (1, TAKEN_EFFECT)
    } else {
        (1, "; nothing took effect")
    };
    let mut error = Error::new(
        status,
        "ERR_CANCELLED",
        format!("the {given}deadline for the call passed{effect}"),
    );
    deadline.describe_in_flight(&mut error, Some(opts));
    let phase = match deadline.dispatches.in_flight() {
        Some(flight) if flight.unsent => "connection-setup",
        Some(flight) if flight.status.is_some() => "response-body",
        Some(_) => "response-headers",
        None if opts.preflight => "preflight",
        None if deadline.dispatches.any() => "after-dispatch",
        None => "call-preparation",
    };
    deadline.describe_timeout(&mut error, phase);
    error
}
fn context_locked(deadline: &Deadline, given: &str) -> Error {
    let unsent = !deadline.dispatches.any();
    let (status, effect) = if unsent {
        (2, "; nothing was sent")
    } else if deadline.dispatches.may_have_taken_effect() {
        (1, TAKEN_EFFECT)
    } else {
        (1, "; nothing took effect")
    };
    let hint = if unsent {
        "the context store is busy. Run again when it is free, or give --timeout a longer deadline"
    } else {
        "the context store is busy. A longer --timeout gives ob more time to get the lock"
    };
    let mut error = Error::new(
        status,
        "ERR_CONTEXT_LOCKED",
        format!("the {given}deadline passed while waiting for the context store lock{effect}"),
    )
    .hint(hint);
    deadline.describe_timeout(&mut error, "context-lock");
    error
}
/// What ob's own sentence about a call that had opened and did not complete
/// ends with, before any words it relays (choice 79): only ERR_REFUSED
/// asserts that a call had no effect.
const TAKEN_EFFECT: &str = "; the call may have taken effect";
tokio::task_local! {
    static INVOKE_DEADLINE: Rc<Deadline>;
}

/// The transport's question is part of the same terminal wait as a
/// context challenge. Delegate queries outside invoke have no such clock.
pub(crate) async fn confirm_call(question: &str, eof_hint: &str) -> Result<bool> {
    let deadline = INVOKE_DEADLINE.try_with(Rc::clone).ok();
    let _hold = deadline.as_deref().map(Deadline::hold);
    prompt::confirm(question, false, eof_hint).await
}

/// A synchronous store operation inside invoke shares the call's clock.
pub(super) fn lock_time_left() -> Result<Option<Duration>> {
    INVOKE_DEADLINE
        .try_with(|deadline| {
            let left = deadline.remaining();
            if left == Some(Duration::ZERO) {
                // Preserve the phase when the supervisor checks this synchronous error.
                deadline.waiting_for_lock.set(true);
                return Err(context_locked(deadline, ""));
            }
            Ok(left)
        })
        .unwrap_or(Ok(None))
}

#[cfg(test)]
pub(crate) fn expire_invocation() {
    INVOKE_DEADLINE.with(|deadline| {
        deadline.end.set(Some(Instant::now()));
        deadline.changed.notify_waiters();
    });
}

/// Poll synchronous setup under an expired invocation, without letting the
/// outer supervisor win before the code under test gets a turn.
#[cfg(test)]
pub(super) async fn poll_expired(work: impl Future) {
    let deadline = Rc::new(Deadline::new(Some(Duration::ZERO)));
    deadline.reading.set(true);
    deadline.read_status.set(Some(302));
    tokio::select! { biased;
        _ = INVOKE_DEADLINE.scope(deadline.clone(), work) => panic!("accepted late result"),
        _ = std::future::ready(()) => {}
    }
    assert_eq!(deadline.read_status.get(), Some(302));
}

/// Every built-in HTTP hop, including a redirect, enters through this gate.
/// Transports used by other commands have no invocation supervisor.
pub(crate) async fn invocation_checkpoint() {
    if let Ok(deadline) = INVOKE_DEADLINE.try_with(Rc::clone) {
        deadline.checkpoint().await;
    }
}

/// Whether the caller supplied a deadline with --timeout.
pub(crate) fn has_deadline() -> bool {
    INVOKE_DEADLINE
        .try_with(|deadline| deadline.end.get().is_some())
        .unwrap_or(false)
}

pub(crate) fn document_read_status(status: Option<u16>) {
    let _ = INVOKE_DEADLINE.try_with(|deadline| {
        if deadline.reading.get() {
            deadline.read_status.set(status);
        }
    });
}

/// When the call must have finished, if --timeout gave one. The clock
/// stops while ob waits for a person at the terminal: the deadline is for
/// the call, not for typing an answer.
struct Deadline {
    #[cfg(unix)]
    signal_pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(windows)]
    ctrl_c: RefCell<Option<tokio::signal::windows::CtrlC>>,
    duration: Option<Duration>,
    end: Cell<Option<Instant>>,
    holds: Cell<usize>,
    held_since: Cell<Option<Instant>>,
    changed: tokio::sync::Notify,
    /// ob is reading the document: no call has opened, so a deadline that
    /// passes now is a read failure, not a call that may have taken effect.
    reading: Cell<bool>,
    read_status: Cell<Option<u16>>,
    waiting_for_lock: Cell<bool>,
    kind: RefCell<Option<String>>,
    reprompt_diagnostic: Cell<Option<serde_json::Map<String, serde_json::Value>>>,
    // The outer deadline checks other bindings only if it can offer another call.
    selected: Cell<Option<(Binding, Rc<Registry>)>>,
    emitted: Cell<bool>,
    /// Requests the operation dispatched or whose transport is still running.
    dispatches: kinds::Dispatches,
}
impl Deadline {
    fn read_error(&self, name: &str) -> Error {
        let mut error = fetch::deadline_while_reading(name);
        let status = self.read_status.get();
        error.report.unread = Some(Box::new(obi::ReadFailure {
            reason: obi::Unread::Deadline,
            status,
            retry_after: None,
        }));
        self.describe_timeout(&mut error, "document-read");
        if let Some(status) = status {
            error
                .report
                .diagnostic
                .as_mut()
                .expect("caller deadline")
                .insert("status".into(), status.into());
        }
        error
    }

    fn describe_timeout(&self, error: &mut Error, phase: &str) {
        if let Some(duration) = self.duration {
            let diagnostic = error.report.diagnostic.get_or_insert_with(Default::default);
            diagnostic.insert("reason".into(), "deadline".into());
            diagnostic.insert("phase".into(), phase.into());
            diagnostic.insert("limit".into(), "caller-deadline".into());
            diagnostic.insert("limitSeconds".into(), duration.as_secs_f64().into());
        }
    }

    fn nothing_sent(&self) -> &'static str {
        if self
            .dispatches
            .in_flight()
            .is_some_and(|flight| flight.unsent)
        {
            ". The connection to the origin was still being set up, so nothing was sent"
        } else {
            "; nothing was sent"
        }
    }

    fn describe_in_flight(&self, error: &mut Error, timed_out: Option<&Options<'_>>) {
        let kind = self.kind.borrow();
        let (Some(kind), Some(flight)) = (kind.as_ref(), self.dispatches.in_flight()) else {
            return;
        };
        let dispatch = if flight.unsent { " was not sent" } else { "" };
        error.details.push(format!(
            "{} to {}{dispatch}",
            flight.request.line(),
            flight.origin
        ));
        error
            .details
            .extend(flight.earlier.iter().map(|request| request.line()));
        let mut diagnostic = flight.route_fields();
        diagnostic.insert("kind".into(), kind.clone().into());
        error.report.diagnostic = Some(diagnostic);
        if let Some(opts) = timed_out {
            let hint = if flight.unsent {
                "a longer --timeout gives ob more time to set up the connection"
            } else {
                "a longer --timeout gives the service more time"
            };
            error.hints.push(hint.into());
            error.hints.extend(flight.repeat_hint.map(str::to_owned));
            if !self.emitted.get()
                && !self.dispatches.may_have_taken_effect()
                && let Some((binding, registry)) = self.selected.take()
            {
                other_bindings(error, opts, &binding, &registry);
            }
        }
    }

    fn new(duration: Option<Duration>) -> Self {
        Self {
            #[cfg(unix)]
            signal_pending: Default::default(),
            #[cfg(windows)]
            ctrl_c: Default::default(),
            duration,
            end: Cell::new(duration.map(|d| Instant::now() + d)),
            holds: Cell::new(0),
            held_since: Cell::new(None),
            changed: tokio::sync::Notify::new(),
            reading: Cell::new(false),
            read_status: Cell::new(None),
            waiting_for_lock: Cell::new(false),
            kind: RefCell::default(),
            reprompt_diagnostic: Cell::default(),
            selected: Cell::default(),
            emitted: Cell::new(false),
            dispatches: Default::default(),
        }
    }
    /// What is left of the deadline, for a network read that takes one.
    fn remaining(&self) -> Option<Duration> {
        self.end
            .get()
            .map(|end| end.saturating_duration_since(Instant::now()))
    }
    /// A single poll can include a whole transform and its result. If a
    /// signal or deadline intervened, let the outer select cancel and drop
    /// this future, retaining its dispatch evidence and the signal's status.
    async fn checkpoint(&self) {
        #[cfg(unix)]
        let signalled = self
            .signal_pending
            .load(std::sync::atomic::Ordering::Relaxed);
        #[cfg(windows)]
        let signalled = self.ctrl_c.borrow_mut().as_mut().is_some_and(|signal| {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            signal.poll_recv(&mut cx).is_ready()
        });
        #[cfg(not(any(unix, windows)))]
        let signalled = false;
        if signalled || self.holds.get() == 0 && self.remaining() == Some(Duration::ZERO) {
            std::future::pending::<()>().await;
        }
    }

    async fn passed(&self) {
        loop {
            let changed = self.changed.notified();
            match self.end.get() {
                None => std::future::pending::<()>().await,
                Some(_) if self.holds.get() > 0 => changed.await,
                Some(end) if end <= Instant::now() => return,
                Some(end) => tokio::select! {
                    _ = tokio::time::sleep_until(end.into()) => return,
                    _ = changed => {}
                },
            }
        }
    }
    /// Stop the clock until the guard is dropped.
    fn hold(&self) -> Hold<'_> {
        if self.holds.replace(self.holds.get() + 1) == 0 {
            self.held_since.set(Some(Instant::now()));
            self.changed.notify_waiters();
        }
        Hold(self)
    }
}
struct Hold<'a>(&'a Deadline);
impl Drop for Hold<'_> {
    fn drop(&mut self) {
        let deadline = self.0;
        deadline.holds.set(deadline.holds.get() - 1);
        if deadline.holds.get() == 0
            && let Some(since) = deadline.held_since.take()
        {
            deadline
                .end
                .set(deadline.end.get().map(|end| end + since.elapsed()));
            deadline.changed.notify_waiters();
        }
    }
}
type Invoker<'a> = DefaultOperationInvoker<&'a Registry, DefaultEvaluator>;

type SelectionResult<T> = std::result::Result<T, SelectionError>;

enum SelectionError {
    Failed(Error),
    Replaced(Box<store::Replacement>),
}

impl From<Error> for SelectionError {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

/// Read context during selection only for a binding the kind says it could repair.
/// The call uses the same record or supplied value that selection checked.
struct StartingContext<'a> {
    control: &'a CancellationToken,
    opts: &'a Options<'a>,
    deadline: &'a Deadline,
    supplied: Option<Context>,
    stored: HashMap<String, store::Lookup>,
    /// The inputs as far as they are read.
    inputs: Vec<input::Input>,
}

impl<'a> StartingContext<'a> {
    fn new(opts: &'a Options<'a>, deadline: &'a Deadline, control: &'a CancellationToken) -> Self {
        Self {
            control,
            opts,
            deadline,
            supplied: None,
            stored: HashMap::new(),
            inputs: Vec::new(),
        }
    }

    async fn supplied(&mut self, arg: &str) -> Result<&Context> {
        if self.supplied.is_none() {
            let _pasting = (arg == "-" && prompt::interactive()).then(|| self.deadline.hold());
            self.supplied = Some(context::supplied(arg, "--context").await?);
        }
        Ok(self.supplied.as_ref().expect("context was read"))
    }

    /// Never let withheld context look like an empty store, either when
    /// deciding whether to skip a candidate or when starting the chosen call.
    /// Explicit one-call context bypasses both lookups.
    async fn key_for_lookup(&self, binding: &Binding) -> Result<Option<store::Key>> {
        let doc = self.opts.doc;
        if doc == "-" {
            return Ok(None);
        }
        if !binding.document().uses_native_references() {
            return store::Key::from_source(doc, &binding.source()).map(Some);
        }
        const HINT: &str = "choose one --binding and supply the intended server with \
                            --context @FILE for this call. Use an empty object to accept \
                            the binding's defaults";
        let source = binding.source_key();
        if store::Store::has_marker_for_call(doc, source, &self.deadline.waiting_for_lock)
            .await
            .map_err(|error| error.hint(HINT))?
        {
            let message = format!(
                "native references prevent ob from using saved context for source {}. \
                 The destination is uncertain, nothing sent",
                text::visible(source)
            );
            return Err(crate::native::unsupported(message).hint(HINT.into()).into());
        }
        Ok(None)
    }

    async fn lookup(&mut self, key: &store::Key) -> SelectionResult<&store::Lookup> {
        Ok(match self.stored.entry(key.source.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                match store::Store::lookup_for_call(key.clone(), &self.deadline.waiting_for_lock)
                    .await?
                {
                    store::CallLookup::Current(lookup) => entry.insert(lookup),
                    store::CallLookup::Replaced(new) => {
                        return Err(SelectionError::Replaced(Box::new(new)));
                    }
                }
            }
        })
    }

    fn replaced(&mut self, new: store::Replacement) -> ConformantDocument {
        self.stored.clear();
        self.stored
            .insert(new.key.source, store::Lookup::Found(new.found));
        new.document
    }

    async fn unavailable(
        &mut self,
        binding: &Binding,
        provider: &Provider,
        alternatives: bool,
    ) -> SelectionResult<Option<Unavailable>> {
        let check = |context| {
            provider.check_invocation_binding(
                binding.document(),
                binding.key(),
                context,
                self.control,
            )
        };
        let check = match check(None) {
            InvocationBindingCheck::Checked(check) => check,
            InvocationBindingCheck::Refused(why) if alternatives => {
                kinds::BindingCheck::Uncallable(why)
            }
            InvocationBindingCheck::Refused(_) => return Ok(None),
            InvocationBindingCheck::NeedsContext { problem, relayed } => {
                let supplied = if let Some(arg) = self.opts.context {
                    if arg == "-" && self.supplied.is_none() {
                        let Some(read) = input::ahead(&self.opts.inputs).await else {
                            return Err(empty_input(self.opts, &binding.operation()).await.into());
                        };
                        self.inputs = read;
                    }
                    Some(self.supplied(arg).await?.clone())
                } else if let Some(key) = self.key_for_lookup(binding).await? {
                    match self.lookup(&key).await? {
                        store::Lookup::Found(found) => {
                            Some(found.for_operation(binding.operation_key())?)
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                match supplied.as_ref().map(|context| check(Some(context))) {
                    Some(InvocationBindingCheck::Checked(check)) => check,
                    Some(InvocationBindingCheck::Refused(why)) if alternatives => {
                        kinds::BindingCheck::Uncallable(why)
                    }
                    Some(InvocationBindingCheck::Refused(_)) => return Ok(None),
                    _ if relayed && !alternatives => return Ok(None),
                    _ => kinds::BindingCheck::Problem(problem),
                }
            }
        };
        Ok(Unavailable::from_check(binding, check))
    }
}

async fn select<'a, 'ctx: 'a>(
    op: &Operation,
    bindings: Vec<Binding>,
    registry: &'a Registry,
    invoker: &Invoker<'_>,
    context: &mut StartingContext<'ctx>,
    warnings: &'a Warnings,
) -> SelectionResult<Call<'a>> {
    let opts = context.opts;
    let deadline = context.deadline;
    let named = named_bindings(registry, op, &bindings, opts)?;
    if named.is_empty()
        && let [binding] = bindings.as_slice()
        && let Some(provider) = registry.for_invoke(binding.source().kind())
        && let Some(reason) = context.unavailable(binding, provider, false).await?
    {
        let mut error = Error::new(
            NO_BINDING,
            "ERR_BINDING_NOT_FOUND",
            format!(
                "{} has no binding this ob can invoke",
                text::visible(op.key())
            ),
        );
        let hint = reason.repair(opts.doc);
        reason.explain(&mut error, opts.doc);
        return Err(error.hint(hint).into());
    }
    let mut passed_over = String::new();
    let binding = if !named.is_empty() {
        let selected = select_named(registry, op, context, &named, &mut passed_over).await?;
        invoker
            .select(
                op.document(),
                &OperationAddress::Binding(selected.key().into()),
            )
            .map_err(|e| selection_error(registry, op, opts, &named, e.code()))?
    } else if bindings.len() > 1
        && bindings
            .iter()
            .any(|b| registry.can_act_on(b.source().kind()))
    {
        let mut candidates = Candidates::default();
        for binding in bindings {
            match invoke_provider(registry, &binding) {
                Some(provider) => match context.unavailable(&binding, provider, true).await? {
                    Some(reason) => candidates.unavailable.push(reason),
                    None => candidates.callable.push(binding),
                },
                None => candidates
                    .unavailable
                    .push(Unavailable::Unsupported(binding)),
            }
        }
        if candidates.callable.len() != 1 {
            return Err(candidates.selection(registry, op, opts, None).into());
        }
        let hints: std::collections::BTreeSet<_> = candidates
            .unavailable
            .iter()
            .filter(|reason| !matches!(reason, Unavailable::Unsupported(_)))
            .filter_map(|reason| reason.hint(opts.doc))
            .collect();
        for reason in candidates.unavailable.into_iter().map(|r| r.describe(true)) {
            passed_over.push_str("; ");
            passed_over.push_str(&reason);
        }
        for hint in hints {
            passed_over.push_str("\nhint: ");
            passed_over.push_str(&hint);
        }
        candidates.callable.pop().expect("one callable binding")
    } else {
        invoker
            .select(
                op.document(),
                &OperationAddress::Operation {
                    name: op.key().into(),
                    selection: None,
                },
            )
            .map_err(|e| {
                let mut error = selection_error(registry, op, opts, &[], e.code());
                if opts.frames && e.code() != "ERR_BINDING_SELECTION_REQUIRED" {
                    error.frame.data = e.data().cloned();
                }
                error
            })?
    };
    let provider = registry.for_invoke(binding.source().kind());
    opts.selected_binding.set(Some(SelectedBinding {
        key: binding.key().to_owned(),
        source: binding.source_key().to_owned(),
        diagnostic: provider
            .filter(|_| opts.json)
            .and_then(|p| p.binding_diagnostic(&binding)),
    }));
    if opts.frames {
        opts.first_binding.set(Some(binding.key().to_owned()));
    }
    let provider = provider.ok_or_else(|| {
        Error::new(
            NO_BINDING,
            "ERR_BINDING_NOT_FOUND",
            "the selected kind cannot invoke",
        )
    })?;
    deadline.kind.replace(Some(provider.kind().to_owned()));
    Ok(Call {
        opts,
        operation: op.key().to_owned(),
        binding,
        passed_over,
        provider,
        deadline,
        warnings,
        lookup_key: None,
        other_entry: Default::default(),
        stored: Default::default(),
        stored_answer: Cell::new(false),
        candidates: Default::default(),
        renewal_places: RefCell::default(),
        replaced: Default::default(),
        narrowed: Default::default(),
        asked: Default::default(),
        looked_elsewhere: Default::default(),
        copy_of: Default::default(),
    })
}

async fn execute(
    call: &Call<'_>,
    op: &Operation,
    registry: &Rc<Registry>,
    invoker: &Invoker<'_>,
    mut inputs: Vec<input::Input>,
    mut context: Option<Context>,
    control: &CancellationToken,
) -> Result<u8> {
    let opts = call.opts;
    let initial_context = context.clone();
    let mut held = call.held(context.as_ref());
    let mut rejected = false;
    // Preflight is advisory: the live call's challenge decides. Ask it first
    // only for --preflight, or at a terminal before streamed input is sent,
    // so what it predicts is acquired before the rest of the stream is read.
    let streamed = inputs.iter().any(|i| matches!(i, input::Input::Stream(_)));
    if opts.preflight || streamed && opts.may_ask() {
        let predicted = call
            .preflight(invoker, control, &mut context, &mut held)
            .await;
        if let Some(status) = predicted? {
            return Ok(status);
        }
    }
    if opts.timeout.is_some() {
        call.deadline
            .selected
            .set(Some((call.binding.clone(), registry.clone())));
    }
    loop {
        held.carry(context.as_ref());
        let request = call.request(context.clone());
        let invocation = invoker
            .invoke(request, control.clone())
            .map_err(|e| Error::usage(e.to_string()))?;
        let answer = crate::install::answer::Answer::binding(
            call.provider.origin(),
            openbindings_invocation::INVOKE_BINDING,
            &call.binding,
            context.as_ref(),
        )
        .map_err(|e| Error::usage(e.to_string()))?;
        let sent = input::Sent::new();
        let observed = invocation.control();
        let (outcome, mut explanation) = kinds::observe_attempt(
            opts.may_ask(),
            context.as_ref().map(|ctx| ctx.value().value().clone()),
            async {
                if context.is_none() && opts.context.is_none() && call.stored.get().is_none() {
                    kinds::Exchange::unconfigured_source(
                        call.binding.source_key(),
                        call.other_entry.get(),
                        stored_for_other_document(call.lookup_key.clone()),
                    );
                }
                let mut advice = Advice {
                    call,
                    context: context.as_ref(),
                    initial_context: initial_context.as_ref(),
                    keep_context: false,
                };
                let result = crate::install::answer::run(
                    answer,
                    call.deadline.dispatches.observe(drive(
                        invocation,
                        &mut inputs,
                        &advice,
                        op,
                        &sent,
                        &mut held.pending,
                    )),
                )
                .await;
                if let Some(pending) = held.pending.take()
                    && !matches!(&result, Ok((Some(e), _)) if e.code() == "CONTEXT_REQUIRED")
                {
                    if pending.was_used() {
                        pending.save(call)?;
                    } else if matches!(&result, Ok((Some(e), _)) if e.code() == "ERR_REFUSED") {
                        call.warnings.warn(Warning::new(
                            "the answer was not stored because no request carried it",
                        ));
                    }
                }
                let (outcome, outputs) = result?;
                if outcome.is_some() && kinds::openapi_runtime_media_repair(&observed) {
                    advice.keep_context = advice.stored_for_readd().await;
                }
                let end = kinds::CallEnd::Invocation {
                    completed_without_output: outcome.is_none() && outputs == 0,
                    error: outcome.as_ref(),
                    control: &observed,
                };
                let explanation = call.provider.explain(end, Some(&advice));
                Ok::<_, Error>((outcome, explanation))
            },
        )
        .await?;
        // An answer can fail locally. Report a retry only after dispatch.
        if rejected && let Some(note) = &explanation.retry_note {
            call.say_change(text::visible(note).into_owned());
            rejected = false;
        }
        match outcome {
            None => {
                for hint in &explanation.hints {
                    crate::output::diagnostic(
                        &mut crate::output::stderr(),
                        "hint",
                        text::visible(hint),
                    )?;
                }
                let show_notes = !opts.json || explanation.success_note.is_none();
                if show_notes {
                    for line in explanation.notes {
                        writeln!(crate::output::stderr(), "{}", text::visible(&line))?;
                    }
                }
                call.report_success(explanation.success_note)?;
                return Ok(0);
            }
            Some(error) => {
                // A challenge is the binding's, unless the kind carrying the
                // call to a delegate raised it, which no answer reaches.
                let carrier = call.provider.carrier(&error);
                let mut challenge = error.context_required().filter(|_| carrier.is_none());
                if let Some((retry, original)) = held.renewed.take()
                    && retry_refused(
                        error.code(),
                        challenge.is_some(),
                        &explanation,
                        &retry.place,
                    )
                    && let Some(key) = &call.lookup_key
                {
                    store::Store::configured()?.discard(key, &retry, call.warnings)?;
                    held.withhold(std::slice::from_ref(&retry.place))?;
                    // The kind may refuse the new credential before it can send it.
                    // The earlier service rejection still supplies the challenge.
                    if challenge.is_none()
                        && carrier.is_none()
                        && !explanation.service_answered
                        && !call.deadline.emitted.get()
                        && !call.deadline.dispatches.may_have_taken_effect()
                    {
                        explanation.context_refused = true;
                        challenge = Some(original);
                    }
                }
                if !explanation.service_answered
                    && let Some(ch) = &challenge
                {
                    if let Some(error) = call.refused_choice(&held, ch, &explanation) {
                        return Err(error);
                    }
                    if let Some((missing, effective)) =
                        call.stored_challenge(ch, context.as_ref(), control)
                    {
                        explanation = call.explain_challenge(&missing, Some(&effective));
                        context = Some(effective);
                        challenge = Some(missing);
                    }
                }
                if let Some(challenge) = challenge {
                    if explanation.request_rejected {
                        rejected = true;
                        call.deadline.dispatches.rejected_last();
                        call.deadline
                            .reprompt_diagnostic
                            .set(explanation.diagnostic.clone());
                    }
                    let next = call
                        .acquire(&challenge, context.as_ref(), &explanation, &mut held)
                        .await;
                    call.deadline.reprompt_diagnostic.take();
                    context = Some(next.map_err(|mut e| {
                        if e.code == "CONTEXT_REQUIRED" {
                            e.report.context_rejected = context.is_some();
                            e.report.challenge = Some(challenge.value().value().clone());
                            e.report.diagnostic = explanation.diagnostic;
                            if !e.report.terminal_eof {
                                e.report.text_details.extend(explanation.text_details);
                                e.report.text_details.extend(
                                    opts.context_note(explanation.context_note.as_ref())
                                        .cloned(),
                                );
                            }
                            e.hints.extend(explanation.hints);
                            e.details.extend(
                                explanation
                                    .details
                                    .iter()
                                    .map(|line| text::visible(line).into_owned()),
                            );
                        }
                        e
                    })?);
                } else {
                    let mut err = terminal(
                        &error,
                        false,
                        true,
                        call,
                        carrier.as_ref(),
                        Some(&explanation),
                    );
                    // The binding's own refusal of a call that gave it
                    // nothing, where the operation needs something, not
                    // that of a delegate's binding, which carries another
                    // operation's input.
                    if error.code() == "ERR_REFUSED"
                        && opts.inputs.is_empty()
                        && err.hints.is_empty()
                        && carrier.is_none()
                        && needs_input(op)
                    {
                        err.hints.extend(input_hint(opts, op));
                    }
                    if explanation.unreached
                        || (explanation.attempt_timed_out
                            || explanation.connection_lost_before_response)
                            && !call.deadline.emitted.get()
                            && err.report.may_have_taken_effect == Some(false)
                    {
                        other_bindings(&mut err, opts, &call.binding, registry);
                    }
                    return Err(err);
                }
            }
        }
    }
}

/// Why ob does not answer a challenge from what it holds when that changes
/// the value the caller gave at `place`.
fn changes(place: &str) -> String {
    format!(
        "the context gives a {} the binding does not accept, and ob does not choose another in its place",
        text::visible(place)
    )
}
/// Whether the operation's input schema establishes that a call must give
/// more than the empty object, which is what ob itself can tell of one that
/// gave nothing (choice 77).
fn needs_input(op: &Operation) -> bool {
    JsonValue::parse("{}").is_ok_and(|empty| crate::values::Side::input(op).fails(&empty))
}
/// The refusal of --input arguments that hold no JSON value. An empty file or
/// pipe, as an earlier step that failed leaves, must not become a call with no
/// input.
async fn empty_input(opts: &Options<'_>, op: &Operation) -> Error {
    // Ctrl-C ends the writer of a pipe too: the signal is the answer.
    tokio::task::yield_now().await;
    let said = match opts.inputs.as_slice() {
        [arg] => format!("{} holds", crate::values::label("--input", None, arg)),
        _ => "the --input arguments hold".into(),
    };
    let hint = input_hint(opts, op).filter(|_| needs_input(op));
    let hint = hint.unwrap_or("supply one, or leave --input out to call with no input".into());
    let mut error = Error::usage(format!("{said} no JSON value")).hint(hint);
    error.report.code = Some("ERR_INPUT_UNREADABLE");
    error
}
/// The command that shows what the operation takes, when it states an input
/// schema: the operation's view, or, where the input is only a reference to
/// a schema of the document, that schema's.
fn input_hint(opts: &Options<'_>, op: &Operation) -> Option<String> {
    if op.document().uses_native_references() {
        let schema = op.input()?;
        return Some(format!(
            "check the input against {}#{} using ob validate --native-draft and the same registrations",
            text::visible(schema.native_uri().unwrap_or("<consumer>")),
            text::at(&schema.location().pointer)
        ));
    }
    let input = op.input()?.json();
    let mut members = input.view().members().into_iter().flatten();
    let named = members
        .next()
        .filter(|m| members.next().is_none() && m.name.as_str() == Some("$ref"))
        .and_then(|m| m.value.as_str()?.strip_prefix("#/schemas/"))
        .filter(|key| op.document().schema(key).is_some());
    let (part, what) = match named {
        Some(key) => (
            format!("schemas/{key}"),
            format!("the input schema of {}", text::visible(op.key())),
        ),
        None => (op.key().to_owned(), "its input schema".to_owned()),
    };
    Some(format!(
        "ob show {} {} shows {what}. Supply an input that satisfies it",
        copyable(opts.doc),
        text::shell(&part)
    ))
}
/// The bindings --binding names, in order: each name is the key of one of
/// the operation's bindings, or the key of a source through which the
/// operation has exactly one binding, which it then names (choice 65).
/// Naming a source through which the operation has several is refused
/// (exit 3) with each of them listed, since a source's key never makes ob
/// choose among bindings. Any other name is left for the selection, whose
/// error says what it names.
fn named_bindings(
    registry: &Registry,
    op: &Operation,
    all: &[Binding],
    opts: &Options<'_>,
) -> Result<Vec<String>> {
    let mut named = Vec::with_capacity(opts.bindings.len());
    for name in &opts.bindings {
        let through: Vec<_> = all.iter().filter(|b| b.source_key() == name).collect();
        let binding = all.iter().any(|b| b.key() == name);
        match through[..] {
            [one] if !binding => named.push(one.key().to_owned()),
            [_, _, ..] if !binding => {
                let candidates = Candidates::of(registry, through.into_iter().cloned());
                return Err(candidates.selection(registry, op, opts, Some(name)));
            }
            _ => named.push(name.clone()),
        }
    }
    Ok(named)
}
/// Admit the whole list, then examine its bindings in caller order.
async fn select_named(
    registry: &Registry,
    op: &Operation,
    context: &mut StartingContext<'_>,
    named: &[String],
    passed_over: &mut String,
) -> SelectionResult<Binding> {
    const CODE: &str = "ERR_BINDING_NOT_FOUND";
    let opts = context.opts;
    let binding = |name: &String| {
        op.document()
            .binding(name)
            .filter(|binding| binding.operation_key() == op.key())
    };
    let Some(bindings) = named.iter().map(binding).collect::<Option<Vec<_>>>() else {
        return Err(selection_error(registry, op, opts, named, CODE).into());
    };
    let alternatives = named.windows(2).any(|pair| pair[0] != pair[1]);
    let mut seen = std::collections::HashSet::new();
    let mut skipped = Vec::new();
    let mut check_sources = Vec::new();
    let mut problems = Vec::new();
    let mut unsupported = false;
    for binding in bindings {
        if !seen.insert(binding.key().to_owned()) {
            continue;
        }
        let Some(provider) = invoke_provider(registry, &binding) else {
            skipped.push(unsupported_binding(&binding));
            problems.push(unsupported_problem(&binding));
            unsupported = true;
            continue;
        };
        if let Some(reason) = context
            .unavailable(&binding, provider, alternatives)
            .await?
        {
            let hint = reason.repair(opts.doc);
            skipped.push(reason.describe(true));
            problems.push(reason.report(&hint));
            if !check_sources.contains(&hint) {
                check_sources.push(hint);
            }
            continue;
        }
        for reason in skipped {
            passed_over.push_str("; ");
            passed_over.push_str(&reason);
        }
        for hint in check_sources {
            passed_over.push_str("\nhint: ");
            passed_over.push_str(&hint);
        }
        return Ok(binding);
    }
    if check_sources.is_empty() {
        return Err(selection_error(registry, op, opts, named, CODE).into());
    }
    let key = text::visible(op.key());
    let message = if op.bindings().len() == 1 {
        format!("{key} has no binding this ob can invoke")
    } else {
        format!("this ob cannot invoke any of the named bindings of {key}")
    };
    let mut error = Error::new(NO_BINDING, CODE, message);
    error.details = skipped;
    error.report.problems = problems;
    error.hints = check_sources;
    if unsupported {
        error.hints.push(KIND_HINT.into());
    }
    Err(error.into())
}

/// The status of ERR_BINDING_NOT_FOUND, one for every case (STYLE S13): the
/// operation has no binding ob can use, as named or as the document gives
/// them, so ob could not do what was asked as given, like a name that
/// identifies no operation (exit 2). Several to choose from
/// (ERR_BINDING_SELECTION_REQUIRED) is a refusal instead (exit 3).
const NO_BINDING: u8 = 2;
fn selection_error(
    registry: &Registry,
    op: &Operation,
    opts: &Options<'_>,
    named: &[String],
    code: &str,
) -> Error {
    let key = text::visible(op.key());
    let all = ordered_bindings(op);
    for name in named {
        if all.iter().any(|b| b.key() == name) {
            continue;
        }
        if let Some(other) = op.document().binding(name) {
            let mut err = Error::new(
                NO_BINDING,
                code,
                format!(
                    "{} is a binding of {}, not of {key}",
                    text::visible(name),
                    text::visible(other.operation_key())
                ),
            );
            // The next step is the call through the operation's own
            // bindings, as a choice among several gives it.
            if all.is_empty() {
                err.message.push_str(&format!("; {key} has no bindings"));
                err.hints = crate::compare::bind(opts.doc, &[op.key()]);
            } else {
                next_calls(&mut err, registry, op, &all, opts, named);
            }
            return err;
        }
        let mut err = Error::new(
            NO_BINDING,
            code,
            format!("{key} has no binding named {}", quoted(name)),
        );
        // --binding takes a binding's key or its source's key (choice 65),
        // so a close match is looked for among both, bindings first.
        let mut names: Vec<&str> = all.iter().map(Binding::key).collect();
        for b in &all {
            if !names.contains(&b.source_key()) {
                names.push(b.source_key());
            }
        }
        if let Some(key) = crate::names::closest(name, names) {
            err.report.suggestion = Some(key.to_owned());
            err.hints
                .push(format!("did you mean {}?", text::visible(key)));
        } else if all.is_empty() {
            err.message.push_str(&format!("; {key} has no bindings"));
            err.hints = crate::compare::bind(opts.doc, &[op.key()]);
        } else {
            // With no close match, the error lists what there is to name.
            err.report.candidates = all.iter().map(|b| b.key().to_owned()).collect();
            err.details = binding_rows(registry, &all);
        }
        return err;
    }
    if code != "ERR_BINDING_SELECTION_REQUIRED" {
        let mut details = Vec::new();
        let consumers = consumers(op);
        let message = if all.is_empty() && !consumers.is_empty() {
            // A dependency is where the described software calls the
            // operation (§5.4), not a way for anyone to call it.
            format!(
                "{key} has no bindings; the document only consumes it, through {} {}",
                if consumers.len() == 1 {
                    "dependency"
                } else {
                    "dependencies"
                },
                consumers.join(", ")
            )
        } else if all.is_empty() {
            format!("{key} has no bindings")
        } else {
            // Every name is one of the operation's bindings by now, each
            // counted once however often and by whichever key it was named.
            let mut chosen: Vec<Binding> = Vec::new();
            for b in named
                .iter()
                .filter_map(|n| all.iter().find(|b| b.key() == n))
            {
                if !chosen.iter().any(|c| c.key() == b.key()) {
                    chosen.push(b.clone());
                }
            }
            // With none named, it is the operation's own that ob cannot
            // invoke: each with its kind, which says why.
            let tried = if named.is_empty() { &all } else { &chosen };
            if let [one] = tried.as_slice() {
                format!(
                    "this ob cannot invoke {}, whose kind is {}",
                    text::visible(one.key()),
                    text::visible(one.source().kind())
                )
            } else {
                details = binding_rows(registry, tried);
                if named.is_empty() {
                    format!("{key} has no binding this ob can invoke")
                } else {
                    format!("this ob cannot invoke any of the named bindings of {key}")
                }
            }
        };
        let mut err = Error::new(NO_BINDING, code, message);
        err.details = details;
        if all.is_empty() {
            err.hints = crate::compare::bind(opts.doc, &[op.key()]);
        } else {
            next_calls(&mut err, registry, op, &all, opts, named);
        }
        return err;
    }
    Candidates::of(registry, all).selection(registry, op, opts, None)
}

fn binding_count(count: usize) -> String {
    let noun = if count == 1 { "binding" } else { "bindings" };
    format!("{count} {noun}")
}

#[derive(Default)]
struct Candidates {
    callable: Vec<Binding>,
    unavailable: Vec<Unavailable>,
}

enum Unavailable {
    Unsupported(Binding),
    Uncallable {
        key: String,
        source: String,
        location: Option<String>,
        why: kinds::Uncallable,
    },
    Problem {
        key: String,
        source: String,
        location: Option<String>,
        problem: kinds::BindingProblem,
    },
}

impl Unavailable {
    fn key(&self) -> &str {
        match self {
            Self::Unsupported(binding) => binding.key(),
            Self::Problem { key, .. } | Self::Uncallable { key, .. } => key,
        }
    }

    fn from_check(binding: &Binding, check: kinds::BindingCheck) -> Option<Self> {
        let key = binding.key().to_owned();
        let source = binding.source_key().to_owned();
        let location = || {
            Some(
                binding
                    .source()
                    .data()?
                    .get("location")?
                    .as_str()?
                    .to_owned(),
            )
        };
        match check {
            kinds::BindingCheck::Uncallable(why) => Some(Self::Uncallable {
                key,
                source,
                location: location(),
                why,
            }),
            kinds::BindingCheck::Problem(problem) => Some(Self::Problem {
                key,
                source,
                location: location(),
                problem,
            }),
            _ => None,
        }
    }

    fn hint(&self, doc: &str) -> Option<String> {
        let (source, location, problem) = match self {
            Self::Unsupported(_) => return Some(KIND_HINT.into()),
            Self::Problem {
                source,
                location,
                problem,
                ..
            } => (source, location, problem),
            Self::Uncallable {
                source,
                location,
                why,
                ..
            } => (source, location, why.problem.as_ref()?),
        };
        Some(problem.hint.clone().unwrap_or_else(|| {
            problem.source_remedy().map_or_else(
                || crate::sources::check_source_hint(doc, source),
                |remedy| {
                    crate::sources::source_repair_hint(remedy, doc, source, location.as_deref())
                },
            )
        }))
    }

    fn repair(&self, doc: &str) -> String {
        self.hint(doc).unwrap_or_else(|| {
            let source = match self {
                Self::Problem { source, .. } | Self::Uncallable { source, .. } => source,
                Self::Unsupported(binding) => binding.source_key(),
            };
            crate::sources::check_source_hint(doc, source)
        })
    }

    fn describe(&self, selecting: bool) -> String {
        match self {
            Self::Unsupported(binding) => unsupported_binding(binding),
            Self::Uncallable { key, why, .. } => {
                let key = text::visible(key);
                match &why.problem {
                    Some(problem) if selecting && problem.source_remedy().is_none() => {
                        let message = text::visible(problem.message());
                        match problem_location(problem, &message) {
                            Some(at) => format!("this ob cannot call {key} at {at}: {message}"),
                            None => format!("this ob cannot call {key}: {message}"),
                        }
                    }
                    Some(problem) if selecting || problem.source_remedy().is_some() => {
                        let message = located_problem(problem, problem.message());
                        format!("this ob cannot call {key}: {message}")
                    }
                    Some(problem) => {
                        located_problem(problem, &why.sentence(&format!("binding {key}'s data")))
                    }
                    None if selecting => format!("this ob cannot call {key} ({})", why.reason),
                    None => why.sentence(&format!("binding {key}'s data")),
                }
            }
            Self::Problem { key, problem, .. } => {
                let key = text::visible(key);
                let problem_message = kinds::openapi_invocation_problem_message(problem);
                if problem.remedy().is_some() {
                    let message = text::visible(&problem_message);
                    if let Some(at) = problem_location(problem, &message) {
                        return format!("this ob cannot invoke {key} at {at}: {message}");
                    }
                }
                let message = located_problem(problem, &problem_message);
                format!("this ob cannot invoke {key}: {message}")
            }
        }
    }

    fn report(&self, step: &str) -> crate::json::Json {
        use crate::json::Json;
        let (key, source, at, code, message, problem) = match self {
            Self::Unsupported(binding) => return unsupported_problem(binding),
            Self::Problem {
                key,
                source,
                problem,
                ..
            } => (
                key,
                source,
                problem.at(),
                problem.code.as_str(),
                kinds::openapi_invocation_problem_message(problem).into_owned(),
                Some(problem),
            ),
            Self::Uncallable {
                key, source, why, ..
            } => match &why.problem {
                Some(problem) => (
                    key,
                    source,
                    problem.at(),
                    problem.code.as_str(),
                    problem.message().to_owned(),
                    Some(problem),
                ),
                None => (
                    key,
                    source,
                    why.at,
                    why.reason.as_str(),
                    why.sentence("the binding's data"),
                    None,
                ),
            },
        };
        let location = problem
            .and_then(kinds::BindingProblem::source_remedy)
            .map_or_else(
                || {
                    let pointer = format!("/bindings/{}/data{at}", challenge::token(key));
                    Json::Line(vec![("pointer", Json::string(pointer))])
                },
                |remedy| crate::findings::source_location(remedy, source),
            );
        let mut fields = vec![
            ("location", location),
            ("code", Json::string(code)),
            ("message", Json::string(message)),
            ("source", Json::string(source)),
            ("binding", Json::string(key)),
            ("step", Json::string(step)),
        ];
        if let Some(remedy) = problem.and_then(kinds::BindingProblem::remedy) {
            fields.push(("remedy", Json::from(remedy)));
        }
        Json::Object(fields)
    }

    fn explain(&self, error: &mut Error, doc: &str) {
        error.details.push(self.describe(false));
        error.report.problems.push(self.report(&self.repair(doc)));
    }
}

/// A remedy can name a source member while the binding-relative pointer is
/// empty. Show the applicable location once.
fn located_problem(problem: &kinds::BindingProblem, message: &str) -> String {
    let message = text::visible(message);
    match problem_location(problem, &message) {
        Some(at) => format!("{message} (at {at})"),
        None => message.into_owned(),
    }
}

fn problem_location(problem: &kinds::BindingProblem, message: &str) -> Option<String> {
    let at = match problem.source_remedy() {
        Some(remedy) if remedy.kind == "resource" => text::resource_url(&remedy.target),
        Some(remedy) => text::visible(&remedy.target),
        None => text::visible(problem.at()),
    };
    (!at.is_empty()
        && !message.split_whitespace().any(|part| {
            part == at || part.trim_matches(['"', '\'', '`', '(', ')', ',', '.']) == at
        }))
    .then(|| at.into_owned())
}

fn invoke_provider<'a>(registry: &'a Registry, binding: &Binding) -> Option<&'a Provider> {
    registry
        .for_invoke(binding.source().kind())
        .filter(|provider| provider.invoker().is_some())
}

fn unsupported_binding(binding: &Binding) -> String {
    format!(
        "this ob cannot invoke {}, whose kind is {}",
        text::visible(binding.key()),
        text::visible(binding.source().kind())
    )
}

const KIND_HINT: &str = "ob kind shows the kinds this ob supports, and for what";

fn unsupported_problem(binding: &Binding) -> crate::json::Json {
    use crate::json::Json;
    let source = binding.source_key();
    let pointer = format!("/sources/{}/kind", challenge::token(source));
    Json::Object(vec![
        (
            "location",
            Json::Line(vec![("pointer", Json::string(pointer))]),
        ),
        ("code", Json::string("ERR_BINDING_NOT_FOUND")),
        ("message", Json::string(unsupported_binding(binding))),
        ("binding", Json::string(binding.key())),
        ("source", Json::string(source)),
        ("step", Json::string(KIND_HINT)),
    ])
}

impl Candidates {
    fn of(registry: &Registry, bindings: impl IntoIterator<Item = Binding>) -> Self {
        let mut result = Self::default();
        for binding in bindings {
            let Some(provider) = invoke_provider(registry, &binding) else {
                result.unavailable.push(Unavailable::Unsupported(binding));
                continue;
            };
            let check = provider.check_binding(binding.document(), binding.key());
            if let Some(reason) = Unavailable::from_check(&binding, check) {
                result.unavailable.push(reason);
            } else {
                result.callable.push(binding);
            }
        }
        result
    }

    fn selection(
        mut self,
        registry: &Registry,
        op: &Operation,
        opts: &Options<'_>,
        source: Option<&str>,
    ) -> Error {
        let key = text::visible(op.key());
        let through = source
            .map(|s| format!(" through source {}", text::visible(s)))
            .unwrap_or_default();
        if self.callable.is_empty() {
            let mut err = Error::new(
                NO_BINDING,
                "ERR_BINDING_NOT_FOUND",
                format!("{key} has no binding this ob can invoke{through}"),
            );
            let mut other_candidates = None;
            if let Some(source) = source {
                let ordered = ordered_bindings(op);
                let others = ordered.iter().filter(|b| b.source_key() != source).cloned();
                let mut others = Candidates::of(registry, others);
                if others.callable.is_empty() {
                    self.unavailable.append(&mut others.unavailable);
                    let positions: std::collections::HashMap<_, _> = ordered
                        .iter()
                        .enumerate()
                        .map(|(index, binding)| (binding.key(), index))
                        .collect();
                    self.unavailable
                        .sort_by_key(|reason| positions[reason.key()]);
                } else {
                    other_candidates = Some(others);
                }
            }
            for reason in self.unavailable {
                reason.explain(&mut err, opts.doc);
                let hint = reason.repair(opts.doc);
                if !err.hints.contains(&hint) {
                    err.hints.push(hint);
                }
            }
            if let Some(others) = other_candidates {
                others.offer(&mut err, opts, &[]);
            }
            no_call_hint(&mut err, registry, op, opts);
            return err;
        }
        let count = binding_count(self.callable.len());
        let qualifier = if source.is_some() && self.unavailable.is_empty() {
            ""
        } else {
            " this ob can invoke"
        };
        let choice = if self.callable.len() == 1 {
            "select it"
        } else {
            "choose one"
        };
        let message = format!("{key} has {count}{qualifier}{through}; {choice} with --binding");
        let mut err = Error::new(3, "ERR_BINDING_SELECTION_REQUIRED", message);
        err.report.candidates = self.callable.iter().map(|b| b.key().to_owned()).collect();
        if opts.frames {
            let keys = &err.report.candidates;
            match JsonValue::from_serializable(&std::collections::BTreeMap::from([(
                "candidates",
                keys,
            )])) {
                Ok(data) => err.frame.data = Some(data),
                Err(error) => return Error::usage(error.to_string()),
            }
        }
        err.details = binding_rows(registry, &self.callable);
        for reason in self.unavailable {
            if matches!(reason, Unavailable::Unsupported(_)) {
                err.report.problems.push(reason.report(KIND_HINT));
            } else {
                reason.explain(&mut err, opts.doc);
            }
        }
        err.hints = self.callable.iter().map(|b| opts.retry(b)).collect();
        err
    }

    fn offer(self, err: &mut Error, opts: &Options<'_>, named: &[Binding]) {
        for reason in self.unavailable {
            if matches!(reason, Unavailable::Unsupported(_)) {
                err.report.problems.push(reason.report(KIND_HINT));
            } else {
                reason.explain(err, opts.doc);
            }
        }
        for b in self.callable {
            err.report.candidates.push(b.key().to_owned());
            err.hints
                .push(opts.retry_after(&b, named.iter().map(Binding::source_key)));
        }
    }
}
/// The next step after naming no binding this ob can invoke: the call
/// again through each of the operation's bindings it can invoke (STYLE S6),
/// or, with none, the kind listing or the binding-data check.
fn next_calls(
    err: &mut Error,
    registry: &Registry,
    op: &Operation,
    all: &[Binding],
    opts: &Options<'_>,
    named: &[String],
) {
    let named: Vec<_> = named
        .iter()
        .filter_map(|name| op.document().binding(name))
        .collect();
    Candidates::of(registry, all.iter().cloned()).offer(err, opts, &named);
    no_call_hint(err, registry, op, opts);
}

fn no_call_hint(err: &mut Error, registry: &Registry, op: &Operation, opts: &Options<'_>) {
    if err.hints.is_empty() {
        let unsupported = op
            .bindings()
            .iter()
            .any(|b| !registry.can_act_on(b.source().kind()));
        err.hints.push(if unsupported {
            KIND_HINT.into()
        } else {
            format!(
                "ob validate {} --kinds checks the binding data",
                copyable(opts.doc)
            )
        });
    }
}
/// One detail row per binding: its key, source and kind, and what is
/// shown but never used to choose (preference, deprecation) or how ob
/// would invoke it (a delegate).
fn binding_rows(registry: &Registry, bindings: &[Binding]) -> Vec<String> {
    let rows: Vec<_> = bindings
        .iter()
        .map(|b| {
            let source = b.source();
            let mut notes = vec![];
            if let Some(p) = b.preference() {
                notes.push(format!("preference {p}"));
            }
            if b.deprecated() == Some(true) {
                notes.push("deprecated".into());
            }
            if let Some(id) = registry
                .for_invoke(source.kind())
                .map(Provider::origin)
                .filter(|id| *id != "built-in")
            {
                notes.push(format!("through delegate {}", text::visible(id)));
            }
            [
                text::visible(b.key()).into_owned(),
                text::visible(source.key()).into_owned(),
                text::visible(source.kind()).into_owned(),
                notes.join(", "),
            ]
        })
        .collect();
    let widths = crate::output::widths(rows.iter().map(|row| row.as_slice()));
    rows.iter()
        .map(|row| crate::output::row(row, &widths).trim_end().to_owned())
        .collect()
}

/// As with the move offer, name a document only when exactly one qualifies.
struct OtherRecords {
    current: Vec<store::Key>,
    moved: Vec<store::Key>,
}

fn unique(mut records: Vec<store::Key>) -> Option<store::Key> {
    (records.len() == 1).then(|| records.pop().unwrap())
}

async fn records_elsewhere(key: store::Key) -> Result<OtherRecords> {
    read_on_worker(move || {
        let mut documents = std::collections::HashMap::new();
        let found = store::Store::configured()?.elsewhere(&key)?;
        let mut current = Vec::new();
        let mut moved = Vec::new();
        for record in found {
            match context::freshness(&record, &mut documents) {
                context::Freshness::Current { .. } => current.push(record),
                context::Freshness::Stale => moved.push(record),
                _ => {}
            }
        }
        Ok(OtherRecords { current, moved })
    })
    .await
}

async fn stored_for_other_document(key: Option<store::Key>) -> Option<String> {
    // The sending notice is advisory even when a record cannot be checked.
    let records = records_elsewhere(key?).await.ok()?;
    let record = unique(if records.current.is_empty() {
        records.moved
    } else {
        records.current
    })?;
    Some(context::as_typed(&record.document).into_owned())
}

struct Call<'a> {
    opts: &'a Options<'a>,
    /// The key of the operation called, for which a choice a person makes
    /// among the alternatives the kind elects between is stored.
    operation: String,
    binding: Binding,
    passed_over: String,
    provider: &'a Provider,
    deadline: &'a Deadline,
    warnings: &'a Warnings,
    /// The exact entry checked for stored context at the start of this call.
    lookup_key: Option<store::Key>,
    /// The store holds context for this source, acquired for another entry.
    other_entry: Cell<bool>,
    /// The context stored for the source when the call began, which ob
    /// context set would replace.
    stored: std::cell::OnceCell<Context>,
    /// The call stored an answer for this entry.
    stored_answer: Cell<bool>,
    /// The choices stored for the source's other operations, which ob
    /// offers where this operation offers the same ([prompt::held]).
    candidates: std::cell::OnceCell<store::Choices>,
    /// Credential paths from this call's record, considered together for one renewal.
    renewal_places: RefCell<Vec<String>>,
    /// ob has said that an answer it gave from what it holds replaced a
    /// choice the context made.
    replaced: Cell<bool>,
    narrowed: Cell<bool>,
    /// How many times ob has asked a person for context in this call.
    asked: Cell<usize>,
    /// ob has looked for context stored for this source's entry under
    /// another document ([Call::moved]).
    looked_elsewhere: Cell<bool>,
    copy_of: Cell<Option<String>>,
}
/// The most times ob asks a person for context in one call. A service that
/// rejects every answer would otherwise be asked, and sent a request,
/// without end, and a real one may lock the account; ob then stops with
/// the challenge and how to supply what it asks for.
const ASKS: usize = 3;
/// What a call holds for its source across its attempts: the context
/// stored for it or given by --context, with each answer added as its
/// challenge describes it ([context::merged]). An attempt after a challenge
/// carries only the answer, with what the call holds reused into it (I05,
/// panel-ob ruling 5); what the call holds answers the next challenge. A
/// call through a delegate holds nothing: ob gives a delegate no context
/// but each answer, once.
struct Held {
    values: Option<Context>,
    /// The choice in force: the one stored for the operation, then what a
    /// person answers in this call.
    choice: Option<Context>,
    /// Whether answers are kept: not for a delegate.
    keeps: bool,
    /// Each context an attempt carried, so ob never gives one again unasked.
    carried: Vec<Context>,
    pending: Option<SaveContext>,
    renewed: Option<(store::Renewed, ContextChallenge)>,
}

struct SaveContext {
    store: store::Store,
    key: store::Key,
    rest: Context,
    open: Vec<String>,
    choice: Option<Context>,
    acquired_renewals: store::AcquiredRenewals,
}

impl SaveContext {
    fn was_used(&self) -> bool {
        kinds::Exchange::sent_with_answer(self.rest.value().value()).unwrap_or(true)
    }
}

fn retry_refused(code: &str, challenge: bool, why: &kinds::Explanation, place: &str) -> bool {
    code == "ERR_REFUSED"
        || challenge
            && why.request_rejected
            && why
                .rejected
                .as_ref()
                .is_some_and(|r| r.held.iter().any(|p| p == place))
}

impl SaveContext {
    fn save(self, call: &Call<'_>) -> Result<()> {
        let choice = self.choice.as_ref().map(|c| (call.operation.as_str(), c));
        if let Some(stored) = self.store.merge(
            &self.key,
            &self.rest,
            &self.open,
            choice,
            &self.acquired_renewals,
        )? {
            context::stored_message(&stored, call.opts.doc, &self.key.source, false, None)?;
            call.stored_answer.set(true);
        } else {
            let doc = copyable(call.opts.doc);
            let source = text::shell(&self.key.source);
            let part = text::shell(&format!("sources/{}", self.key.source)).into_owned();
            call.warnings.warn(Warning::new(format!(
                "the answer for source {} was not stored because ob could no longer confirm the source entry",
                text::visible(&self.key.source)
            )).hints(vec![format!("check the entry with ob show {doc} {part}, then store the answer with ob context set {doc} {source} -")]));
        }
        Ok(())
    }
}

impl Held {
    /// What the call holds makes of the challenge unasked
    /// (panel-ob ruling 3): the one complete answer it and the schema make
    /// ([prompt::held]), unless an attempt carried exactly that already,
    /// which would only meet the same challenge again.
    fn unasked(
        &self,
        ch: &ContextChallenge,
        binding: &Binding,
        provider: &Provider,
        choices: Option<&store::Choices>,
        explicit: bool,
        note: impl FnOnce(String),
    ) -> Unasked {
        let found = prompt::held(
            ch,
            self.values.as_ref(),
            binding.document(),
            provider.choices(),
            choices
                .into_iter()
                .flatten()
                .filter(|(op, _)| op.as_str() != binding.operation_key()),
        );
        let Some((answer, lent)) = found else {
            return Unasked::Lacking;
        };
        if self.carried(&answer.value) {
            return Unasked::Given;
        }
        // An answer that gives another value where the caller gave one
        // changes the caller's choice. ob keeps explicit context and
        // replaces a stored choice only if the kind can name it.
        if let Some(held) = &self.values
            && let Some(place) = changed(
                held.value().value().view(),
                answer.value.value().value().view(),
            )
        {
            let source = binding.source().data();
            let carried = held.value().value();
            let answer_value = answer.value.value().value();
            if explicit
                || provider
                    .replaced(source.as_ref(), carried, answer_value)
                    .is_none()
            {
                return Unasked::Changes(place);
            }
        }
        if let Some(lent) = lent {
            note(lent);
        }
        Unasked::Next(answer)
    }
    /// An attempt is about to carry `context`.
    fn carry(&mut self, context: Option<&Context>) {
        self.carried.extend(context.cloned());
    }
    /// Whether an attempt carried `context` already.
    fn carried(&self, context: &Context) -> bool {
        let same = |c: &Context| c.value().value().semantic_eq(context.value().value());
        self.carried.iter().any(|c| same(c) == Some(true))
    }
    /// What the call holds, less the values at `places`, JSON Pointers
    /// into it that the kind asked ob to set aside.
    /// Everything else stays, and an answer may give them anew.
    fn withhold(&mut self, places: &[String]) -> Result<()> {
        if let Some(values) = &self.values {
            self.values = Some(context::without(values, places)?);
        }
        Ok(())
    }
    /// The answer, which the next attempt carries, kept with what the call
    /// holds.
    fn answered(&mut self, answer: prompt::Answer) -> Result<Context> {
        if self.keeps {
            let values = context::merged(self.values.as_ref(), &answer.value, &answer.open)?;
            self.values = Some(values);
        }
        if answer.acquired {
            self.choice = Some(context::merged(self.choice.as_ref(), &answer.value, &[])?);
        }
        Ok(answer.value)
    }
}
/// Offer another call after a failed attempt. Keep supplied context only for the same source.
fn other_bindings(err: &mut Error, opts: &Options<'_>, used: &Binding, registry: &Registry) {
    let others = ordered_bindings(&used.operation())
        .into_iter()
        .filter(|b| b.key() != used.key());
    let candidates = Candidates::of(registry, others);
    // The report's problems describe the failed attempt. Other bindings
    // are advice, so keep their explanations among the detail lines.
    err.details.extend(
        candidates
            .unavailable
            .iter()
            .filter(|r| !matches!(r, Unavailable::Unsupported(_)))
            .map(|r| r.describe(false)),
    );
    for b in candidates.callable {
        err.report.candidates.push(b.key().to_owned());
        err.hints.push(format!(
            "{} calls it through source {}",
            opts.retry_after(&b, std::iter::once(used.source_key())),
            text::visible(b.source_key())
        ));
    }
}

impl Call<'_> {
    fn explain_input_problems(
        &self,
        outcome: &mut crate::values::Outcome,
        value: Option<&JsonValue>,
        control: &CancellationToken,
    ) {
        let crate::values::Outcome::Fails { problems, .. } = outcome else {
            return;
        };
        let slots = self
            .provider
            .input_credentials()
            .map_or_else(Vec::new, |protect| protect(&self.binding, value));
        for problem in &mut *problems {
            let Some(pointer) = problem.pointer.as_str() else {
                continue;
            };
            let member = problem
                .forbidden_member
                .as_ref()
                .map(|name| format!("{pointer}/{}", challenge::token(name)));
            let at = member.as_deref().unwrap_or(pointer);
            let within = |child: &str, parent: &str| {
                child == parent
                    || child
                        .strip_prefix(parent)
                        .is_some_and(|suffix| suffix.starts_with('/'))
            };
            let slot = slots.iter().find(|slot| within(at, slot));
            let value = value.and_then(|v| v.at(pointer));
            problem.mask_enum_value(value, slot.is_some());
            if let Some(slot) = slot {
                problem.withhold_credential(slot);
            }
        }
        let extras: Vec<_> = problems
            .iter_mut()
            .filter_map(|problem| {
                let pointer = problem.pointer.as_str()?;
                let at = if let Some(name) = &problem.forbidden_member {
                    format!("{pointer}/{}", challenge::token(name))
                } else if matches!(problem.code.as_str(), "additionalProperties" | "properties") {
                    pointer.to_owned()
                } else {
                    return None;
                };
                Some((at, &mut problem.message))
            })
            .collect();
        let names = extras.iter().map(|(name, _)| name.as_str()).collect();
        let omitted = if extras.is_empty() {
            Default::default()
        } else {
            self.provider
                .input_omissions(&self.binding, &names, control)
        };
        for (name, message) in extras {
            if let Some(explanation) = omitted.get(&name) {
                message.clone_from(explanation);
            }
        }
        if self.provider.input_credentials().is_some() {
            for problem in problems {
                problem.mask_credentials();
            }
        }
    }
    /// How the caller can supply the kind's destination setting.
    fn elsewhere(&self, context: Option<&Context>) -> Option<String> {
        if self.provider.destination_given(context) {
            return None;
        }
        let words = self.provider.destination()?;
        let how = match self.one_call() {
            Some(given) => format!("add it to {given}"),
            None if self.opts.doc == "-" => "give --context @FILE for this call".into(),
            None => {
                let held: Vec<String> = (self.stored.get().map(context::members))
                    .unwrap_or_default()
                    .iter()
                    .map(|(name, _)| text::visible(name).into_owned())
                    .collect();
                let replaced = match held.is_empty() {
                    true => String::new(),
                    false => format!(
                        " in place of the stored object, which holds {} (include the members you want to keep)",
                        text::series(&held, "and")
                    ),
                };
                format!(
                    "ob context set {} {} - stores it{replaced}, or --context @FILE gives it for one call",
                    copyable(self.opts.doc),
                    text::shell(self.binding.source_key())
                )
            }
        };
        Some(format!("if the service is elsewhere, give {words}: {how}"))
    }
    fn request(&self, context: Option<Context>) -> OperationRequest {
        let mut request =
            OperationRequest::binding(self.binding.document().clone(), self.binding.key());
        request.context = context;
        request
    }
    /// What the call holds as it begins: `context`, unless a delegate
    /// carries it ([Held]).
    fn held(&self, context: Option<&Context>) -> Held {
        let keeps = self.provider.origin() == "built-in";
        Held {
            values: context.filter(|_| keeps).cloned(),
            choice: self.stored_choice().cloned(),
            keeps,
            carried: Vec::new(),
            pending: None,
            renewed: None,
        }
    }
    fn key(&self) -> Result<Option<store::Key>> {
        if self.opts.doc == "-"
            || self.provider.origin() != "built-in"
            || self.binding.document().uses_native_references()
        {
            return Ok(None);
        }
        store::Key::from_source(self.opts.doc, &self.binding.source()).map(Some)
    }
    async fn context(
        &self,
        stored: store::Lookup,
        starting: &mut StartingContext<'_>,
    ) -> Result<Option<Context>> {
        if self.provider.origin() != "built-in" {
            if self.opts.context.is_some() {
                self.warnings.warn(crate::install::bridge::context_unsent(
                    self.provider.origin(),
                ));
            }
            return Ok(None);
        }
        if let Some(arg) = self.opts.context {
            return starting.supplied(arg).await.cloned().map(Some);
        }
        match stored {
            store::Lookup::Found(found) => self.using(found).map(Some),
            store::Lookup::OtherEntry => {
                self.other_entry.set(true);
                Ok(None)
            }
            store::Lookup::Absent => Ok(None),
        }
    }
    /// What a binding gets of what is stored for its source: the source's
    /// context with the choices stored for this operation in place of the
    /// source's. The other operations' choices are offered where this one
    /// offers the same ([prompt::held]).
    fn using(&self, found: store::Found) -> Result<Context> {
        let context = found.for_operation(&self.operation)?;
        self.renewal_places.replace(found.renewal_places);
        let _ = self.stored.set(found.context);
        let _ = self.candidates.set(found.choices);
        Ok(context)
    }
    /// The context stored for this source's entry under another document
    /// that no longer has it, as a moved document leaves it, which ob offers
    /// to move here, at a terminal, as the first challenge asks for context
    /// and the store holds none for this document (Decision panel
    /// 2026-12-02, item 55). The original of a copy still has the entry, so
    /// its record stays; and since the document is part of the key, a
    /// document that embeds the same source gets no stored context unasked.
    /// The record moves whole, with the choices stored for its operations.
    /// What the next attempt carries when the person moves it, which the
    /// call then holds as it holds what is stored.
    async fn moved(&self, held: &mut Held) -> Result<Option<Context>> {
        if self.looked_elsewhere.replace(true)
            || self.opts.context.is_some()
            || self.stored.get().is_some()
            || self.other_entry.get()
        {
            return Ok(None);
        }
        let Some(key) = &self.lookup_key else {
            return Ok(None);
        };
        let records = records_elsewhere(key.clone()).await?;
        self.copy_of
            .set(unique(records.current).map(|record| record.document));
        let Some(from) = unique(records.moved) else {
            return Ok(None);
        };
        let source = text::visible(&key.source);
        let before = context::as_typed(&from.document);
        let before = text::visible(&before);
        if !self.opts.may_ask() {
            self.warnings.warn(format!(
                "context is stored for source {source} of {before}, which no longer has this entry. Run at a terminal without --no-input for the option to move it to {}",
                obi::label(self.opts.doc)
            ));
            return Ok(None);
        }
        let question = format!(
            "Context is stored for source {source} of {before}, which no longer has this entry. Move it to {}? [y/N] ",
            obi::label(self.opts.doc)
        );
        let moved = {
            let _asking = self.deadline.hold();
            prompt::confirm(
                &question,
                false,
                "answer at a terminal to move it, or supply context with --context @FILE or ob context set",
            ).await?
        };
        if !moved {
            return Ok(None);
        }
        let Some(found) = store::Store::configured()?.relocate(&from, key)? else {
            return Ok(None);
        };
        writeln!(
            crate::output::stderr(),
            "moved the context stored for {before} {source} to {}",
            obi::label(self.opts.doc)
        )?;
        let context = self.using(found)?;
        held.values = Some(context.clone());
        held.choice = self.stored_choice().cloned();
        Ok(Some(context))
    }
    /// Why stored context was not used, when the store holds some for the
    /// source: a reason, so a detail line under the error (STYLE S2).
    fn other_entry_note(&self, provided: bool) -> Option<String> {
        let source = text::visible(self.binding.source_key());
        (!provided && self.other_entry.get()).then(|| {
            format!(
                "the context stored for {source} was acquired when {source} had a different kind or data, so this call does not use it"
            )
        })
    }
    /// The stored object ob context set, storing a whole object in place of
    /// what is stored, where the terminal path adds to it, would replace:
    /// the context stored for the source when the call began, whatever its
    /// attempts carried since; nothing when the call used none that is
    /// stored.
    fn replaced(&self, ch: &ContextChallenge) -> Option<Replaced> {
        if self.opts.context.is_some() {
            return None;
        }
        Replaced::of(self.stored.get()?, ch, self.provider)
    }
    fn choice_set(&self) -> String {
        format!(
            "ob context set {} {} --operation {} -",
            copyable(self.opts.doc),
            text::shell(self.binding.source_key()),
            text::shell(&self.operation)
        )
    }
    fn choice_replaces(&self) -> String {
        format!(
            "{} replaces the stored choice for this operation",
            self.choice_set()
        )
    }
    fn choice_hint(&self) -> String {
        let command = self.choice_set();
        let mut hint = format!(
            "{command} stores the choice. ob can lend it to other operations of this source that offer it"
        );
        if self.stored.get().is_none() {
            hint.push_str(&format!(
                ". {} stores it for the whole source without a lent-choice warning",
                self.source_set()
            ));
        }
        hint
    }
    fn source_set(&self) -> String {
        format!(
            "ob context set {} {} -",
            copyable(self.opts.doc),
            text::shell(self.binding.source_key())
        )
    }
    fn choice_only(&self, ch: &ContextChallenge) -> bool {
        prompt::choice_only(
            ch,
            self.stored.get(),
            self.binding.document(),
            self.provider.choices(),
        )
    }
    /// The ob context set command that stores what the source needs; it
    /// replaces the stored object, so it says what that object lacks and
    /// holds beside the challenge.
    fn set_stores(&self, replaced: Option<Replaced>, after_rejection: bool) -> String {
        let set = self.source_set();
        if after_rejection && let Some(stored) = self.stored.get() {
            let names: Vec<_> = context::members(stored)
                .into_iter()
                .map(|(name, _)| quoted(&name))
                .collect();
            if !names.is_empty() {
                return format!(
                    "{set} replaces the stored object. Carry forward the parts of {} the replacement should keep",
                    text::series(&names, "and")
                );
            }
        }
        match replaced {
            Some(replaced) => format!(
                "{set} stores it in place of the stored object{}",
                replaced.which()
            ),
            None => format!("{set} stores it"),
        }
    }
    async fn confirm(&self, control: &CancellationToken) -> Result<()> {
        let source = self.binding.source();
        let describe = DescribeKindRequest::new(source.kind())
            .map_err(|_| Error::usage("cannot describe source kind"))?;
        let desc = self
            .provider
            .descriptor()
            .describe_kind(describe, control.clone())
            .await;
        let invoke = invocation_disclosure(
            source.kind(),
            self.binding.key(),
            self.provider.origin(),
            desc,
        )?;
        if invoke.executes() {
            let sentence: Vec<_> = invoke.description().utf16_units().collect();
            let sentence = String::from_utf16_lossy(&sentence);
            writeln!(
                crate::output::stderr(),
                "{}",
                prompt::disclosure(self.provider, "call", self.binding.source_key(), &sentence)
            )?;
            let answer = if self.opts.yes {
                true
            } else if !self.opts.may_ask() {
                false
            } else {
                let _asking = self.deadline.hold();
                prompt::confirm("Run it? [y/N] ", false, prompt::CONFIRM_HINT).await?
            };
            if !answer {
                return Err(Error::new(
                    3,
                    "ERR_REFUSED",
                    "execution was not confirmed; nothing was sent",
                )
                .hint("give --yes to confirm execution"));
            }
        }
        Ok(())
    }
    async fn preflight(
        &self,
        invoker: &Invoker<'_>,
        control: &CancellationToken,
        context: &mut Option<Context>,
        held: &mut Held,
    ) -> Result<Option<u8>> {
        loop {
            held.carry(context.as_ref());
            let request = self.request(context.clone());
            let answer = crate::install::answer::Answer::binding(
                self.provider.origin(),
                openbindings_invocation::PREFLIGHT_BINDING,
                &self.binding,
                context.as_ref(),
            )
            .map_err(|e| Error::usage(e.to_string()))?;
            let pending = invoker
                .preflight(request, control.clone())
                .map_err(|e| Error::usage(e.to_string()))?;
            let prediction = crate::install::answer::run(answer, pending).await;
            self.deadline.checkpoint().await;
            let prediction = match prediction {
                Ok(value) => value,
                Err(e)
                    if !self.opts.preflight
                        && !matches!(e.code(), "ERR_REFUSED" | "ERR_CANCELLED") =>
                {
                    return Ok(None);
                }
                Err(e) => {
                    let carrier = self.provider.carrier(&e);
                    let explanation =
                        if carrier.is_none() && e.code() == "ERR_REFUSED" && e.data().is_none() {
                            let mut request = BindingRequest::new(
                                self.binding.document().clone(),
                                self.binding.key(),
                            );
                            request.context = context.clone();
                            Some(self.provider.explain(
                                kinds::CallEnd::Preflight(&request, control),
                                Some(&Advice {
                                    call: self,
                                    context: context.as_ref(),
                                    initial_context: None,
                                    keep_context: false,
                                }),
                            ))
                        } else {
                            None
                        };
                    return Err(terminal(
                        &e,
                        self.opts.preflight,
                        false,
                        self,
                        carrier.as_ref(),
                        explanation.as_ref(),
                    ));
                }
            };
            let mut challenge = prediction.challenge;
            if let Some(ch) = &challenge
                && held.choice.is_some()
                && let Some(error) =
                    self.refused_choice(held, ch, &self.explain_challenge(ch, context.as_ref()))
            {
                if self.opts.preflight {
                    self.show_prediction(&prediction.binding, Some(ch)).await?;
                }
                return Err(error);
            }
            if let Some((missing, effective)) = challenge
                .as_ref()
                .and_then(|ch| self.stored_challenge(ch, context.as_ref(), control))
            {
                *context = Some(effective);
                challenge = Some(missing);
            }
            let mut unchosen = None;
            if let Some(ch) = &challenge
                && !self.opts.native_hops.get()
            {
                // What ob holds answers it, so the binding is asked again
                // with that, as the call would be (panel-ob ruling 3); or a
                // person answers it.
                let next = match self.moved(held).await? {
                    Some(moved) => Some(moved),
                    None => match self.unasked(ch, held) {
                        Unasked::Next(answer) => {
                            self.say_replaced(ch, context.as_ref(), &answer, false);
                            Some(held.answered(answer)?)
                        }
                        Unasked::Changes(place) => {
                            unchosen = Some(changes(&place));
                            None
                        }
                        _ if self.opts.may_ask() => {
                            let why = self.explain_challenge(ch, context.as_ref());
                            Some(
                                self.acquire(ch, context.as_ref(), &why, held)
                                    .await
                                    .map_err(|mut error| {
                                        if error.code == "CONTEXT_REQUIRED" {
                                            error.report.diagnostic = why.diagnostic;
                                            if !error.report.terminal_eof {
                                                error.report.text_details.extend(why.text_details);
                                                error.report.text_details.extend(
                                                    self.opts
                                                        .context_note(why.context_note.as_ref())
                                                        .cloned(),
                                                );
                                            }
                                            error.report.challenge =
                                                Some(ch.value().value().clone());
                                        }
                                        error
                                    })?,
                            )
                        }
                        _ => None,
                    },
                };
                if let Some(next) = next {
                    *context = Some(next);
                    if !self.opts.preflight {
                        return Ok(None);
                    }
                    continue;
                }
            }
            if self.opts.preflight {
                self.show_prediction(&prediction.binding, challenge.as_ref())
                    .await?;
                if let Some(ch) = &challenge {
                    let why = self.explain_challenge(ch, context.as_ref());
                    let refused = unchosen.is_some() || why.context_refused;
                    let mut err = self.unmet(ch, context.as_ref(), refused);
                    err.report.challenge = Some(ch.value().value().clone());
                    err.report.diagnostic = why.diagnostic;
                    err.report.text_details = why.text_details;
                    err.report
                        .text_details
                        .extend(self.opts.context_note(why.context_note.as_ref()).cloned());
                    err.details.splice(0..0, unchosen);
                    return Err(err);
                }
                self.report_success(None)?;
                return Ok(Some(0));
            }
            return Ok(None);
        }
    }

    async fn show_prediction(
        &self,
        binding: &str,
        challenge: Option<&ContextChallenge>,
    ) -> Result<()> {
        let raw = challenge
            .map(|c| c.value().value().text())
            .unwrap_or("null");
        // Keep the exact challenge, compacting only when its whitespace would split the report.
        let value = carrier(raw);
        let answer = format!(
            "{{\"binding\":{},\"source\":{},\"challenge\":{value}}}\n",
            quoted(binding),
            quoted(self.binding.source_key())
        );
        self.deadline.checkpoint().await;
        // A reader that went away leaves the answer's status.
        let written = crate::output::result(answer, self.warnings);
        self.opts.terminal_sent.set(true);
        crate::output::unless_gone(written).map_err(Error::output)?;
        Ok(())
    }

    /// Only a source-wide preference can be set aside before sending.
    fn refused_choice(
        &self,
        held: &Held,
        ch: &ContextChallenge,
        why: &kinds::Explanation,
    ) -> Option<Error> {
        let (member, label) = why.unoffered_choice.as_ref()?;
        held.choice.as_ref()?.value().value().get(member)?;
        let mut error =
            Error::new(3, "CONTEXT_REQUIRED", self.needs(ch, true)).hint(self.choice_replaces());
        error.details.push(format!(
            "the stored {member} choice for this operation ({}) cannot be used for this call. Nothing was sent",
            text::visible(label)
        ));
        error.frame.data = Some(ch.value().value().clone());
        error.report.challenge = error.frame.data.clone();
        error.report.context_rejected = true;
        error.report.diagnostic = why.diagnostic.clone();
        Some(error)
    }

    fn say_change(&self, message: String) {
        if self.opts.json {
            self.opts
                .credential_changes
                .borrow_mut()
                .push(message.clone());
        }
        self.warnings.warn(message);
    }

    fn report_success(
        &self,
        mut diagnostic: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> Result<()> {
        if !self.opts.json {
            return Ok(());
        }
        if let Some(last) = self.opts.credential_changes.borrow().last() {
            let fields = diagnostic.get_or_insert_with(Default::default);
            fields
                .entry("kind")
                .or_insert_with(|| self.provider.kind().into());
            fields.entry("note").or_insert_with(|| last.clone().into());
        }
        self.opts.report_changes(&mut diagnostic);
        if let Some(diagnostic) = diagnostic {
            let line = serde_json::json!({
                "formatVersion": 1,
                "binding": self.binding.key(),
                "diagnostic": diagnostic,
            });
            let mut stderr = crate::output::stderr();
            self.warnings.print(&mut stderr)?;
            writeln!(stderr, "{line}")?;
        }
        Ok(())
    }

    fn stored_challenge(
        &self,
        ch: &ContextChallenge,
        context: Option<&Context>,
        control: &CancellationToken,
    ) -> Option<(ContextChallenge, Context)> {
        if self.opts.context.is_some() || self.stored.get().is_none() || self.asked.get() != 0 {
            return None;
        }
        self.provider
            .stored_challenge(&self.binding, ch, context?, control)
    }
    fn explain_challenge(
        &self,
        ch: &ContextChallenge,
        context: Option<&Context>,
    ) -> kinds::Explanation {
        self.provider.explain(
            kinds::CallEnd::Challenge(ch),
            Some(&Advice {
                call: self,
                context,
                initial_context: None,
                keep_context: false,
            }),
        )
    }

    /// The object --context gave this call, when it gave one.
    fn one_call(&self) -> Option<String> {
        self.opts.context.map(|arg| match arg.strip_prefix('@') {
            Some(path) => format!("the object in {}", text::shell(path)),
            None => "the object given on standard input".into(),
        })
    }
    /// Why the binding cannot proceed: one sentence for invoke and
    /// --preflight alike (STYLE S4), with the producer's message after it.
    fn needs(&self, ch: &ContextChallenge, refused: bool) -> String {
        let source = text::visible(self.binding.source_key());
        let b = text::visible(self.binding.key());
        let message = text::visible(
            ch.message()
                .as_str()
                .unwrap_or("the binding requires context"),
        );
        match self.provider.origin() {
            id if id != "built-in" => format!(
                "delegate {} needs context for {source} to invoke {b}: {message}",
                text::visible(id)
            ),
            _ if refused => format!("{b} needs different context for {source}: {message}"),
            _ => format!("{b} needs more context for {source}: {message}"),
        }
    }
    /// Where a delegate's context comes from: its own configuration, since
    /// ob never sends a delegate context.
    fn delegate_hint(&self, id: &str) -> String {
        format!(
            "configure context for delegate {} and source {}",
            text::visible(id),
            text::visible(self.binding.source_key())
        )
    }
    /// --preflight's answer when the binding knows it will ask for context ob
    /// cannot ask for: the challenge is printed above, so the hint points to it.
    fn unmet(&self, ch: &ContextChallenge, context: Option<&Context>, refused: bool) -> Error {
        let provided = context.is_some();
        let action = match self.provider.origin() {
            id if id != "built-in" => self.delegate_hint(id),
            _ if let Some(given) = self.one_call() => {
                format!("the schema above describes the object to supply; correct {given}")
            }
            _ if self.opts.doc == "-" || self.opts.native_hops.get() => {
                "supply it for one call with --context @FILE".into()
            }
            _ if self.choice_only(ch) => format!(
                "{}. For one call, supply it with --context @FILE",
                self.choice_hint()
            ),
            _ => {
                // ob context set replaces the stored object: say what it
                // lacks and holds beside this challenge.
                let replaced = self
                    .replaced(ch)
                    .map(|r| format!(", in place of the stored object{}", r.which()))
                    .unwrap_or_default();
                format!(
                    "supply it with ob context set {} {} - (an object the schema above describes{replaced}), or for one call with --context @FILE",
                    copyable(self.opts.doc),
                    text::shell(self.binding.source_key())
                )
            }
        };
        let mut err = Error::new(3, "CONTEXT_REQUIRED", self.needs(ch, refused));
        err.details.extend(self.other_entry_note(provided));
        err.hint(action)
    }
    /// The call's answer when the binding asks for context ob cannot ask for.
    /// The provider's reason for rejecting the context, when known,
    /// appears as a detail line under the error.
    fn missing(
        &self,
        ch: &ContextChallenge,
        context: Option<&Context>,
        rejected: Option<String>,
        rejection: bool,
        refused: bool,
        unanswered: Option<Error>,
    ) -> Error {
        let provided = context.is_some();
        let eof = unanswered.as_ref().is_some_and(|e| e.report.terminal_eof);
        let hint = match self.provider.origin() {
            id if id != "built-in" => self.delegate_hint(id),
            _ => {
                let b_arg = (!self.opts.bindings.is_empty()).then(|| self.binding.key());
                // After the service rejected the context, what the stored
                // object lacks of the challenge is not why the call failed,
                // so the hint does not say it; what replacing the object
                // drops it still says.
                let replaced = self.replaced(ch).map(|replaced| match rejected {
                    Some(_) => Replaced {
                        lacks: Vec::new(),
                        ..replaced
                    },
                    None => replaced,
                });
                let supply = match self.one_call() {
                    Some(given) if eof && self.opts.doc != "-" => format!(
                        "correct {given} for --context @FILE, or store context with {}",
                        self.source_set()
                    ),
                    Some(given) => format!("correct {given}"),
                    None if self.opts.doc == "-" => "give --context @FILE for this call".into(),
                    None if (!rejection || rejected.is_none())
                        && self.has_stored_choice(ch)
                        && self.choice_only(ch) =>
                    {
                        self.choice_replaces()
                    }
                    None if !refused && self.choice_only(ch) => self.choice_hint(),
                    None => self.set_stores(replaced, rejection),
                };
                let supply = if eof && self.opts.context.is_none() && self.opts.doc != "-" {
                    format!("{supply}. For one call, supply --context @FILE")
                } else {
                    supply
                };
                // Preflight answers from the context the call would get, so
                // after the service rejected it, preflight finds nothing
                // missing: the detail line says what to replace instead.
                if rejection || rejected.is_some() {
                    supply
                } else {
                    let no_input = if self.opts.no_input || eof {
                        " --no-input"
                    } else {
                        ""
                    };
                    format!(
                        "{}{no_input} --preflight prints what to supply; {supply}",
                        self.opts.command(b_arg)
                    )
                }
            }
        };
        let message = self.needs(ch, refused);
        let mut err = Error::new(3, "CONTEXT_REQUIRED", message);
        if let Some(unanswered) = unanswered {
            if eof {
                err.report.terminal_eof = true;
                err.message = unanswered.message;
            } else {
                err.details.push(unanswered.message);
            }
        }
        err.details.extend(rejected);
        err.details.extend(self.other_entry_note(provided));
        err = err.hint(hint);
        err.frame.data = Some(ch.value().value().clone());
        err
    }
    fn stored_choice(&self) -> Option<&Context> {
        self.candidates.get()?.get(&self.operation)
    }
    fn has_stored_choice(&self, challenge: &ContextChallenge) -> bool {
        self.stored_choice().is_some_and(|choice| {
            prompt::described(challenge)
                .iter()
                .any(|name| choice.value().value().get(name).is_some())
        })
    }
    fn unasked(&self, ch: &ContextChallenge, held: &Held) -> Unasked {
        let answer = held.unasked(
            ch,
            &self.binding,
            self.provider,
            self.candidates.get(),
            self.opts.context.is_some(),
            |note| {
                let mut warning = Warning::new(note);
                // The command replaces the whole stored object, so it is
                // given only while there is none to lose.
                if (self.stored.get()).is_none_or(|stored| context::members(stored).is_empty()) {
                    warning = warning.hints(vec![format!(
                        "{} stores the choice for the whole source and ends this warning",
                        self.source_set()
                    )]);
                }
                self.warnings.warn(warning);
            },
        );
        if matches!(answer, Unasked::Lacking)
            && let Some(place) = held
                .values
                .as_ref()
                .and_then(|c| self.provider.unaccepted_choice(ch, c.value().value()))
        {
            return if self.opts.may_ask() {
                Unasked::Choose(place)
            } else {
                Unasked::Changes(place.into())
            };
        }
        answer
    }
    /// Say once when an answer ob gives without asking replaces a choice
    /// this attempt carried. The kind names the choice.
    fn say_replaced(
        &self,
        challenge: &ContextChallenge,
        carried: Option<&Context>,
        answer: &prompt::Answer,
        after_rejection: bool,
    ) {
        let said = if after_rejection {
            &self.replaced
        } else {
            &self.narrowed
        };
        let Some(carried) = carried.filter(|_| !said.get()) else {
            return;
        };
        let source = self.binding.source().data();
        let (was, now) = (carried.value().value(), answer.value.value().value());
        let words = if after_rejection {
            self.provider.replaced(source.as_ref(), was, now)
        } else {
            self.stored.get().and_then(|_| {
                self.provider.narrowed(
                    source.as_ref(),
                    was,
                    now,
                    challenge,
                    self.stored_choice().map(|ctx| ctx.value().value()),
                )
            })
        };
        if let Some(words) = words {
            said.set(true);
            self.say_change(format!(
                "ob answered the challenge of {} from the context it holds: {}",
                text::visible(self.binding.key()),
                text::visible(&words)
            ));
        }
    }
    /// On a live rejection, try one renewal before answering the challenge.
    async fn renew(
        &self,
        challenge: &ContextChallenge,
        question: &ContextChallenge,
        sent: &Context,
        places: &[String],
        held: &mut Held,
    ) -> Result<Option<Context>> {
        let (Some(key), Some(original)) = (&self.lookup_key, self.stored.get()) else {
            return Ok(None);
        };
        let Some(invoker) = self
            .provider
            .invoker()
            .filter(|_| self.provider.preflight_sends_nothing())
        else {
            return Ok(None);
        };
        let eligible: Vec<_> = self
            .renewal_places
            .borrow()
            .iter()
            .filter(|p| places.contains(p))
            .cloned()
            .collect();
        if eligible.is_empty() {
            return Ok(None);
        }
        self.renewal_places.borrow_mut().clear();
        let store = store::Store::configured()?;
        let answer = async |place: &str, access: &str| {
            use openbindings_invocation::BindingInvoker;
            let supplied = context::renewed(sent, place, access)?;
            let (answer, _) = prompt::held(
                question,
                Some(&supplied),
                self.binding.document(),
                self.provider.choices(),
                std::iter::empty(),
            )?;
            let next = answer.value;
            if next.value().value().at(place).and_then(|v| v.as_str()) != Some(access) {
                return None;
            }
            // The schema permits strings the kind can still refuse to send.
            let mut request =
                BindingRequest::new(self.binding.document().clone(), self.binding.key());
            request.context = Some(next.clone());
            invoker
                .handle_preflight(request, CancellationToken::new())
                .await
                .ok()?
                .is_none()
                .then_some(next)
        };
        self.deadline.checkpoint().await;
        let Some((retry, next)) = store
            .renew(key, &eligible, sent, original, self.warnings, answer)
            .await?
        else {
            return Ok(None);
        };
        let Some(values) = held
            .values
            .as_ref()
            .and_then(|ctx| context::renewed(ctx, &retry.place, &retry.access))
        else {
            store.discard(key, &retry, self.warnings)?;
            return Ok(None);
        };
        held.values = Some(values);
        held.renewed = Some((retry, challenge.clone()));
        Ok(Some(next))
    }

    fn warn_on_copy(&self) {
        if self.stored.get().is_none()
            && let Some(original) = self.copy_of.take()
        {
            self.warnings.warn(format!(
                "context for this entry is stored for {}. Invoke the original document or use ob context set to store context for this copy",
                text::visible(&context::as_typed(&original))
            ));
        }
    }

    /// Acquire what the challenge asks for: from what the call holds,
    /// `held`, when that answers it whole ([Call::unasked]), with or without
    /// a terminal; otherwise at a terminal, where ob asks only for what what
    /// it holds and the schema do not settle. The answer is the next
    /// attempt's context, and the call holds it beside the rest ([Held]);
    /// when a person gave any of it, storing adds it to what is stored for
    /// the source, as the challenge's schema describes it
    /// ([context::merged]): each challenge asks only for what its binding
    /// lacks. The provider names any carried context to set aside.
    /// ob says why before asking for its replacement.
    async fn acquire(
        &self,
        ch: &ContextChallenge,
        context: Option<&Context>,
        explanation: &kinds::Explanation,
        held: &mut Held,
    ) -> Result<Context> {
        if self.opts.native_hops.get() {
            return Err(
                Error::new(3, "CONTEXT_REQUIRED", self.needs(ch, context.is_some())).hint(
                    "use --context @FILE for a separate call with the same registrations"
                        .to_owned(),
                ),
            );
        }
        let rejection = explanation.request_rejected;
        let refused = explanation.context_refused || explanation.rejected.is_some();
        let protected = held
            .choice
            .as_ref()
            .filter(|_| rejection)
            .and_then(|choice| {
                self.provider.protected_choice(
                    ch,
                    choice.value().value(),
                    explanation.rejected.as_ref(),
                )
            });
        let question = protected
            .as_ref()
            .map_or(Some(ch), |choice| choice.reask.as_ref());
        let rejected = match &explanation.rejected {
            Some(Rejected {
                said, held: places, ..
            }) => {
                // Renewal replaces the rejected credential in the same choice.
                if rejection
                    && let Some(sent) = context
                    && let Some(question) = question
                    && let Some(next) = self.renew(ch, question, sent, places, held).await?
                {
                    return Ok(next);
                }
                held.withhold(places)?;
                Some(text::visible(said).into_owned())
            }
            None => None,
        };
        if let Some(moved) = self.moved(held).await? {
            return Ok(moved);
        }
        let missing = |rejected: Option<String>, refused, unanswered| {
            // With only a choice to make, replacing it is the hint already.
            let more = rejected.is_some() || !self.choice_only(ch);
            let mut err = self.missing(ch, context, rejected, rejection, refused, unanswered);
            if more && protected.is_some() && self.has_stored_choice(ch) {
                err.hints.push(self.choice_replaces());
            }
            err
        };
        let unasked = if protected.is_some() {
            Unasked::Lacking
        } else {
            self.unasked(ch, held)
        };
        let (given, choice) = match unasked {
            Unasked::Next(answer) => {
                self.say_replaced(ch, context, &answer, rejection || rejected.is_some());
                return held.answered(answer);
            }
            Unasked::Changes(place) => {
                if explanation.anonymous_rejected {
                    return Err(missing(rejected, false, None));
                }
                let mut err = missing(rejected, true, None);
                err.details.insert(0, changes(&place));
                return Err(err);
            }
            Unasked::Given => (true, None),
            Unasked::Choose(_) if explanation.anonymous_rejected => (false, None),
            Unasked::Choose(place) => (false, Some(changes(place))),
            Unasked::Lacking => (false, None),
        };
        let refused = refused || given || choice.is_some();
        let Some(question) = question.filter(|_| self.opts.may_ask()) else {
            return Err(missing(rejected, refused, None));
        };
        if self.asked.get() >= ASKS {
            let mut err = missing(rejected, refused, None);
            err.details.push(format!(
                "ob asked {ASKS} times in this call and asks no more"
            ));
            return Err(err);
        }
        self.warn_on_copy();
        self.asked.set(self.asked.get() + 1);
        let _asking = self.deadline.hold();
        let from = prompt::speaker(self.provider);
        let b = text::visible(self.binding.key());
        let need = if refused {
            "different context"
        } else {
            "more context"
        };
        match ch.message().as_str() {
            Some(reason) => writeln!(
                crate::output::stderr(),
                "{b} needs {need}; {from} says: {}",
                text::visible(reason)
            )?,
            None => writeln!(crate::output::stderr(), "{b} needs {need}")?,
        }
        for detail in choice.iter().chain(&rejected) {
            writeln!(crate::output::stderr(), "  {detail}")?;
        }
        for line in explanation
            .details
            .iter()
            .chain(&explanation.text_details)
            .chain(self.opts.context_note(explanation.context_note.as_ref()))
        {
            writeln!(crate::output::stderr(), "  {}", text::visible(line))?;
        }
        // A delegate gets the answer itself, and once (ob delegate --help).
        if self.provider.origin() != "built-in" {
            writeln!(
                crate::output::stderr(),
                "  what you enter for source {} goes to {from}, for this attempt only",
                text::visible(self.binding.source_key())
            )?;
        }
        // An answer made of what ob holds that the binding was given and
        // asked again for is wanted otherwise: nothing ob holds is used.
        let reused = held.values.as_ref().filter(|_| !given);
        let answer = async {
            let mut answer =
                prompt::acquire(question, &from, self.binding.document(), reused).await?;
            // What ob holds settles the answer, but only a person changes
            // the choice in force.
            if let (Some(was), Some(now), false) = (&held.choice, &protected, answer.acquired) {
                let with = |choice: &Context| {
                    text::visible(&(now.with)(choice.value().value())).into_owned()
                };
                let question = format!(
                    "  the service refused the call {}. Send it again {}? [y/N] ",
                    with(was),
                    with(&answer.value)
                );
                if !prompt::confirm(&question, false, prompt::CONTEXT_HINT).await? {
                    let stopped = "the call was not sent again";
                    return Err(Error::new(3, prompt::UNANSWERED, stopped));
                }
                answer.acquired = true;
            }
            Ok(answer)
        };
        let mut answer = match answer.await {
            // No value was given: nothing is sent or stored, and the call
            // stops with the challenge and how to supply it.
            Err(unanswered)
                if unanswered.report.terminal_eof || unanswered.code == prompt::UNANSWERED =>
            {
                return Err(missing(rejected, refused, Some(unanswered)));
            }
            answer => answer?,
        };
        drop(_asking);
        if answer.acquired
            && let Some(key) = self.key()?
        {
            let store = store::Store::configured()?;
            let when = if self.opts.preflight {
                ""
            } else {
                " once used"
            };
            let (rest, choice) = context::split(&answer.value, self.provider.choices())?;
            answer
                .acquired_renewals
                .retain(|at, _| rest.value().value().at(at).is_some());
            let (destination, limit) = store.destination_and_limit(&key)?;
            let with = if store.offer_renewal(
                &key,
                &rest,
                &answer.open,
                choice.as_ref().map(|c| (self.operation.as_str(), c)),
                &mut answer.acquired_renewals,
                limit,
            )? {
                " with a renewal token"
            } else {
                ""
            };
            let question = format!(
                "Store this{with} for {} in {destination}{when}? [Y/n] ",
                text::visible(&key.source)
            );
            let store_answer = {
                let _asking = self.deadline.hold();
                prompt::confirm(&question, true, prompt::CONTEXT_HINT).await?
            };
            if store_answer {
                // What the person chose among the operation's alternatives
                // is stored for the operation; the rest, credentials
                // included, for the source.
                let pending = SaveContext {
                    store,
                    key,
                    rest,
                    open: answer.open.clone(),
                    choice,
                    acquired_renewals: std::mem::take(&mut answer.acquired_renewals),
                };
                if self.opts.preflight {
                    pending.save(self)?;
                } else {
                    held.pending = Some(pending);
                }
            } else {
                self.unstored(&store, &key, ch, &answer)?;
            }
        }
        held.answered(answer)
    }
    /// An answer the person chose not to store serves this attempt alone,
    /// for a call and --preflight alike: say so, since the next call needs
    /// it again, and give the command that stores it (e2e5 consumer F4).
    /// What the store holds now decides the members the command must keep.
    fn unstored(
        &self,
        store: &store::Store,
        key: &store::Key,
        ch: &ContextChallenge,
        answer: &prompt::Answer,
    ) -> Result<()> {
        let stored = match store.lookup(key)? {
            store::Lookup::Found(found) => Some(found.context),
            store::Lookup::OtherEntry | store::Lookup::Absent => None,
        };
        let (rest, choice) = context::split(&answer.value, self.provider.choices())?;
        let merged = context::merged(stored.as_ref(), &rest, &answer.open)?;
        let only_choice = choice.is_some()
            && stored.as_ref().map_or_else(
                || context::members(&rest).is_empty(),
                |s| merged.value().value().semantic_eq(s.value().value()) == Some(true),
            );
        let hint = if only_choice {
            format!("{} stores the choice", self.choice_set())
        } else {
            self.set_stores(
                stored
                    .as_ref()
                    .and_then(|s| Replaced::of(s, ch, self.provider)),
                false,
            )
        };
        let warning = Warning::new(format!(
            "the answer for source {} was not stored, so the next call needs it again",
            text::visible(&key.source)
        ));
        self.warnings.warn(warning.hints(vec![hint]));
        Ok(())
    }
}
/// The unresolved challenge after using every answer a call can give unasked.
pub(crate) enum ContextNeed {
    NoChallenge,
    Required {
        operation_choice: bool,
        schema: openbindings::JsonObject,
    },
}

/// Used only when the invoker declares that preflight sends nothing.
pub(crate) async fn refresh_preflight(
    provider: &Provider,
    binding: &Binding,
    record: Option<&store::Found>,
) -> Option<ContextNeed> {
    use openbindings_invocation::BindingInvoker;
    let invoker = provider.invoker()?;
    let mut context = record
        .map(|r| r.for_operation(binding.operation_key()))
        .transpose()
        .ok()?;
    let mut held = Held {
        values: context.clone(),
        choice: None,
        keeps: true,
        carried: Vec::new(),
        pending: None,
        renewed: None,
    };
    let control = CancellationToken::new();
    loop {
        held.carry(context.as_ref());
        let request = BindingRequest {
            interface: binding.document().clone(),
            binding: binding.key().into(),
            context,
        };
        let Some(challenge) = invoker
            .handle_preflight(request, control.clone())
            .await
            .ok()?
        else {
            return Some(ContextNeed::NoChallenge);
        };
        match held.unasked(
            &challenge,
            binding,
            provider,
            record.map(|r| &r.choices),
            false,
            |_| {},
        ) {
            Unasked::Next(answer) => context = Some(held.answered(answer).ok()?),
            _ => {
                let choice = prompt::choice_only(
                    &challenge,
                    record.map(|r| &r.context),
                    binding.document(),
                    provider.choices(),
                );
                return Some(ContextNeed::Required {
                    operation_choice: choice,
                    schema: challenge.schema(),
                });
            }
        }
    }
}

struct Advice<'a> {
    call: &'a Call<'a>,
    context: Option<&'a Context>,
    initial_context: Option<&'a Context>,
    keep_context: bool,
}

/// The primary problems grouped by the schema that consumes the output.
type OutputSchemaEdits =
    std::collections::BTreeMap<Option<String>, std::collections::BTreeSet<OutputEdit>>;

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum OutputEdit {
    Schema,
    NullType(String),
    Reference { at: String, admits_null: bool },
}

impl Advice<'_> {
    fn pull_command(&self) -> String {
        let doc = self.call.opts.doc;
        let doc = if doc == "-" || obi::is_url(doc) {
            "'<file>'".into()
        } else {
            text::hint_document(doc)
        };
        format!(
            "ob source pull {doc} {}",
            text::shell(self.call.binding.source_key())
        )
    }

    fn keep_option(
        &self,
        schema: Option<&str>,
        reported: &std::collections::BTreeSet<String>,
    ) -> String {
        let schema = schema.filter(|key| reported.contains(*key));
        let entry = match schema {
            Some(key) => format!("schemas/{key}"),
            None => format!("bindings/{}", self.call.binding.key()),
        };
        text::shell(&format!("--keep={entry}")).into_owned()
    }

    fn reported_schemas(&self) -> std::collections::BTreeSet<String> {
        kinds::openapi_reported_schemas(&self.call.binding, self.call.stored.get().cloned())
    }

    fn readd_source(&self, options: &str, keep: bool) -> String {
        let add = self.add_source().unwrap_or_else(|| {
            format!(
                "ob source add '<file>' {}",
                text::shell(self.call.binding.source_key())
            )
        });
        crate::sources::readd_command(&add, options, keep)
    }

    fn unvalidated_output(
        &self,
        schemas: &OutputSchemaEdits,
        keep_context: bool,
        unresolved: Option<&ValidationEvidence>,
    ) -> kinds::Explanation {
        let mut why = self.call.provider.explain(
            kinds::CallEnd::UnvalidatedOutput {
                readd: &|options| self.readd_source(options, keep_context),
                note: crate::sources::readd_note(keep_context),
            },
            Some(self),
        );
        if let Some(evidence) = unresolved {
            let origin = match evidence {
                ValidationEvidence::Preparation(failure) => failure.origin.as_ref(),
                ValidationEvidence::Evaluation(openbindings::ValueOutcome::Undefined {
                    detail,
                }) => detail.location.as_ref(),
                ValidationEvidence::Evaluation(openbindings::ValueOutcome::NoVerdict {
                    detail,
                }) => detail.location.as_ref(),
                _ => None,
            };
            let pointer = origin
                .filter(|origin| origin.retrieval_uri.is_none())
                .map(|origin| &origin.pointer);
            let at =
                pointer.map_or_else(String::new, |pointer| format!(" at {}", text::at(pointer)));
            let mut hint = format!("Correct the output schema{at} so it can give a verdict");
            if why.compare_source.take().is_some() {
                let schema = pointer
                    .and_then(|pointer| pointer.as_str()?.strip_prefix("/schemas/"))
                    .and_then(|path| path.split('/').next())
                    .map(|key| key.replace("~1", "/").replace("~0", "~"));
                hint.push_str(&format!(
                    " and keep the change:\n    {} {}",
                    self.pull_command(),
                    self.keep_option(schema.as_deref(), &self.reported_schemas())
                ));
            }
            why.hints.insert(0, hint);
        } else if let Some(compare) = why.compare_source.take() {
            let pull = self.pull_command();
            let reported = if schemas.keys().any(Option::is_some) {
                self.reported_schemas()
            } else {
                Default::default()
            };
            let options: std::collections::BTreeSet<_> = schemas
                .keys()
                .map(|s| self.keep_option(s.as_deref(), &reported))
                .collect();
            let mut targets = Vec::new();
            let mut edits = Vec::new();
            let mut sites = Vec::new();
            for (key, paths) in schemas {
                let target = key.as_ref().map_or_else(
                    || "the operation's output".into(),
                    |k| format!("schema {}", text::visible(k)),
                );
                let generic = paths.contains(&OutputEdit::Schema);
                if generic {
                    targets.push(target.clone());
                }
                for path in paths {
                    match path {
                        OutputEdit::NullType(at) if !generic => edits.push(format!(
                            "add \"null\" to the type at {} in {target}", text::visible(at)
                        )),
                        OutputEdit::Reference { at, admits_null: false } => {
                            sites.push(format!("the reference at {} in {target}", text::visible(at)));
                            if !targets.contains(&target) {
                                targets.push(target.clone());
                            }
                        }
                        OutputEdit::Reference { at, admits_null: true } => edits.push(format!(
                            "allow null at {} in {target} by wrapping its reference in an anyOf with a null schema",
                            text::visible(at)
                        )),
                        OutputEdit::Schema | OutputEdit::NullType(_) => {}
                    }
                }
            }
            let end = if edits.is_empty() { "." } else { ":" };
            if !targets.is_empty() {
                edits.push(format!("edit {}", text::series(&targets, "and")));
            }
            let edit = text::series(&edits, "and");
            let sites = if sites.is_empty() {
                String::new()
            } else {
                format!(
                    " Check the response shape against {}.",
                    text::series(&sites, "and")
                )
            };
            let (first, change) = if why.output_adapted {
                (
                    "Check the binding's output mapping against the service's response shape. Compare the operation with the embedded description.",
                    "If you intend to change the operation's output contract,",
                )
            } else {
                (
                    "First compare the operation with the embedded description.",
                    "If neither changed, the publisher's description may be wrong, so",
                )
            };
            why.hints.push(format!(
                "{first}{sites}\n    {pull} --check\n  {compare}\n  {change} {edit} and keep the change{end}\n    {pull} {}",
                options.into_iter().collect::<Vec<_>>().join(" ")
            ));
        }
        if why.hints.is_empty() {
            why.hints.push(if why.output_adapted {
                "check the binding's output mapping against the service's response shape, and compare the current description with the one used for this binding".into()
            } else {
                "if the service no longer matches its description, compare its current description with the one used for this binding".into()
            });
        }
        why
    }

    async fn stored_for_readd(&self) -> bool {
        if !self.call.provider.credentials_stay_bound() {
            return false;
        }
        if self.call.stored.get().is_some() || self.call.stored_answer.get() {
            return true;
        }
        // With explicit context, the call did not look at the store. Check it
        // for the hint alone, without asking to unlock a credential.
        let (Some(_), Ok(Some(key))) = (self.call.opts.context, self.call.key()) else {
            return false;
        };
        read_on_worker(move || Ok(store::Store::configured()?.has_context_without_prompt(&key)))
            .await
            .unwrap_or(false)
    }
}

impl kinds::CallHints for Advice<'_> {
    fn binding(&self) -> Option<&Binding> {
        Some(&self.call.binding)
    }
    fn context(&self) -> Option<&JsonValue> {
        self.context.map(|ctx| ctx.value().value())
    }
    fn stored_context(&self) -> Option<&Context> {
        self.call.stored.get()
    }
    fn destination(&self) -> Option<String> {
        self.call.elsewhere(self.context)
    }
    fn supplied_destination(&self) -> Option<String> {
        let provider = self.call.provider;
        let value = provider.destination_value(self.context)?.to_owned();
        let at = provider.destination_pointer()?;
        let supplied = |context| {
            provider
                .destination_value(context)
                .is_some_and(|given| given.to_owned().semantic_eq(&value) == Some(true))
        };
        let opts = self.call.opts;
        let source = text::shell(self.call.binding.source_key());
        let doc = copyable(opts.doc);
        let from = if supplied(self.initial_context) && opts.context.is_some() {
            "--context".into()
        } else if supplied(self.initial_context) || supplied(self.call.stored.get()) {
            format!("the store. ob context list {doc} {source} shows what is stored")
        } else {
            "the answer supplied for this call".into()
        };
        Some(format!(
            "the refused destination came from context member {at} in {from}. Correct that member if the service has moved"
        ))
    }
    fn stored_credential_repair(&self, pointer: &str) -> Option<String> {
        let stored = self
            .call
            .stored
            .get()?
            .value()
            .value()
            .at(pointer)?
            .to_owned();
        let given = self.context()?.at(pointer)?.to_owned();
        if given.semantic_eq(&stored) != Some(true) {
            return None;
        }
        let doc = copyable(self.call.opts.doc);
        let source = text::shell(self.call.binding.source_key());
        let repair = self.call.set_stores(None, true);
        Some(format!(
            "correct {} in the replacement. {repair}. Or ob context remove {doc} {source} removes the stored object",
            text::visible(pointer),
        ))
    }
    fn show(&self, part: &str) -> Option<String> {
        let doc = self.call.opts.doc;
        (doc != "-").then(|| format!("ob show {} {}", text::hint_document(doc), text::shell(part)))
    }
    fn check_source(&self) -> String {
        format!("{} --check", self.pull_command())
    }
    fn add_source(&self) -> Option<String> {
        let doc = self.call.opts.doc;
        (doc != "-" && !obi::is_url(doc)).then(|| {
            format!(
                "ob source add {} {}",
                text::hint_document(doc),
                text::shell(self.call.binding.source_key())
            )
        })
    }
    fn readd_source(&self, options: &str) -> Option<String> {
        let add = self.add_source()?;
        Some(crate::sources::readd_command(
            &add,
            options,
            self.keep_context,
        ))
    }
    fn apply_binding(&self) -> String {
        let target = format!("bindings/{}", self.call.binding.key());
        format!("{} --apply={}", self.pull_command(), text::shell(&target))
    }
    fn source_location(&self, member: &str) -> Option<String> {
        let data = self.call.binding.source().data()?;
        let location = data.get(member)?.as_str()?;
        obi::is_url(location).then(|| text::hint_url(location).into_owned())
    }
}
/// What ob holds makes of a challenge, unasked ([Call::unasked]).
enum Unasked {
    /// The answer, the next attempt's context.
    Next(prompt::Answer),
    /// One answer, which an attempt was given already.
    Given,
    /// Multiple choices at a terminal, and the held value selects none.
    Choose(&'static str),
    /// No answer, or more than one.
    Lacking,
    /// One answer, which changes the value the caller gave at this member,
    /// by its dotted name, and which the kind cannot describe.
    Changes(String),
}
/// The first member, by its dotted name, where `answer` gives another
/// value than `held` does; a member only one of them holds is not compared.
fn changed(held: openbindings::JsonRef<'_>, answer: openbindings::JsonRef<'_>) -> Option<String> {
    let (Some(members), Some(_)) = (held.members(), answer.members()) else {
        let same = held.to_owned().semantic_eq(&answer.to_owned()) == Some(true);
        return (!same).then(String::new);
    };
    for member in members {
        let Some(name) = member.name.as_str() else {
            continue;
        };
        let Some(given) = answer.get(name) else {
            continue;
        };
        if let Some(below) = changed(member.value, given) {
            return Some(match below.is_empty() {
                true => name.to_owned(),
                false => format!("{name}.{below}"),
            });
        }
    }
    None
}
/// A stored object that ob context set would replace, as a hint
/// describes it beside the challenge: set stores a whole object, so a
/// member the object holds is dropped unless the new one holds it again.
struct Replaced {
    /// What it lacks of what the challenge requires, one list per
    /// alternative the schema offers; empty when one lacks nothing or the
    /// schema decides nothing.
    lacks: Vec<Vec<String>>,
    /// Its members the challenge's schema does not describe. A member the
    /// schema describes is one the challenge asks for, whatever is stored
    /// for it; one it does not may serve another challenge of the source.
    unasked: Vec<String>,
    /// Whether the schema names any member: one that names none decides
    /// nothing, so `unasked` holds every member and is not said to be
    /// outside what the challenge asks for.
    decided: bool,
    entries: Vec<String>,
}
impl Replaced {
    /// Nothing when `stored` has no members to drop.
    fn of(stored: &Context, ch: &ContextChallenge, provider: &Provider) -> Option<Self> {
        let entries = provider.stored_entries(ch, stored.value().value());
        let stored = context::members(stored);
        if stored.is_empty() {
            return None;
        }
        let described = prompt::described(ch);
        let has = stored.iter().map(|(name, _)| name.clone()).collect();
        let shown = |name: &String| text::visible(name).into_owned();
        Some(Self {
            lacks: (prompt::lacking(ch, &has).iter())
                .map(|set| set.iter().map(shown).collect())
                .collect(),
            unasked: (stored.iter())
                .filter(|(name, _)| !described.contains(name))
                .map(|(name, _)| shown(name))
                .collect(),
            decided: !described.is_empty(),
            entries,
        })
    }
    /// What a hint says after "the stored object": `, which lacks key, and
    /// holds apiKy, a member this challenge does not ask for`; nothing when
    /// it has nothing to name.
    fn which(&self) -> String {
        let mut clauses = Vec::new();
        if !self.lacks.is_empty() {
            let sets: Vec<String> = (self.lacks.iter())
                .map(|set| text::series(set, "and"))
                .collect();
            let either = if self.lacks.iter().any(|set| set.len() > 1) {
                sets.join(", or ")
            } else {
                text::series(&sets, "or")
            };
            clauses.push(format!("lacks {either}"));
        }
        if !self.unasked.is_empty() {
            let names = text::series(&self.unasked, "and");
            clauses.push(match (self.decided, self.unasked.len()) {
                (false, _) => format!("holds {names}"),
                (true, 1) => format!("holds {names}, a member this challenge does not ask for"),
                (true, _) => format!("holds {names}, members this challenge does not ask for"),
            });
        }
        if !self.entries.is_empty() {
            let entries = crate::output::capped(&self.entries, |more| format!("{more} more"));
            clauses.push(format!(
                "has stored credentials to carry forward: {}",
                text::series(&entries, "and")
            ));
        }
        if clauses.is_empty() {
            String::new()
        } else {
            format!(", which {}", clauses.join(", and "))
        }
    }
}

/// The binding's unsuccessful completion. ERR_REFUSED asserts that the call
/// had no effect (Binding Invoker), so it is a refusal (exit 3), never a call
/// that may have taken effect. A connection that could not be made is a
/// network failure, as ob show reports one (exit 2). A message
/// the kind carries as its data, a JSON string, follows ob's sentence after a
/// colon; other data is shown below it. An error that carries nothing is
/// said in what the built-in kind that carried the call told ob of it
/// through its hooks, `explanation`, when it told anything. A failure in
/// carrying the call to a delegate, which `carrier` names, names the
/// delegate's own binding, whose kind gave the explanation. `opened`: the
/// call itself had opened, so one that did not complete may have taken
/// effect, which ob's sentence says.
fn terminal(
    e: &InvocationError,
    preflight: bool,
    opened: bool,
    call: &Call<'_>,
    carrier: Option<&kinds::Carrier>,
    explanation: Option<&kinds::Explanation>,
) -> Error {
    let (b, explanation) = match carrier {
        Some(c) => (c.subject.as_str().into(), c.explanation.as_ref()),
        None => (text::visible(call.binding.key()), explanation),
    };
    let answered = explanation
        .and_then(|e| e.outcome.as_deref())
        .filter(|_| carrier.is_none() && !preflight);
    let (status, sentence) = match e.code() {
        _ if let Some(answered) = &answered => (1, text::visible(answered).into_owned()),
        _ if explanation.is_some_and(|e| e.unreached) => {
            (2, format!("{b} could not reach its service"))
        }
        "ERR_REFUSED" if preflight => (3, format!("{b} would refuse the call")),
        "ERR_REFUSED" => (3, format!("{b} refused the call")),
        "ERR_CANCELLED" => provider_cancelled(&b, preflight, call.deadline.dispatches.any()),
        "CONTEXT_REQUIRED" => (3, format!("{b} requires context")),
        _ if preflight => (4, format!("{b} could not answer preflight")),
        "ERR_OPERATION_VALIDATION_FAILED" => {
            (1, "a streamed value fails the operation's schema".into())
        }
        "ERR_SCHEMA_UNRESOLVED" => (
            1,
            "a streamed value gets no verdict against the operation's schema".into(),
        ),
        _ => (1, format!("{b} did not complete")),
    };
    // A call that could not reach a delegate, for want of context ob never
    // sends one, says so in its own sentence, whatever its code.
    let sentence = carrier.and_then(|c| c.unasked.clone()).unwrap_or(sentence);
    let may_have_taken_effect = status == 1
        && opened
        && (!call.deadline.dispatches.any() || call.deadline.dispatches.may_have_taken_effect());
    let sentence = if may_have_taken_effect && answered.is_none() {
        sentence + TAKEN_EFFECT
    } else {
        sentence
    };
    let relayed = (e.data().and_then(|d| d.view().as_str().map(str::to_owned)))
        .or_else(|| explanation?.words.clone().filter(|_| e.data().is_none()))
        .filter(|_| answered.is_none());
    let message = match relayed {
        Some(relayed) => format!("{sentence}: {}", text::visible(&relayed)),
        None => sentence,
    };
    // A delegate's answer that is not what its operation returns is named.
    let message = match carrier.and_then(|c| c.why.as_deref()) {
        Some(why) => format!("{message}: {why}"),
        None => message,
    };
    let mut error = Error::new(status, e.code(), message);
    if e.code() == "ERR_CANCELLED" {
        let step = if !preflight && !call.deadline.dispatches.any() {
            "retry when the provider is ready"
        } else {
            "check the provider before retrying"
        };
        error.hints.push(step.into());
    }
    if let Some(why) = explanation
        && carrier.is_none()
    {
        error.report.diagnostic.clone_from(&why.diagnostic);
        error.report.text_details.clone_from(&why.text_details);
        error.hints.extend(why.hints.iter().cloned());
    }
    if may_have_taken_effect
        && let Some(diagnostic) = &error.report.diagnostic
        && matches!(
            diagnostic.get("status").and_then(serde_json::Value::as_u64),
            Some(429 | 503)
        )
        && diagnostic.contains_key("retryAfter")
    {
        error.hints.insert(
            0,
            "check whether the call took effect before sending it again".into(),
        );
    }
    error.report.may_have_taken_effect = Some(may_have_taken_effect);
    error.frame.data = e.data().cloned();
    error.details = carrier.map(|c| c.details.clone()).unwrap_or_default();
    if let Some(why) = explanation {
        let details = why.details.iter();
        // A carrier's outcome may be hidden by the delegate's error.
        let extra = (call.opts.json || carrier.is_some()).then_some(&why.json_details);
        error.details.extend(
            details
                .chain(extra.into_iter().flatten())
                .map(|line| text::visible(line).into_owned()),
        );
    }
    error
}

fn invocation_disclosure(
    kind: &str,
    binding: &str,
    origin: &str,
    description: std::result::Result<
        openbindings_kind_description::KindDescription,
        openbindings_kind_description::KindError<io::Error>,
    >,
) -> Result<openbindings_kind_description::InvokeDescription> {
    let described = description.map_err(|why| {
        let reason = match &why {
            openbindings_kind_description::KindError::Provider(error) => error.to_string(),
            _ => why.to_string(),
        };
        Error::new(
            3,
            "ERR_REFUSED",
            format!(
                "cannot read the execution disclosure for {} through {}: {}. Nothing was sent",
                text::visible(kind),
                text::visible(origin),
                text::visible(&reason)
            ),
        )
        .hint(format!(
            "check the provider with ob kind {} or choose another binding",
            text::shell(kind)
        ))
    })?;
    described.invoke().ok_or_else(|| {
        Error::new(
            3,
            "ERR_REFUSED",
            format!(
                "kind {} did not disclose invocation for binding {}. Nothing was sent",
                text::visible(kind),
                text::visible(binding)
            ),
        )
        .hint("choose another binding or ask the provider to disclose invocation")
    })
}

fn provider_cancelled(binding: &str, preflight: bool, dispatched: bool) -> (u8, String) {
    if !preflight && !dispatched {
        return (2, format!("{binding} cancelled the call; nothing was sent"));
    }
    (
        if preflight { 4 } else { 1 },
        format!("{binding} cancelled the call"),
    )
}

fn closed_call(binding: &str, effect: &str) -> Error {
    Error::new(
        1,
        "ERR_TRANSPORT_CLOSED",
        format!(
            "the call through {} ended without a terminal frame{effect}",
            text::visible(binding)
        ),
    )
    .hint("check the service for the result before retrying")
}

/// One warning describes the first output that did not pass; however the call
/// ends, a deadline included, another counts the rest.
struct Unvalidated<'a> {
    count: usize,
    warnings: &'a Warnings,
}

impl Drop for Unvalidated<'_> {
    fn drop(&mut self) {
        if self.count > 1 {
            let n = self.count - 1;
            let outputs = if n == 1 { "output" } else { "outputs" };
            self.warnings.warn(format!(
                "{n} more {outputs} did not pass the output schema's check; ob printed {} unchanged",
                if n == 1 { "it" } else { "them" }
            ));
        }
    }
}

async fn drive<F: Future<Output = std::result::Result<(), InvocationError>>>(
    invocation: Invocation<F>,
    inputs: &mut [input::Input],
    advice: &Advice<'_>,
    op: &Operation,
    sent: &input::Sent,
    pending: &mut Option<SaveContext>,
) -> Result<(Option<InvocationError>, usize)> {
    let opts = advice.call.opts;
    let frames = opts.frames;
    let control = invocation.control();
    let (input, mut output) = invocation.split();
    if advice.call.provider.input_credentials().is_some() {
        kinds::Exchange::capture_key_input(&advice.call.binding);
    }
    let mut sending = std::pin::pin!(input::feed(inputs, input, sent));
    let mut done = false;
    let mut outputs = 0;
    let mut unvalidated = Unvalidated {
        count: 0,
        warnings: advice.call.warnings,
    };
    let mut out = crate::output::stdout();
    let protect_key_input = || {
        if let Some((binding, value)) = kinds::Exchange::take_key_input()
            && let Some(protect) = advice.call.provider.input_credentials()
        {
            protect(&binding, value.as_ref());
        }
    };
    loop {
        tokio::task::yield_now().await;
        let event = tokio::select! {
            event = output.next_frame() => event,
            fed = &mut sending, if !done => {
                fed.map_err(|mut error| {
                    // Input ob cannot read ends the live exchange, which may
                    // already have taken effect.
                    control.cancel();
                    error.code = "ERR_CANCELLED".into();
                    if advice.call.deadline.dispatches.any() {
                        error.status = 1;
                        let effect = if advice.call.deadline.dispatches.may_have_taken_effect() {
                            ", which may have taken effect"
                        } else {
                            "; nothing took effect"
                        };
                        error.message.push_str(&format!("; ob cancelled the call{effect}"));
                    } else {
                        error.status = 2;
                        error.message.push_str("; ob cancelled the call; nothing was sent");
                    }
                    error
                })?;
                done = true;
                continue;
            }
        };
        advice.call.deadline.checkpoint().await;
        let (binding, event) =
            event.map_or((None, None), |frame| (frame.binding, Some(frame.event)));
        let binding = || binding_member(opts.first_binding.take().and(binding.clone()).as_deref());
        match event {
            Some(event @ (OutputEvent::Output(_) | OutputEvent::Unvalidated { .. })) => {
                let (v, failure) = match event {
                    OutputEvent::Unvalidated { value, failure } => (value, Some(failure)),
                    OutputEvent::Output(value) => (value, None),
                    _ => unreachable!("matched above"),
                };
                let value = text::compact(v.text());
                advice.call.deadline.checkpoint().await;
                outputs += 1;
                advice.call.deadline.emitted.set(true);
                let line = if frames {
                    let why = failure.as_ref().map_or_else(String::new, |failure| {
                        format!(",\"unvalidated\":\"{}\"", failure.code())
                    });
                    format!(
                        "{{\"kind\":\"output\"{},\"value\":{value}{why}}}\n",
                        binding()
                    )
                } else {
                    value + "\n"
                };
                let mut written = display(&mut out, line, advice.call.warnings);
                let saved = match pending.take() {
                    Some(answer) if answer.was_used() => answer.save(advice.call),
                    _ => Ok(()),
                };
                if let Some(failure) = failure {
                    unvalidated.count += 1;
                    if unvalidated.count == 1 {
                        written = written.and_then(|()| out.flush());
                        if written.is_ok() {
                            protect_key_input();
                            let keep_context = advice.stored_for_readd().await;
                            advice.call.warnings.warn(unvalidated_output(
                                &failure,
                                (outputs, &v),
                                op,
                                advice,
                                keep_context,
                            ));
                        }
                    }
                }
                saved?;
                written.map_err(Error::undelivered)?;
            }
            Some(OutputEvent::Complete) => {
                if frames {
                    // The call is over, so a reader that went away leaves
                    // its answer.
                    let written = writeln!(out, "{{\"kind\":\"complete\"{}}}", binding());
                    crate::output::unless_gone(written).map_err(Error::undelivered)?;
                    opts.terminal_sent.set(true);
                }
                return Ok((None, outputs));
            }
            Some(OutputEvent::InputClosed) => {
                if frames {
                    writeln!(out, "{{\"kind\":\"input_closed\"{}}}", binding())
                        .map_err(Error::undelivered)?;
                }
            }
            Some(OutputEvent::Error(e)) => {
                protect_key_input();
                if let Some(failure) = control.validation_failure() {
                    // The SDK withholds a failing input: it was accepted but
                    // never delivered.
                    let count = sent.count();
                    let n = count - control.undelivered_inputs().unwrap_or(0).min(count) + 1;
                    return Err(invalid_input(
                        &e,
                        &failure,
                        n,
                        sent.value(n).as_ref(),
                        op,
                        advice,
                    ));
                }
                return Ok((Some(e), outputs));
            }
            _ => {
                let effect = if advice.call.deadline.dispatches.any()
                    && !advice.call.deadline.dispatches.may_have_taken_effect()
                {
                    ""
                } else {
                    TAKEN_EFFECT
                };
                return Err(closed_call(advice.call.binding.key(), effect));
            }
        }
        out.flush().map_err(Error::undelivered)?;
    }
}
/// The `n`th input, which the SDK checked after the call opened, and the value
/// itself when ob holds it.
fn invalid_input(
    e: &InvocationError,
    failure: &ValidationFailure,
    n: usize,
    value: Option<&JsonValue>,
    op: &Operation,
    advice: &Advice<'_>,
) -> Error {
    let opts = advice.call.opts;
    // The call had opened, and what the binding did on opening is its kind's
    // (help: Checks).
    let dispatches = &advice.call.deadline.dispatches;
    let consequence = if dispatches.any() && !dispatches.may_have_taken_effect() {
        ""
    } else {
        "; the call had opened, so it may have taken effect"
    };
    let mut error = Error::new(
        1,
        e.code(),
        format!(
            "input {n} {} the input schema of {} and was not sent{consequence}",
            problem(failure),
            text::visible(op.key())
        ),
    );
    error.report.value = Some(ValuePosition {
        side: "input",
        position: n,
        argument: None,
    });
    let mut outcome = match failure.evidence() {
        ValidationEvidence::Evaluation(outcome) => crate::values::judged_with(
            outcome,
            value,
            op.document(),
            crate::values::ProblemView::InvokeInput,
        ),
        ValidationEvidence::Preparation(failure) => crate::values::unprepared(failure),
    };
    advice
        .call
        .explain_input_problems(&mut outcome, value, &CancellationToken::new());
    let details = input::details(outcome, &mut error.report, opts.json);
    error.details = listed(opts, op, "input", &details).into_owned();
    error
}

fn problem(failure: &ValidationFailure) -> &'static str {
    match failure.code() {
        "ERR_OPERATION_VALIDATION_FAILED" => "fails",
        _ => "gets no verdict against",
    }
}

/// The warning for the `n`th output, which ob printed though it does not
/// satisfy the operation's output schema.
fn unvalidated_output(
    failure: &ValidationFailure,
    (n, value): (usize, &JsonValue),
    op: &Operation,
    advice: &Advice<'_>,
    keep_context: bool,
) -> Warning {
    let mut outcome = match failure.evidence() {
        ValidationEvidence::Evaluation(outcome) => evaluator::judged(outcome, value, op),
        ValidationEvidence::Preparation(failure) => crate::values::unprepared(failure),
    };
    let mut schemas = OutputSchemaEdits::new();
    if let crate::values::Outcome::Fails { problems, .. } = &mut outcome {
        for problem in problems {
            if !problem.secondary {
                schemas
                    .entry(problem.output_schema.clone())
                    .or_default()
                    .insert(match (&problem.output_reference, &problem.null_type_at) {
                        (Some(at), null_type) => OutputEdit::Reference {
                            at: at.clone(),
                            admits_null: null_type.is_some(),
                        },
                        (None, Some(at)) => OutputEdit::NullType(at.clone()),
                        (None, None) => OutputEdit::Schema,
                    });
            }
            problem.mask_credentials();
        }
    }
    if schemas.is_empty() {
        schemas.entry(None).or_default().insert(OutputEdit::Schema);
    }
    let mut facts = ReportFacts::default();
    let mut warning = Warning::new(format!(
        "output {n} {} the output schema of {}; ob printed it unchanged",
        problem(failure),
        text::visible(op.key())
    ));
    let problems = input::details(outcome, &mut facts, false);
    for line in &*listed(advice.call.opts, op, "output", &problems) {
        warning.detail(line);
    }
    if facts.problems_complete == Some(false)
        && let ValidationEvidence::Evaluation(openbindings::ValueOutcome::Fails {
            problems, ..
        }) = failure.evidence()
    {
        // The SDK reports incomplete evidence for other reasons too.
        warning.detail(
            if explanation_size(problems) >= SDK_EXPLANATION_PROBLEM_LIMIT {
                format!(
                    "the problem list stopped at the evaluator's limit of {SDK_EXPLANATION_PROBLEM_LIMIT} problems"
                )
            } else {
                "the evaluator could not list every problem".into()
            },
        );
    }
    let unresolved = (failure.code() == "ERR_SCHEMA_UNRESOLVED").then_some(failure.evidence());
    let why = advice.unvalidated_output(&schemas, keep_context, unresolved);
    for note in why.notes {
        warning.detail(note);
    }
    warning.hints(why.hints)
}

// The SDK's evaluator caps the total across the root and all alternatives.
const SDK_EXPLANATION_PROBLEM_LIMIT: usize = 100;

fn explanation_size(problems: &[openbindings::ValueProblem]) -> usize {
    problems.len()
        + problems
            .iter()
            .map(|problem| match &problem.details {
                Some(openbindings::ValueProblemDetails::Alternatives { problems }) => {
                    problems.iter().map(|branch| explanation_size(branch)).sum()
                }
                _ => 0,
            })
            .sum::<usize>()
}
/// The lines under a value's error or warning, at most ten in text, as
/// warnings are capped (STYLE S5), then how many more and the ob validate
/// command that lists every one for the value given it in a file.
fn listed<'a>(
    opts: &Options<'_>,
    op: &Operation,
    side: &str,
    details: &'a [String],
) -> std::borrow::Cow<'a, [String]> {
    crate::output::capped(details, |n| {
        format!(
            "and {n} more; ob validate {} --operation {} --{side} @FILE lists them all",
            copyable(opts.doc),
            text::shell(op.key())
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_late_document_hop_keeps_the_previous_response_status() {
        let client = crate::network::Client::default();
        for url in ["http://127.0.0.1:0/doc", "http://127.0.0.1:0/"] {
            poll_expired(crate::network::document(
                &client,
                url,
                Duration::from_secs(1),
            ))
            .await;
        }
    }

    #[test]
    fn a_retry_challenge_discards_only_a_rejected_credential() {
        let mut why = kinds::Explanation::default();
        let discard = |why: &kinds::Explanation| retry_refused("CONTEXT_REQUIRED", true, why, "/a");
        assert!(!discard(&why));
        why.request_rejected = true;
        why.rejected = Some(Rejected {
            said: String::new(),
            carried: vec![],
            held: vec!["/b".into()],
        });
        assert!(!discard(&why));
        why.rejected.as_mut().unwrap().held.push("/a".into());
        assert!(discard(&why));
    }

    #[test]
    fn a_store_lock_deadline_after_dispatch_does_not_suggest_retrying() {
        let deadline = Rc::new(Deadline::new(Some(Duration::ZERO)));
        runtime().ok().unwrap().block_on(INVOKE_DEADLINE.scope(
            deadline.clone(),
            deadline.dispatches.observe(async {
                let request = kinds::MaskedRequest { full: "write value".into(), preview: None, without_query: None };
                let sent = kinds::dispatch_started("fixture", &request, false, None, || true);
                sent(true);
                let error = lock_time_left().unwrap_err();
                assert!(deadline.waiting_for_lock.get());
                assert_eq!(error.code, "ERR_CONTEXT_LOCKED");
                assert_eq!(error.status, 1);
                assert!(error.message.ends_with(TAKEN_EFFECT));
                assert_eq!(
                    error.hints,
                    ["the context store is busy. A longer --timeout gives ob more time to get the lock"]
                );
            }),
        ));
    }

    /// With no operation named, ob reads the document and lists what it can
    /// call. The parser still requires <operation>, so this relaxes it.
    #[test]
    fn invoke_without_an_operation_lists_the_operations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.obi.json");
        let none = dir.path().join("none.obi.json");
        std::fs::write(
            &path,
            include_str!("../../tests/fixtures/validate/tasks.obi.json"),
        )
        .unwrap();
        std::fs::write(&none, r#"{"openbindings":"0.2.0","operations":{}}"#).unwrap();
        let root = crate::commands::root()
            .mut_subcommand("invoke", |c| c.mut_arg("operation", |a| a.required(false)));
        for (doc, details, message) in [
            (
                &path,
                // Item 49: an operation no binding realizes is marked.
                vec![
                    "createTask",
                    "listTasks",
                    "completeTask",
                    "notifications.send (no binding)",
                ],
                format!(
                    "ob invoke needs <operation>; {} has 4 operations",
                    path.display()
                ),
            ),
            (
                &none,
                vec![],
                format!(
                    "ob invoke needs <operation>; {} has no operations",
                    none.display()
                ),
            ),
        ] {
            let matches = root
                .clone()
                .try_get_matches_from(["ob", "invoke", doc.to_str().unwrap()])
                .unwrap();
            let (_, invoke) = matches.subcommand().unwrap();
            let error = run(invoke, &Warnings::default(), async |_| {
                Ok(Registry::default())
            })
            .unwrap_err();
            assert_eq!(
                (error.status, error.message, error.details),
                (2, message, details.iter().map(|d| d.to_string()).collect())
            );
            // consumer C7: the list is followed by the command that calls one.
            let hints: Vec<String> = if details.is_empty() {
                vec![
                    "add the operation to the document or choose a document that contains it"
                        .into(),
                ]
            } else {
                vec![format!(
                    "ob invoke {} '<operation>' calls one of them",
                    crate::text::shell(doc.to_str().unwrap())
                )]
            };
            assert_eq!(error.hints, hints);
        }
    }

    /// What a hint says of the stored object ob context set would replace:
    /// what it lacks of what the challenge requires, and the members it
    /// holds that the challenge's schema does not describe, in any of its
    /// alternatives, named as ones the challenge does not ask for, never as
    /// ones to keep; a schema that names no members decides nothing, so
    /// each is named without either (choice 75; panel g16 Opus 3).
    #[test]
    fn a_hint_names_what_the_stored_object_lacks_and_what_the_challenge_does_not_ask_for() {
        let registry = crate::installed_kinds::builtins();
        let provider = registry.iter().next().unwrap();
        let which = |schema: &str, stored: &str| {
            let value = |text: &str| JsonValue::parse(text).unwrap();
            let challenge = format!(r#"{{"message":"m","schema":{schema}}}"#);
            let challenge = ContextChallenge::try_from(value(&challenge)).unwrap();
            let stored = Context::try_from(value(stored)).unwrap();
            Replaced::of(&stored, &challenge, provider).map(|replaced| replaced.which())
        };
        let both = r#"{"token":1,"zone":2}"#;
        let zone = || Some(", which holds zone, a member this challenge does not ask for".into());
        for schema in [
            r#"{"properties":{"token":{}}}"#,
            r#"{"required":["token"]}"#,
            r#"{"oneOf":[{"properties":{"key":{}}},{"anyOf":[{"required":["token"]}]}]}"#,
            r#"{"allOf":[true,{"properties":{"token":{}}}]}"#,
            r##"{"$defs":{"a b":{"required":["token"]}},"oneOf":[{"$ref":"#/$defs/a%20b"},{"$ref":"#"}]}"##,
        ] {
            assert_eq!(which(schema, both), zone(), "{schema}");
        }
        // Every stored member is asked for again, and none is missing.
        let schema = r#"{"properties":{"token":{}},"required":["zone"]}"#;
        assert_eq!(which(schema, both), Some(String::new()));
        // A member named inside a member's own schema is not described.
        let schema = r#"{"properties":{"token":{"properties":{"zone":{}}}}}"#;
        assert_eq!(which(schema, both), zone());
        // Nothing to compare: each stored member is named, as neither.
        for schema in [
            "{}",
            r#"{"minProperties":1,"required":"token"}"#,
            r##"{"$ref":"#/no"}"##,
        ] {
            assert_eq!(
                which(schema, both),
                Some(", which holds token and zone".into()),
                "{schema}"
            );
        }
        assert_eq!(which(schema, "{}"), None);
        // What the challenge requires and the object lacks is named, for
        // each alternative it offers (panel g16 Opus 3: a misspelt member).
        let key = r#"{"type":"object","properties":{"key":{"type":"string"}},"required":["key"]}"#;
        assert_eq!(
            which(key, r#"{"apiKy":"abc"}"#),
            Some(
                ", which lacks key, and holds apiKy, a member this challenge does not ask for"
                    .into()
            )
        );
        assert_eq!(which(key, r#"{"key":"wrong"}"#), Some(String::new()));
        let fixture = include_str!("../../tests/fixtures/service-challenge.json");
        let tasks = JsonValue::parse(fixture.trim_end()).unwrap();
        let tasks = tasks.view().get("schema").unwrap().text().to_owned();
        assert_eq!(
            which(&tasks, r#"{"region":"eu","zone":"a"}"#),
            Some(", which lacks accessToken or apiKey, and holds region and zone, members this challenge does not ask for".into())
        );
        assert_eq!(which(&tasks, r#"{"apiKey":"k"}"#), Some(String::new()));
        for (schema, stored, lacks) in [
            (
                r#"{"oneOf":[{"required":["a","b"]},{"required":["c"]}]}"#,
                r#"{"c":null,"b":null}"#,
                None,
            ),
            (
                r#"{"oneOf":[{"required":["a","b"]},{"required":["c"]}]}"#,
                r#"{"b":null}"#,
                Some("a or c"),
            ),
            (
                r#"{"allOf":[{"required":["a"]},{"anyOf":[{"required":["b"]},{"required":["c"]}]}]}"#,
                r#"{"x":null}"#,
                Some("a and b, or a and c"),
            ),
            (
                r##"{"$defs":{"k":{"required":["key"]}},"$ref":"#/$defs/k","required":["region"]}"##,
                r#"{"region":null}"#,
                Some("key"),
            ),
            (
                r#"{"oneOf":[false,{"required":["a"]}]}"#,
                r#"{"x":null}"#,
                Some("a"),
            ),
            // A cycle, or more alternatives than a hint names, decides nothing.
            (
                r##"{"oneOf":[{"required":["a"]},{"$ref":"#"}]}"##,
                r#"{"x":null}"#,
                None,
            ),
            (
                r#"{"anyOf":[{"required":["a"]},{"required":["b"]},{"required":["c"]},{"required":["d"]},{"required":["e"]},{"required":["f"]},{"required":["g"]},{"required":["h"]},{"required":["i"]}]}"#,
                r#"{"x":null}"#,
                None,
            ),
        ] {
            let said = which(schema, stored).unwrap();
            let named = said
                .strip_prefix(", which lacks ")
                .map(|rest| rest.split(", and holds").next().unwrap_or(rest).to_owned());
            assert_eq!(named.as_deref(), lacks, "{schema} {stored}: {said}");
        }
    }

    /// --timeout bounds everything the command waits on: a delegate that
    /// never answers while ob builds the registry ends with the deadline.
    #[test]
    fn the_deadline_covers_asking_delegates() {
        // ob asks delegates once it has read the document.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.obi.json");
        std::fs::write(
            &path,
            include_str!("../../tests/fixtures/validate/tasks.obi.json"),
        )
        .unwrap();
        for (preflight, status) in [(false, 2), (true, 4)] {
            let mut args = vec!["ob", "invoke", path.to_str().unwrap(), "listTasks"];
            // Room to read the document, which a deadline that passes
            // first reports instead, on the slowest runner too.
            args.extend(["--timeout", "2s"]);
            if preflight {
                args.push("--preflight");
            }
            let matches = crate::commands::root().try_get_matches_from(args).unwrap();
            let (_, invoke) = matches.subcommand().unwrap();
            let started = Instant::now();
            let error = run(invoke, &Warnings::default(), async |_| {
                std::future::pending::<Result<Registry>>().await
            })
            .unwrap_err();
            assert!(started.elapsed() < Duration::from_secs(5));
            assert_eq!(
                (error.status, error.code.as_str()),
                (status, "ERR_CANCELLED")
            );
        }
    }
}

#[cfg(test)]
#[test]
fn a_closed_or_cancelled_provider_identifies_the_binding_and_recovery() {
    let closed = closed_call("my.binding", TAKEN_EFFECT);
    assert_eq!(closed.code, "ERR_TRANSPORT_CLOSED");
    assert!(
        closed
            .message
            .contains("my.binding ended without a terminal frame")
    );
    assert!(
        closed
            .hints
            .iter()
            .any(|hint| hint.contains("check the service for the result before retrying"))
    );
    for (preflight, dispatched, status, step) in [
        (false, false, 2, "nothing was sent"),
        (false, true, 1, "cancelled the call"),
        (true, false, 4, "cancelled the call"),
    ] {
        let (actual, message) = provider_cancelled("my.binding", preflight, dispatched);
        assert_eq!(actual, status);
        assert!(message.contains("my.binding cancelled the call") && message.contains(step));
    }
}

#[cfg(test)]
#[test]
fn missing_disclosures_identify_the_provider_binding_and_alternative() {
    use openbindings_kind_description::{KindDescription, KindError};
    let failed = invocation_disclosure(
        "fixture.kind",
        "remote",
        "d_1234",
        Err(KindError::Provider(io::Error::other("service unavailable"))),
    )
    .err()
    .unwrap();
    assert!(
        failed
            .message
            .contains("fixture.kind through d_1234: service unavailable")
    );
    assert!(failed.hints[0].contains("ob kind fixture.kind or choose another binding"));
    let description = KindDescription::from_json(
        JsonValue::parse(r#"{"kind":"fixture.kind","description":"fixture","supports":[]}"#)
            .unwrap(),
    )
    .unwrap();
    let omitted = invocation_disclosure("fixture.kind", "remote", "d_1234", Ok(description))
        .err()
        .unwrap();
    assert!(
        omitted
            .message
            .contains("fixture.kind did not disclose invocation for binding remote")
    );
    assert!(omitted.hints.iter().any(|hint| {
        hint.contains("choose another binding or ask the provider to disclose invocation")
    }));
}
