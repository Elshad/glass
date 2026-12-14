//! "Ask before connecting": a connection waits until the person at the computer allows
//! it, from a prompt on screen, `glass allow`/`glass deny` (say, over SSH), or test hooks.
//! Nobody answering in time means no.

use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::oneshot;

pub const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Serialize)]
pub struct Request {
    pub id: u64,
    /// "Safari on iPad · remote guest from 203.0.113.9"
    pub who: String,
    /// Unix seconds.
    pub since: u64,
}

struct Pending {
    request: Request,
    answer: oneshot::Sender<Answer>,
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Answer {
    Allowed,
    /// Let in to watch only: no input, clipboard or files.
    ViewOnly,
    /// Someone said no.
    Denied,
    /// Nobody answered in time.
    Unanswered,
}

/// Waits for an answer about `who`.
pub async fn ask(who: String) -> Answer {
    let id = crate::viewers::next_id();
    let (tx, rx) = oneshot::channel();
    PENDING.lock().unwrap().push(Pending {
        request: Request {
            id,
            who: who.clone(),
            since: crate::access::now(),
        },
        answer: tx,
    });
    tracing::info!("asking whether to let in: {who}");
    crate::push::connect_request(id, &who);
    // The on-screen prompt answers through the same queue as the CLI.
    let body = format!("{who}\nwants to see and control this computer.");
    tokio::spawn(async move {
        if let Some(choice) = crate::notify::choose("Glass", &body, ["Allow", "View only", "Deny"], TIMEOUT).await {
            answer(id, [Answer::Allowed, Answer::ViewOnly, Answer::Denied][choice]);
        }
    });
    let answer = match tokio::time::timeout(TIMEOUT, rx).await {
        Ok(Ok(answer)) => answer,
        _ => Answer::Unanswered,
    };
    PENDING.lock().unwrap().retain(|p| p.request.id != id);
    tracing::info!("{who}: {answer:?}");
    answer
}

/// Answers a waiting request; false if there's no such request (any more).
pub fn decide(id: u64, allow: bool) -> bool {
    answer(id, if allow { Answer::Allowed } else { Answer::Denied })
}

/// `decide`, with view-only as a third answer.
pub fn decide_as(id: u64, allow: bool, view_only: bool) -> bool {
    answer(id, match (allow, view_only) {
        (false, _) => Answer::Denied,
        (true, true) => Answer::ViewOnly,
        (true, false) => Answer::Allowed,
    })
}

fn answer(id: u64, answer: Answer) -> bool {
    let mut pending = PENDING.lock().unwrap();
    match pending.iter().position(|p| p.request.id == id) {
        Some(i) => {
            let p = pending.remove(i);
            p.answer.send(answer).is_ok()
        }
        None => false,
    }
}

impl Answer {
    /// Let in at all (to control, or to watch).
    pub fn lets_in(self) -> bool {
        matches!(self, Answer::Allowed | Answer::ViewOnly)
    }
}

pub fn pending() -> Vec<Request> {
    PENDING
        .lock()
        .unwrap()
        .iter()
        .map(|p| p.request.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_answer_lets_the_connection_through() {
        let waiting = tokio::spawn(ask("Safari on iPad".into()));
        let id = loop {
            if let Some(r) = pending().into_iter().find(|r| r.who == "Safari on iPad") {
                break r.id;
            }
            tokio::task::yield_now().await;
        };
        assert!(decide(id, true));
        assert_eq!(waiting.await.unwrap(), Answer::Allowed);
        assert!(!decide(id, true), "answered once");

        let waiting = tokio::spawn(ask("Chrome on Windows".into()));
        let id = loop {
            if let Some(r) = pending().into_iter().find(|r| r.who == "Chrome on Windows") {
                break r.id;
            }
            tokio::task::yield_now().await;
        };
        assert!(decide(id, false));
        assert_eq!(waiting.await.unwrap(), Answer::Denied);

        let waiting = tokio::spawn(ask("Firefox on Linux".into()));
        let id = loop {
            if let Some(r) = pending().into_iter().find(|r| r.who == "Firefox on Linux") {
                break r.id;
            }
            tokio::task::yield_now().await;
        };
        assert!(decide_as(id, true, true));
        assert_eq!(waiting.await.unwrap(), Answer::ViewOnly);
    }
}
