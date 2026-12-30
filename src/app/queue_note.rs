//! Tells the agent how old a queued message is.
//!
//! A follow-up can wait in the queue while the agent keeps working, so by the
//! time it is delivered its request may be settled or outdated. The note goes
//! to the provider only; the transcript keeps the message as typed.

use chrono::{DateTime, Local, TimeZone};

use super::*;

/// Below this the message was only held for bookkeeping between turns.
const MIN_WAIT_SECONDS: u64 = 2;
const EXCERPT_CHARS: usize = 160;

/// `provider_prompt` with a note about when `submission` was queued, or
/// unchanged when it never waited. A slash command must stay at the start of
/// its message to be recognized, so commands carry no note.
pub(super) fn with_queue_note(
    provider_prompt: String,
    submission: &ComposerSubmission,
    session: Option<&AgentSession>,
    now: u64,
) -> String {
    let Some(queued_at) = submission.queued_at else {
        return provider_prompt;
    };
    let waited = now.saturating_sub(queued_at);
    if waited < MIN_WAIT_SECONDS || submission.prompt.trim_start().starts_with('/') {
        return provider_prompt;
    }

    let seen = session
        .and_then(|session| last_reply_before(session, queued_at))
        .map(|reply| format!("Your latest message at that moment began: \"{reply}\"\n"))
        .unwrap_or_default();
    format!(
        "<queued-message-note>\n\
         Added by Waku, not written by the user. The user queued the message below at {} while you were busy, \
         and it reached you at {} ({} later).\n\
         {seen}\
         They wrote it without knowing what you did after that. Check whether your work since then already \
         settles it, or changes what it needs.\n\
         </queued-message-note>\n\n\
         {provider_prompt}",
        clock_time(queued_at, now),
        clock_time(now, now),
        wait_label(waited),
    )
}

/// Whether the text a provider acknowledged is this submission, with or
/// without the note in front.
pub(super) fn delivered_as(submission: &ComposerSubmission, message: &str) -> bool {
    submission.prompt == message
        || (submission.queued_at.is_some() && message.ends_with(&submission.prompt))
}

/// The start of the last thing the agent said up to `queued_at`, on one line.
fn last_reply_before(session: &AgentSession, queued_at: u64) -> Option<String> {
    let reply = session.messages.iter().rev().find(|message| {
        message.role == MessageRole::Assistant
            && message.created_at <= queued_at
            && !message.visible_content().trim().is_empty()
    })?;
    let mut line = String::new();
    for word in reply.visible_content().split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        if let Some((end, _)) = line.char_indices().nth(EXCERPT_CHARS) {
            line.truncate(end);
            line.push('…');
            break;
        }
    }
    Some(line)
}

/// Local time, with the date only when it is not today's.
fn clock_time(at: u64, now: u64) -> String {
    let local = |seconds: u64| -> Option<DateTime<Local>> {
        Local
            .timestamp_opt(i64::try_from(seconds).ok()?, 0)
            .single()
    };
    let (Some(at), Some(now)) = (local(at), local(now)) else {
        return "an unknown time".to_owned();
    };
    let format = if at.date_naive() == now.date_naive() {
        "%H:%M:%S"
    } else {
        "%Y-%m-%d %H:%M:%S"
    };
    at.format(format).to_string()
}

fn wait_label(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn queued(prompt: &str, waited: u64) -> ComposerSubmission {
        ComposerSubmission {
            queued_at: Some(NOW - waited),
            ..ComposerSubmission::plain(prompt.to_owned())
        }
    }

    fn note(submission: &ComposerSubmission, session: Option<&AgentSession>) -> String {
        with_queue_note(submission.prompt.clone(), submission, session, NOW)
    }

    #[test]
    fn only_messages_that_waited_get_a_note() {
        assert_eq!(note(&ComposerSubmission::plain("hi".into()), None), "hi");
        assert_eq!(note(&queued("hi", 1), None), "hi");
        assert_eq!(note(&queued("/compact", 300), None), "/compact");

        let text = note(&queued("hi", 222), None);
        assert!(text.contains("(3m 42s later)"), "{text}");
        assert!(text.ends_with("</queued-message-note>\n\nhi"), "{text}");
    }

    #[test]
    fn the_note_quotes_the_last_reply_from_before_the_message() {
        let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Claude);
        for (content, created_at) in [
            ("first", NOW - 300),
            ("seen\n\nreply", NOW - 200),
            ("written later", NOW - 50),
        ] {
            let mut message = Message::new(MessageRole::Assistant, content);
            message.created_at = created_at;
            session.messages.push(message);
        }

        let text = note(&queued("hi", 100), Some(&session));
        assert!(text.contains("began: \"seen reply\""), "{text}");
        assert!(!text.contains("written later"), "{text}");
        assert!(!note(&queued("hi", 400), Some(&session)).contains("began:"));
    }

    #[test]
    fn long_replies_are_clipped() {
        let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Claude);
        let mut message = Message::new(MessageRole::Assistant, "界".repeat(500));
        message.created_at = NOW - 200;
        session.messages.push(message);
        let reply = last_reply_before(&session, NOW - 100).unwrap();
        assert_eq!(reply.chars().count(), EXCERPT_CHARS + 1);
    }

    #[test]
    fn an_annotated_steer_is_still_recognized() {
        let submission = queued("also do this", 90);
        assert!(delivered_as(&submission, &note(&submission, None)));
        assert!(delivered_as(&submission, "also do this"));
        assert!(!delivered_as(&submission, "something else"));
        let typed = ComposerSubmission::plain("this".into());
        assert!(!delivered_as(&typed, "also do this"));
    }

    #[test]
    fn requeueing_keeps_the_original_time() {
        let message = queued("hi", 500).into_queued_message();
        assert_eq!(message.created_at, NOW - 500);
        let submission = ComposerSubmission::from_queued_message(message);
        assert_eq!(submission.queued_at, Some(NOW - 500));
    }
}
