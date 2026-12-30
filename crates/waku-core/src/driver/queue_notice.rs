//! Tells a working agent that the user queued something.
//!
//! A queued follow-up otherwise stays invisible until the turn ends, even when
//! it corrects or cancels the work in progress. The notice rides on the next
//! tool result, once per message, and changes nothing about delivery: the
//! message still arrives as a prompt of its own.

use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::model::QueuedMessage;

const MAX_LISTED: usize = 5;
const EXCERPT_CHARS: usize = 600;
/// A message leaves the queue just before it is delivered, so only one that
/// has been gone for a moment was really withdrawn.
const WITHDRAWN_AFTER: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct QueueNotice {
    queued: Vec<QueuedMessage>,
    announced: Vec<Announced>,
}

struct Announced {
    id: Uuid,
    content: String,
    excerpt: String,
    gone_since: Option<Instant>,
}

impl QueueNotice {
    /// Replaces the queue with its current contents, oldest first.
    pub(super) fn set(&mut self, queued: Vec<QueuedMessage>, now: Instant) {
        for announced in &mut self.announced {
            // A message that could not be steered comes back under a new id.
            let waiting = queued
                .iter()
                .find(|message| message.id == announced.id || message.content == announced.content);
            match waiting {
                Some(message) => {
                    announced.id = message.id;
                    announced.gone_since = None;
                }
                None => {
                    announced.gone_since.get_or_insert(now);
                }
            }
        }
        self.queued = queued;
    }

    /// `text` reached the agent, possibly with a note of Waku's in front.
    pub(super) fn delivered(&mut self, text: &str) {
        if let Some(index) = self
            .announced
            .iter()
            .position(|announced| text.ends_with(&announced.content))
        {
            self.announced.remove(index);
        }
    }

    /// What the agent has not been told yet, if anything.
    pub(super) fn take(&mut self, now: Instant, unix_now: u64) -> Option<String> {
        let mut withdrawn = Vec::new();
        self.announced.retain(|announced| {
            let gone = announced
                .gone_since
                .is_some_and(|since| now.duration_since(since) >= WITHDRAWN_AFTER);
            // A command may be delivered in expanded form, which looks the
            // same as a withdrawal from here.
            if gone && !announced.content.starts_with('/') {
                withdrawn.push(format!("- \"{}\"", announced.excerpt));
            }
            !gone
        });

        let mut listed = Vec::new();
        let mut unlisted = 0;
        for message in &self.queued {
            if self
                .announced
                .iter()
                .any(|announced| announced.id == message.id)
            {
                continue;
            }
            let excerpt = excerpt(message.visible_content());
            if listed.len() < MAX_LISTED {
                listed.push(format!(
                    "- Queued {} ago: \"{excerpt}\"",
                    age(unix_now.saturating_sub(message.created_at))
                ));
            } else {
                unlisted += 1;
            }
            self.announced.push(Announced {
                id: message.id,
                content: message.content.clone(),
                excerpt,
                gone_since: None,
            });
        }
        if listed.is_empty() && withdrawn.is_empty() {
            return None;
        }

        let mut notice = String::from(
            "<queued-messages-notice>\nAdded by Waku, not written by the user, and not part of the tool's output.\n",
        );
        if !listed.is_empty() {
            notice.push_str("The user queued this while you were working:\n");
            notice.push_str(&listed.join("\n"));
            if unlisted > 0 {
                notice.push_str(&format!("\n- and {unlisted} more"));
            }
            notice.push_str(
                "\nEach one still reaches you as a message of its own, once your turn is over and no background task \
                 of yours is running. By default, carry on and leave it for then: do not start on it or answer it \
                 now. There are two exceptions. If it changes, corrects or cancels what you are doing, follow it from \
                 here on. And before you start a long wait or background job, which would hold it up, do it first if \
                 it is quick. When a message you already dealt with arrives, just say so.\n",
            );
        }
        if !withdrawn.is_empty() {
            notice.push_str(
                "The user took back or is rewriting this queued message, so it no longer applies:\n",
            );
            notice.push_str(&withdrawn.join("\n"));
            notice.push('\n');
        }
        notice.push_str("</queued-messages-notice>");
        Some(notice)
    }
}

fn excerpt(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(EXCERPT_CHARS) {
        Some((end, _)) => format!("{}… (cut here)", &text[..end]),
        None => text.to_owned(),
    }
}

fn age(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3_599 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3_600, seconds % 3_600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn message(content: &str, waited: u64) -> QueuedMessage {
        let mut message = QueuedMessage::new(content);
        message.created_at = NOW - waited;
        message
    }

    #[test]
    fn each_message_is_announced_once() {
        let start = Instant::now();
        let mut notice = QueueNotice::default();
        assert_eq!(notice.take(start, NOW), None);

        let first = message("use tabs instead", 125);
        notice.set(vec![first.clone()], start);
        let text = notice.take(start, NOW).unwrap();
        assert!(text.contains("- Queued 2m 5s ago: \"use tabs instead\""));
        assert_eq!(notice.take(start, NOW), None);

        notice.set(vec![first, message("and add a test", 1)], start);
        let text = notice.take(start, NOW).unwrap();
        assert!(text.contains("and add a test") && !text.contains("use tabs"));
    }

    #[test]
    fn a_delivered_message_is_not_reported_as_withdrawn() {
        let start = Instant::now();
        let later = start + WITHDRAWN_AFTER;
        let mut notice = QueueNotice::default();
        notice.set(vec![message("one", 1), message("two", 1)], start);
        notice.take(start, NOW);

        notice.set(Vec::new(), start);
        notice.delivered("<queued-message-note>…</queued-message-note>\n\none");
        assert_eq!(notice.take(start, NOW), None, "too early to tell");
        let text = notice.take(later, NOW).unwrap();
        assert!(text.contains("took back") && text.contains("\"two\""));
        assert!(!text.contains("\"one\"") && !text.contains("still reaches you"));
        assert_eq!(notice.take(later, NOW), None);
    }

    #[test]
    fn a_requeued_message_is_the_same_message() {
        let start = Instant::now();
        let mut notice = QueueNotice::default();
        notice.set(vec![message("one", 1)], start);
        notice.take(start, NOW);
        notice.set(Vec::new(), start);
        notice.set(vec![message("one", 0)], start);
        assert_eq!(notice.take(start + WITHDRAWN_AFTER, NOW), None);
    }

    #[test]
    fn long_queues_and_messages_are_cut() {
        let start = Instant::now();
        let mut notice = QueueNotice::default();
        let long = "é".repeat(EXCERPT_CHARS + 1);
        let mut queued = vec![message(&long, 1)];
        queued.extend((0..6).map(|index| message(&format!("m{index}"), 1)));
        notice.set(queued, start);
        let text = notice.take(start, NOW).unwrap();
        assert!(text.contains("é… (cut here)"));
        assert!(text.contains("- and 2 more"));
        assert_eq!(notice.take(start, NOW), None);
    }

    #[test]
    fn removing_a_message_before_it_was_announced_says_nothing() {
        let start = Instant::now();
        let mut notice = QueueNotice::default();
        notice.set(vec![message("one", 1)], start);
        notice.set(Vec::new(), start);
        assert_eq!(notice.take(start + WITHDRAWN_AFTER, NOW), None);
    }
}
