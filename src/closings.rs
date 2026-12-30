//! What a call or a pull still has to close once it is over, such as a program that ob
//! talked to. Whoever opens it says so here, and ob waits for that. It waits for nothing
//! else: a name lookup that nobody can stop holds nobody up.
use crate::{json::quoted, text};
use std::{cell::RefCell, future::poll_fn, pin::Pin, rc::Rc, task::Poll, time::Duration};

/// How long ob waits for all of them together: three seconds. A program that ob talked to
/// has two of them at most, one to end by itself and one after ob asked it to. The third
/// is for the system. An ob that is itself a program of another run has less, since it is
/// killed soon after it was asked to end: its own programs have half of that time, this
/// is three quarters, and the rest is for what ob says and for its status.
fn together() -> Duration {
    // A test in which more has to happen meanwhile than a slow computer does in that time.
    #[cfg(test)]
    if let Ok(seconds) = std::env::var(TEST_SECONDS) {
        return Duration::from_secs(seconds.parse().unwrap());
    }
    ob_tool::talk::longest_end() * 3 / 2
}

#[cfg(test)]
pub(crate) const TEST_SECONDS: &str = "OB_TEST_CLOSINGS_SECONDS";

/// Said where ob did not wait any longer, and of any failed call, since ob also stops a
/// program that wrote too much.
pub(crate) const OUTLIVED: &str =
    "ob gave up before everything that it tried to stop had ended, so some of it may still run";

struct Closing {
    name: String,
    gone: Pin<Box<dyn Future<Output = bool>>>,
    /// Kills it at once. Only a program has this, since it would go on without ob.
    kill: Option<Box<dyn FnOnce()>>,
}

/// Those of one call or pull.
#[derive(Clone, Default)]
pub(crate) struct Closings(Rc<RefCell<Vec<Closing>>>);

tokio::task_local! {
    static HERE: Closings;
}

/// Lets the call or the pull that this is part of wait at its end for `gone`, which
/// says whether nothing is left. A person knows it by `name`. Outside both, nobody
/// waits.
pub(crate) fn wait_for(name: &str, gone: impl Future<Output = bool> + 'static) {
    open(name, gone, None);
}
/// The same for a program. `kill` is for a person who does not want to wait for its end,
/// and `gone` comes soon after it.
pub(crate) fn wait_for_program(
    name: &str,
    gone: impl Future<Output = bool> + 'static,
    kill: impl FnOnce() + 'static,
) {
    open(name, gone, Some(Box::new(kill)));
}
fn open(name: &str, gone: impl Future<Output = bool> + 'static, kill: Option<Box<dyn FnOnce()>>) {
    let closing = Closing {
        name: name.into(),
        gone: Box::pin(gone),
        kill,
    };
    let _ = HERE.try_with(|here| here.0.borrow_mut().push(closing));
}

impl Closings {
    /// Does the work of a call or a pull, which can open something.
    pub(crate) async fn during<T>(&self, work: impl Future<Output = T>) -> T {
        HERE.scope(self.clone(), work).await
    }

    /// Waits until everything is closed, once the work is over or was dropped. `hurry`
    /// ends that early, but for programs: those are killed, and ob waits until they are
    /// gone. Gives what may still be there, each as a person is told of it.
    pub(crate) async fn end(&self, hurry: impl Future) -> Vec<String> {
        let mut open = self.0.take();
        if open.is_empty() {
            return vec![];
        }
        let mut left = Vec::new();
        let all = async {
            tokio::select! { biased;
                () = closed(&mut open, &mut left) => return,
                _ = hurry => {}
            }
            let (programs, others): (Vec<_>, _) =
                (open.drain(..)).partition(|closing| closing.kill.is_some());
            left.extend(others.into_iter().map(|closing: Closing| closing.name));
            open = programs;
            for kill in open.iter_mut().filter_map(|closing| closing.kill.take()) {
                kill();
            }
            closed(&mut open, &mut left).await;
        };
        // All of it has one limit.
        let _ = tokio::time::timeout(together(), all).await;
        left.extend(open.into_iter().map(|closing| closing.name));
        left.sort();
        left.dedup();
        let shown = |name: String| text::visible(&quoted(&name)).into_owned();
        left.into_iter().map(shown).collect()
    }
}

/// Waits until none is `open`, and notes those that may still be there.
async fn closed(open: &mut Vec<Closing>, left: &mut Vec<String>) {
    poll_fn(|cx| {
        open.retain_mut(|closing| match closing.gone.as_mut().poll(cx) {
            Poll::Pending => true,
            Poll::Ready(gone) => {
                if !gone {
                    left.push(closing.name.clone());
                }
                false
            }
        });
        if open.is_empty() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::{pending, ready},
        ops::Range,
        process::Command,
    };
    use tokio::time::{Instant, sleep};

    /// Tokio's clock counts in milliseconds, and stands still while anything runs.
    fn about(time: Duration) -> Range<Duration> {
        time..time + Duration::from_millis(5)
    }

    /// All of them have the same time, and each has only as much as it needs.
    #[tokio::test(start_paused = true)]
    async fn what_is_closed_is_waited_for_together() {
        let closings = Closings::default();
        let part = Duration::from_secs(1);
        let work = async {
            for name in ["slow", "as slow"] {
                wait_for(name, async move {
                    sleep(part).await;
                    true
                });
            }
            wait_for("stays", ready(false));
            1
        };
        assert_eq!(closings.during(work).await, 1);
        let begun = Instant::now();
        assert_eq!(closings.end(pending::<()>()).await, ["\"stays\""]);
        assert!(about(part).contains(&begun.elapsed()));
        // Nothing is waited for twice.
        assert!(closings.end(pending::<()>()).await.is_empty());
    }

    /// Somebody in a hurry waits for no session, and for a program only until it is killed.
    #[tokio::test(start_paused = true)]
    async fn a_hurry_kills_programs_and_waits_for_nothing_else() {
        let (soon, dies) = (Duration::from_millis(300), Duration::from_millis(20));
        let closings = Closings::default();
        let work = async {
            wait_for("session", pending());
            for (name, gone) in [("ends", true), ("stays", false)] {
                let (kill, killed) = tokio::sync::oneshot::channel();
                let gone = async move {
                    killed.await.unwrap();
                    sleep(dies).await;
                    gone
                };
                wait_for_program(name, gone, move || kill.send(()).unwrap());
            }
        };
        closings.during(work).await;
        let begun = Instant::now();
        let left = closings.end(sleep(soon)).await;
        assert_eq!(left, ["\"session\"", "\"stays\""]);
        assert!(about(soon + dies).contains(&begun.elapsed()));
    }

    /// An ob that is a program of another run is killed one second after it was asked to
    /// end. It has to be done before that.
    #[tokio::test(start_paused = true)]
    async fn an_ob_inside_a_run_waits_less_than_it_lives() {
        let closings = Closings::default();
        let work = async { wait_for("stays", pending()) };
        closings.during(work).await;
        let begun = Instant::now();
        assert_eq!(closings.end(pending::<()>()).await, ["\"stays\""]);
        let waited = begun.elapsed();
        if std::env::var(ob_tool::DEPTH).as_deref() == Ok("1") {
            assert!(
                about(Duration::from_millis(750)).contains(&waited),
                "{waited:?}"
            );
            return;
        }
        assert!(
            about(Duration::from_secs(3)).contains(&waited),
            "{waited:?}"
        );
        let test = "closings::tests::an_ob_inside_a_run_waits_less_than_it_lives";
        let inside = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--quiet"])
            .env(ob_tool::DEPTH, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&inside.stdout);
        assert!(
            inside.status.success() && said.contains("1 passed"),
            "{inside:?}"
        );
    }
}
