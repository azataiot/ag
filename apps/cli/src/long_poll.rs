// A long wait on the server: one look after another, each held open by the
// server for up to LONG_POLL seconds, until a look finds what the wait is
// for or the wait's own timeout runs out. A look that a proxy gave up on
// (502, 504), a server that is restarting (503) or a connection that
// dropped is waited out with a growing pause, so the wait ends only on its
// timeout or on an answer that waiting will not change.

use ag_core::remote::LONG_POLL;
use ag_core::{Error, Result};
use std::time::{Duration, Instant};

// The pause after a look that failed, at first and at most.
const RETRY_FIRST: Duration = Duration::from_secs(2);
const RETRY_MOST: Duration = Duration::from_secs(30);

// `look` gets the seconds the server may hold this look open and answers
// Some once it found what the wait is for. The answer is None when the
// timeout ran out with the server answering; when it ran out on a failed
// look, that failure.
pub(crate) fn wait_for<T>(
    timeout: Duration,
    look: impl FnMut(u64) -> Result<Option<T>>,
) -> Result<Option<T>> {
    wait_until(Instant::now() + timeout, look)
}

// wait_for with a deadline that several steps of one wait share.
pub(crate) fn wait_until<T>(
    until: Instant,
    look: impl FnMut(u64) -> Result<Option<T>>,
) -> Result<Option<T>> {
    wait_with(until, look, std::thread::sleep, |e| {
        eprintln!("ag: {e}; the wait goes on and tries again")
    })
}

fn wait_with<T>(
    until: Instant,
    mut look: impl FnMut(u64) -> Result<Option<T>>,
    mut sleep: impl FnMut(Duration),
    mut tell: impl FnMut(&Error),
) -> Result<Option<T>> {
    let mut retry = RETRY_FIRST;
    // Whether the last look failed, so an outage is told once.
    let mut down = false;
    // The first look comes before the timeout is read, so a wait of 0 still
    // looks once.
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match look(left.as_secs().min(LONG_POLL)) {
            Ok(Some(found)) => return Ok(Some(found)),
            Ok(None) => {
                down = false;
                retry = RETRY_FIRST;
            }
            Err(e) if e.is_transient() => {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(e);
                }
                if !down {
                    tell(&e);
                    down = true;
                }
                sleep(retry.min(left));
                retry = (retry * 2).min(RETRY_MOST);
                continue;
            }
            Err(e) => return Err(e),
        }
        if Instant::now() >= until {
            return Ok(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bad_gateway() -> Error {
        // The error the client makes of a proxy's 502.
        Error::transient("the ag server at https://ag.example.org answered 502")
    }

    struct Run<T> {
        result: Result<Option<T>>,
        windows: Vec<u64>,
        sleeps: Vec<Duration>,
        told: usize,
    }

    fn run<T>(timeout: u64, mut answers: Vec<Result<Option<T>>>) -> Run<T> {
        answers.reverse();
        let mut windows = Vec::new();
        let mut sleeps = Vec::new();
        let mut told = 0;
        let result = wait_with(
            Instant::now() + Duration::from_secs(timeout),
            |window| {
                windows.push(window);
                answers.pop().unwrap_or(Ok(None))
            },
            |d| sleeps.push(d),
            |_| told += 1,
        );
        Run {
            result,
            windows,
            sleeps,
            told,
        }
    }

    #[test]
    fn a_wait_sits_out_a_proxy_that_gave_up_and_finds_the_answer() {
        let run = run(
            600,
            vec![Err(bad_gateway()), Err(bad_gateway()), Ok(Some(7))],
        );
        assert_eq!(run.result.unwrap(), Some(7));
        assert_eq!(run.windows, vec![LONG_POLL; 3]);
        assert_eq!(
            run.sleeps,
            vec![Duration::from_secs(2), Duration::from_secs(4)]
        );
        // One outage is told once.
        assert_eq!(run.told, 1);
    }

    #[test]
    fn the_pause_grows_to_a_most_and_starts_over_once_the_server_answers() {
        let mut answers: Vec<Result<Option<u8>>> = (0..6).map(|_| Err(bad_gateway())).collect();
        answers.push(Ok(None));
        answers.push(Err(bad_gateway()));
        answers.push(Ok(Some(1)));
        let run = run(3600, answers);
        assert_eq!(run.result.unwrap(), Some(1));
        let secs: Vec<u64> = run.sleeps.iter().map(Duration::as_secs).collect();
        assert_eq!(secs, vec![2, 4, 8, 16, 30, 30, 2]);
        // Two outages, each told once.
        assert_eq!(run.told, 2);
    }

    #[test]
    fn a_refusal_ends_the_wait_at_once() {
        let run = run::<u8>(600, vec![Err(Error::permission("no")), Ok(Some(1))]);
        assert_eq!(
            run.result.unwrap_err().kind(),
            ag_core::ErrorKind::Permission
        );
        assert_eq!(run.windows.len(), 1);
        assert!(run.sleeps.is_empty());
        // An error that is not the server's trouble, such as a broken answer,
        // is not waited out either.
        let run = run_broken();
        assert!(run.result.is_err());
        assert_eq!(run.windows.len(), 1);
    }

    fn run_broken() -> Run<u8> {
        run(600, vec![Err(Error::new("an answer ag cannot read"))])
    }

    #[test]
    fn a_wait_with_no_time_left_looks_once_and_says_what_failed() {
        let failed = run::<u8>(0, vec![Err(bad_gateway())]);
        assert!(failed.result.unwrap_err().is_transient());
        assert_eq!(failed.windows, vec![0]);
        assert!(failed.sleeps.is_empty());

        let nothing = run::<u8>(0, vec![Ok(None)]);
        assert_eq!(nothing.result.unwrap(), None);
        assert_eq!(nothing.windows, vec![0]);
    }

    #[test]
    fn a_look_asks_the_server_for_no_more_than_the_time_left() {
        let run = run(10, vec![Ok(Some(1))]);
        assert!(run.windows[0] <= 10, "{:?}", run.windows);
    }
}
