//! Full duplex translation of Binding Invoker 0.1 frames into SDK events.
use super::bridge::Fault;
use openbindings::JsonValue;
use openbindings_invocation::{
    INVOKE_BINDING, Invocation, InvocationError, InvocationInput, InvocationOutput, OutputEvent,
    ProviderInput, ProviderIo, ProviderOutput, WriteError,
};
use std::future::Future;
use tokio::sync::oneshot;

type Outcome = Result<(), InvocationError>;

/// How a relayed call ended unsuccessfully: in the delegate's answer, a
/// terminal error frame about the binding it was asked to invoke, or in
/// carrying the call to the delegate and back, through its own binding,
/// which includes a frame that is not what invokeBinding returns. `Ended`:
/// the carrying call ended before a terminal frame, in the error its own
/// binding reported or, with none, in an orderly way.
pub(super) enum Failure {
    Answered(InvocationError),
    Carrying(Fault),
    Ended(Option<InvocationError>),
}
impl From<Failure> for InvocationError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Answered(error) | Failure::Carrying(Fault::Call(error)) => error,
            Failure::Carrying(Fault::Explained(explained)) => explained.error,
            Failure::Carrying(Fault::Unsupplied(unsupplied)) => unsupplied.0,
            Failure::Carrying(Fault::Answer(_)) => InvocationError::frame_protocol(),
            Failure::Ended(_) => InvocationError::transport_closed(),
        }
    }
}

fn frame(kind: &str, field: Option<(&str, JsonValue)>) -> Result<JsonValue, InvocationError> {
    // The opening carries the interface. Subsequent frames carry service values.
    let limits = if kind == "open" {
        crate::document_limits::json()
    } else {
        openbindings::JsonLimits::default()
    };
    let kind = JsonValue::string(kind).map_err(|_| InvocationError::frame_protocol())?;
    let mut fields = std::collections::BTreeMap::from([("kind", kind)]);
    fields.extend(field);
    JsonValue::from_serializable_with_limits(&fields, limits)
        .map_err(|_| InvocationError::frame_protocol())
}

async fn transmit(
    opening: JsonValue,
    mut caller: ProviderInput,
    mut wire: InvocationInput,
    stop: oneshot::Receiver<()>,
) -> Result<(), Failure> {
    let send = async {
        wire.send(frame("open", Some(("input", opening)))?).await?;
        while let Some(value) = caller.next().await {
            wire.send(frame("input", Some(("value", value)))?).await?;
        }
        wire.send(frame("close", None)?).await?;
        Ok::<(), SendFailure>(())
    };
    tokio::select! {
        biased;
        _ = stop => caller.close(),
        result = send => match result {
            // The transport can close input early and produce more outputs.
            // Its terminal outcome is still observed by the receive half.
            Err(SendFailure::Closed) => caller.close(),
            Err(SendFailure::Error(error)) => return Err(Failure::Carrying(error.into())),
            Ok(()) => (),
        },
    }
    wire.close();
    Ok(())
}
enum SendFailure {
    Closed,
    Error(InvocationError),
}
impl From<InvocationError> for SendFailure {
    fn from(error: InvocationError) -> Self {
        Self::Error(error)
    }
}
impl From<WriteError> for SendFailure {
    fn from(error: WriteError) -> Self {
        match error {
            WriteError::Closed => Self::Closed,
            _ => Self::Error(InvocationError::frame_protocol()),
        }
    }
}

/// Interpret the closed wire frame even if the delegate left its output
/// schema unspecified. Only the public SDK error decoder reads error data.
fn decode(value: &JsonValue) -> Result<OutputEvent, InvocationError> {
    let fail = InvocationError::frame_protocol;
    let fields = value.view().members().ok_or_else(fail)?.len();
    match (
        value.get("kind").and_then(|v| v.as_str()).as_deref(),
        fields,
    ) {
        (Some("input_closed"), 1) => Ok(OutputEvent::InputClosed),
        (Some("complete"), 1) => Ok(OutputEvent::Complete),
        (Some("output"), 2) => Ok(OutputEvent::Output(
            value.get("value").ok_or_else(fail)?.to_owned(),
        )),
        (Some("error"), 2) => {
            let error = value.get("error").ok_or_else(fail)?.to_owned();
            InvocationError::from_json(&error)
                .map(OutputEvent::Error)
                .map_err(|_| fail())
        }
        _ => Err(fail()),
    }
}

fn close_input(stop: &mut Option<oneshot::Sender<()>>) {
    if let Some(tx) = stop.take() {
        let _ = tx.send(());
    }
}
async fn receive<F: Future<Output = Outcome>>(
    mut caller: ProviderOutput,
    mut wire: InvocationOutput<F>,
    stop: oneshot::Sender<()>,
) -> Result<(), Failure> {
    let carrying = |error: InvocationError| Err(Failure::Carrying(error.into()));
    let mut stop = Some(stop);
    let mut begun = false;
    while let Some(event) = wire.next().await {
        let inner = match event {
            // A frame ob cannot read is named by where it fails the output
            // schema ob holds for invokeBinding.
            OutputEvent::Output(value) => match decode(&value) {
                Ok(inner) => inner,
                Err(_) => {
                    let why = "it is not an output frame ob reads";
                    return Err(Failure::Carrying(super::bridge::unread(
                        INVOKE_BINDING,
                        &value,
                        why,
                    )));
                }
            },
            // The kind carrying the call lacks context or refuses the call,
            // and no frame came back: no exchange took place, so its reason
            // stands and the outcome is known.
            OutputEvent::Error(error)
                if !begun
                    && (error.context_required().is_some()
                        || error.code() == InvocationError::refused().code()) =>
            {
                return carrying(error);
            }
            OutputEvent::Error(error) => return Err(Failure::Ended(Some(error))),
            OutputEvent::Complete => return Err(Failure::Ended(None)),
            OutputEvent::InputClosed => {
                close_input(&mut stop);
                continue;
            }
            _ => return carrying(InvocationError::frame_protocol()),
        };
        begun = true;
        let result = match inner {
            // The caller's side refusing a value is about the binding
            // invoked, as the delegate's answer is.
            OutputEvent::Output(value) => {
                caller.send(value).await.map_err(Failure::Answered)?;
                continue;
            }
            OutputEvent::InputClosed => {
                close_input(&mut stop);
                continue;
            }
            OutputEvent::Complete => Ok(()),
            OutputEvent::Error(error) => Err(Failure::Answered(error)),
            _ => return carrying(InvocationError::frame_protocol()),
        };
        // The first terminal frame is the invocation's result. What arrives
        // after it, a failure to carry the rest included, does not belong to
        // the invocation. ob waits for the carrying call's next event, so a
        // delegate that ends there is not cut off.
        close_input(&mut stop);
        while let Some(OutputEvent::InputClosed) = wire.next().await {}
        return result;
    }
    Err(Failure::Ended(None))
}

pub(super) async fn relay<F: Future<Output = Outcome>>(
    open: JsonValue,
    caller: ProviderIo,
    wire: Invocation<F>,
) -> Result<(), Failure> {
    let (input, output) = wire.split();
    let (from_caller, to_caller) = caller.split();
    let (stop, stopped) = oneshot::channel();
    let receive = receive(to_caller, output, stop);
    tokio::pin!(receive);
    // Submit the opening to the fresh wire queue before driving the transport.
    // Afterwards either half can make progress, including a terminal while the
    // caller still has input open. No accepted value is replayed.
    tokio::select! {
        biased;
        sent = transmit(open, from_caller, input, stopped) => { sent?; receive.await },
        result = &mut receive => result,
    }
}
