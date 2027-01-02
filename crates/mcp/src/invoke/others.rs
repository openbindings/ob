//! What a binding does besides a request to a server: a notification to one, and requests and
//! notifications to a client that opened an exchange with the host's program.
use super::{
    ContextNotDeclared, McpTools, NothingLeft, Own, Reached, at_fault, bare, is_late, note,
    opening, reachable, refused, reported, unanswered, unplaced,
};
use crate::{
    ANSWER_PENDING, PROTOCOL_ERROR, RESULT_MISMATCH, Revision,
    agree::declares,
    ask::Offers,
    data::{Server, SourceData},
    decode::{Reading, read_answer},
    json,
    link::{
        Answer, Asked, Connector, Exchange, Joined, Opened, Session, Stage, Step, Supplied,
        or_never, within,
    },
    request::{Bound, PROGRESS, Party, Request, TASK_STATE, Told},
    wire,
};
use openbindings::{JsonRef, JsonValue};
use openbindings_invocation::{Context, InvocationError, ProviderIo};
use std::sync::Arc;

/// As [`is_permitted`], for a notification of this client.
fn may_say(told: &Told, offers: Offers) -> bool {
    let declared = json::value(json::object(offers.declared(Revision::Legacy2025)));
    is_permitted(told, declared.as_ref().map(|declared| declared.view()), None)
}

/// Whether what upstream ties the notification to was declared. `sender` and `receiver` are what
/// each side declared.
fn is_permitted(told: &Told, sender: Option<JsonRef<'_>>, receiver: Option<JsonRef<'_>>) -> bool {
    told.notice.needs.is_none_or(|(party, capability)| match party {
        Party::Sender => declares(sender, capability),
        Party::Receiver => declares(receiver, capability),
    })
}

impl<C: Connector> McpTools<C> {
    /// Everything about a notification to a server that can be decided without it. The server, its
    /// credentials and what this client can declare there.
    pub(super) fn may_tell(
        &self,
        source: &mut SourceData,
        told: &Told,
        context: Option<&Context>,
    ) -> Result<(Server, Supplied, Offers), InvocationError> {
        // A report is about a request of the server that is still open. This client answers those
        // itself, and keeps its tasks itself. No binding could know the token or the id.
        if [PROGRESS, TASK_STATE].contains(&told.notice.name) {
            return Err(refused("implementation"));
        }
        let server = source.server.take().or_else(|| self.connector.server());
        reachable(&self.connector, source, server.as_ref())?;
        let (server, supplied) = opening(source, server, context, self.max_error_bytes)?;
        let answerer = self.connector.answerer(&server);
        let offers = answerer.map(|answerer| answerer.offers()).unwrap_or_default();
        // What a shared session declared is known only once this invocation takes part in it.
        if !source.shared && !may_say(told, offers) {
            return Err(refused("capability"));
        }
        // The program ends with the invocation, and what it was told with it.
        if !source.shared && matches!(server, Server::Command { .. }) {
            return Err(refused("exchange"));
        }
        Ok((server, supplied, offers))
    }

    /// Send one notification to a server. Only 2025-11-25 has any that a binding could name.
    pub(super) async fn tell_server(
        &self,
        mut source: SourceData,
        told: Told,
        context: Option<&Context>,
        mut io: ProviderIo,
    ) -> Result<(), InvocationError> {
        let (server, supplied, offers) = self.may_tell(&mut source, &told, context)?;
        let value = super::receive(&mut io, told.contributions()).await?;
        let params = told.place(value.as_ref()).map_err(unplaced)?;
        let Joined { mut link, common, offers: keeper } =
            self.open(&server, source.shared, supplied).await?;
        let mut session = Session::new(&mut *link, common);
        session.declared_by_keeper(keeper);
        if source.shared && !may_say(&told, keeper) {
            return Err(refused("capability"));
        }
        if let Some(answerer) = self.connector.answerer(&server) {
            // Nothing goes on after a notification, so no question is kept as a task.
            session.answered_by(answerer, offers.at_once(), &server, source.shared);
        }
        session.authorized_by(&self.connector, &server, None);
        self.agree(&io, &mut session, &server, &source).await?;
        let (mut attempt, mut reached) = (0, Reached::First);
        loop {
            let mut limit = or_never(self.connector.limit(&server, told.notice.name));
            let sent = within(session.tell(told.notice.name, Some(&params)), &mut limit).await;
            let failure = match sent {
                Some(Ok(())) => {
                    if !source.shared && session.ends() {
                        io.report_diagnostic(Arc::new(NothingLeft));
                    }
                    return Ok(());
                }
                Some(Err(failure)) => failure,
                None => return Err(InvocationError::execution_failed()),
            };
            attempt += 1;
            let doubtful = is_late(&failure) || session.redirected();
            // The notification is what the binding is about, so it stands in the place of a call.
            if !session.may_repeat(&failure, Stage::Call, attempt).await {
                return Err(unanswered(&io, &failure, reached, self.max_error_bytes));
            }
            if doubtful {
                reached = Reached::Later;
            }
        }
    }

    /// The exchange with the client, when the host has one in which the bound request or
    /// notification can be sent. Sends nothing.
    pub(super) fn opened(
        &self,
        source: &SourceData,
        bound: &Bound,
        context: Option<&Context>,
    ) -> Result<(Opened, Revision), InvocationError> {
        // Limits of this implementation: it makes no tasks at a client and asks for none.
        if matches!(bound, Bound::Request(asked) if asked.is_about_tasks()) {
            return Err(refused("implementation"));
        }
        let opened = self
            .connector
            .client(context.map(Context::value))
            .ok_or_else(|| refused("exchange"))?;
        let revision = match &opened.exchange {
            Exchange::Session(_) => Revision::Legacy2025,
            Exchange::Serving(_) => Revision::Modern2026,
        };
        if !source.revisions.contains(&revision) {
            return Err(refused("revision"));
        }
        if bound.cannot_be_whole(revision) {
            return Err(refused("binding-data"));
        }
        // Another limit: under 2026-07-28 only the host sends notifications, on the stream of the
        // request that it serves.
        if matches!((&opened.exchange, bound), (Exchange::Serving(_), Bound::Notice(_))) {
            return Err(refused("implementation"));
        }
        Ok((opened, revision))
    }

    /// Ask a client, tell it something, or wait for its notices.
    pub(super) async fn turn_to_client(
        &self,
        source: SourceData,
        bound: Bound,
        context: Option<&Context>,
        mut io: ProviderIo,
    ) -> Result<(), InvocationError> {
        let (opened, revision) = self.opened(&source, &bound, context)?;
        let value = super::receive(&mut io, bound.contributions()).await?;
        let params = bound.place(value.as_ref()).map_err(unplaced)?;
        let client = opened.client.as_ref().map(|declared| declared.view());
        let own = opened.own.as_ref().map(|declared| declared.view());
        let permitted = match &bound {
            Bound::Request(asked) if !asked.suits(revision, params.view()) => {
                return Err(at_fault(asked.input.is_some()));
            }
            Bound::Request(asked) => {
                asked.needs(params.view()).iter().all(|needed| declares(client, needed))
            }
            Bound::Notice(told) => is_permitted(told, own, client),
        };
        if !permitted {
            return Err(refused("capability"));
        }
        if matches!(&bound, Bound::Request(asked) if asked.asks_for_context(params.view()))
            && !declares(client, "/sampling/context")
        {
            io.report_diagnostic(Arc::new(ContextNotDeclared));
        }
        match (opened.exchange, bound) {
            (Exchange::Serving(mut serving), Bound::Request(asked)) => {
                let method = asked.method.as_str();
                let mut limit = self.connector.client_limit(method);
                match within(serving.ask(method, &params), &mut limit).await {
                    Some(Asked::Answered(answer)) => {
                        self.take_result(&mut io, &asked, &answer).await
                    }
                    Some(Asked::Pending) => Err(bare(ANSWER_PENDING)),
                    // The client did not come back. Nothing says whether anybody was asked.
                    Some(Asked::Over) | None => Err(InvocationError::execution_failed()),
                }
            }
            // Refused above.
            (Exchange::Serving(_), Bound::Notice(_)) => Err(refused("implementation")),
            (Exchange::Session(Joined { mut link, common, .. }), Bound::Notice(told)) => {
                let mut session = Session::to_client(&mut *link, common, &self.connector);
                let mut limit = self.connector.client_limit(told.notice.name);
                match within(session.tell(told.notice.name, Some(&params)), &mut limit).await {
                    Some(Ok(())) => Ok(()),
                    Some(Err(failure)) => {
                        Err(unanswered(&io, &failure, Reached::First, self.max_error_bytes))
                    }
                    None => Err(InvocationError::execution_failed()),
                }
            }
            (Exchange::Session(Joined { mut link, common, .. }), Bound::Request(asked)) => {
                let mut session = Session::to_client(&mut *link, common, &self.connector);
                self.ask_in_session(&mut io, &mut session, asked, &params).await
            }
        }
    }

    /// One request to a client of 2025-11-25, or the wait for what `emit` alone names.
    async fn ask_in_session(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: Request,
        params: &JsonValue,
    ) -> Result<(), InvocationError> {
        let revision = Revision::Legacy2025;
        let mut own = Own {
            revision,
            method: asked.method,
            id: 0,
            open: false,
            logs: false,
            accepted: false,
            follows: false,
            task: None,
            output_schema: None,
        };
        if asked.only_waits() {
            return self.succeed(io, session, &asked, own, None).await;
        }
        let id = session.reserve();
        let reports = asked.emit.iter().any(|emit| emit.notification == PROGRESS);
        let (nobody, first) = (Offers::default(), wire::Round::default());
        let params = wire::request_params(
            revision,
            &nobody,
            session.introduction(),
            params,
            &first,
            reports.then_some(id),
            None,
        );
        let method = asked.method.as_str();
        let sent = session.send(id, revision, method, &params, Vec::new()).await;
        own = Own { id, open: true, ..own };
        let mut limit = self.connector.client_limit(method);
        let answer = loop {
            if let Err(failure) = &sent {
                break Answer::Failed(failure.clone());
            }
            match session.next_until(id, &mut limit).await {
                Some(Step::Answer(answer)) => break answer,
                Some(Step::Notification(message)) => {
                    self.deliver(io, session, &asked, &own, &message).await?;
                }
                Some(Step::Finished(_) | Step::Authorized(_) | Step::Idle | Step::NoRoom) => {}
                // Dropping the link cancels the request.
                None => return Err(InvocationError::execution_failed()),
            }
        };
        match answer {
            Answer::Result(result) => self.take_result(io, &asked, &result).await,
            Answer::Error { code, error, .. } => {
                note(io, code, &error);
                Err(match asked.include_errors {
                    true => {
                        reported(io, PROTOCOL_ERROR, error.value().clone(), self.max_error_bytes)
                    }
                    false => InvocationError::execution_failed(),
                })
            }
            Answer::Failed(failure) => {
                Err(unanswered(io, &failure, Reached::First, self.max_error_bytes))
            }
        }
    }

    /// Hand over what the client answered.
    async fn take_result(
        &self,
        io: &mut ProviderIo,
        asked: &Request,
        result: &JsonValue,
    ) -> Result<(), InvocationError> {
        // An entry of `inputResponses` is the bare result. `resultType` means nothing in it.
        match read_answer(asked, result, Revision::Legacy2025, self.deviation) {
            Reading::Success(Some(value)) => io.send(value).await,
            Reading::Success(None) => Ok(()),
            Reading::Mismatch(data) => {
                Err(reported(io, RESULT_MISMATCH, data, self.max_error_bytes))
            }
            _ => Err(InvocationError::execution_failed()),
        }
    }
}
