//! Waits out a used-up subscription window and continues the turn it cut off.
//!
//! The provider says when the window opens again. That time is kept in the
//! client's own state file, so a wait survives a restart, and it is compared
//! with the wall clock, so it also survives a suspended laptop.

use chrono::{DateTime, Local, TimeZone};

use super::composer::CONTINUE_PROMPT;
use super::*;
use crate::persistence::UsageWait;
use crate::usage::UsageLimit;

/// Also the distance between sessions that wait for the same reset, since each
/// check continues at most one.
pub(super) const CHECK_INTERVAL: Duration = Duration::from_secs(10);
/// Clocks differ a little, and asking too early only runs into the limit again.
const RESET_MARGIN_SECONDS: u64 = 30;
/// When no usable reset time was given.
const RETRY_SECONDS: u64 = 15 * 60;

const RESUME_PROMPT: &str = "The usage limit that stopped you has reset. Continue where you left \
                             off. Subagents may have stopped on the same limit, so check on any \
                             you were waiting for.";

fn wait_for(limit: UsageLimit, now: u64) -> UsageWait {
    UsageWait {
        resume_at: limit
            .resets_at
            .filter(|resets_at| *resets_at > now)
            .map_or(now + RETRY_SECONDS, |resets_at| {
                resets_at + RESET_MARGIN_SECONDS
            }),
        window: limit.window,
    }
}

/// The session whose wait ended first, if any has.
fn next_due(waits: &HashMap<Uuid, UsageWait>, now: u64) -> Option<Uuid> {
    waits
        .iter()
        .filter(|(_, wait)| wait.resume_at <= now)
        .min_by_key(|(session_id, wait)| (wait.resume_at, **session_id))
        .map(|(session_id, _)| *session_id)
}

fn time_label<Tz: TimeZone>(at: DateTime<Tz>, now: DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let hours = at.clone().signed_duration_since(now).num_hours();
    match hours {
        // Within a day a time of day is unambiguous.
        ..24 => at.format("%H:%M"),
        // Past a week the weekday alone would be ambiguous.
        ..144 => at.format("%a %H:%M"),
        _ => at.format("%Y-%m-%d %H:%M"),
    }
    .to_string()
}

fn resume_time(wait: &UsageWait, now: u64) -> String {
    let local = |seconds: u64| Local.timestamp_opt(seconds as i64, 0).single();
    match (local(wait.resume_at), local(now)) {
        (Some(at), Some(now)) => time_label(at, now),
        _ => String::new(),
    }
}

/// The whole story in one sentence, for the row above the composer and the
/// desktop notification.
pub(super) fn notice(wait: &UsageWait, now: u64) -> String {
    let window = match wait.window.as_deref() {
        Some("five_hour") => tr!("composer.usage_window_5h"),
        Some(window) if window.starts_with("seven_day") => tr!("composer.usage_window_week"),
        _ => tr!("composer.usage_window_other"),
    };
    tr!(
        "composer.usage_wait",
        window = window,
        time = resume_time(wait, now)
    )
}

pub(super) fn short_label(wait: &UsageWait, now: u64) -> String {
    tr!("sidebar.usage_wait", time = resume_time(wait, now))
}

impl Waku {
    pub(super) fn wait_for_usage_window(&mut self, session_id: Uuid, limit: UsageLimit) {
        self.state
            .usage_waits
            .insert(session_id, wait_for(limit, unix_time()));
    }

    /// Continues one session whose window has opened again.
    pub(super) fn resume_after_usage_limit(&mut self, cx: &mut Context<Self>) {
        if self.state.usage_waits.is_empty() || self.model_picker_has_no_providers() {
            return;
        }
        // Sessions that cannot start right now must not hold up the others.
        let ready = self
            .state
            .usage_waits
            .iter()
            .filter(|(session_id, _)| {
                self.state
                    .sessions
                    .iter()
                    .any(|session| session.id == **session_id)
                    && !self.response_fork_preparations.contains_key(session_id)
            })
            .map(|(session_id, wait)| (*session_id, wait.clone()))
            .collect();
        let Some(session_id) = next_due(&ready, unix_time()) else {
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
        if !session.detail_loaded {
            // Not opened since Waku started; the next check finds it loaded.
            self.ensure_session_loaded(session_id, cx);
            return;
        }
        if session.is_busy() {
            // It is running again already.
            self.cancel_usage_wait(session_id, cx);
            return;
        }
        self.submit_submission_for_session(
            session_id,
            ComposerSubmission::plain(RESUME_PROMPT.to_owned()),
            cx,
        );
        self.cancel_usage_wait(session_id, cx);
    }

    fn continue_before_reset(&mut self, session_id: Uuid, cx: &mut Context<Self>) {
        self.submit_submission_for_session(
            session_id,
            ComposerSubmission::plain(CONTINUE_PROMPT.to_owned()),
            cx,
        );
    }

    fn cancel_usage_wait(&mut self, session_id: Uuid, cx: &mut Context<Self>) {
        self.state.usage_waits.remove(&session_id);
        self.save();
        cx.notify();
    }

    pub(super) fn render_usage_wait(
        &self,
        session_id: Uuid,
        wait: &UsageWait,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = Theme::current(cx);
        let button = |id: &'static str, label: String, hint: String| {
            div()
                .id(id)
                .flex_none()
                .h(px(24.0))
                .px(px(7.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .cursor_default()
                .tab_index(0)
                .focus_visible(|style| style.border_1().border_color(theme.accent))
                .hover(|element| element.bg(theme.overlay_strong))
                .active(|element| element.opacity(0.8))
                .text_size(sp(12.5))
                .text_color(theme.text_secondary)
                .child(label)
                .tooltip(Tooltip::text(hint))
        };
        div()
            .min_h(px(30.0))
            .pl(px(12.0))
            .pr(px(6.0))
            .flex()
            .items_center()
            .gap(px(9.0))
            .child(icon("icons/hourglass.svg", 12.0, theme.text_tertiary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(sp(12.5))
                    .text_color(theme.text)
                    .child(SharedString::from(notice(wait, unix_time()))),
            )
            .child(
                button(
                    "usage-wait-resume",
                    tr!("composer.usage_wait_resume"),
                    tr!("composer.usage_wait_resume_hint"),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.continue_before_reset(session_id, cx);
                }))
                .on_key_down(cx.listener(
                    move |this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.continue_before_reset(session_id, cx);
                            cx.stop_propagation();
                        }
                    },
                )),
            )
            .child(
                button(
                    "usage-wait-cancel",
                    tr!("composer.usage_wait_cancel"),
                    tr!("composer.usage_wait_cancel_hint"),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.cancel_usage_wait(session_id, cx);
                }))
                .on_key_down(cx.listener(
                    move |this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.cancel_usage_wait(session_id, cx);
                            cx.stop_propagation();
                        }
                    },
                )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn limit(resets_at: Option<u64>) -> UsageLimit {
        UsageLimit {
            window: Some("five_hour".into()),
            resets_at,
        }
    }

    #[test]
    fn waits_until_just_after_the_reset_and_retries_without_a_usable_time() {
        assert_eq!(wait_for(limit(Some(5_000)), 1_000).resume_at, 5_030);
        assert_eq!(wait_for(limit(None), 1_000).resume_at, 1_900);
        // A reset that already passed must not turn into a tight loop.
        assert_eq!(wait_for(limit(Some(900)), 1_000).resume_at, 1_900);
    }

    #[test]
    fn continues_the_longest_waiting_session_first() {
        let (early, late) = (Uuid::from_u128(2), Uuid::from_u128(1));
        let wait = |resume_at| UsageWait {
            resume_at,
            window: None,
        };
        let waits = HashMap::from([(early, wait(100)), (late, wait(200))]);
        assert_eq!(next_due(&waits, 99), None);
        assert_eq!(next_due(&waits, 100), Some(early));
        assert_eq!(next_due(&waits, 500), Some(early));
    }

    #[test]
    fn names_the_day_only_when_it_is_a_day_or_more_away() {
        let at = |day, hour| Utc.with_ymd_and_hms(2026, 12, day, hour, 10, 0).unwrap();
        assert_eq!(time_label(at(3, 23), at(3, 20)), "23:10");
        assert_eq!(time_label(at(4, 1), at(3, 22)), "01:10");
        assert_eq!(time_label(at(4, 23), at(3, 22)), "Fri 23:10");
        assert_eq!(time_label(at(12, 8), at(3, 22)), "2026-12-12 08:10");
    }
}
