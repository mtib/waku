//! Lets the agent know about, read and take the messages the user queued.
//!
//! The app owns the queue; this is the daemon's copy, refreshed with every
//! save. It feeds two things the driver offers Claude over the stream it
//! already has: a note on the next tool result when something new is queued,
//! and the in-process MCP tools `queue_peek` and `queue_take`.
//!
//! Taking is decided by the app, which either still has the message and steers
//! it into the turn, or answers that it is gone. The agent and the user can
//! therefore never both get hold of the same message.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::model::QueuedMessage;

pub(super) const SERVER_NAME: &str = "waku";
pub(super) const TOOL_PREFIX: &str = "mcp__waku__";
pub(super) const HOOK_ID: &str = "waku-queue";
/// Marks answers to [`QueueAnswer::Take`] among the permission answers.
pub(super) const TAKE_PREFIX: &str = "queue-take-";
/// How long the app gets to answer before the agent is told to move on.
pub(super) const TAKE_TIMEOUT: Duration = Duration::from_secs(8);

const EXCERPT_CHARS: usize = 600;
const MAX_LISTED: usize = 6;
/// A message leaves the queue just before it is delivered; only one that stays
/// away this long was withdrawn.
const WITHDRAWN_AFTER: Duration = Duration::from_secs(3);

const INSTRUCTIONS: &str = "The user can queue messages while you work. They are delivered one by one, in order, \
once your turn has ended and no background task of yours is still running. Waku notes new ones on a tool result. \
Before you start something long or passive (a background task you will wait for, a long build, a sleep), check \
queue_peek and take what is quick to do first, or what would change or cancel that work. Leave the rest: a queued \
message is meant for later, not as an interruption. Messages often build on each other, so read all of them before \
you take one out of order, and tell the user when you do.";

struct Announced {
    id: Uuid,
    content: String,
    excerpt: String,
    gone_since: Option<Instant>,
}

struct PendingTake {
    /// The control request that carries the tool call.
    control_id: String,
    rpc_id: Value,
    message_id: Uuid,
}

#[derive(Default)]
pub(super) struct MessageQueue {
    queued: Vec<QueuedMessage>,
    announced: Vec<Announced>,
    /// Delivered, but possibly still in a save that was already under way.
    delivered: HashSet<Uuid>,
    takes: HashMap<String, PendingTake>,
}

/// What to do with a message from the agent's MCP client.
pub(super) enum QueueAnswer {
    Reply(Value),
    /// Ask the app; [`MessageQueue::finish_take`] has the reply later.
    Take {
        request_id: String,
        message_id: Uuid,
    },
}

impl MessageQueue {
    pub(super) fn set(&mut self, queued: Vec<QueuedMessage>, now: Instant) {
        self.delivered
            .retain(|id| queued.iter().any(|message| message.id == *id));
        self.queued = queued;
        self.queued
            .retain(|message| !self.delivered.contains(&message.id));
        for announced in &mut self.announced {
            let present = self
                .queued
                .iter()
                .find(|message| message.id == announced.id)
                // A steer that failed queues the same text again.
                .or_else(|| {
                    self.queued
                        .iter()
                        .find(|message| message.content == announced.content)
                });
            match present {
                Some(message) => {
                    announced.id = message.id;
                    announced.gone_since = None;
                }
                None => {
                    announced.gone_since.get_or_insert(now);
                }
            }
        }
    }

    /// `text` reached the agent, possibly with a note in front.
    pub(super) fn delivered(&mut self, text: &str) {
        if let Some(index) = self
            .queued
            .iter()
            .position(|message| text.ends_with(&message.content))
        {
            self.delivered.insert(self.queued.remove(index).id);
        }
        if let Some(index) = self
            .announced
            .iter()
            .position(|announced| text.ends_with(&announced.content))
        {
            self.announced.remove(index);
        }
    }

    /// The note for the next tool result: messages the agent has not heard of,
    /// and ones it has that the user took back. `starts_wait` is set when the
    /// tool just started background work. The agent may stop right after it,
    /// so everything still queued is listed again.
    pub(super) fn notice(
        &mut self,
        now: Instant,
        unix_now: u64,
        starts_wait: bool,
    ) -> Option<String> {
        let mut withdrawn = Vec::new();
        self.announced.retain(|announced| {
            let gone = announced
                .gone_since
                .is_some_and(|since| now.duration_since(since) >= WITHDRAWN_AFTER);
            // A command may be delivered in expanded form, which looks the
            // same as a withdrawal from here.
            if gone && !announced.content.starts_with('/') {
                withdrawn.push(announced.excerpt.clone());
            }
            !gone
        });
        let listed: Vec<&QueuedMessage> = self
            .queued
            .iter()
            .filter(|message| {
                starts_wait
                    || !self
                        .announced
                        .iter()
                        .any(|announced| announced.id == message.id)
            })
            .collect();
        if listed.is_empty() && withdrawn.is_empty() {
            return None;
        }

        let mut note = String::from(
            "<queued-messages-note>\nAdded by Waku, not written by the user, except for the quoted text.\n",
        );
        if !listed.is_empty() {
            note.push_str(&match listed.len() {
                1 => "The user has a message queued for you:\n".to_owned(),
                count => format!("The user has {count} messages queued for you:\n"),
            });
            for message in listed.iter().take(MAX_LISTED) {
                note.push_str(&format!(
                    "- {} ({} ago): \"{}\"\n",
                    short_id(message.id),
                    wait_label(unix_now.saturating_sub(message.created_at)),
                    excerpt(message.visible_content()),
                ));
            }
            if listed.len() > MAX_LISTED {
                note.push_str(&format!("and {} more\n", listed.len() - MAX_LISTED));
            }
            note.push_str(if starts_wait {
                "You just started background work, and these are held back until it has finished. Before you end your \
                 turn, call queue_take with the id of each one that is quick to do meanwhile, or that affects this \
                 work. Leave only what has to wait.\n"
            } else {
                "They arrive on their own once your turn is over and no background task of yours is running, so \
                 normally finish what you are doing first. Call queue_take with an id to get one now in two cases: it \
                 corrects, changes or cancels your current work, or you are about to start a long wait or background \
                 task, which would hold it up, and it is quick to do first. queue_peek shows the full queue.\n"
            });
        }
        for message in withdrawn {
            note.push_str(&format!(
                "The user took back or is rewriting this queued message, so it no longer applies: \"{message}\"\n"
            ));
        }
        note.push_str("</queued-messages-note>");
        self.announce_all();
        Some(note)
    }

    fn announce_all(&mut self) {
        for message in &self.queued {
            if !self
                .announced
                .iter()
                .any(|announced| announced.id == message.id)
            {
                self.announced.push(Announced {
                    id: message.id,
                    content: message.content.clone(),
                    excerpt: excerpt(message.visible_content()),
                    gone_since: None,
                });
            }
        }
    }

    /// Answers one JSON-RPC message of the in-process MCP server.
    pub(super) fn answer(
        &mut self,
        control_id: &str,
        message: &Value,
        unix_now: u64,
    ) -> QueueAnswer {
        let rpc_id = message.get("id").cloned().unwrap_or(json!(0));
        let result = match message.get("method").and_then(Value::as_str) {
            Some("initialize") => json!({
                "protocolVersion": message
                    .pointer("/params/protocolVersion")
                    .cloned()
                    .unwrap_or(json!("2025-06-18")),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS,
            }),
            Some("tools/list") => tools(),
            Some("tools/call") => match message.pointer("/params/name").and_then(Value::as_str) {
                Some("queue_peek") => tool_text(self.peek(unix_now), false),
                Some("queue_take") => {
                    let id = message
                        .pointer("/params/arguments/id")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    match self.find(id) {
                        Some(message_id) => {
                            let request_id = format!("{TAKE_PREFIX}{}", Uuid::new_v4());
                            self.takes.insert(
                                request_id.clone(),
                                PendingTake {
                                    control_id: control_id.to_owned(),
                                    rpc_id,
                                    message_id,
                                },
                            );
                            return QueueAnswer::Take {
                                request_id,
                                message_id,
                            };
                        }
                        None => tool_text(
                            format!(
                                "No queued message has the id {id:?}. {}",
                                self.peek(unix_now)
                            ),
                            true,
                        ),
                    }
                }
                _ => tool_text("Unknown tool.".into(), true),
            },
            // Notifications and pings need no more than an acknowledgement.
            _ => json!({}),
        };
        QueueAnswer::Reply(rpc_reply(rpc_id, result))
    }

    /// The control request to answer and its reply, or `None` when it was
    /// answered already. `outcome` is what the app said, `None` when it did not.
    pub(super) fn finish_take(
        &mut self,
        request_id: &str,
        outcome: Option<&str>,
    ) -> Option<(String, Value)> {
        let take = self.takes.remove(request_id)?;
        let (text, failed) = match outcome {
            Some("taken") => {
                self.delivered.insert(take.message_id);
                self.queued.retain(|message| message.id != take.message_id);
                self.announced
                    .retain(|announced| announced.id != take.message_id);
                (
                    "Taken from the queue. The user's message follows this result.",
                    false,
                )
            }
            Some("gone") => (
                "That message is no longer in the queue: the user sent, edited or removed it.",
                true,
            ),
            _ => (
                "The message could not be delivered now. It is still queued and arrives after your turn.",
                true,
            ),
        };
        Some((
            take.control_id,
            rpc_reply(take.rpc_id, tool_text(text.into(), failed)),
        ))
    }

    fn peek(&mut self, unix_now: u64) -> String {
        if self.queued.is_empty() {
            return "No messages are queued.".into();
        }
        self.announce_all();
        let messages = self
            .queued
            .iter()
            .map(|message| {
                format!(
                    "<queued-message id=\"{}\" waiting=\"{}\">\n{}\n</queued-message>",
                    short_id(message.id),
                    wait_label(unix_now.saturating_sub(message.created_at)),
                    message.content,
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "Queued by the user, oldest first. They stay queued until taken or delivered.\n{messages}"
        )
    }

    fn find(&self, id: &str) -> Option<Uuid> {
        let id = id.trim();
        if id.is_empty() {
            return None;
        }
        let mut matches = self
            .queued
            .iter()
            .filter(|message| message.id.to_string().starts_with(id));
        let found = matches.next()?.id;
        matches.next().is_none().then_some(found)
    }
}

fn tools() -> Value {
    // Loaded up front: behind a tool search the agent would not think of them.
    let always = json!({"anthropic/alwaysLoad": true});
    json!({"tools": [
        {
            "name": "queue_peek",
            "description": "Shows the messages the user queued while you work, with their ids and how long each \
                has waited. Does not remove them.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true},
            "_meta": always,
        },
        {
            "name": "queue_take",
            "description": "Takes one queued user message out of the queue and delivers it to you now, as a user \
                message right after this call. Only for the main agent, not for subagents.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string", "description": "The id shown by queue_peek or in the note"}},
                "required": ["id"],
            },
            "_meta": always,
        },
    ]})
}

fn tool_text(text: String, failed: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": failed})
}

fn rpc_reply(id: Value, result: Value) -> Value {
    json!({"mcp_response": {"jsonrpc": "2.0", "id": id, "result": result}})
}

fn short_id(id: Uuid) -> String {
    id.to_string()[..8].to_owned()
}

/// One line of at most `EXCERPT_CHARS` characters.
fn excerpt(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(EXCERPT_CHARS) {
        Some((end, _)) => format!("{}… (cut)", &line[..end]),
        None => line,
    }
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

    fn message(content: &str) -> QueuedMessage {
        let mut message = QueuedMessage::new(content);
        message.created_at = NOW - 125;
        message
    }

    fn call(queue: &mut MessageQueue, name: &str, id: &str) -> QueueAnswer {
        queue.answer(
            "ctl",
            &json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": {"name": name, "arguments": {"id": id}}}),
            NOW,
        )
    }

    fn text(reply: &Value) -> &str {
        reply
            .pointer("/mcp_response/result/content/0/text")
            .and_then(Value::as_str)
            .unwrap()
    }

    #[test]
    fn each_message_is_announced_once() {
        let start = Instant::now();
        let mut queue = MessageQueue::default();
        assert_eq!(queue.notice(start, NOW, false), None);

        let first = message("also fix\nthe footer");
        queue.set(vec![first.clone()], start);
        let note = queue.notice(start, NOW, false).unwrap();
        assert!(
            note.contains("(2m 5s ago): \"also fix the footer\""),
            "{note}"
        );
        assert!(note.contains(&short_id(first.id)));
        queue.set(vec![first.clone()], start);
        assert_eq!(queue.notice(start, NOW, false), None);

        queue.set(vec![first, message("and the header")], start);
        let note = queue.notice(start, NOW, false).unwrap();
        assert!(
            note.contains("header") && !note.contains("footer"),
            "{note}"
        );
    }

    #[test]
    fn starting_a_wait_brings_up_what_is_still_queued() {
        let start = Instant::now();
        let mut queue = MessageQueue::default();
        assert_eq!(queue.notice(start, NOW, true), None);
        queue.set(vec![message("add hello.txt")], start);
        queue.notice(start, NOW, false).unwrap();
        let note = queue.notice(start, NOW, true).unwrap();
        assert!(note.contains("add hello.txt") && note.contains("background work"));
        assert_eq!(queue.notice(start, NOW, false), None);
    }

    #[test]
    fn withdrawn_messages_are_reported_but_delivered_ones_are_not() {
        let start = Instant::now();
        let later = start + WITHDRAWN_AFTER;
        let (kept, removed) = (message("deliver me"), message("remove me"));
        let mut queue = MessageQueue::default();
        queue.set(vec![kept.clone(), removed.clone()], start);
        queue.notice(start, NOW, false).unwrap();

        queue.set(Vec::new(), start);
        assert_eq!(queue.notice(start, NOW, false), None);
        queue.delivered("<note>\n\ndeliver me");
        let note = queue.notice(later, NOW, false).unwrap();
        assert!(note.contains("took back") && note.contains("remove me"));
        assert!(!note.contains("deliver me"));
        assert_eq!(queue.notice(later, NOW, false), None);
    }

    #[test]
    fn a_delivered_message_in_a_late_save_is_not_announced_again() {
        let start = Instant::now();
        let sent = message("go");
        let mut queue = MessageQueue::default();
        queue.set(vec![sent.clone()], start);
        queue.delivered("go");
        queue.set(vec![sent], start);
        assert_eq!(queue.notice(start, NOW, false), None);
        assert_eq!(queue.peek(NOW), "No messages are queued.");
    }

    #[test]
    fn a_requeued_steer_is_the_same_message() {
        let start = Instant::now();
        let mut queue = MessageQueue::default();
        queue.set(vec![message("go")], start);
        queue.notice(start, NOW, false).unwrap();
        queue.set(Vec::new(), start);
        queue.set(vec![message("go")], start);
        assert_eq!(queue.notice(start + WITHDRAWN_AFTER, NOW, false), None);
    }

    #[test]
    fn taking_waits_for_the_app_and_answers_once() {
        let start = Instant::now();
        let (one, two) = (message("one"), message("two"));
        let mut queue = MessageQueue::default();
        queue.set(vec![one.clone(), two.clone()], start);
        let QueueAnswer::Reply(reply) = call(&mut queue, "queue_peek", "") else {
            panic!("peek answers at once");
        };
        assert!(text(&reply).contains("one") && text(&reply).contains("two"));
        assert_eq!(
            queue.notice(start, NOW, false),
            None,
            "peeking counts as telling"
        );

        let QueueAnswer::Take {
            request_id,
            message_id,
        } = call(&mut queue, "queue_take", &short_id(two.id))
        else {
            panic!("a known id goes to the app");
        };
        assert_eq!(message_id, two.id);
        let (control_id, reply) = queue.finish_take(&request_id, Some("taken")).unwrap();
        assert_eq!(control_id, "ctl");
        assert_eq!(reply.pointer("/mcp_response/id"), Some(&json!(7)));
        assert_eq!(
            reply.pointer("/mcp_response/result/isError"),
            Some(&json!(false))
        );
        assert!(queue.finish_take(&request_id, None).is_none());
        // The save without it has not arrived yet.
        queue.set(vec![one, two], start);
        assert!(!queue.peek(NOW).contains("two"));
    }

    #[test]
    fn a_refused_take_leaves_the_queue_alone() {
        let mut queue = MessageQueue::default();
        let one = message("one");
        queue.set(vec![one.clone()], Instant::now());
        for outcome in [Some("gone"), None] {
            let QueueAnswer::Take { request_id, .. } =
                call(&mut queue, "queue_take", &one.id.to_string())
            else {
                panic!("a known id goes to the app");
            };
            let (_, reply) = queue.finish_take(&request_id, outcome).unwrap();
            assert_eq!(
                reply.pointer("/mcp_response/result/isError"),
                Some(&json!(true))
            );
        }
        assert!(queue.peek(NOW).contains("one"));
        let QueueAnswer::Reply(reply) = call(&mut queue, "queue_take", "nope") else {
            panic!("an unknown id is answered at once");
        };
        assert!(text(&reply).contains("No queued message"));
    }
}
