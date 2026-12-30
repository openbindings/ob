//! What the invocations of one MCP session have in common. An invocation with a connection of its
//! own has a [`Common`] of its own. Pure: no I/O, and no lock is held across a wait. A withdrawal
//! gets its place in the order of messages while this is locked.
use crate::{Revision, agree::Agreement};
use std::{
    collections::BTreeMap,
    future::poll_fn,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Poll, Waker},
};

/// How far the opening of the session has come.
#[derive(Default)]
enum Opening {
    #[default]
    Ahead,
    Underway,
    Settled(Agreement),
    /// The invocation that opened the session ended before anything was settled.
    GivenUp,
}

/// Who needs the subscription to one address.
#[derive(Default)]
struct Needed {
    /// Open invocations that subscribed or are about to.
    invocations: usize,
    /// A subscription without `emit` succeeded, so the session itself keeps it.
    kept: bool,
    /// Somebody who left subscribed, or may have. Whoever leaves last withdraws that.
    stands: bool,
}

/// How many cursors a session remembers, and how many bytes of them. Limits of this implementation.
const MOST_CURSORS: usize = 1024;
const MOST_CURSOR_BYTES: usize = 1024 * 1024;

/// The cursors that the session gave, with the time at which it gave each one last.
#[derive(Default)]
struct Cursors {
    by_text: BTreeMap<Arc<str>, u64>,
    by_age: BTreeMap<u64, Arc<str>>,
    bytes: usize,
    last: u64,
}
impl Cursors {
    /// The oldest are forgotten, and never the latest.
    fn add(&mut self, cursor: &str) {
        self.last += 1;
        let cursor: Arc<str> = cursor.into();
        self.bytes = self.bytes.saturating_add(cursor.len());
        if let Some(before) = self.by_text.insert(cursor.clone(), self.last) {
            self.by_age.remove(&before);
            self.bytes = self.bytes.saturating_sub(cursor.len());
        }
        self.by_age.insert(self.last, cursor);
        while self.by_age.len() > 1
            && (self.by_age.len() > MOST_CURSORS || self.bytes > MOST_CURSOR_BYTES)
        {
            if let Some((_, oldest)) = self.by_age.pop_first() {
                self.by_text.remove(&oldest);
                self.bytes = self.bytes.saturating_sub(oldest.len());
            }
        }
    }
}

#[derive(Default)]
struct State {
    last_id: u64,
    opening: Opening,
    /// The permitted revisions of the invocation that opened the session, in its order.
    order: Vec<Revision>,
    waiting: Vec<Waker>,
    subscriptions: BTreeMap<String, Needed>,
    cursors: Cursors,
}

/// The state of one session: its request ids, what was settled when it opened, the cursors that it
/// gave, and its subscriptions. A host creates one for each session that it shares, and **a new one
/// with every new session or program,** or a cursor from before counts as one of this session.
#[derive(Default)]
pub struct Common(Mutex<State>);

/// What an invocation finds when it wants to use the session.
pub(crate) enum Found {
    Settled(Agreement),
    GivenUp,
    /// Nobody has opened the session, so this invocation does.
    Ours(Turn),
}

impl Common {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the session can no longer be opened, because `initialize` is sent only once. The
    /// host then begins another session for the next invocation.
    pub fn given_up(&self) -> bool {
        matches!(self.state().opening, Opening::GivenUp)
    }

    /// Whether an invocation with this order would have settled what the session has.
    pub(crate) fn has_order(&self, order: &[Revision]) -> bool {
        self.state().order == order
    }

    /// A request id that this session has never used.
    pub(crate) fn reserve(&self) -> u64 {
        let mut state = self.state();
        state.last_id += 1;
        state.last_id
    }

    /// A page of this session named the next one so.
    pub(crate) fn gives(&self, cursor: &str) {
        self.state().cursors.add(cursor);
    }

    /// Whether this session gave the cursor, as far as it remembers.
    pub(crate) fn gave(&self, cursor: &str) -> bool {
        self.state().cursors.by_text.contains_key(cursor)
    }

    /// Wait while another invocation opens the session.
    pub(crate) async fn opening(common: &Arc<Self>) -> Found {
        poll_fn(|cx| {
            let mut state = common.state();
            let found = match &state.opening {
                Opening::Settled(agreement) => Some(Found::Settled(agreement.clone())),
                Opening::GivenUp => Some(Found::GivenUp),
                Opening::Ahead => Some(Found::Ours(Turn(common.clone()))),
                Opening::Underway => None,
            };
            match found {
                None => {
                    state.waiting.push(cx.waker().clone());
                    Poll::Pending
                }
                Some(found) => {
                    if matches!(found, Found::Ours(_)) {
                        state.opening = Opening::Underway;
                    }
                    Poll::Ready(found)
                }
            }
        })
        .await
    }

    /// An invocation is about to subscribe.
    pub(crate) fn enter(&self, address: &str) {
        self.state().subscriptions.entry(address.to_owned()).or_default().invocations += 1;
    }

    /// An invocation needs the subscription no longer. `stands` says whether its own request may
    /// have made one. Whether it has to be withdrawn now, because nothing else needs it. Then
    /// `place` is called before anyone else can enter.
    pub(crate) fn leave(&self, address: &str, stands: bool, place: impl FnOnce()) -> bool {
        let mut state = self.state();
        let needed = state.subscriptions.entry(address.to_owned()).or_default();
        needed.invocations = needed.invocations.saturating_sub(1);
        needed.stands |= stands;
        let withdraws = needed.invocations == 0 && !needed.kept && needed.stands;
        if withdraws {
            needed.stands = false;
            place();
        }
        withdraws
    }

    /// Whether no open invocation needs the subscription. Then `place` is called before anyone can
    /// enter.
    pub(crate) fn unneeded(&self, address: &str, place: impl FnOnce()) -> bool {
        let state = self.state();
        let needed = state.subscriptions.get(address);
        let free = needed.is_none_or(|needed| needed.invocations == 0);
        if free {
            place();
        }
        free
    }

    /// The session itself keeps the subscription, whoever leaves.
    pub(crate) fn keep(&self, address: &str) {
        self.state().subscriptions.entry(address.to_owned()).or_default().kept = true;
    }

    /// A bound request withdrew the subscription.
    pub(crate) fn withdrawn(&self, address: &str) {
        if let Some(needed) = self.state().subscriptions.get_mut(address) {
            needed.kept = false;
            needed.stands = false;
        }
    }
}

/// The duty to open the session. Dropping it without success gives the session up.
pub(crate) struct Turn(Arc<Common>);
impl Turn {
    pub(crate) fn settled(self, agreement: Agreement, order: &[Revision]) {
        let mut state = self.0.state();
        state.opening = Opening::Settled(agreement);
        state.order = order.to_vec();
    }
}
impl Drop for Turn {
    fn drop(&mut self) {
        let waiting = {
            let mut state = self.0.state();
            if matches!(state.opening, Opening::Underway) {
                state.opening = Opening::GivenUp;
            }
            std::mem::take(&mut state.waiting)
        };
        waiting.into_iter().for_each(Waker::wake);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The oldest goes first, and one that was given again counts as new.
    #[test]
    fn a_session_forgets_the_oldest_cursor() {
        let common = Common::default();
        assert!(!common.gave(""));
        common.gives("");
        common.gives("first");
        (2..MOST_CURSORS).for_each(|number| common.gives(&number.to_string()));
        assert!(common.gave("") && common.gave("first"));
        common.gives("");
        common.gives("one more");
        assert!(common.gave("") && common.gave("one more") && common.gave("2"));
        assert!(!common.gave("first"));
        // One that is larger than all the room is still the latest.
        common.gives(&"x".repeat(MOST_CURSOR_BYTES + 1));
        assert!(!common.gave("one more"));
        assert!(common.gave(&"x".repeat(MOST_CURSOR_BYTES + 1)));
        common.gives("next");
        assert!(common.gave("next"));
        assert_eq!(common.state().cursors.bytes, 4);
    }
}
