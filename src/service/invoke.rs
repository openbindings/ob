use super::*;
use crate::{
    closings::{Closings, OUTLIVED},
    install::interfaces::Origin,
    kinds::{self, InvocationBindingCheck, LeadsTo, Provider, Registry, Rejected},
    network::{
        address::{Barred, HandedOut},
        proxy::Route,
    },
    output::{Warning, display},
    programs::Runs,
    validate,
};
use openbindings::{Binding, ConformantDocument, JsonValue, Operation, ValueOutcome};
use openbindings_context::{Context, ContextChallenge};
use openbindings_invocation::{
    BindingRequest, CanActOnKind, CancellationToken, DefaultOperationInvoker, Invocation,
    InvocationError, OperationAddress, OperationRequest, OutputEvent,
};
use openbindings_kind_description::{DescribeKindRequest, KindDescriptorExt};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap, hash_map::Entry},
    future::Future,
    rc::Rc,
    time::{Duration, Instant},
};

struct Options<'a> {
    words: &'a ArgMatches,
    draft: Option<&'a ArgMatches>,
    native_hops: Cell<bool>,
    /// The document as messages name it.
    doc: &'a str,
    /// The document as ob reads it, which may say which registration it is.
    exact: Cow<'a, str>,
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
    /// What ob asks about the document's programs under, if it asks, once the
    /// document is read.
    asked_about: RefCell<Option<String>>,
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
            words: m,
            draft: crate::native::enabled(m).then_some(m),
            native_hops: Cell::new(false),
            doc: arg(m, "obi"),
            exact: match Run::here().taken() {
                Some(taken) => taken.argument().to_owned().into(),
                None => arg(m, "obi").into(),
            },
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
            asked_about: RefCell::default(),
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
    fn retry_after(
        &self,
        binding: &Binding,
        mut sources: impl Iterator<Item = impl AsRef<str>>,
    ) -> String {
        let source = binding.source_key();
        self.again(binding, sources.any(|s| s.as_ref() == source))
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
) -> Result<(ConformantDocument, Option<Origin>)> {
    let mut loaded = load_within(name, deadline.remaining(), warnings)
        .await
        .map_err(|mut e| {
            // An origin that publishes no OBI is a definite answer (R1, exit
            // 1), which for invoke otherwise means a call that may have taken
            // effect: say that this one sent nothing.
            if e.status == 1 {
                e.message.push_str(", so the call was not sent");
            }
            e
        })?;
    deadline.handed_out.replace(loaded.by.take());
    if let Some(proof) = loaded.validation.conformant() {
        return Ok((proof, loaded.origin));
    }
    let (code, state) = match loaded.validation.report().conclusion {
        Conformance::NonConformant => ("ERR_DOCUMENT_NON_CONFORMANT", "non-conformant"),
        _ => ("ERR_DOCUMENT_UNDETERMINED", "of undetermined conformance"),
    };
    let mut error = Error::new(
        3,
        code,
        format!(
            "{} is {state} ({}), so the call was not sent",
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
    // Reject a mistaken selection before any binding can run.
    store::profile()?;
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
    let deadline = Rc::new(Deadline {
        given: (opts.timeout)
            .map(|timeout| format!("{} ", text::visible(timeout)))
            .unwrap_or_default(),
        ..Deadline::new(duration)
    });
    if let Some(step) = Run::here().step() {
        let acts = step.starts(deadline.waiting.clone());
        deadline.dispatches.tell(acts);
    } else if let Some((took, status)) = (Run::here().taken()).and_then(interfaces::Taken::fetching)
    {
        deadline.has_read(took, status);
    }
    /// What ended the call before its own end.
    enum Cut {
        Signal(u8),
        Deadline,
    }
    let closings = Closings::default();
    let of_process = Run::here().is_process();
    if of_process {
        output::begin_call()?;
    }
    let runtime = runtime()?;
    runtime
        .block_on(async {
            let mut work = Box::pin(closings.during(INVOKE_DEADLINE.scope(
                deadline.clone(),
                kinds::observe_call(opts.may_ask(), None, async {
                    let result = call(&opts, &deadline, kinds, &control, warnings).await;
                    // Include synchronous errors. Never replace a published terminal answer.
                    if !opts.terminal_sent.get() {
                        deadline.checkpoint().await;
                    }
                    match (result, deadline.signalled()) {
                        // It ended what ob did after the call.
                        (Err(error), Some(status)) if error.code == "ERR_CANCELLED" => {
                            Err(deadline.cancelled(status))
                        }
                        (result, _) => result,
                    }
                }),
            )));
            // One listener for the whole call, so that no signal falls between two turns of the loop.
            // A caller that stops the run in memory stands for the signal it would send a process.
            let run = Run::here();
            let mut interrupted = std::pin::pin!(async {
                tokio::select! {
                    status = cancellation_signal(&deadline) => status,
                    () = run.stopped() => Ok(130),
                }
            });
            // The losing call future is dropped before anything is closed.
            let end = loop {
                tokio::select! { biased;
                    signal = &mut interrupted => {
                        let status = signal?;
                        control.cancel();
                        drop(work);
                        break Err(Cut::Signal(status));
                    }
                    _ = deadline.passed() => {
                        if deadline.dispatches.finish_on_deadline() {
                            // Let the native transport recover what it had already
                            // received. It stops at the transport unless that is
                            // a complete response.
                            let ended = std::future::poll_fn(|cx| {
                                std::task::Poll::Ready(std::future::Future::poll(work.as_mut(), cx))
                            }).await;
                            if deadline.answered.borrow().is_some() {
                                match ended {
                                    std::task::Poll::Ready(result) => break Ok(result),
                                    std::task::Poll::Pending => continue,
                                }
                            }
                        }
                        control.cancel();
                        drop(work);
                        break Err(Cut::Deadline);
                    }
                    result = &mut work => break Ok(result),
                }
            };
            // The graph of this step may not wait as long as the step does.
            if let Some(step) = Run::here().step() {
                step.leaves(&deadline.tasks.borrow());
            }
            // Before anything is said of the end, since that says what ob stopped. Another
            // signal ends the wait. The one before is used up, so this listens anew.
            let left = closings.end(another_signal(&deadline)).await;
            // Last of all: a connection that was still being set up can have carried the call
            // while ob waited. Nothing waits from here on, so nothing more goes out.
            if end.is_err() {
                deadline.dispatches.interrupted();
            }
            if of_process {
                // Nobody listens from here on, so a signal does again what it did before ob
                // listened. If one has already ended the call, ob ends within a second, and
                // another at the same moment is the same wish.
                #[cfg(unix)]
                if deadline.signalled().is_none() {
                    crate::signals::give_back();
                }
                // Asked again: one that came just before that is only noted here.
                let cut = end.is_err() || deadline.signalled().is_some();
                output::end_call(if cut {
                    Some(Instant::now())
                } else {
                    deadline.end.get()
                });
            }
            if !left.is_empty() {
                Run::here().gives_up();
                deadline.outlived.borrow_mut().extend_from_slice(&left);
            }
            let ended = match end {
                Err(Cut::Signal(status)) => Err(deadline.cancelled(status)),
                Err(Cut::Deadline) if deadline.reading.get() => Err(deadline.read_error(opts.doc)),
                Err(Cut::Deadline) => Err(deadline_error(&opts, &deadline)),
                Ok(result) => deadline.answer(&opts, result),
            };
            if ended.is_ok() {
                // No error is there to say it.
                for name in left {
                    warnings.warn(format!("{name}: {OUTLIVED}"));
                }
                for task in deadline.tasks.take() {
                    warnings.warn(task);
                }
            }
            ended
        })
        .map_err(|mut error| {
            relay(&deadline, warnings);
            // Whatever ended the call, such as output that nobody takes, some steps of
            // a graph can have acted.
            if error.report.graph.is_none()
                && error.report.challenge.is_none()
                && deadline.dispatches.any()
            {
                deadline.describe_steps(&mut error);
            }
            if Run::here().gave_up() {
                // A step of a graph that failed says it too, without its name.
                error.details.retain(|line| line != OUTLIVED);
                match &deadline.outlived.take()[..] {
                    [] => error.details.push(OUTLIVED.into()),
                    steps => (error.details)
                        .extend(steps.iter().map(|step| format!("{step}: {OUTLIVED}"))),
                }
            }
            error.details.extend(deadline.tasks.take());
            opts.report_changes(&mut error.report.diagnostic);
            if let Some(how) = &*deadline.delivery.borrow() {
                let inside = how.as_ref().map_err(String::as_str);
                let diagnostic = error.report.diagnostic.get_or_insert_with(Default::default);
                diagnostic.extend(delivery_members(inside));
            }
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
            // Status 2 says that the call was not sent, also where ob fails after the call.
            if error.status == 2 && !opts.preflight && deadline.dispatches.any() {
                let (status, effect) = deadline.effect();
                error.status = status;
                if !error.message.is_empty() {
                    error.message.push_str(effect);
                }
                let may_have = deadline.dispatches.may_have_taken_effect();
                error.report.may_have_taken_effect = Some(may_have);
            }
            error.report.call_not_sent = deadline.dispatches.call_not_sent();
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
            let raw = kind.as_raw_value();
            // Once this call listened to it, it is no longer at its default.
            if !deadline.heard.borrow().contains(&raw) {
                if crate::signals::default_action(raw).is_none() {
                    return std::future::pending().await;
                }
                deadline.heard.borrow_mut().push(raw);
            }
            let mut listener = signal(kind)?;
            // Tokio wakes the supervisor when the reactor runs again. Record
            // the signal immediately, even while the call monopolizes a poll.
            let pending = deadline.signal_pending.clone();
            // SAFETY: the handler performs only a lock-free atomic store.
            let _hook = Hook(unsafe {
                signal_hook_registry::register(kind.as_raw_value(), move || {
                    pending.store(status, std::sync::atomic::Ordering::Relaxed);
                })?
            });
            listener.recv().await;
            Ok(status)
        }
        tokio::select! {
            status = caught(deadline, SignalKind::interrupt(), 130) => status,
            status = caught(deadline, SignalKind::quit(), 131) => status,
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

/// Does `work` of another command than a call, and waits for what that has to close. A
/// signal still ends ob as it ends any program, but `work` is dropped first, and that
/// stops the programs that it started. On Windows ob takes them with it. `tell` gets a
/// line for each that may still run.
pub(crate) async fn dropped_by_signals<T>(
    work: impl Future<Output = T>,
    tell: impl Fn(String),
) -> io::Result<T> {
    let closings = Closings::default();
    let work = closings.during(work);
    let tell_of = |left: Vec<String>| {
        if !left.is_empty() {
            Run::here().gives_up();
        }
        for name in left {
            tell(format!("{name}: {OUTLIVED}"));
        }
    };
    #[cfg(unix)]
    {
        let deadline = Deadline::new(None);
        let lent = crate::signals::Lent::new();
        let mut heard = std::pin::pin!(cancellation_signal(&deadline));
        let ended = tokio::select! { biased;
            signal = &mut heard => Err(signal?),
            // The listener is there by now, since it comes first.
            done = async {
                lent.listens();
                work.await
            } => Ok(done),
        };
        tell_of(closings.end(another_signal(&deadline)).await);
        // From here on a signal ends ob at once. One that came before may be known here
        // alone, if it did not end `work`.
        drop(lent);
        let came = (deadline.signal_pending).load(std::sync::atomic::Ordering::Relaxed);
        let status = ended.as_ref().err().copied().unwrap_or(came);
        if status != 0 {
            crate::signals::end(i32::from(status) - 128);
        }
        Ok(ended.unwrap_or_else(|status| std::process::exit(status.into())))
    }
    #[cfg(not(unix))]
    {
        let done = work.await;
        tell_of(closings.end(std::future::pending::<()>()).await);
        Ok(done)
    }
}

/// Waits for a signal after the one that ended the call or the pull. One that comes at the
/// same moment is the same wish: GNU timeout signals a program and then its group, a closed
/// terminal and its shell each send a hangup, and one that came while the work held the
/// thread is heard only now. So nobody listens for the first tenth of a second.
async fn another_signal(deadline: &Deadline) {
    tokio::time::sleep(Duration::from_millis(100)).await;
    if cancellation_signal(deadline).await.is_err() {
        std::future::pending::<()>().await;
    }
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
    let run = Run::here();
    let step = run.step();
    let read = if let Some(step) = step {
        // Everything of a graph is of the one document that its call has read.
        deadline.handed_out.replace(step.handed_out().cloned());
        Ok((step.document().clone(), None))
    } else if let Some(args) = opts.draft {
        let (args, document) = (args.clone(), opts.exact.to_string());
        read_on_worker(move || Ok(crate::native::proof(&args, &document, false)?)).await
    } else {
        conformant(&opts.exact, deadline, warnings).await
    };
    let (mut proof, origin) = match read {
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
    if obi::is_url(opts.doc) && deadline.handed_out.borrow().is_none() {
        let url = fetch::parse_url(opts.doc)?;
        deadline.handed_out.replace(HandedOut::by(&url, None));
    }
    // A graph has asked for its steps before the first one, and from an address no
    // program starts.
    if step.is_none() && deadline.handed_out.borrow().is_none() {
        let asked = interfaces::asked_about(opts.doc, origin.as_ref());
        opts.asked_about.replace(asked);
    }
    deadline.checkpoint().await;
    deadline.reading.set(false);
    opts.native_hops.set(proof.uses_native_references());
    // A source replacement can win between reading the document and
    // looking up its context. Reselect using the document read with the
    // kept record before opening the call.
    let mut announced: Option<String> = None;
    let mut looked_at: Option<String> = None;
    let mut context = StartingContext::new(opts, deadline);
    loop {
        let op = identify(opts, &proof, control)?;
        let bindings = ordered_bindings(&op);
        let registry = Rc::new(if proof.uses_native_references() {
            crate::installed_kinds::builtins()
        } else {
            let mut wanted: Vec<_> = bindings
                .iter()
                .map(|b| b.source().kind().into_owned())
                .collect();
            wanted.sort();
            wanted.dedup();
            kinds(wanted).await?
        });
        let invoker = DefaultOperationInvoker::new(registry.as_ref());
        let mut call =
            match select(&op, bindings, &registry, &invoker, &mut context, warnings).await {
                Ok(call) => call,
                Err(SelectionError::Failed(error)) => return Err(error),
                Err(SelectionError::Replaced(new)) => {
                    proof = context.replaced(*new);
                    continue;
                }
            };
        let using = || {
            let key = text::visible(call.binding.key());
            format!("using binding {key}{}", call.passed_over)
        };
        if let Some(step) = step.filter(|_| opts.preflight && !call.passed_over.is_empty()) {
            step.chooses(using());
        }
        if let Some(step) = step.filter(|_| opts.preflight && call.provider.makes_calls()) {
            // Whoever looks through the graph around it looks through this one too.
            step.saw(graph::Seen::graph(&call.binding));
            return Ok(0);
        }
        let read = std::mem::take(&mut context.inputs);
        // An answer that stands in the document uses no input, so ob opens none. A call that
        // goes somewhere can act: a step before it that failed, or a wrong file name, has to
        // stop it, also where the binding uses no input. A step of a graph begins with a value
        // that reaches it.
        let ignores = step.is_none() && call.provider.has_fixed_answer(&call.binding);
        if ignores {
            if !opts.inputs.is_empty() && looked_at.as_deref() != Some(call.binding.key()) {
                let key = text::visible(call.binding.key());
                warnings.warn(format!("binding {key} uses no input, so ob ignores it"));
                looked_at = Some(call.binding.key().to_owned());
            }
        } else {
            let prepared = input::prepare(&opts.inputs, read).await.map_err(|mut e| {
                if e.code.is_empty() {
                    e.report.code = Some("ERR_INPUT_UNREADABLE");
                }
                e
            })?;
            let Some(inputs) = prepared else {
                return Err(empty_input(opts).await);
            };
            context.inputs = inputs;
        }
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
        if opts.preflight
            && announced.as_deref() != Some(call.binding.key())
            && let Some(note) = call.provider.preflight_note(&call.binding)
        {
            warnings.warn(note);
        }
        if (!opts.preflight || !call.passed_over.is_empty())
            && announced.as_deref() != Some(call.binding.key())
        {
            writeln!(crate::output::stderr(), "{}", using())?;
            announced = Some(call.binding.key().to_owned());
        }
        if !opts.preflight {
            call.confirm(control).await?;
        }
        if opts.context.is_none() && call.provider.origin() == "built-in" {
            call.lookup_key = context.key_for_lookup(&call.binding).await?;
        }
        let stored = if let Some(key) = &call.lookup_key {
            match context.lookup(key, &call.operation).await {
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
        // A lookup can select a new binding with the same key. Only
        // inspect members against the selected map. Later values are
        // checked as they are planned or delivered, without read-ahead.
        if let Some(used) = call.provider.used_input(&call.binding)
            && let Some(given) = input::peek(&mut context.inputs).await?
        {
            call.warn_unused(&used, &given);
        }
        let initial = call.context(stored, &mut context).await?;
        let inputs = context.inputs;
        let mut result = execute(&call, &registry, &invoker, inputs, initial, control).await;
        if let Err(error) = &mut result
            && error.code == "CONTEXT_REQUIRED"
        {
            call.warn_on_copy();
        }
        return result;
    }
}

// Never ask delegates to advertise, encode an opening, or look up stored
// context for a proof whose owners the voluntary protocol cannot carry.
fn check_local_providers(
    registry: &Registry,
    bindings: &[Binding],
    named: &[String],
) -> Result<()> {
    for b in bindings
        .iter()
        .filter(|b| named.is_empty() || named.iter().any(|key| key == b.key()))
    {
        if !(registry.for_invoke(&b.source().kind())).is_some_and(Provider::preflight_sends_nothing)
        {
            let key = text::visible(b.key());
            let message = format!(
                "binding {key} is of a kind that is not built in, and ob cannot give a delegate a document with native references, so the call was not sent"
            );
            let hint = "choose a built-in binding with --binding, or see ob help native";
            return Err(Error::from(crate::native::unsupported(message)).hint(hint));
        }
    }
    if !crate::install::resolve::built_in_invocation_is_known() {
        let message = "a delegate can come before the built-in support, and ob cannot give a delegate a document with native references, so the call was not sent";
        // No binding helps: this holds for every kind.
        let hint = "look at ob delegate list for a preference above 0 for invoke or a registration that ob cannot read, or see ob help native";
        return Err(Error::from(crate::native::unsupported(message.into())).hint(hint));
    }
    Ok(())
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
        let spelled = operation_keys(proof);
        let keys: Vec<&str> = spelled.iter().map(AsRef::as_ref).collect();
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
                let doc = copyable(opts.doc);
                // A pull needs a file or standard input.
                let check = if obi::read_only(opts.doc) {
                    format!("ob show {doc} -F json | ob source pull - --check")
                } else {
                    format!("ob source pull {doc} --check")
                };
                e.hints
                    .push(format!("{check} lists anything the sources leave out"));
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
        .filter_map(|m| op.document().dependency(&m.name.as_str()?))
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
        .filter_map(|m| op.document().binding(&m.name.as_str()?))
        .filter(|b| b.operation_key() == op.key())
        .collect()
}
/// The operations an error lists, in the one form every name that identifies
/// nothing takes (ob help documents, Names; crate::names): what `holder`
/// has, then each key on a detail line, marking each operation no binding
/// realizes, which no call can reach (item 49). A close name was already
/// offered, by key or alias, so none is looked for here.
fn listing(e: &mut Error, holder: &str, doc: &str, proof: &ConformantDocument) {
    let spelled = operation_keys(proof);
    let keys: Vec<&str> = spelled.iter().map(AsRef::as_ref).collect();
    let fallback = crate::names::There {
        holder,
        noun: ("operation", "operations"),
        names: &keys,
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
fn operation_keys(proof: &ConformantDocument) -> Vec<std::borrow::Cow<'_, str>> {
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
    let given = &deadline.given;
    if deadline.waiting.get().is_some() {
        return context_locked(deadline);
    }
    let (status, effect) = if opts.preflight {
        (4, "")
    } else {
        deadline.effect()
    };
    let mut error = Error::new(
        status,
        "ERR_CANCELLED",
        format!("the {given}deadline for the call passed{effect}"),
    );
    deadline.describe_stop(&mut error);
    deadline.describe_in_flight(&mut error, Some(opts));
    let phase = match deadline.in_flight() {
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
fn context_locked(deadline: &Deadline) -> Error {
    let given = &deadline.given;
    let (status, effect) = deadline.effect();
    let what = deadline.waiting.get().unwrap_or(LOCK);
    let asking = credentials::ASKING;
    let hint = match (what == LOCK, deadline.dispatches.any()) {
        (true, false) => {
            "the context store is busy. Run again when it is free, or give --timeout a longer deadline".to_owned()
        }
        (true, true) => {
            "the context store is busy. A longer --timeout gives ob more time to get the lock".into()
        }
        (false, false) => format!(
            "{what}{asking}. Run again and answer it, or give --context @FILE for this call"
        ),
        (false, true) => format!(
            "{what}{asking}. A longer --timeout gives more time to answer it"
        ),
    };
    let mut error = Error::new(
        status,
        "ERR_CONTEXT_LOCKED",
        format!("the {given}deadline passed while waiting for {what}{effect}"),
    )
    .hint(hint);
    deadline.describe_timeout(&mut error, "context-lock");
    error
}
/// Whether the output that the process gives ends before its end. That of a step goes to
/// its graph.
fn cut_output() -> bool {
    Run::here().is_process() && output::undelivered()
}
/// What ob's own sentence about a call that had opened and did not complete, or
/// was answered with a failure, ends with, before any words it relays (choice
/// 79): only ERR_REFUSED asserts that a call had no effect.
pub(super) const TAKEN_EFFECT: &str = "; the call may have taken effect";
/// Its end when attempts were made but none may have taken effect. It says
/// only what ob knows, not whether any attempt was sent or recorded.
const NO_CHANGE: &str = "; each attempt asked for no change or was rejected";
/// Its end when the program that serves the call started, and the call had not begun to go
/// to it.
const NOT_CALLED: &str = "; the program was started, and the call was not sent to it";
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

/// What decides whether ob asks before a call runs something here.
struct Approval {
    /// Where the OBI was fetched, including any redirect.
    /// A file or pipe belongs to the caller, so ob asks nothing.
    about: Option<String>,
    /// Whether --yes was given.
    yes: bool,
    may_ask: bool,
}
impl Approval {
    fn new(opts: &Options<'_>) -> Self {
        Self {
            about: opts.asked_about.borrow().clone(),
            yes: opts.yes,
            may_ask: opts.may_ask(),
        }
    }

    /// Whether what `shows` describes may run, given the OBI it is from and
    /// whether ob asks.
    async fn given(&self, shows: impl FnOnce(&str, bool) -> String) -> Result<bool> {
        let Some(about) = &self.about else {
            return Ok(true);
        };
        let asks = self.may_ask && !self.yes;
        let shown = shows(about, asks);
        writeln!(crate::output::stderr(), "{shown}")?;
        if !asks {
            return Ok(self.yes);
        }
        confirm_call("Run it? [y/N] ", prompt::CONFIRM_HINT).await
    }
}

/// Nobody knows for which interface something is done. A task of its own does not know
/// of the call that began it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NotInACall;
impl std::fmt::Display for NotInACall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ob lost track of the interface that this is for, so it sent nothing")
    }
}

/// Why ob sends something that belongs to no call of an interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OwnRequest {
    /// It asks a delegate, which the person registered.
    AsksDelegate,
    /// A source command signs in, for a file of the person's own.
    SourceCommand,
}
tokio::task_local! {
    static OWN_REQUEST: OwnRequest;
}
/// Says that `work` belongs to no call, where there is none. Within a call it changes
/// nothing, and a task that `work` leaves behind does not have it.
pub(crate) async fn without_a_call<T>(why: OwnRequest, work: impl Future<Output = T>) -> T {
    OWN_REQUEST.scope(why, work).await
}
/// The same for work that waits for nothing.
#[cfg(test)]
pub(super) fn now_without_a_call<T>(why: OwnRequest, work: impl FnOnce() -> T) -> T {
    OWN_REQUEST.sync_scope(why, work)
}

/// What handed out the document of the call that this is part of, if ob read it from
/// an address. Outside a call, only [`without_a_call`] says that there is none: a rule
/// about addresses must not be off because nobody knows of the call.
pub(crate) fn handed_out() -> std::result::Result<Option<HandedOut>, NotInACall> {
    let by = INVOKE_DEADLINE.try_with(|deadline| deadline.handed_out.borrow().clone());
    // The call comes first, also while it asks a delegate.
    by.or_else(|_| OWN_REQUEST.try_with(|_| None))
        .map_err(|_| NotInACall)
}
/// How to get a file of one's own, for which ob makes such a call. The file has no
/// context: without what the call used of it, it could go to another server.
pub(crate) fn saved_file_hint() -> String {
    let told = INVOKE_DEADLINE.try_with(|deadline| {
        let uses = deadline.uses.borrow();
        let source = uses.as_ref().map(|(key, ..)| key.source.clone());
        let gives_context = deadline.gives_context.get();
        (deadline.document.borrow().clone(), gives_context, source)
    });
    let (document, gives_context, source) = told.unwrap_or_default();
    let context = match source {
        _ if gives_context => ". Give the call of the file the same --context: without it, the call can go elsewhere".into(),
        Some(source) => format!(
            ". What is stored in context for the address does not go with it, and without that the call can go elsewhere. Store it for the file first, with ob context set <file> {} -",
            text::shell(&source)
        ),
        // It is another step's, or none.
        None if Run::here().step().is_some() => ". What is stored in context for the address does not go with it, and without that a step can go elsewhere. ob context set stores it for the file".into(),
        None => String::new(),
    };
    format!(
        "ob get {} saves the interface as a file of yours, and for a file ob makes such calls{context}",
        text::shell(&obi::typed(&document))
    )
}
/// The refusal of what ob does not do for an interface read from an address. `undone`
/// is about that alone: another part of the call may have acted before.
pub(super) fn barred(what: &str, undone: &str) -> Error {
    Error::not_begun(format!(
        "{what}. Somebody else can change an interface at an address between two calls, so from an address ob starts no program and calls nothing on this computer or in a private network. {undone}"
    ))
    .hint(saved_file_hint())
}
/// Ends the call with that, in place of what the kind says of it.
pub(crate) fn bar_call(origin: &str, why: Barred) {
    let error = barred(&leads_to(origin, why, false), NOT_SENT);
    let _ = INVOKE_DEADLINE.try_with(|deadline| deadline.denied.set(Some(error)));
}
fn leads_to(origin: &str, why: Barred, chosen: bool) -> String {
    let origin = text::visible(origin);
    match chosen {
        true => format!("its context sends the call to {origin}, an address {why}"),
        false => format!("the call goes to {origin}, an address {why}"),
    }
}
const NOT_SENT: &str = "This request was not sent";
const NOT_STARTED: &str = "The program was not started";

/// Whether the program of a call or a pull may start: asked when everything about it is
/// settled, so what the person sees is what runs. An error says why not.
pub(crate) async fn allow_program(start: &ob_tool::Start<'_>) -> std::result::Result<(), String> {
    let name = text::visible(start.name);
    // Without a call or a pull, nobody could be asked about the program either.
    let from = handed_out().map_err(|NotInACall| not_allowed(&name))?;
    if from.is_some() {
        let what = format!("the call runs {name}, a program on this computer");
        let error = barred(&what, NOT_STARTED);
        let why = error.message.clone();
        let _ = INVOKE_DEADLINE.try_with(|deadline| deadline.denied.set(Some(error)));
        return Err(why);
    }
    if let Some(agreed) = pulls::allow(start).await {
        return if agreed {
            Ok(())
        } else {
            Err(not_allowed(&name))
        };
    }
    let shows = |about: &str, asks: bool| {
        let whole = "--preflight shows everything and runs nothing.";
        crate::programs::shown(about, start, asks, whole)
    };
    allow(&name, "the program was not run", shows).await?;
    match Run::here().step() {
        Some(step) if !step.may_start(start) => {
            let message = format!(
                "{} was not allowed before the graph's first step, or not as it would start now; the program was not run",
                text::visible(&start.file.display().to_string())
            );
            let _ = INVOKE_DEADLINE.try_with(|deadline| {
                deadline.denied.set(Some(Error::not_begun(&*message)));
            });
            Err(message)
        }
        _ => Ok(()),
    }
}

/// Whether it is decided already that no program starts here: for an interface from an
/// address, after a no in a pull, and where there is neither a call nor a pull. This
/// asks nobody and uses up no approval, so a kind can look before it asks for context,
/// and in a preflight. The question belongs to the start alone, in [`allow_program`].
pub(crate) fn bars_programs() -> bool {
    let in_a_call = || INVOKE_DEADLINE.try_with(|_| ()).is_ok();
    handed_out() != Ok(None) || pulls::said_no().unwrap_or_else(|| !in_a_call())
}

/// Whether the programs that the steps of a graph would start may run: asked
/// once, before the first step. They are in [`Deadline::programs`]. The answer
/// says whether ob asks about this document at all, also if there is no program:
/// then none may start.
pub(super) async fn allow_steps() -> std::result::Result<bool, String> {
    let deadline = INVOKE_DEADLINE.with(Rc::clone);
    let approval = deadline.approval.take();
    let asks = (approval.as_ref()).is_none_or(|approval| approval.about.is_some());
    deadline.approval.set(approval);
    let programs = deadline.programs.borrow().clone().unwrap_or_default();
    if !programs.is_empty() {
        let often = deadline.often.borrow().clone();
        let shows = |about: &str, asks| {
            crate::programs::steps_shown(about, &programs, often.as_deref(), asks)
        };
        allow("a program of the graph", "no program was run", shows).await?;
    }
    Ok(asks)
}

fn not_allowed(name: &str) -> String {
    format!("{name} was not allowed to run")
}
async fn allow(
    name: &str,
    undone: &str,
    shows: impl FnOnce(&str, bool) -> String,
) -> std::result::Result<(), String> {
    let refused = || not_allowed(name);
    let deadline = INVOKE_DEADLINE.try_with(Rc::clone).map_err(|_| refused())?;
    let approval = deadline.approval.take().ok_or_else(refused)?;
    let hint = "--yes allows it, and --preflight shows what would run";
    let error = match approval.given(shows).await {
        Ok(true) => match deadline.still_stored(undone) {
            Ok(()) => return Ok(()),
            Err(error) => error,
        },
        Ok(false) => Error::new(3, "ERR_REFUSED", format!("{}; {undone}", refused())).hint(hint),
        Err(error) => error,
    };
    deadline.denied.set(Some(error));
    Err(refused())
}

/// How the words of the call that this is part of name its document.
pub(super) fn document_argument() -> String {
    INVOKE_DEADLINE.with(|deadline| deadline.document.borrow().clone())
}
/// Notes the programs that the steps of a graph would start, and what names those
/// steps of which something is not known, and those that can be called more than once.
pub(super) fn steps_start(
    programs: BTreeMap<String, Runs>,
    unsaid: Option<String>,
    often: Option<String>,
) {
    INVOKE_DEADLINE.with(|deadline| {
        deadline.programs.replace(Some(programs));
        deadline.unsaid.replace(unsaid);
        deadline.often.replace(often);
    });
}
/// Notes the steps of a graph, with those that would send a stored sign-in.
pub(super) fn steps_send(calls: covered::Calls) {
    INVOKE_DEADLINE.with(|deadline| deadline.steps_calls.replace(calls));
}
/// Whether the steps of a graph may send the sign-ins that are stored: settled
/// for all of them before the first step, with one question at most.
pub(super) async fn allow_sign_ins(binding: &str) -> std::result::Result<(), String> {
    let deadline = INVOKE_DEADLINE.with(Rc::clone);
    let Some((guard, name)) = deadline.guard.take() else {
        return Ok(());
    };
    let binding = binding.to_owned();
    let calls = deadline.with_steps(covered::Called { name, binding });
    let warnings = Warnings::default();
    let agreed = guard.agreed(&calls, "no step has begun", &warnings).await;
    deadline.relayed.borrow_mut().extend(warnings.into_added());
    agreed.map_err(|error| {
        let why = error.message.clone();
        deadline.denied.set(Some(error));
        why
    })
}
/// Notes what tells how far a graph got, for an end that comes from outside.
pub(super) fn steps_tell(steps: impl Fn() -> graph::SoFar + 'static) {
    INVOKE_DEADLINE.with(|deadline| deadline.steps.replace(Some(Box::new(steps))));
}
/// The prepared graph values, capped at two, or the input failure we
/// already saw while looking for the first value.
pub(super) fn graph_input() -> std::result::Result<ob_graph::Known, graph::Said> {
    INVOKE_DEADLINE.with(|deadline| deadline.graph_input.borrow().clone())
}
pub(super) fn graph_value() -> Option<JsonValue> {
    let values = graph_values()?;
    (values.len() == 1).then(|| values[0].clone())
}
pub(super) fn graph_over() -> bool {
    INVOKE_DEADLINE.with(|deadline| deadline.is_over())
}
pub(super) fn graph_values() -> Option<std::sync::Arc<[JsonValue]>> {
    INVOKE_DEADLINE.with(|deadline| deadline.graph_values.borrow().clone())
}
/// Ends when the input of the call that this is part of breaks off, and says why.
pub(super) async fn input_breaks_off() -> graph::Said {
    let deadline = INVOKE_DEADLINE.with(Rc::clone);
    loop {
        let changed = deadline.input_changed.notified();
        if let Some(why) = &*deadline.input_broke.borrow() {
            return why.clone();
        }
        changed.await;
    }
}
/// Notes the steps of a graph that ob tried to stop and gave up on.
pub(super) fn steps_outlive(steps: Vec<String>) {
    Run::here().gives_up();
    let _ = INVOKE_DEADLINE.try_with(|deadline| deadline.outlived.replace(steps));
}
/// Notes that a server may go on with a task whose outcome the caller does not have,
/// where a kind says that it leaves one.
pub(crate) fn leaves_task(left: &kinds::LeftTask) {
    let _ = INVOKE_DEADLINE.try_with(|deadline| deadline.leaves(left));
}
/// Whether this is the first look of the call that finds `line` for `operation`. A call
/// at a terminal can look through its graph twice.
pub(super) fn is_new(operation: &str, line: &str) -> bool {
    let line = (operation.to_owned(), line.to_owned());
    INVOKE_DEADLINE.with(|deadline| deadline.chosen.borrow_mut().insert(line))
}
/// Keeps what the steps of a graph warn of. A step that is called once for each of many
/// values says the same thing once.
pub(super) fn step_warns(warnings: Vec<Warning>) {
    INVOKE_DEADLINE.with(|deadline| {
        let mut relayed = deadline.relayed.borrow_mut();
        for warning in warnings {
            if !relayed.contains(&warning) {
                relayed.push(warning);
            }
        }
    });
}
/// Warns of what the work of a call or a pull noticed beside its result. Either says it at
/// its end.
pub(crate) fn noticed(line: String) {
    match INVOKE_DEADLINE.try_with(|_| ()) {
        Ok(()) => step_warns(vec![Warning::new(line)]),
        Err(_) => pulls::noticed(line),
    }
}
fn relay(deadline: &Deadline, warnings: &Warnings) {
    for warning in deadline.relayed.take() {
        warnings.warn(warning);
    }
}

/// How the attempt's run is delivered: inside ob, and whether it only reads
/// then, or by a process and why.
pub(crate) fn delivered(how: std::result::Result<bool, String>) {
    #[cfg(feature = "measure")]
    crate::inside::record(how.as_ref().map(drop).map_err(String::as_str));
    let _ = INVOKE_DEADLINE.try_with(|deadline| deadline.delivery.replace(Some(how)));
}

/// The members that say in a report whether a run was or would be done inside
/// ob, and else why not.
fn delivery_members<T>(
    inside: std::result::Result<T, &str>,
) -> impl Iterator<Item = (String, serde_json::Value)> {
    let (delivery, why) = match inside {
        Ok(_) => ("memory", None),
        Err(why) => ("process", Some(("deliveryReason".into(), why.into()))),
    };
    std::iter::once(("delivery".into(), delivery.into())).chain(why)
}

/// A synchronous store operation inside invoke shares the call's clock.
pub(super) fn lock_time_left() -> Result<Option<Duration>> {
    INVOKE_DEADLINE
        .try_with(|deadline| {
            let left = deadline.remaining();
            if left == Some(Duration::ZERO) {
                // Preserve the phase when the supervisor checks this synchronous error.
                if deadline.waiting.get().is_none() {
                    deadline.waiting.set(Some(LOCK));
                }
                return Err(context_locked(deadline));
            }
            Ok(left)
        })
        .unwrap_or(Ok(None))
}

/// Whether a call that waits for a person outside ob goes on, asked between two
/// looks. The outer select hears of the same stop, and says how the call ended.
pub(super) fn going_on() -> Result<()> {
    let stops = |deadline: &Rc<Deadline>| {
        if let Some(status) = deadline.signalled() {
            return Err(Error::new(status, "ERR_CANCELLED", "cancelled"));
        }
        // The clock stands while ob itself asks.
        match deadline.holds.get() {
            0 => lock_time_left().map(drop),
            _ => Ok(()),
        }
    };
    INVOKE_DEADLINE.try_with(stops).unwrap_or(Ok(()))
}

/// What a call waits for besides its own work, in words: the lock of the context
/// store, or the system's store. The threads that read for the call share it.
#[derive(Clone, Default)]
pub(super) struct Waiting(std::sync::Arc<std::sync::Mutex<Option<&'static str>>>);
pub(super) const LOCK: &str = "the context store lock";
thread_local! {
    static WAITING: RefCell<Waiting> = RefCell::default();
}
impl Waiting {
    pub fn get(&self) -> Option<&'static str> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn set(&self, what: Option<&'static str>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = what;
    }
    /// What this thread waits for from now on is what the call waits for.
    pub fn tell_here(self) {
        WAITING.set(self);
    }
}
/// Where the call that this thread works for is told what it waits for.
pub(super) fn waiting() -> Waiting {
    INVOKE_DEADLINE
        .try_with(|deadline| deadline.waiting.clone())
        .unwrap_or_else(|_| WAITING.with_borrow(Waiting::clone))
}

#[cfg(test)]
pub(crate) fn expire_invocation() {
    INVOKE_DEADLINE.with(|deadline| {
        deadline.end.set(Some(Instant::now()));
        deadline.changed.notify_waiters();
    });
}

/// Does `work` as one call of an OBI that a person's own file holds.
#[cfg(test)]
pub(crate) async fn in_a_call<T>(work: impl Future<Output = T>) -> T {
    let deadline = Rc::new(Deadline::new(None));
    deadline.approval.set(Some(Approval {
        about: None,
        yes: false,
        may_ask: false,
    }));
    INVOKE_DEADLINE.scope(deadline, work).await
}
/// The same for an OBI that this handed out.
#[cfg(test)]
pub(crate) async fn in_a_call_from<T>(by: HandedOut, work: impl Future<Output = T>) -> T {
    let deadline = Rc::new(Deadline::new(None));
    deadline.handed_out.replace(Some(by));
    INVOKE_DEADLINE.scope(deadline, work).await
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

/// Whether the caller supplied a deadline with --timeout, for this call or for the graph
/// that it is a step of. The graph stops its steps at its own, so a step counts no time.
pub(crate) fn has_deadline() -> bool {
    let own = INVOKE_DEADLINE.try_with(|deadline| deadline.end.get().is_some());
    own.unwrap_or(false) || Run::here().step().is_some_and(graph::Step::has_deadline)
}
/// How long a server may take to begin its answer. A caller with a deadline waits that long.
pub(crate) fn answer_limit() -> Option<Duration> {
    let limit = crate::network::DEADLINE;
    #[cfg(test)]
    let limit = std::env::var(TEST_ANSWER_MS).map_or(limit, |ms| {
        Duration::from_millis(ms.parse().expect("a test gives a number"))
    });
    (!has_deadline()).then_some(limit)
}
#[cfg(test)]
pub(super) const TEST_ANSWER_MS: &str = "OB_TEST_ANSWER_MS";

/// The exchange the deadline ended already held its complete response, so the
/// call finishes with that and no longer runs against the clock. The adapter
/// sends nothing after an exchange that was cancelled.
pub(crate) fn answered_by_deadline() {
    let _ = INVOKE_DEADLINE.try_with(|deadline| {
        deadline.answered.replace(deadline.dispatches.in_flight());
        deadline.end.set(None);
    });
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
    /// The status of a signal that came, and else 0.
    #[cfg(unix)]
    signal_pending: std::sync::Arc<std::sync::atomic::AtomicU8>,
    /// The signals that the call listens to, or did.
    #[cfg(unix)]
    heard: RefCell<Vec<i32>>,
    #[cfg(windows)]
    ctrl_c: RefCell<Option<tokio::signal::windows::CtrlC>>,
    /// The listener tells of a signal once.
    #[cfg(windows)]
    ctrl_c_came: Cell<bool>,
    duration: Option<Duration>,
    /// The duration as it was given, and a space, for the words of an error.
    given: String,
    end: Cell<Option<Instant>>,
    holds: Cell<usize>,
    held_since: Cell<Option<Instant>>,
    changed: tokio::sync::Notify,
    /// ob is reading the document: no call has opened, so a deadline that
    /// passes now is a read failure, not a call that may have taken effect.
    reading: Cell<bool>,
    read_status: Cell<Option<u16>>,
    waiting: Waiting,
    /// The request whose complete response was in hand as the deadline passed.
    answered: RefCell<Option<kinds::InFlight>>,
    kind: RefCell<Option<String>>,
    /// The call runs a program instead of sending something.
    runs: Cell<bool>,
    /// How the call's words name the document.
    document: RefCell<String>,
    /// The call's words give a context.
    gives_context: Cell<bool>,
    /// What the operations of a graph's steps would run on this computer. None until ob has
    /// looked at all of them, with nothing missing.
    programs: RefCell<Option<BTreeMap<String, Runs>>>,
    unsaid: RefCell<Option<String>>,
    often: RefCell<Option<String>>,
    /// Who is asked before the steps of a graph send a stored sign-in.
    guard: RefCell<Option<(covered::Guard, String)>>,
    /// The steps of a graph, with those that would send one.
    steps_calls: RefCell<covered::Calls>,
    /// Tells how far a graph got, in lines.
    steps: RefCell<Option<Steps>>,
    /// What was known about graph input before dispatch.
    graph_input: RefCell<std::result::Result<ob_graph::Known, graph::Said>>,
    graph_values: RefCell<Option<std::sync::Arc<[JsonValue]>>>,
    /// Why the input of a graph broke off.
    input_broke: RefCell<Option<graph::Said>>,
    input_changed: tokio::sync::Notify,
    /// The steps of a graph of which something may still run, and what ob did not wait
    /// for any longer.
    outlived: RefCell<Vec<String>>,
    /// The tasks that may go on at a server, in lines.
    tasks: RefCell<Vec<String>>,
    /// What was said of the bindings that a graph's operations use.
    chosen: RefCell<BTreeSet<(String, String)>>,
    /// The warnings of a graph's steps.
    relayed: RefCell<Vec<Warning>>,
    /// What the call uses of the store.
    uses: RefCell<Option<Uses>>,
    /// What [`delivered`] was told of the attempt's run, once there is one.
    delivery: RefCell<Option<std::result::Result<bool, String>>>,
    reprompt_diagnostic: Cell<Option<serde_json::Map<String, serde_json::Value>>>,
    // The outer deadline checks other bindings only if it can offer another call.
    selected: Cell<Option<(Binding, Rc<Registry>)>>,
    emitted: Cell<bool>,
    /// Set for each attempt whose kind lets ob ask just before the start.
    approval: Cell<Option<Approval>>,
    /// What handed out the document, if ob read it from an address.
    handed_out: RefCell<Option<HandedOut>>,
    /// Why ob did not let the attempt's program start, or its call go out.
    denied: Cell<Option<Error>>,
    /// Requests the operation dispatched or whose transport is still running.
    dispatches: kinds::Dispatches,
}
type Steps = Box<dyn Fn() -> graph::SoFar>;
/// The key, the operation that is called, and what was found.
type Uses = (store::Key, String, store::Found);
impl Deadline {
    /// The call of a graph, with all its steps.
    fn with_steps(&self, graph: covered::Called) -> covered::Calls {
        let mut calls = self.steps_calls.borrow().clone();
        calls.graph = Some(graph.name.clone());
        calls.others.push(graph);
        calls
    }
    /// After a question: a person who removed what the call uses of the store
    /// while it waited means that nothing uses it any more.
    fn still_stored(&self, so: &str) -> Result<()> {
        match &*self.uses.borrow() {
            Some((key, operation, found)) if store::removed(key, operation, found) => {
                Err(store::was_removed(&key.source, "ob asked", so))
            }
            _ => Ok(()),
        }
    }
    /// Server and task are what others wrote, and are shown whole: the person needs the
    /// exact id. ob does not know whether the task does go on.
    fn leaves(&self, left: &kinds::LeftTask) {
        let shown = |text: &str| text::visible(&quoted(text)).into_owned();
        let (server, task) = (shown(&left.server), shown(&left.task));
        let line = format!("a task may go on at {server}: {task}");
        let mut tasks = self.tasks.borrow_mut();
        if !tasks.contains(&line) {
            tasks.push(line);
        }
    }

    /// The call's result. A response the deadline left in hand that could only
    /// lead to another request, such as a redirect, missed the deadline.
    fn answer(&self, opts: &Options<'_>, result: Result<u8>) -> Result<u8> {
        match result {
            Err(error) if self.answered.borrow().is_some() && error.code == "ERR_CANCELLED" => {
                Err(deadline_error(opts, self))
            }
            result => result,
        }
    }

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

    /// What an end that the call did not reach by itself says of its effect, and
    /// its status: 2 only where ob knows that the call was not sent.
    fn effect(&self) -> (u8, &'static str) {
        if self.dispatches.may_have_taken_effect() {
            (1, TAKEN_EFFECT)
        } else if self.dispatches.server_waits() {
            (1, NOT_CALLED)
        } else if self.dispatches.any() {
            (1, NO_CHANGE)
        } else {
            (2, self.nothing_sent())
        }
    }

    fn nothing_sent(&self) -> &'static str {
        if self
            .dispatches
            .in_flight()
            .is_some_and(|flight| flight.unsent)
        {
            ". The connection to the origin was still being set up, so the call was not sent"
        } else if self.runs.get() {
            "; the program was not run"
        } else {
            "; the call was not sent"
        }
    }

    /// How far a graph got, if the call is of one.
    fn describe_steps(&self, error: &mut Error) {
        if let Some(steps) = &*self.steps.borrow() {
            let so_far = steps();
            error.details.extend(so_far.lines);
            error.report.graph = Some(so_far.report);
        }
    }

    /// How far ob stopped a program that it had started. Where it gave up, the
    /// end of the call says so.
    fn describe_stop(&self, error: &mut Error) {
        if cut_output() {
            error.details.push(
                "nobody read all of the output, so it is incomplete and can end inside a line"
                    .into(),
            );
        }
        self.describe_steps(error);
        if self.runs.get() && self.dispatches.any() && !Run::here().gave_up() {
            let stopped = match *self.delivery.borrow() {
                Some(Ok(true)) => "The command ran inside this ob and changes nothing",
                Some(Ok(false)) => {
                    "ob stopped the command, which ran inside this ob. Something the command started separately may still run"
                }
                _ if cfg!(windows) => {
                    "ob stopped the program and all that it had started. Something that another program started for it, such as a Windows service, may still run"
                }
                _ => {
                    "ob stopped the program and its process group. Something the program started separately may still run"
                }
            };
            error.details.push(stopped.into());
        }
    }

    /// That a signal ended the call. It has the signal's own status (129, 130, 131,
    /// 143), as shells expect, whether or not a request left; the message says which.
    fn cancelled(&self, status: u8) -> Error {
        let signal = match status {
            129 => "SIGHUP",
            131 => "SIGQUIT",
            143 => "SIGTERM",
            _ => "SIGINT",
        };
        let (_, effect) = self.effect();
        let message = format!("cancelled by {signal}{effect}");
        let mut error = Error::new(status, "ERR_CANCELLED", message);
        if !self.dispatches.any() {
            let again = match self.runs.get() {
                true => "run the command again to make the call",
                false => "run the command again to send the call",
            };
            error.hints.push(again.into());
        }
        error.report.diagnostic = self.reprompt_diagnostic.take();
        self.describe_stop(&mut error);
        self.describe_in_flight(&mut error, None);
        error
    }

    fn describe_in_flight(&self, error: &mut Error, timed_out: Option<&Options<'_>>) {
        let kind = self.kind.borrow();
        let (Some(kind), Some(flight)) = (kind.as_ref(), self.in_flight()) else {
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
            let hint = if cut_output() {
                "a longer --timeout gives the reader of the output more time"
            } else if flight.unsent {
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

    /// The request on its way, or the one the deadline let finish.
    fn in_flight(&self) -> Option<kinds::InFlight> {
        let answered = || self.answered.borrow().clone();
        self.dispatches.in_flight().or_else(answered)
    }

    fn new(duration: Option<Duration>) -> Self {
        Self {
            #[cfg(unix)]
            signal_pending: Default::default(),
            #[cfg(unix)]
            heard: Default::default(),
            #[cfg(windows)]
            ctrl_c: Default::default(),
            #[cfg(windows)]
            ctrl_c_came: Default::default(),
            duration,
            given: String::new(),
            end: Cell::new(duration.map(|d| Instant::now() + d)),
            holds: Cell::new(0),
            held_since: Cell::new(None),
            changed: tokio::sync::Notify::new(),
            reading: Cell::new(false),
            read_status: Cell::new(None),
            waiting: Waiting::default(),
            answered: RefCell::default(),
            kind: RefCell::default(),
            runs: Cell::default(),
            document: RefCell::default(),
            gives_context: Cell::default(),
            programs: RefCell::default(),
            unsaid: RefCell::default(),
            often: RefCell::default(),
            guard: RefCell::default(),
            steps_calls: RefCell::default(),
            steps: RefCell::default(),
            graph_input: RefCell::new(Ok(ob_graph::Known::default())),
            graph_values: RefCell::default(),
            input_broke: RefCell::default(),
            input_changed: tokio::sync::Notify::default(),
            outlived: RefCell::default(),
            tasks: RefCell::default(),
            chosen: RefCell::default(),
            relayed: RefCell::default(),
            uses: RefCell::default(),
            delivery: RefCell::default(),
            reprompt_diagnostic: Cell::default(),
            selected: Cell::default(),
            emitted: Cell::new(false),
            approval: Cell::default(),
            handed_out: RefCell::default(),
            denied: Cell::default(),
            dispatches: Default::default(),
        }
    }
    /// The words of the call were read with the document of an address. That took
    /// some of the time, and where it took all of it the document is not read.
    fn has_read(&self, took: Duration, status: Option<u16>) {
        self.end
            .set((self.duration).map(|duration| Instant::now() + duration.saturating_sub(took)));
        self.reading.set(true);
        self.read_status.set(status);
    }
    /// What is left of the deadline, for a network read that takes one.
    fn remaining(&self) -> Option<Duration> {
        self.end
            .get()
            .map(|end| end.saturating_duration_since(Instant::now()))
    }
    /// The status of a signal that ends the call, if one came.
    fn signalled(&self) -> Option<u8> {
        #[cfg(unix)]
        let signalled = match (self.signal_pending).load(std::sync::atomic::Ordering::Relaxed) {
            0 => None,
            status => Some(status),
        };
        #[cfg(windows)]
        let signalled = {
            let is_new = self.ctrl_c.borrow_mut().as_mut().is_some_and(|signal| {
                let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                signal.poll_recv(&mut cx).is_ready()
            });
            self.ctrl_c_came.set(is_new || self.ctrl_c_came.get());
            self.ctrl_c_came.get().then_some(130)
        };
        #[cfg(not(any(unix, windows)))]
        let signalled = None;
        signalled.or_else(|| Run::here().is_stopped().then_some(130))
    }
    /// Whether a signal or the deadline ends the call.
    fn is_over(&self) -> bool {
        self.signalled().is_some()
            || self.holds.get() == 0 && self.remaining() == Some(Duration::ZERO)
    }
    /// A single poll can include a whole transform and its result. If a
    /// signal or deadline intervened, let the outer select cancel and drop
    /// this future, retaining its dispatch evidence and the signal's status.
    async fn checkpoint(&self) {
        // The outer select hears of this stop too. A write that fails is no stop by itself.
        if self.is_over() {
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
type Invoker<'a> = DefaultOperationInvoker<&'a Registry>;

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
    opts: &'a Options<'a>,
    deadline: &'a Deadline,
    supplied: Option<Context>,
    stored: HashMap<String, store::Lookup>,
    /// The inputs as far as they are read.
    inputs: Vec<input::Input>,
}

impl<'a> StartingContext<'a> {
    fn new(opts: &'a Options<'a>, deadline: &'a Deadline) -> Self {
        Self {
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
            self.supplied = Some(context::supplied(arg, "--context", &self.opts.exact).await?);
        }
        Ok(self.supplied.as_ref().expect("context was read"))
    }

    /// Never let withheld context look like an empty store, either when
    /// deciding whether to skip a candidate or when starting the chosen call.
    /// Explicit one-call context bypasses both lookups.
    async fn key_for_lookup(&self, binding: &Binding) -> Result<Option<store::Key>> {
        let doc = &*self.opts.exact;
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
        if store::Store::has_marker_for_call(doc, &source, &self.deadline.waiting)
            .await
            .map_err(|error| error.hint(HINT))?
        {
            let message = format!(
                "native references prevent ob from using saved context for source {}. \
                 The destination is uncertain, so the call was not sent",
                text::visible(&source)
            );
            return Err(crate::native::unsupported(message).hint(HINT.into()).into());
        }
        Ok(None)
    }

    async fn lookup(
        &mut self,
        key: &store::Key,
        operation: &str,
    ) -> SelectionResult<&store::Lookup> {
        Ok(match self.stored.entry(key.source.clone()) {
            Entry::Occupied(entry) => {
                // The call can have waited for its input since.
                if let store::Lookup::Found(found) = entry.get()
                    && store::removed(key, operation, found)
                {
                    let (since, so) = ("this call began", "the call was not sent");
                    return Err(store::was_removed(&key.source, since, so).into());
                }
                entry.into_mut()
            }
            Entry::Vacant(entry) => {
                let waiting = &self.deadline.waiting;
                match store::Store::lookup_for_call(key.clone(), waiting).await? {
                    store::CallLookup::Current(lookup) => entry.insert(lookup),
                    store::CallLookup::Replaced(new) => {
                        return Err(SelectionError::Replaced(new));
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
        let check =
            |context| provider.check_invocation_binding(binding.document(), binding.key(), context);
        let check = match check(None) {
            InvocationBindingCheck::Checked(check) => check,
            InvocationBindingCheck::Refused(check) if alternatives => check,
            InvocationBindingCheck::Refused(_) => return Ok(None),
            InvocationBindingCheck::NeedsContext { problem, relayed } => {
                let supplied = if let Some(arg) = self.opts.context {
                    if arg == "-" && self.supplied.is_none() {
                        let Some(read) = input::ahead(&self.opts.inputs).await else {
                            return Err(empty_input(self.opts).await.into());
                        };
                        self.inputs = read;
                    }
                    Some(self.supplied(arg).await?.clone())
                } else if let Some(key) = self.key_for_lookup(binding).await? {
                    match self.lookup(&key, &binding.operation_key()).await? {
                        store::Lookup::Found(found) => {
                            Some(found.for_operation(&binding.operation_key())?)
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                match supplied.as_ref().map(|context| check(Some(context))) {
                    Some(InvocationBindingCheck::Checked(check)) => check,
                    Some(InvocationBindingCheck::Refused(check)) if alternatives => check,
                    Some(InvocationBindingCheck::Refused(_)) => return Ok(None),
                    _ if relayed && !alternatives => return Ok(None),
                    _ => kinds::BindingCheck::Problem(problem),
                }
            }
        };
        Ok(Unavailable::from_check(provider, binding, check))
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
    if op.document().uses_native_references() {
        check_local_providers(registry, &bindings, &named)?;
    }
    if named.is_empty()
        && let [binding] = bindings.as_slice()
        && let Some(provider) = registry.for_invoke(&binding.source().kind())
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
        select_named(registry, op, context, &named, &mut passed_over).await?
    } else if bindings.len() > 1
        && bindings
            .iter()
            .any(|b| registry.can_act_on(&b.source().kind()))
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
    let provider = registry.for_invoke(&binding.source().kind());
    opts.selected_binding.set(Some(SelectedBinding {
        key: binding.key().to_owned(),
        source: binding.source_key().into_owned(),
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
    let runs = provider.runs_program(binding.source().value().get("data"));
    deadline.runs.set(runs);
    deadline.document.replace(arg(opts.words, "obi").to_owned());
    deadline.gives_context.set(opts.context.is_some());
    Ok(Call {
        opts,
        operation: op.key().to_owned(),
        binding,
        passed_over,
        provider,
        deadline,
        warnings,
        warned_unused: Cell::new(false),
        lookup_key: None,
        other_entry: Default::default(),
        left: Default::default(),
        stored: Default::default(),
        stored_answer: Default::default(),
        found: RefCell::default(),
        unsaved: RefCell::default(),
        choices: Default::default(),
        renewal_places: RefCell::default(),
        asked: Default::default(),
        looked_elsewhere: Default::default(),
        copy_of: Default::default(),
        origin_said: Cell::default(),
    })
}

async fn execute(
    call: &Call<'_>,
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
    if call.provider.makes_calls() {
        let prepared = match input::prepared_error(&inputs) {
            Some(error) => Err(graph::Said {
                message: error.message.clone(),
                hints: error.hint.iter().cloned().collect(),
                ..graph::Said::default()
            }),
            None => Ok(input::prepared(&inputs)),
        };
        // A stream's known prefix is not a complete argument list.
        *call.deadline.graph_values.borrow_mut() = if prepared.is_ok() && !inputs.is_empty() {
            inputs
                .iter()
                .map(|value| match value {
                    input::Input::Inline(value) => Some(value.clone()),
                    input::Input::Stream(_) => None,
                })
                .collect::<Option<Vec<_>>>()
                .map(std::sync::Arc::from)
        } else {
            None
        };
        *call.deadline.graph_input.borrow_mut() = prepared;
    }
    // Preflight is advisory: the live call's challenge decides. Ask it first
    // only for --preflight, or at a terminal before streamed input is sent,
    // so what it predicts is acquired before the rest of the stream is read.
    let streamed = inputs.iter().any(|i| matches!(i, input::Input::Stream(_)));
    if opts.preflight || streamed && opts.may_ask() {
        let predicted = call
            .preflight(invoker, control, &mut context, &mut held, &mut inputs)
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
    let mut agreed = false;
    loop {
        call.may_go(context.as_ref(), control).await?;
        call.has_effect(context.as_ref(), &held)?;
        let run = Run::here();
        agreed = agreed || call.agreed(context.as_ref()).await?;
        held.carry(context.as_ref());
        let request = call.request(context.clone());
        if let Some(step) = run.step()
            && !step.begins()
        {
            return Err(Error::not_begun("the graph has stopped"));
        }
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
        let observed = invocation.control();
        call.deadline.approval.set(Some(Approval::new(opts)));
        let guard = || (call.guard(), opts.operation.to_owned());
        (call.deadline.guard).replace(call.guards_steps().then(guard));
        let (outcome, mut explanation, mask) = kinds::observe_attempt(
            opts.may_ask(),
            context.as_ref().map(|ctx| ctx.value().value().clone()),
            async {
                if context.is_none() && opts.context.is_none() && call.stored.get().is_none() {
                    kinds::Exchange::unconfigured_source(
                        &call.binding.source_key(),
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
                // A stop can end the call before what follows says it.
                let _unsaved = Unsaved(call);
                let handed = HandsOver {
                    call,
                    control: &observed,
                    written: Cell::new(false),
                };
                let result = crate::install::answer::run(
                    answer,
                    call.deadline
                        .dispatches
                        .observe(call.deadline.dispatches.telling(
                            drive(invocation, &mut inputs, &advice, &mut held.pending),
                            |notice| call.warnings.warn(notice),
                        )),
                )
                .await;
                handed.written.set(matches!(&result, Ok((None, _))));
                if let Some(pending) = held.pending.take() {
                    if matches!(&result, Ok((Some(e), _)) if e.code() == "CONTEXT_REQUIRED") {
                        held.superseded = Some(pending);
                    } else if pending.was_used() {
                        if let Err(error) = pending.save(call) {
                            call.unsaved.replace(Some((error, false)));
                        }
                    } else if matches!(&result, Ok((Some(e), _)) if e.code() == "ERR_REFUSED") {
                        call.warnings.warn(Warning::new(
                            "the answer was not stored because no request carried it",
                        ));
                    }
                }
                // How the call failed, or that it was stopped, counts for more.
                if !matches!(&result, Ok((None, _))) || call.deadline.is_over() {
                    call.still_unsaved();
                }
                if let Some((error, _)) = call.unsaved.take()
                    && matches!(&result, Ok((None, _)))
                {
                    return Err(error);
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
                let mask = outcome.is_some().then(kinds::Exchange::credential_mask);
                Ok::<_, Error>((outcome, explanation, mask))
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
                if let Some(step) = run.step() {
                    step.ended_well(observed.undelivered_inputs().unwrap_or(0));
                    // Nobody reads what a step writes to standard error.
                    step.notes(&explanation);
                }
                relay(call.deadline, call.warnings);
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
                let makes_calls = call.provider.makes_calls();
                if let Some(mut denied) = call.deadline.denied.take() {
                    if makes_calls {
                        denied.tell(&error);
                    }
                    return Err(denied);
                }
                // A challenge is the binding's, unless the kind carrying the
                // call to a delegate raised it, which no answer reaches.
                let mut carrier = call.provider.carrier(&error);
                // Whose answer a delegate gives, ob cannot tell. The steps of a graph were
                // masked one by one.
                let by_a_kind = call.provider.errors_are_its_own()
                    && !makes_calls
                    && !explanation.operations_own;
                let error = match mask {
                    Some(mask) if by_a_kind || carrier.is_some() => {
                        carrier = carrier.map(|carrier| mask.carrier(carrier));
                        mask.error(error)
                    }
                    _ => error,
                };
                // The interface has both codes assert that there was no effect.
                if matches!(error.code(), "CONTEXT_REQUIRED" | "ERR_REFUSED") {
                    call.deadline.dispatches.ended_without_effect();
                }
                // What a step needs is stored for the step's source, and no answer
                // here reaches it.
                let answerable = carrier.is_none() && !makes_calls;
                let mut challenge = error.context_required().filter(|_| answerable);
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
                    held.withhold(
                        std::slice::from_ref(&retry.place),
                        call.provider.credential_aliases(),
                    )?;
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
                    if let Some((missing, effective, others)) =
                        call.stored_challenge(ch, &mut held, control)
                    {
                        let Some(missing) = missing else {
                            context = Some(effective);
                            continue;
                        };
                        explanation = call.explain_challenge(&missing, Some(&effective));
                        if explanation.open_choice.is_empty() {
                            explanation.open_choice = others;
                        }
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
                    // A graph lets a step ask its supplier once more, and not after a stop.
                    // Only support that comes with ob says whether it was asked at all.
                    let step = run.step().filter(|_| {
                        explanation.request_rejected || call.provider.origin() != "built-in"
                    });
                    let ends = || {
                        let said = explanation.rejected.as_ref();
                        let said = said.map(|it| text::visible(&it.said).into_owned());
                        call.missing(&challenge, context.as_ref(), said, true, false, None)
                    };
                    let next = match step.is_none_or(graph::Step::may_ask_again) {
                        true => {
                            call.acquire(&challenge, context.as_ref(), &explanation, &mut held)
                                .await
                        }
                        false => Err(ends()),
                    };
                    // The run can have stopped while ob renewed a sign-in.
                    let next = next.and_then(|next| {
                        let asks = step.is_none_or(graph::Step::asks_again);
                        asks.then_some(next).ok_or_else(ends)
                    });
                    call.deadline.reprompt_diagnostic.take();
                    context = Some(next.map_err(|mut e| {
                        if e.code == "CONTEXT_REQUIRED" {
                            e.report.context_rejected = context.is_some();
                            e.report.challenge = Some(challenge.value().value().clone());
                            e.report.diagnostic = explanation.diagnostic;
                            if !e.report.terminal_eof {
                                e.report.text_details.extend(explanation.text_details);
                                e.report.text_details.extend(explanation.missing_login);
                                e.report.text_details.extend(explanation.open_choice);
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

/// The refusal of --input arguments that hold no JSON value. An empty file or
/// pipe, as an earlier step that failed leaves, must not become a call with no
/// input.
async fn empty_input(opts: &Options<'_>) -> Error {
    // Ctrl-C ends the writer of a pipe too: the signal is the answer.
    tokio::task::yield_now().await;
    let said = match opts.inputs.as_slice() {
        [arg] => format!("{} holds", crate::values::label("--input", None, arg)),
        _ => "the --input arguments hold".into(),
    };
    let hint = "supply one, or leave --input out to call with no input";
    let mut error = Error::usage(format!("{said} no JSON value")).hint(hint);
    error.report.code = Some("ERR_INPUT_UNREADABLE");
    error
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
        if all.iter().any(|b| b.key() == name) {
            named.push(name.clone());
            continue;
        }
        let through: Vec<_> = all
            .iter()
            .filter(|b| b.source_key() == name.as_str())
            .collect();
        match through[..] {
            [one] => named.push(one.key().to_owned()),
            [_, _, ..] => {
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
                    text::visible(&other.operation_key())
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
        let sources: Vec<_> = all.iter().map(|b| b.source_key()).collect();
        let mut names: Vec<&str> = all.iter().map(Binding::key).collect();
        for source in &sources {
            if !names.contains(&source.as_ref()) {
                names.push(source);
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
                    text::visible(&one.source().kind())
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
        form: Form,
    },
    Problem {
        key: String,
        source: String,
        location: Option<String>,
        problem: kinds::BindingProblem,
        form: Form,
    },
}

/// What the schema that a kind gives for binding data says of the data of one
/// binding. A call has no need of it, so ob asks only once the kind's rule has
/// ruled the binding out, to tell wrong data from data that it cannot use.
enum Form {
    Accepted,
    /// Why not, in the words of `ob validate --kinds`, and where in the data.
    Refused {
        at: String,
        why: String,
        /// Of the words above: the kind's own code, or the schema's keyword.
        code: String,
        /// The words are the kind's own.
        explained: bool,
    },
    /// There is no data, or no verdict on it.
    Untold,
}

impl Form {
    /// `problem` is what the kind's rule found, and `invalid` that it calls the data
    /// wrong, and not only something that this ob cannot use.
    fn of(
        provider: &Provider,
        binding: &Binding,
        problem: Option<&kinds::BindingProblem>,
        invalid: bool,
    ) -> Self {
        Self::told(provider, binding, problem, invalid).unwrap_or(Self::Untold)
    }

    fn told(
        provider: &Provider,
        binding: &Binding,
        problem: Option<&kinds::BindingProblem>,
        invalid: bool,
    ) -> Option<Self> {
        let data = binding.data()?;
        let request = DescribeKindRequest::new(provider.kind()).ok()?;
        let describer = provider.descriptor();
        let described = describer.describe_kind(request, CancellationToken::new());
        // Only a kind that ob has itself has such a rule, and it answers at once.
        let mut now = std::task::Context::from_waker(std::task::Waker::noop());
        let std::task::Poll::Ready(Ok(described)) = std::pin::pin!(described).poll(&mut now) else {
            return None;
        };
        let schema = crate::kind_data::prepare(described.binding_data()?).ok()?;
        match schema.explain(&data) {
            ValueOutcome::Satisfies => Some(Self::Accepted),
            ValueOutcome::Fails { problems, .. } => {
                // The kind explains the same part of the data better than its schema.
                // It can also be more exact: the schema stops at a member with several
                // forms. What the kind calls valid is no reason for the schema.
                let within = |inner: &str, outer: &str| {
                    let rest = inner.strip_prefix(outer);
                    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                };
                let explained = problem.filter(|problem| {
                    problem.in_data().is_some_and(|at| {
                        let mut places = problems.iter().filter_map(refused_place);
                        places.any(|place| within(&place, at) || invalid && within(at, &place))
                    })
                });
                if let Some(problem) = explained {
                    return Some(Self::Refused {
                        at: problem.at().to_owned(),
                        why: kinds::openapi_invocation_problem_message(problem).into_owned(),
                        code: problem.code.clone(),
                        explained: true,
                    });
                }
                let first = problems.first()?;
                Some(Self::Refused {
                    at: first.instance.to_string(),
                    why: crate::kind_data::detail(first),
                    code: crate::values::keyword(first).to_owned(),
                    explained: false,
                })
            }
            _ => None,
        }
    }

    /// Where the schema refuses the data, and the sentence about `subject`, such as
    /// `binding echo.cli's data`.
    fn refusal(&self, subject: &str) -> Option<(&str, String)> {
        let Self::Refused { at, why, .. } = self else {
            return None;
        };
        let said = format!("{subject} does not satisfy its kind's schema: {why}");
        Some((at, said))
    }
}

/// Where a schema refuses a value. A missing member has the place that it would have.
fn refused_place(problem: &openbindings::ValueProblem) -> Option<String> {
    let at = problem.instance.as_str()?;
    Some(match &problem.details {
        Some(openbindings::ValueProblemDetails::Required { member }) => {
            format!("{at}/{}", challenge::token(member))
        }
        _ => at.to_owned(),
    })
}

impl Unavailable {
    fn key(&self) -> &str {
        match self {
            Self::Unsupported(binding) => binding.key(),
            Self::Problem { key, .. } | Self::Uncallable { key, .. } => key,
        }
    }

    fn from_check(
        provider: &Provider,
        binding: &Binding,
        check: kinds::BindingCheck,
    ) -> Option<Self> {
        let key = binding.key().to_owned();
        let source = binding.source_key().into_owned();
        let location = || {
            Some(
                binding
                    .source()
                    .data()?
                    .get("location")?
                    .as_str()?
                    .into_owned(),
            )
        };
        match check {
            kinds::BindingCheck::Uncallable(why) => Some(Self::Uncallable {
                key,
                source,
                location: location(),
                form: Form::of(provider, binding, why.problem.as_ref(), false),
                why,
            }),
            kinds::BindingCheck::Problem(problem) => Some(Self::Problem {
                key,
                source,
                location: location(),
                form: Form::of(provider, binding, Some(&problem), true),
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
                Self::Problem { source, .. } | Self::Uncallable { source, .. } => {
                    std::borrow::Cow::Borrowed(source.as_str())
                }
                Self::Unsupported(binding) => binding.source_key(),
            };
            crate::sources::check_source_hint(doc, &source)
        })
    }

    fn form(&self) -> &Form {
        match self {
            Self::Unsupported(_) => &Form::Untold,
            Self::Problem { form, .. } | Self::Uncallable { form, .. } => form,
        }
    }

    fn describe(&self, selecting: bool) -> String {
        let subject = format!("binding {}'s data", text::visible(self.key()));
        if let Some((at, said)) = self.form().refusal(&subject) {
            let said = text::visible(&said);
            return match unsaid(&text::visible(at), &said) {
                Some(at) => format!("{said} (at {at})"),
                None => said.into_owned(),
            };
        }
        match self {
            Self::Unsupported(binding) => unsupported_binding(binding),
            Self::Uncallable { key, why, form, .. } => {
                let key = text::visible(key);
                // Only the schema's own verdict lets ob say that the data satisfies it.
                let selecting = selecting || !matches!(form, Form::Accepted);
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
                    Some(problem) => located_problem(problem, &why.sentence(&subject)),
                    None if selecting => format!("this ob cannot call {key} ({})", why.reason),
                    None => why.sentence(&subject),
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
                key,
                source,
                why,
                form,
                ..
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
                    match form {
                        Form::Accepted => why.sentence("the binding's data"),
                        _ => format!("this ob cannot call the binding ({})", why.reason),
                    },
                    None,
                ),
            },
        };
        // Its place, code, words and remedy are all the kind's or all the schema's.
        let form = self.form();
        let (at, code, message, problem) = match (form, form.refusal("the binding's data")) {
            (
                Form::Refused {
                    code, explained, ..
                },
                Some((at, said)),
            ) => (at, &**code, said, problem.filter(|_| *explained)),
            _ => (at, code, message, problem),
        };
        let pointer = |to: String| Json::Line(vec![("pointer", Json::string(to))]);
        let location = match problem.and_then(kinds::BindingProblem::remedy) {
            Some(remedy) if remedy.kind == "sourceData" => {
                let source = challenge::token(source);
                pointer(format!("/sources/{source}/data{}", remedy.target))
            }
            _ => match problem.and_then(kinds::BindingProblem::source_remedy) {
                Some(remedy) => crate::findings::source_location(remedy, source),
                None => pointer(format!("/bindings/{}/data{at}", challenge::token(key))),
            },
        };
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
    unsaid(&at, message).map(str::to_owned)
}

/// The place `at`, unless it is the whole or the message names it.
fn unsaid<'a>(at: &'a str, message: &str) -> Option<&'a str> {
    let names =
        |part: &str| part == at || part.trim_matches(['"', '\'', '`', '(', ')', ',', '.']) == at;
    (!at.is_empty() && !message.split_whitespace().any(names)).then_some(at)
}

fn invoke_provider<'a>(registry: &'a Registry, binding: &Binding) -> Option<&'a Provider> {
    registry
        .for_invoke(&binding.source().kind())
        .filter(|provider| provider.invoker().is_some())
}

fn unsupported_binding(binding: &Binding) -> String {
    format!(
        "this ob cannot invoke {}, whose kind is {}",
        text::visible(binding.key()),
        text::visible(&binding.source().kind())
    )
}

const KIND_HINT: &str = "ob kind shows the kinds this ob supports, and for what";

fn unsupported_problem(binding: &Binding) -> crate::json::Json {
    use crate::json::Json;
    let source = binding.source_key();
    let pointer = format!("/sources/{}/kind", challenge::token(&source));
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
            if let Some(reason) = Unavailable::from_check(provider, &binding, check) {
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
        let message = if Run::here().step().is_some() {
            // The suggested preflights inspect individual bindings. The parent
            // command cannot pass its own selection through to a graph node.
            format!(
                "{key} has {count}{qualifier}{through}. Give this graph step one callable binding in the document. --binding selects only the operation invoked directly"
            )
        } else {
            format!("{key} has {count}{qualifier}{through}; {choice} with --binding")
        };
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
            .any(|b| !registry.can_act_on(&b.source().kind()));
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
                .for_invoke(&source.kind())
                .map(Provider::origin)
                .filter(|id| *id != "built-in")
            {
                notes.push(format!("through delegate {}", text::visible(id)));
            }
            [
                text::visible(b.key()).into_owned(),
                text::visible(source.key()).into_owned(),
                text::visible(&source.kind()).into_owned(),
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
        for (record, stored) in found {
            match context::freshness((&record, Some(&stored)), &mut documents) {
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
    Some(obi::shown_name(&context::as_typed(&record.document)).into_owned())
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
    warned_unused: Cell<bool>,
    /// The store holds context for this source, acquired for another entry.
    other_entry: Cell<bool>,
    /// What is stored for the source as it was and not for it as it is, and why.
    left: RefCell<Vec<super::carry::Left>>,
    /// The context stored for the source when the call began, which ob
    /// context set would replace.
    stored: std::cell::OnceCell<Context>,
    /// All of it, as this call found it or, later, stored it itself.
    found: RefCell<Option<store::Found>>,
    /// A preflight can create the first record itself. Remember the
    /// entry only after a successful save, never from a supplied value.
    stored_answer: std::cell::OnceCell<store::Key>,
    /// Why ob could not store one while the service still sends, and whether ob
    /// has said so. Storing is no part of the operation, so the call goes on,
    /// and ends as where storing fails after it.
    unsaved: RefCell<Option<(Error, bool)>>,
    /// The choices stored for the source's operations, each used for its
    /// own operation alone.
    choices: std::cell::OnceCell<store::Choices>,
    /// Credential paths from this call's record, considered together for one renewal.
    renewal_places: RefCell<Vec<String>>,
    /// How many times ob has asked a person for context in this call.
    asked: Cell<usize>,
    /// ob has looked for context stored for this source's entry under
    /// another document ([Call::moved]).
    looked_elsewhere: Cell<bool>,
    copy_of: Cell<Option<String>>,
    origin_said: Cell<bool>,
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
    /// What the call began with, before any answer.
    began: Option<Context>,
    values: Option<Context>,
    /// Context supplied for this call alone, initially or when answering
    /// a challenge. Never include a part reused from it in a later save.
    temporary: Vec<Context>,
    /// The choice made for this operation: the one stored for it, then
    /// what a person answers in this call.
    choice: Option<Context>,
    /// The choice stored for every operation of the source, until ob sets
    /// it aside because this one does not offer it.
    source_choice: Option<Context>,
    /// Whether answers are kept: not for a delegate.
    keeps: bool,
    /// Each context an attempt carried, so ob never gives one again unasked.
    carried: Vec<Context>,
    pending: Option<SaveContext>,
    /// What a person agreed to store whose attempt met another challenge.
    /// What the next answer still holds of it is stored with that one.
    superseded: Option<SaveContext>,
    renewed: Option<(store::Renewed, ContextChallenge)>,
    /// The places, as JSON Pointers, of each value the call held that the
    /// kind asked ob to set aside, each once, where the kind names one
    /// credential by several members ([prompt::acquire]). Never a value.
    withheld: Vec<String>,
    /// Whether ob set aside a login that a person chose. The call then takes
    /// no other one until a person chooses that.
    withdrawn: bool,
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
    /// Whether `answer` holds everything this would store.
    fn within(&self, answer: &Context) -> bool {
        std::iter::once(&self.rest)
            .chain(&self.choice)
            .all(|part| context::holds(answer, part))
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
        // Who answers a question of this call knows for what.
        let store = self.store.seen(call.binding.document().value());
        let found = call.found.borrow().clone();
        if let Some(stored) = store.merge(
            &self.key,
            found.as_ref(),
            &self.rest,
            &self.open,
            choice,
            &self.acquired_renewals,
        )? {
            context::stored_message(&stored, call.opts.doc, &self.key.source, false, None)?;
            (stored.renewal_left.into_iter().chain(stored.unnoted))
                .for_each(|it| call.warnings.warn(it));
            call.found.replace(stored.now);
            let _ = call.stored_answer.set(self.key);
        } else {
            // The record may have disappeared between the question
            // and the locked merge. A source update alone is different.
            if call.opts.preflight {
                call.still_stored_after_question()?;
            }
            let doc = copyable(call.opts.doc);
            let source = text::shell(&self.key.source);
            let part = text::shell(&format!("sources/{}", self.key.source)).into_owned();
            let repair = if self.choice.is_some() {
                let profile = match store::explicit_profile() {
                    Ok(Some(name)) => format!("with OB_PROFILE set to {name}, "),
                    Ok(None) => String::new(),
                    Err(_) => "after checking OB_PROFILE, ".into(),
                };
                format!(
                    "{profile}see ob context set --help for how to keep the choice specific to operation {}",
                    text::visible(&call.operation)
                )
            } else {
                call.profile_preview(false).unwrap_or_else(|| {
                    format!("store the answer with ob context set {doc} {source} -")
                })
            };
            call.warnings.warn(Warning::new(format!(
                "the answer for source {} was not stored because ob could no longer confirm the source entry, or what was stored for it was removed or replaced",
                text::visible(&self.key.source)
            )).hints(vec![format!("check the entry with ob show {doc} {part}, then {repair}")]));
        }
        Ok(())
    }
}

impl Call<'_> {
    fn say_unsaved(&self, error: &Error) {
        self.warnings.warn(
            Warning::new(format!(
                "the answer for source {} was not stored: {}",
                text::visible(&self.binding.source_key()),
                error.message
            ))
            .hints(error.hints.clone()),
        );
    }
    /// Says it once. A call that is over by then says it as its own end.
    fn still_unsaved(&self) {
        if let Some((error, said @ false)) = &mut *self.unsaved.borrow_mut() {
            self.say_unsaved(error);
            *said = true;
        }
    }
}

/// Says of a task that it may go on, where the call ends before all of its output was
/// written. Nobody knows then whether the caller has its id.
struct HandsOver<'a> {
    call: &'a Call<'a>,
    control: &'a openbindings_invocation::InvocationControl,
    written: Cell<bool>,
}
impl Drop for HandsOver<'_> {
    fn drop(&mut self) {
        if !self.written.get()
            && let Some(left) = self.call.provider.handed_over(self.control)
        {
            self.call.deadline.leaves(&left);
        }
    }
}

/// Says of an answer that it is not stored, where the call ends in between.
struct Unsaved<'a>(&'a Call<'a>);
impl Drop for Unsaved<'_> {
    fn drop(&mut self) {
        self.0.still_unsaved();
    }
}

impl Held {
    /// The choice in force: the operation's own, over the source's.
    fn in_force(&self) -> Result<Option<Context>> {
        match (&self.source_choice, &self.choice) {
            (source, Some(own)) => context::merged(source.as_ref(), own, &[]).map(Some),
            (source, None) => Ok(source.clone()),
        }
    }
    fn choices<'a>(&'a self, provider: &'a Provider) -> prompt::Choices<'a> {
        prompt::Choices {
            members: provider.choices(),
            login: provider.login_choice(),
            carried: self.carried.last(),
            withdrawn: self.withdrawn,
        }
    }
    /// The context of the attempt after `answer`: what the challenge describes
    /// and no more, unless it says nothing of a login, `login`, as one for a
    /// server does. That settles none, so the attempt carries what the call
    /// holds, the choice of a login too. Without it a kind could go on with no
    /// login, or elect one.
    fn next(
        &self,
        challenge: &ContextChallenge,
        answer: &prompt::Answer,
        login: Option<&str>,
    ) -> Result<Context> {
        match login.filter(|login| self.keeps && !prompt::described(challenge).contains(*login)) {
            Some(_) => context::merged(self.values.as_ref(), &answer.value, &answer.open),
            None => Ok(answer.value.clone()),
        }
    }
    /// What the call holds makes of the challenge unasked
    /// (panel-ob ruling 3): the one complete answer it and the schema make
    /// ([prompt::held]), unless an attempt carried exactly that already,
    /// which would only meet the same challenge again.
    fn unasked(&self, ch: &ContextChallenge, binding: &Binding, provider: &Provider) -> Unasked {
        let held = self.values.as_ref();
        let choices = self.choices(provider);
        let Some(answer) = prompt::held(ch, held, binding.document(), choices) else {
            return Unasked::Lacking;
        };
        let next = self.next(ch, &answer, provider.login_choice());
        if next.is_ok_and(|next| self.carried(&next)) {
            return Unasked::Given;
        }
        // An answer that gives another value where there is one changes what
        // a person chose or gave, and only a person does that.
        let place = held.and_then(|held| {
            changed(
                held.value().value().view(),
                answer.value.value().value().view(),
            )
        });
        if let Some(place) = place {
            return Unasked::Changes(place);
        }
        // However the kind and ob read the description, no answer that ob makes
        // takes the call away from what a person chose.
        let answered = answer.value.value().value();
        if let Some(chosen) =
            held.and_then(|held| provider.left_out(held.value().value(), answered))
        {
            return Unasked::LeavesOut(chosen);
        }
        Unasked::Next(answer)
    }
    /// What the call holds, where its choice of a login is the one stored for
    /// the whole source, which gives way where the operation does not offer
    /// it. A choice for the operation or for this call does not.
    fn by_source_choice(&self, login: Option<&str>) -> Option<&Context> {
        let chosen = |context: &Option<Context>| {
            let value = context.as_ref()?.value().value().get(login?)?;
            Some(value.to_owned())
        };
        let source = chosen(&self.source_choice)?;
        (chosen(&self.choice).is_none() && chosen(&self.values)?.semantic_eq(&source) == Some(true))
            .then_some(self.values.as_ref()?)
    }
    /// The call goes on with `effective`: what it holds without the source's
    /// choice of a login, `login`, which is then no choice of this call. Nor is
    /// the one that `effective` makes to have none.
    fn set_aside(&mut self, effective: &Context, login: Option<&str>) {
        self.withdrawn = true;
        let place = login.map(|login| format!("/{}", challenge::token(login)));
        let without = |context: &Context| context::without(context, place.as_slice()).ok();
        self.values = Some(effective).and_then(without);
        self.source_choice = self.source_choice.as_ref().and_then(without);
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
    /// Everything else stays, and an answer may give them anew. Where
    /// `aliases` ([Provider::credential_aliases]), each place it held is
    /// kept once, so the answer replaces the value there.
    fn withhold(&mut self, places: &[String], aliases: bool) -> Result<()> {
        if let Some(values) = &self.values {
            let root = values.value().value();
            if aliases {
                for place in places.iter().filter(|p| root.at(p.as_str()).is_some()) {
                    if !self.withheld.contains(place) {
                        self.withheld.push(place.clone());
                    }
                }
            }
            self.values = Some(context::without(values, places)?);
        }
        Ok(())
    }
    /// What the next attempt carries ([Held::next]), and the answer kept with
    /// what the call holds.
    fn answered(
        &mut self,
        challenge: &ContextChallenge,
        answer: prompt::Answer,
        login: Option<&str>,
    ) -> Result<Context> {
        let next = self.next(challenge, &answer, login)?;
        if self.keeps {
            let values = context::merged(self.values.as_ref(), &answer.value, &answer.open)?;
            self.values = Some(values);
        }
        if answer.acquired {
            self.choice = Some(context::merged(self.choice.as_ref(), &answer.value, &[])?);
        }
        Ok(next)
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
    let used_source = used.source_key();
    for b in candidates.callable {
        err.report.candidates.push(b.key().to_owned());
        err.hints.push(format!(
            "{} calls it through source {}",
            opts.retry_after(&b, std::iter::once(&*used_source)),
            text::visible(&b.source_key())
        ));
    }
}

impl Call<'_> {
    /// Who is asked about a stored sign-in, which was given for other calls.
    fn guard(&self) -> covered::Guard {
        covered::Guard {
            document: self.binding.document().clone(),
            doc: self.opts.doc.to_owned(),
            may_ask: self.opts.may_ask(),
        }
    }
    /// Whether this is the call of a graph whose steps can send a sign-in that was
    /// given for other calls.
    fn guards_steps(&self) -> bool {
        self.provider.makes_calls() && Run::here().step().is_none() && self.opts.doc != "-"
    }
    fn called(&self) -> covered::Called {
        covered::Called {
            name: self.opts.operation.to_owned(),
            binding: self.binding.key().to_owned(),
        }
    }
    /// Where this call would send a sign-in stored for the OBI.
    fn sends(&self, context: Option<&Context>) -> Option<covered::Sends> {
        let key = self.lookup_key.as_ref()?;
        let (context, stored) = (context?, self.stored.get()?);
        let own = self.choices.get().and_then(|all| all.get(&self.operation));
        let sends = |stored| covered::sends(self.provider, &self.binding, context, stored);
        if !(sends(stored) || own.is_some_and(sends)) {
            return None;
        }
        Some(covered::Sends {
            key: key.clone(),
            call: self.called(),
            found: self.found.borrow().clone()?,
        })
    }
    /// Goes on where no stored sign-in goes out, or where it was given for this
    /// call, or a person agrees now. It says whether that is settled for the
    /// attempts that follow.
    async fn agreed(&self, context: Option<&Context>) -> Result<bool> {
        let Some(sends) = self.sends(context) else {
            return Ok(false);
        };
        let mut guard = self.guard();
        if let Some(step) = Run::here().step() {
            // Those that were seen before the first step are settled.
            if step.may_send(&sends.call) {
                return Ok(true);
            }
            guard.may_ask = false;
        }
        let calls = covered::Calls {
            sends: vec![sends],
            ..covered::Calls::default()
        };
        let so = match self.deadline.dispatches.any() {
            true => "the sign-in was not sent",
            false => self.deadline.nothing_sent().trim_start_matches("; "),
        };
        guard.agreed(&calls, so, self.warnings).await?;
        Ok(true)
    }
    /// For a preflight: that ob would ask about a stored sign-in first.
    fn would_ask(&self, context: Option<&Context>) -> Result<()> {
        let calls = match self.guards_steps() {
            true => self.deadline.with_steps(self.called()),
            false => covered::Calls {
                sends: self.sends(context).into_iter().collect(),
                ..covered::Calls::default()
            },
        };
        self.guard().would_ask(&calls, self.warnings)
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
                if let Some(preview) = self.profile_preview(false) {
                    return Some(format!(
                        "if the service is elsewhere, give {words} with --context @FILE for one call, or {preview}{replaced}"
                    ));
                }
                format!(
                    "ob context set {} {} - stores it{replaced}, or --context @FILE gives it for one call",
                    copyable(self.opts.doc),
                    text::shell(&self.binding.source_key())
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
        let mut held = Held {
            began: context.cloned(),
            values: context.filter(|_| keeps).cloned(),
            temporary: Vec::new(),
            choice: self.stored_choice().cloned(),
            source_choice: self.source_choice(),
            keeps,
            carried: Vec::new(),
            pending: None,
            superseded: None,
            renewed: None,
            withheld: Vec::new(),
            withdrawn: false,
        };
        if let Some(given) = context.filter(|_| keeps && self.opts.context.is_some()) {
            held.temporary.push(given.clone());
        }
        held
    }
    fn key(&self) -> Result<Option<store::Key>> {
        if self.opts.doc == "-"
            || self.provider.origin() != "built-in"
            || self.binding.document().uses_native_references()
        {
            return Ok(None);
        }
        store::Key::from_source(&self.opts.exact, &self.binding.source()).map(Some)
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
            store::Lookup::OtherEntry(left) => {
                self.other_entry.set(true);
                self.left.replace(left);
                Ok(None)
            }
            store::Lookup::Absent => Ok(None),
        }
    }
    /// What a binding gets of what is stored for its source: the source's
    /// context with the choices stored for this operation in place of the
    /// source's. A choice stored for another operation is that one's alone.
    fn using(&self, found: store::Found) -> Result<Context> {
        let context = found.for_operation(&self.operation)?;
        let uses =
            (self.lookup_key.clone()).map(|key| (key, self.operation.clone(), found.clone()));
        self.deadline.uses.replace(uses);
        self.found.replace(Some(found.clone()));
        self.renewal_places.replace(found.renewal_places);
        self.left.replace(found.left);
        let _ = self.stored.set(found.context);
        let _ = self.choices.set(found.choices);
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
        let before = obi::shown_name(&before);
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
        held.began = Some(context.clone());
        held.values = Some(context.clone());
        held.choice = self.stored_choice().cloned();
        held.source_choice = self.source_choice();
        Ok(Some(context))
    }
    /// Why stored context was not used, when the store holds some for the
    /// source: a reason, so a detail line under the error (STYLE S2).
    fn other_entry_note(&self, provided: bool) -> Vec<String> {
        if provided {
            return vec![];
        }
        let key = self.binding.source_key();
        let source = text::visible(&key);
        let whole = format!(
            "the context stored for {source} was acquired when {source} had a different kind or data, so this call does not use it"
        );
        let left = self.left.borrow();
        let mut said: Vec<_> = (left.iter())
            .map(|(name, why)| match name {
                None if self.other_entry.get() => format!("{whole}: {why}"),
                None => format!(
                    "the sign-in stored for {source} was given when {source} had different data, so this call does not use it: {why}"
                ),
                Some(name) => format!(
                    "the sign-in {name} stored for {source} was given when {source} had different data, so this call does not use it: {why}"
                ),
            })
            .collect();
        if said.is_empty() && self.other_entry.get() {
            said.push(whole);
        }
        said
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
    /// An explicit profile can apply to just one command. A command
    /// copied back to the parent shell must not write to another store.
    fn profile_preview(&self, choice: bool) -> Option<String> {
        let name = match store::explicit_profile() {
            Ok(name) => name?,
            Err(_) => return Some("check OB_PROFILE before storing context".into()),
        };
        let doc = copyable(self.opts.doc);
        let source = text::shell(&self.binding.source_key()).into_owned();
        let (option, subject) = if choice {
            let separator = if self.operation.starts_with('-') {
                "="
            } else {
                " "
            };
            (
                format!(" --operation{separator}{}", text::shell(&self.operation)),
                "the choice for this operation",
            )
        } else {
            (String::new(), "the source context")
        };
        Some(format!(
            "with OB_PROFILE set to {name}, preview replacing {subject} with ob context set --dry-run{option} -- {doc} {source} -"
        ))
    }
    fn choice_set(&self) -> String {
        format!(
            "ob context set {} {} --operation {} -",
            copyable(self.opts.doc),
            text::shell(&self.binding.source_key()),
            text::shell(&self.operation)
        )
    }
    fn choice_replaces(&self) -> String {
        if let Some(preview) = self.profile_preview(true) {
            return preview;
        }
        format!(
            "{} replaces the stored choice for this operation",
            self.choice_set()
        )
    }
    fn choice_hint(&self) -> String {
        if let Some(preview) = self.profile_preview(true) {
            return preview;
        }
        let source = text::shell(&self.binding.source_key()).into_owned();
        format!(
            "{} stores the choice for this operation, and ob context set {} {source} --all-operations - stores it for every operation of source {source}",
            self.choice_set(),
            copyable(self.opts.doc)
        )
    }
    fn source_set(&self) -> String {
        format!(
            "ob context set {} {} -",
            copyable(self.opts.doc),
            text::shell(&self.binding.source_key())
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
        let preview = self.profile_preview(false);
        if after_rejection && let Some(stored) = self.stored.get() {
            let names: Vec<_> = context::members(stored)
                .into_iter()
                .map(|(name, _)| quoted(&name))
                .collect();
            if !names.is_empty() {
                let action = preview
                    .unwrap_or_else(|| format!("{} replaces the stored object", self.source_set()));
                return format!(
                    "{action}. Carry forward the parts of {} the replacement should keep",
                    text::series(&names, "and")
                );
            }
        }
        if let Some(preview) = preview {
            return match replaced {
                Some(r) => format!(
                    "{preview}. Saving would replace the stored object{}",
                    r.which()
                ),
                None => preview,
            };
        }
        let set = self.source_set();
        match replaced {
            Some(replaced) => format!(
                "{set} stores it in place of the stored object{}",
                replaced.which()
            ),
            None => format!("{set} stores it"),
        }
    }
    async fn confirm(&self, control: &CancellationToken) -> Result<()> {
        // ob asks for its own programs later, when their words are known, and for
        // those of a graph when it has looked through it.
        if self.provider.runs_programs() || self.provider.makes_calls() {
            return Ok(());
        }
        if let Some(sentence) = self.runs_something(control).await? {
            if let Some(step) = Run::here().step()
                && !step.may_do(&sentence)
            {
                return Err(Error::not_begun(format!(
                    "{} says only now that it runs something, or says something else than before the graph's first step; the call was not sent",
                    text::visible(self.binding.key())
                )));
            }
            let approval = Approval::new(self.opts);
            // Only the kind knows which program and which words.
            let shows = |about: &str, _: bool| {
                format!("{about} runs something that ob cannot show:\n  {sentence}")
            };
            if !approval.given(shows).await? {
                return Err(Error::new(
                    3,
                    "ERR_REFUSED",
                    "execution was not confirmed; the call was not sent",
                )
                .hint(prompt::CONFIRM_HINT));
            }
        }
        Ok(())
    }
    /// What the kind says that the call runs on this computer, if it runs something.
    async fn runs_something(&self, control: &CancellationToken) -> Result<Option<String>> {
        let source = self.binding.source();
        let kind = source.kind();
        let describe = DescribeKindRequest::new(&*kind)
            .map_err(|_| Error::usage("cannot describe source kind"))?;
        let desc = self
            .provider
            .descriptor()
            .describe_kind(describe, control.clone())
            .await;
        let invoke =
            invocation_disclosure(&kind, self.binding.key(), self.provider.origin(), desc)?;
        Ok(invoke.executes().then(|| {
            let sentence: Vec<_> = invoke.description().utf16_units().collect();
            let sentence = String::from_utf16_lossy(&sentence);
            prompt::disclosure(self.provider, "call", &self.binding.source_key(), &sentence)
        }))
    }
    /// What a graph needs to know of this step before its first one.
    async fn seen(
        &self,
        context: Option<&Context>,
        control: &CancellationToken,
    ) -> Result<graph::Seen> {
        let mut request = BindingRequest::new(self.binding.document().clone(), self.binding.key());
        request.context = context.cloned();
        let runs = match self.provider.runs_programs() {
            true => self.provider.outline(&request).map(Runs::Program),
            false => self.runs_something(control).await?.map(Runs::Says),
        };
        if runs.is_some() {
            // The call itself is as deep as this look.
            ob_tool::has_room(&self.operation).map_err(|why| match why {
                ob_tool::NotStarted::Refused(why) => Error::new(3, "ERR_REFUSED", why),
                ob_tool::NotStarted::NoTool => unreachable!("no tool is looked for"),
            })?;
        }
        let takes = graph::takes(self.provider, &self.binding);
        let gives = graph::gives(self.provider, &self.binding);
        Ok(graph::Seen {
            binding: self.binding.key().to_owned(),
            graph: false,
            check: self.provider.static_check(&self.binding),
            takes,
            gives,
            runs,
            sends: self.sends(context),
        })
    }
    async fn preflight(
        &self,
        invoker: &Invoker<'_>,
        control: &CancellationToken,
        context: &mut Option<Context>,
        held: &mut Held,
        inputs: &mut [input::Input],
    ) -> Result<Option<u8>> {
        loop {
            self.may_go(context.as_ref(), control).await?;
            self.has_effect(context.as_ref(), held)?;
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
            let run = Run::here();
            let prediction = match prediction {
                Ok(value) => value,
                // A provider that cannot tell beforehand does not keep a graph from
                // running.
                Err(e)
                    if let Some(step) = run.step()
                        && !matches!(e.code(), "ERR_REFUSED" | "ERR_CANCELLED") =>
                {
                    step.saw(self.seen(context.as_ref(), control).await?);
                    return Ok(Some(0));
                }
                Err(e)
                    if !self.opts.preflight
                        && !matches!(e.code(), "ERR_REFUSED" | "ERR_CANCELLED") =>
                {
                    return Ok(None);
                }
                Err(e) => {
                    let mut carrier = self.provider.carrier(&e);
                    // Data that is a text already says why.
                    let said = e.data().is_some_and(|data| data.view().as_str().is_some());
                    let unsaid = !said || self.provider.makes_calls();
                    let explanation = if carrier.is_none() && e.code() == "ERR_REFUSED" && unsaid {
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
                    // A delegate gets what a person answered, and its answer or its own
                    // binding's error can repeat that. A kind of ob's own sends nothing here.
                    let e = match context.as_ref().filter(|_| carrier.is_some()) {
                        Some(given) => {
                            let mask = kinds::CredentialMask::of(given.value().value().view());
                            carrier = carrier.map(|carrier| mask.carrier(carrier));
                            mask.error(e)
                        }
                        None => e,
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
                && self.provider.makes_calls()
            {
                self.show_prediction(&prediction.binding, Some(ch), None)
                    .await?;
                let needed = InvocationError::challenge(ch.clone());
                let why = self.explain_challenge(ch, context.as_ref());
                return Err(terminal(&needed, true, false, self, None, Some(&why)));
            }
            // A portable prediction knows nothing about the input. For a
            // built-in unary adapter check an already complete value locally.
            // Never read a stream, evaluate a dynamic input expression twice,
            // or change a stored choice to make a prediction succeed.
            if challenge.is_some()
                && self.opts.preflight
                && let Some(step) = run.step()
                && let Some(check) = self.provider.value_check()
                && matches!(
                    graph::takes(self.provider, &self.binding),
                    ob_graph::Takes::One | ob_graph::Takes::Complete
                )
                && !self
                    .binding
                    .value()
                    .get("data")
                    .and_then(|d| d.get("input"))
                    .is_some_and(|v| v.as_str().is_some())
            {
                step.value_dependent
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                if let Some(value) = step.direct_value.as_ref() {
                    let mut request =
                        BindingRequest::new(self.binding.document().clone(), self.binding.key());
                    request.context = context.clone();
                    match check(&request, value, control) {
                        Ok(refined) => challenge = refined,
                        Err(error) => {
                            step.saw(self.seen(context.as_ref(), control).await?);
                            let why = (error.code() == "ERR_REFUSED").then(|| kinds::Explanation {
                                hints: vec![
                                    "Check the input against the operation's parameter declarations."
                                        .into(),
                                ],
                                ..Default::default()
                            });
                            return Err(terminal(&error, true, false, self, None, why.as_ref()));
                        }
                    }
                }
            }
            if let Some(ch) = &challenge
                && held.choice.is_some()
                && let Some(error) =
                    self.refused_choice(held, ch, &self.explain_challenge(ch, context.as_ref()))
            {
                if self.opts.preflight {
                    self.show_prediction(&prediction.binding, Some(ch), None)
                        .await?;
                }
                return Err(error);
            }
            let mut others = vec![];
            if let Some((missing, effective, usable)) = challenge
                .as_ref()
                .and_then(|ch| self.stored_challenge(ch, held, control))
            {
                *context = Some(effective);
                if missing.is_none() {
                    continue;
                }
                (challenge, others) = (missing, usable);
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
                            Some(held.answered(ch, answer, self.provider.login_choice())?)
                        }
                        Unasked::LeavesOut(chosen) => return Err(self.idle(&chosen, held)),
                        Unasked::Changes(place) => {
                            let why = self.explain_challenge(ch, context.as_ref());
                            unchosen = Some(self.changes(&place, &why));
                            None
                        }
                        _ if self.opts.may_ask() => {
                            let mut why = self.explain_challenge(ch, context.as_ref());
                            if why.open_choice.is_empty() {
                                why.open_choice.append(&mut others);
                            }
                            Some(
                                self.acquire(ch, context.as_ref(), &why, held)
                                    .await
                                    .map_err(|mut error| {
                                        if error.code == "CONTEXT_REQUIRED" {
                                            error.report.diagnostic = why.diagnostic;
                                            if !error.report.terminal_eof {
                                                error.report.text_details.extend(why.text_details);
                                                error.report.text_details.extend(why.missing_login);
                                                error.report.text_details.extend(why.open_choice);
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
            if let Some(step) = run.step() {
                step.saw(self.seen(context.as_ref(), control).await?);
                if challenge.is_none() {
                    return Ok(Some(0));
                }
            }
            if self.opts.preflight {
                let planned = match &challenge {
                    None => self.planned(context.as_ref(), inputs).await?,
                    Some(_) => None,
                };
                if run.step().is_none() {
                    self.show_prediction(&prediction.binding, challenge.as_ref(), planned)
                        .await?;
                }
                if run.step().is_none() {
                    self.would_ask(context.as_ref())?;
                }
                if let Some(ch) = &challenge {
                    let why = self.explain_challenge(ch, context.as_ref());
                    let refused = unchosen.is_some() || why.context_refused;
                    let mut err = self.unmet(ch, context.as_ref(), refused);
                    err.report.challenge = Some(ch.value().value().clone());
                    err.report.diagnostic = why.diagnostic;
                    err.report.text_details = why.text_details;
                    err.report.text_details.extend(why.missing_login);
                    err.report.text_details.extend(match why.open_choice {
                        open if open.is_empty() => others,
                        open => open,
                    });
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

    /// Whether the call runs a program that ob asks about itself.
    fn runs_program(&self) -> bool {
        let source = self.binding.source();
        self.provider.runs_program(source.value().get("data"))
    }

    /// Keep one example per call even for an unbounded source. Only
    /// input member names participate in this advisory.
    fn warn_unused(&self, used: &std::collections::BTreeSet<String>, given: &JsonValue) {
        if !self.warned_unused.get()
            && let Some(said) =
                self.provider
                    .ignored_input(&self.binding, used, given.view(), |name, names| {
                        validate::suggest_key(name, names.iter().copied())
                    })
        {
            self.warned_unused.set(true);
            self.warnings.warn(said);
        }
    }

    /// What the call would run on this computer, if its kind runs something and
    /// ob can tell. A call that ob would refuse is refused here in its words.
    async fn planned(
        &self,
        context: Option<&Context>,
        inputs: &mut [input::Input],
    ) -> Result<Option<kinds::Planned>> {
        if !self.runs_program() {
            return Ok(None);
        }
        let values = if self.provider.plan_reads_input() {
            // A later contribution can still change or invalidate the command.
            let values = input::for_plan(inputs).await?;
            if let Some(used) = self.provider.used_input(&self.binding) {
                for value in values.iter().skip(1) {
                    self.warn_unused(&used, value);
                }
            }
            values
        } else {
            Vec::new()
        };
        let mut request = BindingRequest::new(self.binding.document().clone(), self.binding.key());
        request.context = context.cloned();
        let planned = self.provider.plan(&request, &values).transpose();
        planned.map_err(|refused| {
            let (error, why) = *refused;
            terminal(&error, true, false, self, None, Some(&why))
        })
    }

    async fn show_prediction(
        &self,
        binding: &str,
        challenge: Option<&ContextChallenge>,
        planned: Option<kinds::Planned>,
    ) -> Result<()> {
        let raw = challenge.map(|c| c.value().value().text());
        let steps = [&self.deadline.unsaid, &self.deadline.often];
        for said in steps.into_iter().filter_map(RefCell::take) {
            self.warnings.warn(said);
        }
        // Left out as `run` is, as long as they are not known.
        let programs = match &*self.deadline.programs.borrow() {
            Some(programs) if self.provider.makes_calls() => {
                let programs = programs
                    .iter()
                    .map(|(operation, runs)| runs.json(operation));
                let programs: serde_json::Value = programs.collect();
                format!(",\"programs\":{programs}")
            }
            _ => String::new(),
        };
        // Keep the exact challenge, compacting only when its whitespace would split the report.
        let value = carrier(raw.as_deref().unwrap_or("null"));
        let answer = format!(
            "{{\"binding\":{},\"source\":{},\"challenge\":{value}{programs}{}}}\n",
            quoted(binding),
            quoted(&self.binding.source_key()),
            planned.map_or_else(String::new, |planned| {
                let mut run = serde_json::json!({
                    "file": planned.file.to_string_lossy(),
                    "words": planned.words,
                    "folder": planned.folder.to_string_lossy(),
                    "environment": planned.environment,
                    "stdin": planned.input,
                });
                crate::programs::tell_added(&mut run, planned.talks.as_ref());
                let inside = planned.in_memory.as_ref().map_err(String::as_str);
                (run.as_object_mut().expect("an object")).extend(delivery_members(inside));
                format!(",\"run\":{run}")
            })
        );
        self.deadline.checkpoint().await;
        let mut shown = Vec::new();
        display(&mut shown, answer, self.warnings)?;
        self.opts.terminal_sent.set(true);
        // A reader that went away leaves the answer's status.
        let written = output::stdout().deliver(shown).await;
        crate::output::unless_gone(written).map_err(Error::output)?;
        Ok(())
    }

    /// Stops before anything is asked or sent where an interface read from an address
    /// leads to a program, or to a server that is barred for it, as far as the document
    /// shows that. Before the first step of a graph a name counts for where it leads, as an
    /// earlier step would have acted when this one connects. The transport judges each
    /// request again.
    async fn may_go(&self, context: Option<&Context>, control: &CancellationToken) -> Result<()> {
        let Some(from) = self.deadline.handed_out.borrow().clone() else {
            return Ok(());
        };
        let binding = quoted(self.binding.key());
        if self.runs_program() {
            let what = format!("{binding} runs a program on this computer");
            return Err(barred(&what, NOT_STARTED));
        }
        // Each step of a graph is judged as a call of its own, before the first one.
        if self.provider.makes_calls() {
            return Ok(());
        }
        // A kind that ob asks about its programs has told that this source runs none.
        if !self.provider.runs_programs() && self.runs_something(control).await?.is_some() {
            let what = format!("{binding} runs something on this computer");
            return Err(barred(&what, "It was not started"));
        }
        if self.provider.origin() != "built-in" {
            let kind = text::visible(self.provider.kind()).into_owned();
            let what = format!(
                "{binding} is of kind {kind}, which a delegate carries out, and ob cannot see what that starts or calls"
            );
            return Err(barred(&what, "The delegate was not called"));
        }
        let context = context.map(|it| it.value().value());
        let Some(led) = self.provider.leads_to(&self.binding, context) else {
            let kind = text::visible(self.provider.kind()).into_owned();
            let what =
                format!("{binding} is of kind {kind}, which does not tell ob where its calls go");
            return Err(barred(&what, NOT_SENT));
        };
        let run = Run::here();
        let look = run.step().filter(|_| self.opts.preflight);
        let judge = async |to: &LeadsTo| {
            let url = to.url.as_ref()?;
            let route = crate::network::proxy::route(url.as_str()).ok()?;
            let why = match (from.bars_on(url, &route), &route, look) {
                (None, Route::Direct, Some(step)) => {
                    let inside = step.lookups().lead_inside(&from, url).await;
                    inside.then_some(Barred::Inside)?
                }
                (why, ..) => why?,
            };
            let origin = url.origin().ascii_serialization();
            Some(leads_to(&origin, why, to.chosen))
        };
        let mut first = None;
        for to in &led {
            // With a server left that may be called, or that ob cannot tell, the call decides.
            let Some(what) = judge(to).await else {
                return Ok(());
            };
            first.get_or_insert(what);
        }
        first.map_or(Ok(()), |what| Err(barred(&what, NOT_SENT)))
    }
    /// Stops where the context holds a choice that changes nothing of the call:
    /// it would else go to a server that nobody chose.
    fn has_effect(&self, context: Option<&Context>, held: &Held) -> Result<()> {
        let unused = |it: &Context| {
            self.provider
                .unused_choice(&self.binding, it.value().value())
        };
        match context.and_then(unused) {
            Some(chosen) => Err(self.idle(&chosen, held)),
            None => Ok(()),
        }
    }
    fn idle(&self, chosen: &str, held: &Held) -> Error {
        let mut error = Error::new(
            3,
            "ERR_REFUSED",
            format!(
                "{} was not called, because {chosen} was chosen and has no effect on where the call would go",
                text::visible(self.binding.key())
            ),
        );
        error.report.may_have_taken_effect = Some(false);
        error.hint(match self.one_call() {
            Some(given) => format!("correct {given}"),
            None if held.choice.is_some() => self.choice_replaces(),
            None => self.choice_hint(),
        })
    }

    /// A choice made for this operation stands even where the operation no
    /// longer offers it. Only one stored for the whole source is set aside.
    fn refused_choice(
        &self,
        held: &Held,
        ch: &ContextChallenge,
        why: &kinds::Explanation,
    ) -> Option<Error> {
        held.choice.as_ref()?;
        // An answer carries only what its challenge described, such as a
        // server, so the last attempt need not have carried the choice.
        let whole;
        let why = match why.unoffered_choice {
            Some(_) => why,
            None => {
                whole = self.explain_challenge(ch, held.values.as_ref());
                &whole
            }
        };
        let (member, label) = why.unoffered_choice.as_ref()?;
        held.choice.as_ref()?.value().value().get(member)?;
        let mut error =
            Error::new(3, "CONTEXT_REQUIRED", self.needs(ch, true)).hint(self.choice_replaces());
        error.details.push(format!(
            "the stored {member} choice for this operation ({}) cannot be used for this call. The call was not sent",
            text::visible(label)
        ));
        error.frame.data = Some(ch.value().value().clone());
        error.report.challenge = error.frame.data.clone();
        error.report.context_rejected = true;
        error.report.diagnostic = why.diagnostic.clone();
        error.report.text_details = why.open_choice.clone();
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

    /// Where the operation does not offer the login stored for the whole
    /// source: the challenge that remains without that choice, if any, what the
    /// call then holds, and in words which logins it can take instead. The
    /// choice is no part of the first two.
    fn stored_challenge(
        &self,
        ch: &ContextChallenge,
        held: &mut Held,
        control: &CancellationToken,
    ) -> Option<(Option<ContextChallenge>, Context, Vec<String>)> {
        let login = self.provider.login_choice();
        let values = held.by_source_choice(login)?;
        let set_aside = self
            .provider
            .stored_challenge(&self.binding, ch, values, control)?;
        let why = self.explain_challenge(ch, Some(values));
        if let Some((member, label)) = &why.unoffered_choice {
            self.say_change(format!(
                "the {member} choice stored for source {} ({}) was not used, because this operation does not offer it",
                text::visible(&self.binding.source_key()),
                text::visible(label)
            ));
        }
        held.set_aside(&set_aside.1, login);
        Some((set_aside.0, set_aside.1, why.open_choice))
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

    /// Why ob does not answer a challenge from what it holds when that changes
    /// the value the caller gave at `place`.
    fn changes(&self, place: &str, why: &kinds::Explanation) -> String {
        let label = (why.unoffered_choice.as_ref())
            .filter(|(member, _)| *member == place)
            .map(|(_, label)| format!(": {}", text::visible(label)));
        let cannot = match self.provider.login_choice() {
            Some(login) if login == place => {
                "this call cannot take the login choice in the context".into()
            }
            _ => format!(
                "the context gives a {} the binding does not accept",
                text::visible(place)
            ),
        };
        format!(
            "{cannot}, and ob does not choose another in its place{}",
            label.unwrap_or_default()
        )
    }

    /// The object --context gave this call, when it gave one.
    fn one_call(&self) -> Option<String> {
        self.opts.context.map(|arg| match arg.strip_prefix('@') {
            Some(path) => format!("the object in {}", text::shell(path)),
            None => "the object given on standard input".into(),
        })
    }
    /// How a person gives a value that a server may accept, after the hints on the value.
    fn gives_another(&self, value: kinds::AnotherValue, hints: &mut Vec<String>) {
        let is_step = Run::here().step().is_some();
        let undeclared = value == kinds::AnotherValue::Undeclared;
        if undeclared && self.deadline.handed_out.borrow().is_some() {
            // What is stored for the address does not go with the file.
            hints.insert(
                0,
                format!(
                    "ob get {} saves the interface as a file of yours, which you can change",
                    text::shell(&obi::typed(self.opts.doc))
                ),
            );
            hints.push(format!(
                "ob context set <file> {} - stores it for that file",
                text::shell(&self.binding.source_key())
            ));
            return;
        }
        hints.push(match self.one_call() {
            Some(given) if !is_step => format!("correct {given}"),
            _ if self.opts.doc == "-" => "give --context @FILE for this call".into(),
            // Only stored context reaches a step.
            _ if is_step => self.set_stores(None, true),
            _ => format!(
                "{}. For one call, supply it with --context @FILE",
                self.set_stores(None, true)
            ),
        });
    }
    /// Why the binding cannot proceed: one sentence for invoke and
    /// --preflight alike (STYLE S4), with the producer's message after it.
    fn needs(&self, ch: &ContextChallenge, refused: bool) -> String {
        let key = self.binding.source_key();
        let source = text::visible(&key);
        let b = text::visible(self.binding.key());
        let message = ch.message().as_str();
        let message = text::visible(message.as_deref().unwrap_or("the binding requires context"));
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
            text::visible(&self.binding.source_key())
        )
    }
    /// --preflight's answer when the binding knows it will ask for context ob
    /// cannot ask for: the challenge is printed above, so the hint points to it.
    fn unmet(&self, ch: &ContextChallenge, context: Option<&Context>, refused: bool) -> Error {
        // A partly retained stored object is context too. Explain which
        // credentials were withheld unless the caller supplied its own.
        let provided = context.is_some() && self.opts.context.is_some();
        let action = match self.provider.origin() {
            id if id != "built-in" => self.delegate_hint(id),
            // Only stored context reaches a step.
            _ if Run::here().step().is_some() => self.set_stores(self.replaced(ch), false),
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
            _ if store::explicit_profile().ok() != Some(None) => format!(
                "for one call, supply the object above with --context @FILE. To save it, {}",
                self.set_stores(self.replaced(ch), false)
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
                    text::shell(&self.binding.source_key())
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
        // A partly retained stored object is context too. Explain which
        // credentials were withheld unless the caller supplied its own.
        let provided = context.is_some() && self.opts.context.is_some();
        let eof = unanswered.as_ref().is_some_and(|e| e.report.terminal_eof);
        let hint = match self.provider.origin() {
            id if id != "built-in" => self.delegate_hint(id),
            _ => {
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
                    Some(given)
                        if eof
                            && self.opts.doc != "-"
                            && let Some(preview) = self.profile_preview(false) =>
                    {
                        format!("correct {given} for --context @FILE, or {preview}")
                    }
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
                if eof && self.opts.context.is_none() && self.opts.doc != "-" {
                    format!("{supply}. For one call, supply --context @FILE")
                } else {
                    supply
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
    /// Before what `err` says to do, the --preflight command that prints what the
    /// binding asks for, where that answers with `ch`.
    async fn name_preflight(
        &self,
        err: &mut Error,
        ch: &ContextChallenge,
        began: Option<&Context>,
    ) {
        if self.provider.origin() != "built-in" || !self.preflight_shows(ch, began).await {
            return;
        }
        let b_arg = (!self.opts.bindings.is_empty()).then(|| self.binding.key());
        let mut command = self.opts.command(b_arg);
        if let Some(given) = self.opts.context {
            command.push_str(&format!(" --context {}", text::shell(given)));
        }
        if self.opts.no_input || err.report.terminal_eof {
            command.push_str(" --no-input");
        }
        if let Some(supply) = err.hints.first_mut() {
            *supply = format!("{command} --preflight prints what to supply; {supply}");
        }
    }
    /// It does not know the input, so it can find nothing missing, or ask for more. A
    /// kind whose preflight could send something is not asked.
    async fn preflight_shows(&self, ch: &ContextChallenge, began: Option<&Context>) -> bool {
        if !self.provider.preflight_sends_nothing() {
            return true;
        }
        let mut held = self.held(began);
        let answer = predicted(self.provider, &self.binding, began.cloned(), &mut held).await;
        answer
            .flatten()
            .is_some_and(|it| it.schema().value().semantic_eq(ch.schema().value()) == Some(true))
    }
    fn stored_choice(&self) -> Option<&Context> {
        self.choices.get()?.get(&self.operation)
    }
    /// The choice stored for every operation of the source.
    fn source_choice(&self) -> Option<Context> {
        context::split(self.stored.get()?, self.provider.choices())
            .ok()?
            .1
    }
    fn has_stored_choice(&self, challenge: &ContextChallenge) -> bool {
        self.stored_choice().is_some_and(|choice| {
            prompt::described(challenge)
                .iter()
                .any(|name| choice.value().value().get(name).is_some())
        })
    }
    fn unasked(&self, ch: &ContextChallenge, held: &Held) -> Unasked {
        let explicit = self.opts.context.is_some();
        let answer = held.unasked(ch, &self.binding, self.provider);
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
        if matches!(answer, Unasked::Lacking)
            && explicit
            && !self.opts.may_ask()
            && let Some(place) = held.values.as_ref().and_then(|given| {
                // Where one login is offered there is no choice of several.
                let login = self.provider.login_choice();
                prompt::unoffered(ch, given, self.provider.choices()).or_else(|| {
                    let login = login.filter(|login| prompt::not_offered(ch, given, login));
                    login.map(str::to_owned)
                })
            })
        {
            return Unasked::Changes(place);
        }
        answer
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
            let next = prompt::renewed(
                question,
                &supplied,
                self.binding.document(),
                self.provider.choices(),
                place,
                access,
            )?;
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

    fn document_told(&self) -> Option<String> {
        self.said_once(|| obi::behind_shortcut(self.opts.doc))
    }
    fn said_once(&self, origin: impl FnOnce() -> Option<String>) -> Option<String> {
        if self.origin_said.get() {
            return None;
        }
        let origin = origin();
        self.origin_said.set(origin.is_some());
        origin
    }

    fn warn_on_copy(&self) {
        if self.stored.get().is_none()
            && let Some(original) = self.copy_of.take()
        {
            self.warnings.warn(format!(
                "context for this entry is stored for {}. Invoke the original document or use ob context set to store context for this copy",
                text::visible(&obi::shown_name(&context::as_typed(&original)))
            ));
        }
    }

    /// An earlier preflight answer can be part of the next one even
    /// when the original lookup found nothing or explicit input skipped it.
    fn still_stored_after_question(&self) -> Result<()> {
        self.deadline.still_stored("ob ended the call")?;
        if self.opts.preflight
            && self.stored.get().is_none()
            && let Some(key) = self.stored_answer.get()
            && store::saved_answer_removed(key)
        {
            return Err(store::was_removed(
                &key.source,
                "ob asked",
                "ob ended the call",
            ));
        }
        Ok(())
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
            let hint = "use --context @FILE for a separate call with the same registrations";
            let mut error =
                Error::new(3, "CONTEXT_REQUIRED", self.needs(ch, context.is_some())).hint(hint);
            error.frame.data = Some(ch.value().value().clone());
            return Err(error);
        }
        let superseded = held.superseded.take();
        let rejection = explanation.request_rejected;
        let refused = explanation.context_refused || explanation.rejected.is_some();
        let in_force = held.in_force()?;
        let protected = in_force.as_ref().filter(|_| rejection).and_then(|choice| {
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
                held.withhold(places, self.provider.credential_aliases())?;
                Some(text::visible(said).into_owned())
            }
            None => None,
        };
        if let Some(moved) = self.moved(held).await? {
            return Ok(moved);
        }
        let began = held.began.clone();
        let missing = async |rejected: Option<String>, refused, unanswered| {
            // With only a choice to make, replacing it is the hint already.
            let more = rejected.is_some() || !self.choice_only(ch);
            // A preflight knows nothing of a refusal by the service: what the detail
            // line says to replace is not missing there.
            let foreseen = !rejection && rejected.is_none();
            let mut err = self.missing(ch, context, rejected, rejection, refused, unanswered);
            if foreseen {
                self.name_preflight(&mut err, ch, began.as_ref()).await;
            }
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
        // Another login than the chosen one is a person's to take, and one is
        // here: ob asks for it, whatever it holds. After a refusal by the
        // service, `protected` has its own question.
        let login = self.provider.login_choice();
        let gone = login.filter(|login| {
            let values = held.values.as_ref();
            (self.opts.may_ask() && protected.is_none())
                && values.is_some_and(|it| prompt::not_offered(ch, it, login))
        });
        let withdrawn = gone.is_some();
        if let (Some(login), Some(values)) = (gone, &held.values) {
            let place = format!("/{}", challenge::token(login));
            let rest = context::without(values, &[place])?;
            held.set_aside(&rest, Some(login));
        }
        let (given, choice) = match unasked {
            Unasked::Changes(place) if withdrawn && login == Some(&*place) => {
                (false, Some(self.changes(&place, explanation)))
            }
            Unasked::Next(answer) => {
                held.pending = superseded.filter(|earlier| earlier.within(&answer.value));
                return held.answered(ch, answer, login);
            }
            Unasked::Changes(place) => {
                if explanation.anonymous_rejected {
                    return Err(missing(rejected, false, None).await);
                }
                let mut err = missing(rejected, true, None).await;
                err.details.insert(0, self.changes(&place, explanation));
                return Err(err);
            }
            Unasked::LeavesOut(chosen) => return Err(self.idle(&chosen, held)),
            Unasked::Given => (true, None),
            Unasked::Choose(_) if explanation.anonymous_rejected => (false, None),
            Unasked::Choose(place) => (false, Some(self.changes(place, explanation))),
            Unasked::Lacking => (false, None),
        };
        let refused = refused || given || choice.is_some();
        let Some(question) = question.filter(|_| self.opts.may_ask()) else {
            return Err(missing(rejected, refused, None).await);
        };
        if self.asked.get() >= ASKS {
            let mut err = missing(rejected, refused, None).await;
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
                text::visible(&reason)
            )?,
            None => writeln!(crate::output::stderr(), "{b} needs {need}")?,
        }
        if let Some(from) = self.document_told() {
            writeln!(crate::output::stderr(), "  {from}")?;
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
        // Why it asks, where something is stored. The first question says it.
        if self.asked.get() == 1 {
            for line in self.other_entry_note(self.opts.context.is_some()) {
                writeln!(crate::output::stderr(), "  {line}")?;
            }
        }
        // A delegate gets the answer itself, and once (ob delegate --help).
        if self.provider.origin() != "built-in" {
            writeln!(
                crate::output::stderr(),
                "  what you enter for source {} goes to {from}, for this attempt only",
                text::visible(&self.binding.source_key())
            )?;
        }
        // An answer made of what ob holds that the binding was given and
        // asked again for is wanted otherwise: nothing ob holds is used.
        let reused = held.values.as_ref().filter(|_| !given);
        let answer = async {
            let aliases = self.provider.credential_aliases();
            let choices = held.choices(self.provider);
            let (document, withheld) = (self.binding.document(), &held.withheld);
            let mut answer = prompt::acquire(
                question, &from, document, reused, aliases, withheld, choices,
            )
            .await?;
            // What ob holds settles the answer, but only a person changes
            // the choice in force.
            if let (Some(was), Some(now), false) = (&in_force, &protected, answer.acquired) {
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
                return Err(missing(rejected, refused, Some(unanswered)).await);
            }
            answer => answer?,
        };
        drop(_asking);
        self.still_stored_after_question()?;
        if answer.acquired
            && let Some(key) = self.key()?
        {
            let when = if self.opts.preflight {
                ""
            } else {
                " once used"
            };
            let (rest, choice) = context::split(&answer.value, self.provider.choices())?;
            let choice = match choice {
                Some(choice) => {
                    let replaced = match &protected {
                        Some(_) => in_force.as_ref(),
                        None => self.stored_choice(),
                    };
                    let login = self.provider.login_choice();
                    let login = login.filter(|_| answer.chose_login);
                    prompt::made(question, &choice, replaced, login)?
                }
                None => None,
            };
            // A later prompt can reuse part of an earlier answer. Check
            // only the proposed save, after removing fixed choices. Never
            // split a dependent answer to store just the new fields.
            if let Some(reused) = reused
                && held.temporary.iter().any(|earlier| {
                    std::iter::once(&rest)
                        .chain(&choice)
                        .any(|part| context::reuses(earlier, reused, part, &answer.open))
                })
            {
                self.warnings.warn(Warning::new(
                    "ob could not separate this answer from context for this call alone, so the answer was not stored",
                ));
                held.temporary.push(answer.value.clone());
                held.pending = superseded.filter(|earlier| earlier.within(&answer.value));
                return held.answered(ch, answer, login);
            }
            // A token kept from an earlier sign-in keeps its renewal token too.
            if let Some(earlier) = &superseded {
                let token = |of: &Context, at: &str| {
                    let value = of.value().value().at(at)?;
                    value.as_str().map(std::borrow::Cow::into_owned)
                };
                for (at, renewal) in &earlier.acquired_renewals {
                    if token(&rest, at).is_some_and(|now| token(&earlier.rest, at) == Some(now)) {
                        (answer.acquired_renewals.entry(at.clone()))
                            .or_insert_with(|| renewal.clone());
                    }
                }
            }
            answer
                .acquired_renewals
                .retain(|at, _| rest.value().value().at(at).is_some());
            let source = text::visible(&key.source);
            // Asked first, a person would be told only after the call.
            let own = choice.as_ref().map(|c| (self.operation.as_str(), c));
            let renewals = &mut answer.acquired_renewals;
            let room = store::Store::configured().and_then(|store| {
                let room = store.room(&key, &rest, &answer.open, own, renewals)?;
                Ok((store, room))
            });
            let (store, room) = match room {
                Err(why) if self.deadline.is_over() => return Err(why),
                // To store it is no part of the call, so the call has its answer.
                Err(why) => {
                    let warning = format!(
                        "the answer for source {source} serves this call alone: {}",
                        why.message
                    );
                    self.warnings.warn(Warning::new(warning).hints(why.hints));
                    held.temporary.push(answer.value.clone());
                    held.pending = superseded.filter(|earlier| earlier.within(&answer.value));
                    return held.answered(ch, answer, login);
                }
                Ok(room) => room,
            };
            let destination = room.destination;
            let with = match room.renewal {
                store::Renewable::Yes => " with a renewal token",
                store::Renewable::No => "",
                store::Renewable::Not(warning) => {
                    self.warnings.warn(warning);
                    ""
                }
            };
            // One question, whose answer also says which operations a choice
            // is for. Where the operation has a choice of the same thing, it
            // would win over the source's, so the new one replaces it.
            let own = choice.as_ref().filter(|choice| {
                let own = self.stored_choice().map(|own| own.value().value());
                (context::members(choice).iter())
                    .any(|(name, _)| own.is_some_and(|own| own.get(name).is_some()))
            });
            let keep = {
                let _asking = self.deadline.hold();
                let (yes, whose) = match (&choice, own) {
                    (Some(_), None) => (None, source),
                    (Some(_), Some(_)) => (
                        Some(prompt::Keep::ThisOperation),
                        format!("operation {} of {source}", text::visible(&self.operation)).into(),
                    ),
                    (None, _) => (Some(prompt::Keep::EveryOperation), source),
                };
                let store = format!("Store this{with} for {whose} in {destination}{when}");
                match yes {
                    None => {
                        let before = self.source_choice();
                        let replaces =
                            (choice.iter()).flat_map(context::members).any(|(name, _)| {
                                (before.as_ref())
                                    .is_some_and(|it| it.value().value().get(&name).is_some())
                            });
                        prompt::keep(&format!("{store}:"), &self.operation, replaces).await?
                    }
                    Some(yes) => {
                        let question = format!("{store}? [Y/n] ");
                        if prompt::confirm(&question, true, prompt::CONTEXT_HINT).await? {
                            yes
                        } else {
                            prompt::Keep::Nothing
                        }
                    }
                }
            };
            // A removal while deciding whether to store an answer matters
            // even at the first save prompt. The call may already be using
            // context loaded before it asked any questions.
            if self.opts.preflight {
                self.still_stored_after_question()?;
            }
            if keep != prompt::Keep::Nothing {
                // Credentials are the source's. A choice goes where the
                // person said: into the source's context, as ob context set
                // --all-operations puts it there, or to the operation.
                let (mut rest, mut choice) = match (keep, choice) {
                    (prompt::Keep::EveryOperation, Some(choice)) => {
                        (context::merged(Some(&rest), &choice, &[])?, None)
                    }
                    (_, choice) => (rest, choice),
                };
                // A choice agreed to earlier in the call, such as the
                // server, keeps the place the person gave it then.
                if let Some(earlier) = &superseded {
                    let choices = self.provider.choices();
                    if let Some(every) = context::split(&earlier.rest, choices)?.1 {
                        let every = context::shared(&every, &answer.value)?;
                        rest = context::merged(Some(&every), &rest, &[])?;
                    }
                    if let Some(own) = &earlier.choice {
                        let own = context::shared(own, &answer.value)?;
                        let own = match &choice {
                            Some(choice) => context::merged(Some(&own), choice, &[])?,
                            None => own,
                        };
                        choice = Some(own).filter(|own| !context::members(own).is_empty());
                    }
                }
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
                self.unstored(&store, &key, ch, &answer, choice.as_ref())?;
                held.temporary.push(answer.value.clone());
                held.pending = superseded.filter(|earlier| earlier.within(&answer.value));
            }
        }
        held.answered(ch, answer, login)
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
        choice: Option<&Context>,
    ) -> Result<()> {
        let stored = match store.lookup(key)? {
            store::Lookup::Found(found) => Some(found.context),
            store::Lookup::OtherEntry(_) | store::Lookup::Absent => None,
        };
        let (rest, _) = context::split(&answer.value, self.provider.choices())?;
        let merged = context::merged(stored.as_ref(), &rest, &answer.open)?;
        let only_choice = choice.is_some()
            && stored.as_ref().map_or_else(
                || context::members(&rest).is_empty(),
                |s| merged.value().value().semantic_eq(s.value().value()) == Some(true),
            );
        let hint = if only_choice {
            self.choice_hint()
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
    let context = record
        .map(|r| r.for_operation(&binding.operation_key()))
        .transpose()
        .ok()?;
    let own = record.and_then(|r| r.choices.get(&*binding.operation_key()));
    let mut held = Held {
        began: None,
        values: context.clone(),
        temporary: Vec::new(),
        choice: own.cloned(),
        source_choice: record
            .and_then(|r| context::split(&r.context, provider.choices()).ok())
            .and_then(|(_, choice)| choice),
        keeps: true,
        carried: Vec::new(),
        pending: None,
        superseded: None,
        renewed: None,
        withheld: Vec::new(),
        withdrawn: false,
    };
    // What a call would need, so it is asked as in one, and the file is the person's own.
    let as_in_a_call = Rc::new(Deadline::new(None));
    let predicted = predicted(provider, binding, context, &mut held);
    let Some(challenge) = INVOKE_DEADLINE.scope(as_in_a_call, predicted).await? else {
        return Some(ContextNeed::NoChallenge);
    };
    let choice = prompt::choice_only(
        &challenge,
        record.map(|r| &r.context),
        binding.document(),
        provider.choices(),
    );
    Some(ContextNeed::Required {
        operation_choice: choice,
        schema: challenge.schema(),
    })
}

/// The challenge that a preflight of `binding` ends with, if any, where `context` is
/// what it begins with and `held` holds the same. None where it gives no answer.
/// Used only when the invoker declares that preflight sends nothing.
async fn predicted(
    provider: &Provider,
    binding: &Binding,
    mut context: Option<Context>,
    held: &mut Held,
) -> Option<Option<ContextChallenge>> {
    use openbindings_invocation::BindingInvoker;
    let invoker = provider.invoker()?;
    let login = provider.login_choice();
    let own = held.choice.clone();
    let control = CancellationToken::new();
    loop {
        held.carry(context.as_ref());
        let request = BindingRequest {
            interface: binding.document().clone(),
            binding: binding.key().into(),
            context: context.clone(),
        };
        let Some(mut challenge) = invoker
            .handle_preflight(request, control.clone())
            .await
            .ok()?
        else {
            return Some(None);
        };
        // As in a call, only a choice stored for the whole source is set aside.
        if let Some(stored) = held.by_source_choice(login)
            && let Some((next, effective)) =
                provider.stored_challenge(binding, &challenge, stored, &control)
        {
            held.set_aside(&effective, login);
            context = Some(effective);
            let Some(next) = next else {
                continue;
            };
            challenge = next;
        }
        // The call refuses one stored for the operation.
        let refused = login.is_some_and(|login| {
            own.as_ref()
                .is_some_and(|own| prompt::not_offered(&challenge, own, login))
        });
        match held.unasked(&challenge, binding, provider) {
            Unasked::Next(answer) if !refused => {
                context = Some(held.answered(&challenge, answer, login).ok()?);
            }
            _ => return Some(Some(challenge)),
        }
    }
}

struct Advice<'a> {
    call: &'a Call<'a>,
    context: Option<&'a Context>,
    initial_context: Option<&'a Context>,
    keep_context: bool,
}

impl Advice<'_> {
    fn pull_command(&self) -> String {
        let doc = self.call.opts.doc;
        let doc = if doc == "-" || obi::read_only(doc) {
            "'<file>'".into()
        } else {
            text::hint_document(doc)
        };
        format!(
            "ob source pull {doc} {}",
            text::shell(&self.call.binding.source_key())
        )
    }

    async fn stored_for_readd(&self) -> bool {
        if !self.call.provider.credentials_stay_bound() {
            return false;
        }
        if self.call.stored.get().is_some() || self.call.stored_answer.get().is_some() {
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
    fn step_input(&self) -> bool {
        Run::here().step().is_some()
    }
    fn binding(&self) -> Option<&Binding> {
        Some(&self.call.binding)
    }
    fn context(&self) -> Option<&JsonValue> {
        self.context.map(|ctx| ctx.value().value())
    }
    fn stored_context(&self) -> Option<&Context> {
        self.call.stored.get()
    }
    fn supplied_credential_repair(&self, shown: &str) -> Option<String> {
        // Once a person answers, the refused member can come from that answer.
        if self.call.asked.get() != 0 {
            return None;
        }
        let source = match self.call.opts.context? {
            "-" => "the context supplied with --context -",
            arg if crate::values::file(arg).is_some() => "the file supplied with --context",
            _ => return None,
        };
        Some(format!("correct {} in {source}", text::visible(shown)))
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
        let key = self.call.binding.source_key();
        let source = text::shell(&key);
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
    fn stored_credential_repair(&self, pointer: &str, shown: &str) -> Option<String> {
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
        let key = self.call.binding.source_key();
        let source = text::shell(&key);
        if let Some(name) = store::explicit_profile().ok()? {
            return Some(format!(
                "correct {} in the replacement and carry forward the members to keep. With OB_PROFILE set to {name}, preview the replacement with ob context set --dry-run -- {doc} {source} - or removal of the whole record with ob context remove --dry-run -- {doc} {source}",
                text::visible(shown),
            ));
        }
        let repair = self.call.set_stores(None, true);
        Some(format!(
            "correct {} in the replacement. {repair}. Or ob context remove {doc} {source} removes the stored object",
            text::visible(shown),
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
        (doc != "-" && !obi::read_only(doc)).then(|| {
            format!(
                "ob source add {} {}",
                text::hint_document(doc),
                text::shell(&self.call.binding.source_key())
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
        obi::is_url(&location).then(|| text::hint_url(&location).into_owned())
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
    /// One answer, without what a person chose, in words ([Provider::left_out]).
    LeavesOut(String),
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
        let Some(given) = answer.get(&name) else {
            continue;
        };
        if let Some(below) = changed(member.value, given) {
            return Some(match below.is_empty() {
                true => name.into_owned(),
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
        .and_then(|e| e.outcome.as_ref())
        .filter(|_| carrier.is_none() && !preflight);
    let (status, sentence) = match e.code() {
        _ if let Some(answered) = answered => (1, text::visible(&answered.how).into_owned()),
        _ if explanation.is_some_and(|e| e.unreached) => {
            // This attempt sent nothing, so any request counted is an earlier attempt's.
            call.deadline.dispatches.never_left();
            let retried = carrier.is_none() && call.deadline.dispatches.any();
            (2, format!("{b} {}", unreached(retried)))
        }
        "ERR_REFUSED" if preflight => (3, format!("{b} would refuse the call")),
        "ERR_REFUSED" => (3, format!("{b} refused the call")),
        "ERR_CANCELLED" => provider_cancelled(&b, preflight, call.deadline.dispatches.any()),
        "CONTEXT_REQUIRED" => (3, format!("{b} requires context")),
        _ if preflight => (4, format!("{b} could not answer preflight")),
        _ if opened && !call.deadline.dispatches.any() => {
            let effect = call.deadline.nothing_sent();
            (2, format!("{b} did not complete{effect}"))
        }
        _ => (1, format!("{b} did not complete")),
    };
    // A call that could not reach a delegate, for want of context ob never
    // sends one, says so in its own sentence, whatever its code.
    let sentence = carrier.and_then(|c| c.unasked.clone()).unwrap_or(sentence);
    let sentence = if preflight
        && carrier.is_none()
        && let Some(detail) = call.provider.preflight_detail(e)
    {
        format!("{sentence}: {detail}")
    } else {
        sentence
    };
    let may_have_taken_effect =
        status == 1 && opened && call.deadline.dispatches.may_have_taken_effect();
    let sentence = if may_have_taken_effect {
        sentence + TAKEN_EFFECT
    } else if opened && call.deadline.dispatches.server_waits() {
        sentence + NOT_CALLED
    } else {
        sentence
    };
    let sentence = match answered {
        Some(answered) => sentence + &text::visible(&answered.why),
        None => sentence,
    };
    let relayed = (e
        .data()
        .and_then(|d| d.view().as_str().map(std::borrow::Cow::into_owned)))
    .or_else(|| {
        let words = explanation?.words.clone();
        words.filter(|_| e.data().is_none() || call.provider.makes_calls())
    })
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
        if let Some(value) = why.another_value {
            call.gives_another(value, &mut error.hints);
        }
    }
    let refused_late = explanation.is_some_and(|why| why.refused_late) && carrier.is_none();
    let may_retry = error.report.diagnostic.as_ref().is_some_and(|diagnostic| {
        matches!(
            diagnostic.get("status").and_then(serde_json::Value::as_u64),
            Some(429 | 503)
        ) && diagnostic.contains_key("retryAfter")
    });
    if may_have_taken_effect && (refused_late || may_retry) {
        error.hints.insert(
            0,
            "check whether the call took effect before sending it again".into(),
        );
    }
    error.report.may_have_taken_effect = Some(may_have_taken_effect);
    if call.provider.makes_calls() {
        error.tell(e);
    } else if carrier.is_none()
        && e.code() == "ERR_REFUSED"
        && opened
        && !call.deadline.dispatches.any()
        && !explanation.is_some_and(|e| e.names_unsent)
    {
        error.report.undone = Some(match call.deadline.runs.get() {
            true => "the program was not run",
            false => "the call was not sent",
        });
    }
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
                "cannot read the execution disclosure for {} through {}: {}. The call was not sent",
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
                "kind {} did not disclose invocation for binding {}. The call was not sent",
                text::visible(kind),
                text::visible(binding)
            ),
        )
        .hint("choose another binding or ask the provider to disclose invocation")
    })
}

/// What ob says of a binding whose attempt sent nothing. After an earlier
/// attempt of the call sent a request, only the retry is unsent.
fn unreached(retried: bool) -> &'static str {
    match retried {
        true => "could not send the retry",
        false => "could not reach its service",
    }
}

fn provider_cancelled(binding: &str, preflight: bool, dispatched: bool) -> (u8, String) {
    if !preflight && !dispatched {
        return (
            2,
            format!("{binding} cancelled the call; the call was not sent"),
        );
    }
    (
        if preflight { 4 } else { 1 },
        format!("{binding} cancelled the call"),
    )
}

fn closed_call(binding: &str, (status, effect): (u8, &str)) -> Error {
    Error::new(
        status,
        "ERR_TRANSPORT_CLOSED",
        format!(
            "the call through {} ended without a terminal frame{effect}",
            text::visible(binding)
        ),
    )
    .hint(match status {
        2 => "retry when the provider is ready",
        _ => "check the service for the result before retrying",
    })
}

async fn drive<F: Future<Output = std::result::Result<(), InvocationError>>>(
    invocation: Invocation<F>,
    inputs: &mut [input::Input],
    advice: &Advice<'_>,
    pending: &mut Option<SaveContext>,
) -> Result<(Option<InvocationError>, usize)> {
    let opts = advice.call.opts;
    let frames = opts.frames;
    let control = invocation.control();
    // If the input is dropped before it is closed, the call ends at once.
    let (mut input, mut output) = invocation.split();
    if advice.call.provider.input_credentials().is_some() {
        kinds::Exchange::capture_key_input(&advice.call.binding);
    }
    let used = advice.call.provider.used_input(&advice.call.binding);
    let mut first = true;
    let mut sending = std::pin::pin!(input::feed(inputs, &mut input, |value| {
        if !first && let Some(used) = &used {
            advice.call.warn_unused(used, value);
        }
        first = false;
    }));
    let (mut done, mut untold) = (false, false);
    let deadline = advice.call.deadline;
    // Input ob cannot read ends the live exchange, which may already have
    // taken effect.
    let unreadable = |mut error: Error| {
        error.code = "ERR_CANCELLED".into();
        let (status, effect) = deadline.effect();
        error.status = status;
        error.message.push_str("; ob cancelled the call");
        error.message.push_str(match effect {
            TAKEN_EFFECT => ", which may have taken effect",
            other => other,
        });
        error
    };
    let undelivered = |error| {
        let fixed = advice.call.provider.has_fixed_answer(&advice.call.binding);
        Error::undelivered(error, fixed)
    };
    let mut outputs = 0;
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
                if let Err(error) = fed {
                    if !advice.call.provider.makes_calls() {
                        control.cancel();
                        return Err(unreadable(error));
                    }
                    // Its steps that may act already are left to end, and it says why.
                    deadline.input_broke.replace(Some(graph::Said {
                        message: error.message,
                        details: error.details,
                        hints: error.hints,
                    }));
                    deadline.input_changed.notify_waiters();
                }
                done = true;
                continue;
            }
            () = tokio::time::sleep(store::LOCK_NOTICE), if untold => {
                advice.call.still_unsaved();
                untold = false;
                continue;
            }
        };
        if untold && !matches!(&event, Some(frame) if matches!(frame.event, OutputEvent::Complete))
        {
            advice.call.still_unsaved();
            untold = false;
        }
        if matches!(&event, Some(frame) if matches!(frame.event, OutputEvent::Output(_))) {
            advice.call.deadline.dispatches.output_arrived();
        }
        advice.call.deadline.checkpoint().await;
        let (binding, event) =
            event.map_or((None, None), |frame| (frame.binding, Some(frame.event)));
        let binding = || binding_member(opts.first_binding.take().and(binding.clone()).as_deref());
        match event {
            Some(OutputEvent::Output(v)) => {
                let value = text::compact(&v.text());
                advice.call.deadline.checkpoint().await;
                outputs += 1;
                advice.call.deadline.emitted.set(true);
                let line = if frames {
                    format!("{{\"kind\":\"output\"{},\"value\":{value}}}\n", binding())
                } else {
                    value + "\n"
                };
                let mut shown = Vec::new();
                display(&mut shown, line, advice.call.warnings)?;
                // The answer has served, and a stop while nobody reads must not lose it. The
                // output goes first, since the store can ask a person.
                let save = async {
                    if let Some(answer) = pending.take()
                        && answer.was_used()
                        && let Err(error) = answer.save(advice.call)
                    {
                        advice.call.unsaved.replace(Some((error, false)));
                        untold = true;
                    }
                };
                let (written, ()) = tokio::join!(biased; out.deliver(shown), save);
                written.map_err(undelivered)?;
            }
            Some(OutputEvent::Complete) => {
                if frames {
                    // The call is over, so a reader that went away leaves
                    // its answer.
                    // Set first: a call that is ended while it writes this gives no other end.
                    opts.terminal_sent.set(true);
                    let frame = format!("{{\"kind\":\"complete\"{}}}\n", binding());
                    let written = output::unless_gone(out.deliver(frame.into()).await);
                    opts.terminal_sent.set(written.is_ok());
                    written.map_err(undelivered)?;
                }
                return Ok((None, outputs));
            }
            Some(OutputEvent::InputClosed) => {
                if let Some(step) = Run::here().step() {
                    step.takes_no_more();
                }
                if frames {
                    let frame = format!("{{\"kind\":\"input_closed\"{}}}\n", binding());
                    let written = out.deliver(frame.into()).await;
                    // A binding can close its input before anything goes out.
                    written.map_err(|error| match advice.call.deadline.effect() {
                        unsent @ (2, _) if outputs == 0 => Error::unwritten(error, unsent),
                        _ => undelivered(error),
                    })?;
                }
            }
            Some(OutputEvent::Error(e)) => {
                protect_key_input();
                return Ok((Some(e), outputs));
            }
            _ => {
                let effect = advice.call.deadline.effect();
                return Err(closed_call(advice.call.binding.key(), effect));
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// A task of its own does not know of the call that began it, and must not take
    /// that for a call of the person's own file.
    #[tokio::test]
    async fn only_a_call_knows_what_handed_out_its_interface() {
        assert_eq!(handed_out(), Err(NotInACall));
        in_a_call(async { assert_eq!(handed_out(), Ok(None)) }).await;
        // Work of ob's own says so, and what it leaves behind does not have that.
        let apart = async || {
            let apart = tokio::spawn(async { handed_out() == Err(NotInACall) });
            assert!(apart.await.unwrap());
        };
        for why in [OwnRequest::AsksDelegate, OwnRequest::SourceCommand] {
            without_a_call(why, async {
                assert_eq!(handed_out(), Ok(None));
                apart().await;
            })
            .await;
        }
        let url = url::Url::parse("https://api.example.com/obi.json").unwrap();
        let by = HandedOut::by(&url, None);
        in_a_call_from(by.clone().unwrap(), async {
            assert_eq!(handed_out(), Ok(by.clone()));
            apart().await;
            // In a call it does not loosen the call's rule.
            let asked = without_a_call(OwnRequest::AsksDelegate, async { handed_out() });
            assert_eq!(asked.await, Ok(by));
        })
        .await;
    }

    #[tokio::test]
    async fn no_program_starts_from_an_address_or_without_a_call() {
        let run = ob_tool::Run {
            tool: ob_tool::Tool {
                name: "noter".into(),
                program: None,
            },
            words: vec![],
            input: None,
            folder: None,
            environment: None,
        };
        let start = ob_tool::Start::of(&run, "noter".as_ref(), "/".as_ref());
        let refused = Err("noter was not allowed to run".to_owned());
        assert_eq!(allow_program(&start).await, refused);
        assert!(bars_programs());
        // To look, however often, uses up nothing.
        let looks_and_starts = async {
            assert!(!bars_programs() && !bars_programs());
            allow_program(&start).await
        };
        assert_eq!(in_a_call(looks_and_starts).await, Ok(()));
        let asks_a_delegate = async {
            assert!(bars_programs());
            allow_program(&start).await
        };
        let asks_a_delegate = without_a_call(OwnRequest::AsksDelegate, asks_a_delegate);
        assert_eq!(asks_a_delegate.await, refused);
        let url = url::Url::parse("https://api.example.com/obi.json").unwrap();
        let by = HandedOut::by(&url, None).unwrap();
        let from_an_address = async {
            assert!(bars_programs());
            allow_program(&start).await
        };
        let why = in_a_call_from(by, from_an_address).await.unwrap_err();
        let said = "the call runs noter, a program on this computer. Somebody else can change";
        assert!(why.starts_with(said), "{why}");
    }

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

    /// After an earlier attempt sent a request, an unsent attempt is the
    /// retry's failure, never the whole call's: the call's dispatch count
    /// keeps the earlier request and drops the one that never left.
    #[test]
    fn an_unsent_retry_is_scoped_to_the_retry() {
        let request = kinds::MaskedRequest {
            full: "POST /probe".into(),
            preview: None,
            without_query: None,
        };
        let attempt =
            |sent: bool| kinds::dispatch_started("fixture", &request, false, None, || true)(sent);
        let lone = kinds::Dispatches::default();
        let retried = kinds::Dispatches::default();
        runtime().ok().unwrap().block_on(async {
            lone.observe(async { attempt(false) }).await;
            retried.observe(async { attempt(true) }).await;
            retried.observe(async { attempt(false) }).await;
        });
        assert_eq!(unreached(lone.any()), "could not reach its service");
        assert_eq!(unreached(retried.any()), "could not send the retry");
    }

    /// What a transport tells of a call is one of the run's warnings, once,
    /// and is said before the first request goes out.
    #[test]
    fn a_transports_notice_is_a_warning_of_the_run_before_it_sends() {
        let warnings = Warnings::default();
        let order = RefCell::new(Vec::new());
        let dispatches = kinds::Dispatches::default();
        for attempt in ["first", "second"] {
            let call = async {
                for request in ["request", "redirect"] {
                    kinds::tell_first(|| Some("left out".into())).await;
                    order.borrow_mut().push(format!("{attempt} {request}"));
                }
            };
            let say = |notice: String| {
                order.borrow_mut().push(notice.clone());
                warnings.warn(notice);
            };
            runtime()
                .ok()
                .unwrap()
                .block_on(dispatches.observe(dispatches.telling(call, say)));
        }
        assert_eq!(
            *order.borrow(),
            [
                "left out",
                "first request",
                "first redirect",
                "second request",
                "second redirect"
            ]
        );
        let report: serde_json::Value = serde_json::from_str(&warnings.report().compact()).unwrap();
        let entries = report.as_array().unwrap();
        assert_eq!(entries.len(), 1, "{report}");
        assert_eq!(entries[0]["message"], "left out", "{report}");
    }

    /// A call polled again before anyone takes the notice still waits for it.
    #[test]
    fn a_call_goes_on_only_when_its_notice_is_taken() {
        let order = RefCell::new(Vec::new());
        let dispatches = kinds::Dispatches::default();
        let call = async {
            let mut sending = std::pin::pin!(async {
                kinds::tell_first(|| Some("left out".into())).await;
                order.borrow_mut().push("request".to_owned());
            });
            std::future::poll_fn(|cx| {
                if sending.as_mut().poll(cx).is_ready() {
                    return std::task::Poll::Ready(());
                }
                sending.as_mut().poll(cx)
            })
            .await;
        };
        let say = |notice| order.borrow_mut().push(notice);
        runtime()
            .ok()
            .unwrap()
            .block_on(dispatches.observe(dispatches.telling(call, say)));
        assert_eq!(*order.borrow(), ["left out", "request"]);
    }

    /// The time that the words of a call took to read an address counts for its
    /// deadline, and the status of the answer is kept.
    #[test]
    fn the_deadline_covers_a_read_before_the_call() {
        let whole = Duration::from_secs(60);
        let deadline = Deadline::new(Some(whole));
        deadline.has_read(whole / 2, None);
        assert!(deadline.remaining().unwrap() <= whole / 2);
        deadline.has_read(whole * 2, Some(200));
        assert_eq!(deadline.remaining(), Some(Duration::ZERO));
        assert!(deadline.reading.get());
        assert_eq!(deadline.read_status.get(), Some(200));
        let without = Deadline::new(None);
        without.has_read(whole, None);
        assert_eq!(without.remaining(), None);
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
                assert_eq!(deadline.waiting.get(), Some(LOCK));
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
        let tasks = tasks.view().get("schema").unwrap().text().into_owned();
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
            let asked = Cell::new(false);
            let error = run(invoke, &Warnings::default(), async |_| {
                asked.set(true);
                std::future::pending::<Result<Registry>>().await
            })
            .unwrap_err();
            let took = started.elapsed().as_secs();
            assert!(asked.get() && (2..5).contains(&took), "{took}");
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
    let closed = closed_call("my.binding", (1, TAKEN_EFFECT));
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
        (false, false, 2, "the call was not sent"),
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
