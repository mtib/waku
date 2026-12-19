//! Waku-generated session titles (omarchy fork).
//!
//! A session the user has not named gets a title from a one-shot Claude Code
//! run (`GenerateSessionTitle`, daemon side in `waku-core::session_title`):
//! 10 seconds after its first prompt or when its first turn settles,
//! whichever comes first, and again at the end of a later turn once the
//! session has run long enough since the last one. The generated title lives
//! in `auto_title`, and `title_generation` keeps provider titles from
//! replacing it. A user rename (`title`) always wins and stops all of this.
//!
//! Everything here runs from event handlers. The context excerpt is built
//! from in-memory messages, and the agent run happens in the daemon on the
//! background executor, so no frame ever waits on it.

use std::collections::HashMap;
use std::time::Duration;

use gpui::Context;
use uuid::Uuid;
use waku_client::model::{AgentSession, MessageRole, ProviderKind, unix_time};

use super::Waku;

/// The first title is generated this long after the first prompt unless the
/// first turn settles sooner.
const FIRST_TITLE_DELAY: Duration = Duration::from_secs(10);
/// A titled session is renamed again at the end of a turn once it has run
/// at least this many more turns ...
const RETITLE_AFTER_TURNS: usize = 4;
/// ... and at least this long since its last generated title.
const RETITLE_AFTER_SECS: u64 = 15 * 60;

const FIRST_PROMPT_CHARS: usize = 1_500;
const RECENT_MESSAGES: usize = 8;
const RECENT_MESSAGE_CHARS: usize = 1_000;
const RECENT_TOTAL_CHARS: usize = 6_000;
/// Other sessions' names shown to the generator, newest first, so it can
/// match the user's naming style and continue a scheme they started.
const OTHER_SESSIONS: usize = 20;

#[derive(Default)]
pub(super) struct SessionTitles {
    sessions: HashMap<Uuid, TitleJob>,
}

#[derive(Default)]
struct TitleJob {
    in_flight: bool,
    first_title_timer_armed: bool,
}

impl SessionTitles {
    pub(super) fn forget(&mut self, session_id: Uuid) {
        self.sessions.remove(&session_id);
    }
}

fn needs_first_title(session: &AgentSession) -> bool {
    session.accepts_generated_title()
        && session.title_generation.is_none()
        && session.detail_loaded
        && session
            .messages
            .iter()
            .any(|message| message.role == MessageRole::User)
}

fn retitle_due(session: &AgentSession, now: u64) -> bool {
    session.accepts_generated_title()
        && session.detail_loaded
        && session.title_generation.is_some_and(|generation| {
            session.turns.len() >= generation.turn_count + RETITLE_AFTER_TURNS
                && now >= generation.at + RETITLE_AFTER_SECS
        })
}

impl Waku {
    /// A prompt reached the session or its turn started: arm the one-shot
    /// first-title timer, measured from the first prompt, so a session that
    /// was started elsewhere (another client, the pendant launcher) and is
    /// only now attached is titled on the same schedule.
    pub(super) fn arm_first_session_title(&mut self, session_id: Uuid, cx: &mut Context<Self>) {
        let Some(session) = self
            .state
            .sessions
            .iter()
            .find(|session| session.id == session_id)
        else {
            return;
        };
        if !needs_first_title(session) {
            return;
        }
        let job = self.session_titles.sessions.entry(session_id).or_default();
        if job.first_title_timer_armed {
            return;
        }
        job.first_title_timer_armed = true;
        let first_prompt_at = session
            .messages
            .iter()
            .find(|message| message.role == MessageRole::User)
            .map_or_else(unix_time, |message| message.created_at);
        let elapsed = Duration::from_secs(unix_time().saturating_sub(first_prompt_at));
        let delay = FIRST_TITLE_DELAY.saturating_sub(elapsed);
        cx.spawn(async move |waku, cx| {
            cx.background_executor().timer(delay).await;
            let _ = waku.update(cx, |waku, cx| {
                let due = waku
                    .state
                    .sessions
                    .iter()
                    .find(|session| session.id == session_id)
                    .is_some_and(needs_first_title);
                if due {
                    waku.request_session_title(session_id, cx);
                }
            });
        })
        .detach();
    }

    /// A turn settled: title the session now if it still has no generated
    /// title, or rename it if it has run long enough since the last one.
    pub(super) fn session_title_after_turn(&mut self, session_id: Uuid, cx: &mut Context<Self>) {
        let now = unix_time();
        let due = self
            .state
            .sessions
            .iter()
            .find(|session| session.id == session_id)
            .is_some_and(|session| needs_first_title(session) || retitle_due(session, now));
        if due {
            self.request_session_title(session_id, cx);
        }
    }

    fn request_session_title(&mut self, session_id: Uuid, cx: &mut Context<Self>) {
        // Titles always come from Claude Code, whatever the session runs.
        let Some(binary) = self
            .provider_probe(ProviderKind::Claude)
            .filter(|probe| probe.installed)
            .and_then(|probe| probe.path.clone())
        else {
            return;
        };
        let Some(session) = self
            .state
            .sessions
            .iter()
            .find(|session| session.id == session_id)
        else {
            return;
        };
        let neighbours = self.title_neighbours(session);
        let Some(context) = title_context(session, &neighbours) else {
            return;
        };
        let job = self.session_titles.sessions.entry(session_id).or_default();
        if job.in_flight {
            return;
        }
        job.in_flight = true;
        let invocation = waku_client::git_commit::AgentInvocation {
            provider: ProviderKind::Claude,
            binary,
            model: None,
            reasoning_effort: None,
        };
        let workspace = waku_client::WorkspaceClient::new(self.daemon.client());
        cx.spawn(async move |waku, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match workspace.request(
                        waku_client::WorkspaceOperation::GenerateSessionTitle {
                            invocation,
                            context,
                        },
                    )? {
                        waku_client::WorkspaceResult::SessionTitle { title } => Ok(title),
                        _ => anyhow::bail!("the daemon returned an invalid session title response"),
                    }
                })
                .await;
            let _ = waku.update(cx, |waku, cx| {
                if let Some(job) = waku.session_titles.sessions.get_mut(&session_id) {
                    job.in_flight = false;
                }
                let title = match result {
                    Ok(title) => title,
                    Err(error) => {
                        // Cosmetic: the placeholder title stays and the next
                        // settled turn tries again.
                        eprintln!("could not generate a session title: {error}");
                        return;
                    }
                };
                let applied = waku
                    .state
                    .session_mut(session_id)
                    .is_some_and(|session| session.apply_generated_title(&title, unix_time()));
                if applied {
                    waku.state.mark_session_dirty(session_id);
                    waku.save();
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// What the generator is told about the rest of the sidebar.
struct TitleNeighbours {
    /// This session's project name, `None` without a project.
    project: Option<String>,
    others: Vec<OtherSession>,
}

struct OtherSession {
    title: String,
    project: Option<String>,
    named_by_user: bool,
}

impl Waku {
    fn project_label(&self, project_id: Uuid) -> Option<String> {
        self.state
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .filter(|project| !project.is_projectless())
            .map(|project| project.name.clone())
    }

    /// The most recently active other sessions that have a name.
    fn title_neighbours(&self, session: &AgentSession) -> TitleNeighbours {
        let mut others = self
            .state
            .sessions
            .iter()
            .filter(|other| other.id != session.id)
            .filter(|other| other.display_title() != AgentSession::DEFAULT_TITLE)
            .collect::<Vec<_>>();
        others.sort_by_key(|other| {
            std::cmp::Reverse(other.last_reply_at.unwrap_or(other.updated_at))
        });
        TitleNeighbours {
            project: self.project_label(session.project_id),
            others: others
                .into_iter()
                .take(OTHER_SESSIONS)
                .map(|other| OtherSession {
                    title: other.display_title().to_owned(),
                    project: self.project_label(other.project_id),
                    named_by_user: !other.accepts_generated_title(),
                })
                .collect(),
        }
    }
}

/// The excerpt the title generator sees: the user's other session names and
/// projects (for style and naming schemes), the current generated title (so
/// a rename keeps it when it still fits), the first request, and the most
/// recent messages within a fixed budget.
fn title_context(session: &AgentSession, neighbours: &TitleNeighbours) -> Option<String> {
    let conversation = session
        .messages
        .iter()
        .filter(|message| message.role != MessageRole::System)
        .filter(|message| !message.visible_content().trim().is_empty())
        .collect::<Vec<_>>();
    let first_user = conversation
        .iter()
        .position(|message| message.role == MessageRole::User)?;
    let mut text = String::new();
    text.push_str("Project of this session: ");
    text.push_str(neighbours.project.as_deref().unwrap_or("none"));
    text.push_str("\n\n");
    if !neighbours.others.is_empty() {
        text.push_str("Other recent sessions, newest first (* = named by the person):\n");
        for other in &neighbours.others {
            text.push_str(if other.named_by_user { "* " } else { "  " });
            text.push_str(&other.title);
            text.push_str(" (project: ");
            text.push_str(other.project.as_deref().unwrap_or("none"));
            text.push_str(")\n");
        }
        text.push('\n');
    }
    if session.title_generation.is_some()
        && let Some(current) = session.auto_title.as_deref()
    {
        text.push_str("Current title: ");
        text.push_str(current);
        text.push_str("\n\n");
    }
    text.push_str("First request:\n");
    text.push_str(&clip(
        conversation[first_user].visible_content(),
        FIRST_PROMPT_CHARS,
    ));

    let mut recent = Vec::new();
    let mut budget = RECENT_TOTAL_CHARS;
    for message in conversation[first_user + 1..]
        .iter()
        .rev()
        .take(RECENT_MESSAGES)
    {
        if budget == 0 {
            break;
        }
        let excerpt = clip(message.visible_content(), RECENT_MESSAGE_CHARS.min(budget));
        budget = budget.saturating_sub(excerpt.chars().count());
        let role = match message.role {
            MessageRole::User => "User",
            _ => "Agent",
        };
        recent.push(format!("{role}: {excerpt}"));
    }
    if !recent.is_empty() {
        recent.reverse();
        text.push_str("\n\nMost recent messages:\n");
        text.push_str(&recent.join("\n\n"));
    }
    Some(text)
}

fn clip(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut clipped = text.chars().take(limit).collect::<String>();
    clipped.push('…');
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;
    use waku_client::model::TitleGeneration;

    fn session_with(prompts: &[(&str, &str)]) -> AgentSession {
        let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Claude);
        for (user, agent) in prompts {
            session.begin_turn(*user);
            session.push_message(MessageRole::Assistant, (*agent).to_owned());
        }
        session
    }

    #[test]
    fn only_unnamed_sessions_with_a_prompt_need_a_first_title() {
        let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Claude);
        assert!(!needs_first_title(&session));
        session.begin_turn("Make the sidebar scroll smoother");
        assert!(needs_first_title(&session));
        session.set_title("Mine");
        assert!(!needs_first_title(&session));
    }

    #[test]
    fn a_generated_title_is_kept_against_provider_titles_but_not_user_titles() {
        let mut session = session_with(&[("Fix the parser", "Done")]);
        assert!(session.apply_generated_title("Parser fix", 100));
        assert!(!needs_first_title(&session));
        assert!(!session.set_auto_title(Some("Provider title".into())));
        assert_eq!(session.display_title(), "Parser fix");
        session.set_title("User title");
        assert!(!session.apply_generated_title("Another", 200));
        assert_eq!(session.display_title(), "User title");
    }

    #[test]
    fn retitles_only_after_enough_turns_and_time() {
        let mut session = session_with(&[("a request", "a reply")]);
        session.title_generation = Some(TitleGeneration {
            turn_count: 1,
            at: 1_000,
        });
        for _ in 0..RETITLE_AFTER_TURNS {
            session.begin_turn("more");
        }
        assert!(!retitle_due(&session, 1_000 + RETITLE_AFTER_SECS - 1));
        assert!(retitle_due(&session, 1_000 + RETITLE_AFTER_SECS));
        session.set_title("Named");
        assert!(!retitle_due(&session, 1_000 + RETITLE_AFTER_SECS));
    }

    #[test]
    fn context_keeps_the_first_request_and_the_latest_messages() {
        let mut session = session_with(&[
            ("Set up the build host", "ok"),
            ("now the sidebar", "working on it"),
        ]);
        session.apply_generated_title("Build host setup", 1);
        let neighbours = TitleNeighbours {
            project: Some("waku".into()),
            others: vec![
                OtherSession {
                    title: "orbit fe".into(),
                    project: Some("orbit".into()),
                    named_by_user: true,
                },
                OtherSession {
                    title: "Generated one".into(),
                    project: None,
                    named_by_user: false,
                },
            ],
        };
        let context = title_context(&session, &neighbours).unwrap();
        assert!(context.starts_with("Project of this session: waku\n"));
        assert!(context.contains("* orbit fe (project: orbit)\n"));
        assert!(context.contains("  Generated one (project: none)\n"));
        assert!(context.contains("Current title: Build host setup"));
        assert!(context.contains("First request:\nSet up the build host"));
        assert!(context.ends_with("Agent: working on it"));
        assert!(context.contains("User: now the sidebar"));
    }
}
