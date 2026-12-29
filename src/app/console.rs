//! The drop-down console: jot a prompt into a new or recent session, or find
//! a session and open it in the main window.
//!
//! It is a second window onto the same [`Waku`] entity, so a prompt sent here
//! takes the path a composer submission takes: queueing, checkpoints and
//! titles included. It never changes which session the main window shows
//! unless asked to open one. See `src/console.rs` for how it is summoned.

use gpui::{KeyBinding, Task, actions};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Matcher, Utf32Str};

use super::*;

actions!(
    waku_console,
    [SelectNext, SelectPrevious, SwitchField, Dismiss]
);

const CONTEXT: &str = "WakuConsole";
const SEARCH_CONTEXT: &str = "WakuConsoleSearch > TextInput";
const MAX_ROWS: usize = 50;
const MAX_PROJECT_ROWS: usize = 3;
const MESSAGE_SEARCH_LIMIT: usize = 50;
const MESSAGE_SEARCH_DEBOUNCE: Duration = Duration::from_millis(90);
const SENT_NOTICE_DURATION: Duration = Duration::from_secs(2);

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", SwitchField, Some(CONTEXT)),
        KeyBinding::new("shift-tab", SwitchField, Some(CONTEXT)),
        KeyBinding::new("ctrl-down", SelectNext, Some(CONTEXT)),
        KeyBinding::new("ctrl-up", SelectPrevious, Some(CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(SEARCH_CONTEXT)),
        KeyBinding::new("up", SelectPrevious, Some(SEARCH_CONTEXT)),
        KeyBinding::new("escape", Dismiss, Some(CONTEXT)),
    ]);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Target {
    /// A new session, in a project or without one.
    New(Option<Uuid>),
    Session(Uuid),
}

#[derive(Clone, Debug)]
struct Row {
    target: Target,
    title: String,
    /// The project, or the matching part of the transcript.
    detail: String,
    provider: Option<ProviderKind>,
    status: SessionStatus,
    /// The status in words, or the age of an idle session.
    note: String,
}

/// The part of the console that must outlive its window.
#[derive(Default)]
pub(super) struct ConsoleDispatches {
    /// Prompts waiting for their session's transcript to load.
    loading: HashMap<Uuid, Vec<ComposerSubmission>>,
    /// Sessions preparing a prompt that came from the console.
    preparing: HashSet<Uuid>,
    failures: Vec<Failure>,
}

struct Failure {
    prompt: String,
    error: String,
}

fn status_note(status: SessionStatus, age: u64) -> String {
    match status {
        SessionStatus::Idle => super::sidebar::format_time_ago(age),
        SessionStatus::Connecting | SessionStatus::Working => tr!("console.working"),
        SessionStatus::Waiting => tr!("console.waiting"),
        SessionStatus::Background => tr!("console.background"),
        SessionStatus::Failed => tr!("console.failed"),
    }
}

fn step(rows: &[Row], target: Target, delta: isize) -> Option<Target> {
    let last = rows.len().checked_sub(1)?;
    let index = rows
        .iter()
        .position(|row| row.target == target)
        .map_or(0, |index| index.saturating_add_signed(delta).min(last));
    Some(rows[index].target)
}

impl Waku {
    fn console_session_rows(&self) -> Vec<(Row, String, u64)> {
        let now = unix_time();
        let projects = self
            .state
            .projects
            .iter()
            .map(|project| (project.id, project))
            .collect::<HashMap<_, _>>();
        let mut rows = self
            .state
            .sessions
            .iter()
            .filter(|session| session.has_started())
            .map(|session| {
                let recency = session.last_reply_at.unwrap_or(session.updated_at);
                let detail = projects
                    .get(&session.project_id)
                    .filter(|project| !project.is_projectless())
                    .map(|project| project.display_name())
                    .unwrap_or_default();
                let title = session.display_title().to_owned();
                let search = format!("{title} {detail}");
                (
                    Row {
                        target: Target::Session(session.id),
                        title,
                        detail,
                        provider: Some(session.provider),
                        status: session.status,
                        note: status_note(session.status, now.saturating_sub(recency)),
                    },
                    search,
                    recency,
                )
            })
            .collect::<Vec<_>>();
        rows.sort_by_key(|(_, _, recency)| std::cmp::Reverse(*recency));
        rows
    }

    /// New-session rows for real projects, most recently used first.
    fn console_project_rows(&self) -> Vec<Row> {
        let mut used = HashMap::<Uuid, u64>::new();
        for session in &self.state.sessions {
            let latest = used.entry(session.project_id).or_default();
            *latest = (*latest).max(session.updated_at);
        }
        let mut projects = self
            .state
            .projects
            .iter()
            .filter(|project| !project.is_projectless())
            .collect::<Vec<_>>();
        projects.sort_by_key(|project| {
            std::cmp::Reverse(used.get(&project.id).copied().unwrap_or(project.created_at))
        });
        projects
            .into_iter()
            .map(|project| new_session_row(Some((project.id, project.display_name()))))
            .collect()
    }

    fn console_rows(
        &self,
        query: &str,
        matches: &HashMap<Uuid, String>,
        matcher: &mut Matcher,
    ) -> Vec<Row> {
        let sessions = self.console_session_rows();
        let projects = self.console_project_rows();
        if query.is_empty() {
            let mut rows = vec![new_session_row(None)];
            rows.extend(projects.into_iter().take(MAX_PROJECT_ROWS));
            rows.extend(sessions.into_iter().take(MAX_ROWS).map(|(row, _, _)| row));
            return rows;
        }
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let mut buffer = Vec::new();
        let mut score = |text: &str| pattern.score(Utf32Str::new(text, &mut buffer), &mut *matcher);
        let mut titled = Vec::new();
        let mut mentioned = Vec::new();
        for (mut row, search, recency) in sessions {
            if let Some(score) = score(&search) {
                titled.push((score, recency, row));
            } else if let Target::Session(id) = row.target
                && let Some(snippet) = matches.get(&id)
            {
                row.detail = snippet.clone();
                mentioned.push(row);
            }
        }
        // A stable sort keeps equally good matches newest first.
        titled.sort_by_key(|(score, recency, _)| std::cmp::Reverse((*score, *recency)));
        let mut rows = titled
            .into_iter()
            .map(|(_, _, row)| row)
            .collect::<Vec<_>>();
        rows.extend(mentioned);
        rows.truncate(MAX_ROWS);
        rows.extend(
            projects
                .into_iter()
                .filter(|row| score(&row.title).is_some()),
        );
        rows.push(new_session_row(None));
        rows
    }

    fn dispatch_from_console(&mut self, target: Target, prompt: String, cx: &mut Context<Self>) {
        match target {
            Target::New(Some(project_id)) => self.start_console_session(project_id, prompt, cx),
            Target::New(None) => {
                let workspace = waku_client::WorkspaceClient::new(self.daemon.client());
                let slug = prompt.clone();
                cx.spawn(async move |waku, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            match workspace.request(
                                waku_client::WorkspaceOperation::CreateProjectlessWorkspace {
                                    prompt: Some(slug),
                                },
                            )? {
                                waku_client::WorkspaceResult::ProjectlessWorkspace { cwd } => {
                                    Ok(cwd)
                                }
                                _ => anyhow::bail!(
                                    "the daemon returned an invalid projectless response"
                                ),
                            }
                        })
                        .await;
                    let _ = waku.update(cx, |waku, cx| match result {
                        Ok(cwd) => {
                            let mut project = Project::from_path(cwd);
                            project.name = Project::PROJECTLESS_NAME.to_owned();
                            let project_id = project.id;
                            waku.state.projects.push(project);
                            waku.start_console_session(project_id, prompt, cx);
                        }
                        Err(error) => waku.fail_console_prompt(prompt, error.to_string(), cx),
                    });
                })
                .detach();
            }
            Target::Session(session_id) => {
                let loaded = self
                    .state
                    .sessions
                    .iter()
                    .find(|session| session.id == session_id)
                    .map(|session| session.detail_loaded);
                match loaded {
                    Some(true) => self.submit_console_prompt(
                        session_id,
                        ComposerSubmission::plain(prompt),
                        cx,
                    ),
                    // A turn begun on a session whose transcript is not loaded
                    // would be saved as its whole history.
                    Some(false) => {
                        self.console
                            .loading
                            .entry(session_id)
                            .or_default()
                            .push(ComposerSubmission::plain(prompt));
                        self.ensure_session_loaded(session_id, cx);
                    }
                    None => self.fail_console_prompt(prompt, tr!("console.session_gone"), cx),
                }
            }
        }
    }

    /// Like `create_session_for`, but leaves the main window's selection and
    /// its blank drafts alone.
    fn start_console_session(&mut self, project_id: Uuid, prompt: String, cx: &mut Context<Self>) {
        let session = self.state.new_session(project_id, self.state.last_provider);
        let session_id = session.id;
        self.state.push_session(session);
        self.submit_console_prompt(session_id, ComposerSubmission::plain(prompt), cx);
    }

    fn submit_console_prompt(
        &mut self,
        session_id: Uuid,
        submission: ComposerSubmission,
        cx: &mut Context<Self>,
    ) {
        if self.response_fork_preparations.contains_key(&session_id) {
            self.fail_console_prompt(
                submission.prompt,
                tr!("session.response_fork_in_progress"),
                cx,
            );
            return;
        }
        self.submit_submission_to(session_id, submission, cx);
        if self.submission_preparations.contains(&session_id) {
            self.console.preparing.insert(session_id);
        }
    }

    /// The transcript a console prompt waited for has arrived, or never will.
    pub(super) fn settle_console_loading(
        &mut self,
        session_id: Uuid,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        for submission in self.console.loading.remove(&session_id).unwrap_or_default() {
            match &error {
                None => self.submit_console_prompt(session_id, submission, cx),
                Some(error) => self.fail_console_prompt(submission.prompt, error.clone(), cx),
            }
        }
    }

    /// Returns whether the prepared prompt came from the console.
    pub(super) fn finish_console_preparation(&mut self, session_id: Uuid) -> bool {
        self.console.preparing.remove(&session_id)
    }

    pub(super) fn fail_console_prompt(
        &mut self,
        prompt: String,
        error: String,
        cx: &mut Context<Self>,
    ) {
        self.console.failures.push(Failure { prompt, error });
        cx.notify();
    }

    fn open_from_console(&mut self, target: Target, cx: &mut Context<Self>) {
        self.settings_page = None;
        match target {
            Target::New(None) => self.create_projectless_session(cx),
            Target::New(Some(project_id)) => self.select_project(project_id, cx),
            Target::Session(session_id) => self.select_session(session_id, cx),
        }
        cx.notify();
    }
}

fn new_session_row(project: Option<(Uuid, String)>) -> Row {
    let (project_id, title) = match project {
        Some((id, name)) => (Some(id), tr!("console.new_in", project = name)),
        None => (None, tr!("console.new")),
    };
    Row {
        target: Target::New(project_id),
        title,
        detail: String::new(),
        provider: None,
        status: SessionStatus::Idle,
        note: String::new(),
    }
}

/// What happened to the last prompt.
struct Notice {
    text: String,
    failed: bool,
    /// The field as the console left it. Clearing or refilling it reports an
    /// edit like typing does; only a different text means the user moved on.
    prompt: String,
    /// Takes the notice down again. Dropped, and so cancelled, with it.
    /// Failures have none: they stay until the user moves on.
    _expiry: Option<Task<()>>,
}

pub struct Console {
    waku: Entity<Waku>,
    prompt: Entity<TextInput>,
    search: Entity<TextInput>,
    target: Target,
    rows: Vec<Row>,
    /// Rows are rebuilt at most once per drawn frame, and a hidden scratchpad
    /// draws none.
    rows_stale: bool,
    /// Transcript passages matching `matches_query`, by session.
    matches: HashMap<Uuid, String>,
    search_generation: u64,
    matcher: Matcher,
    notice: Option<Notice>,
    scroll: ScrollHandle,
}

impl Console {
    pub fn new(waku: Entity<Waku>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        window.set_rem_size(px(waku_client::persistence::sanitized_ui_font_size(
            waku.read(cx).state.ui_font_size,
        )));
        let prompt = cx.new(|cx| {
            TextInput::new(window, cx)
                .multi_line()
                .submit_on_enter()
                .placeholder(tr!("console.prompt_placeholder"))
        });
        let search = cx.new(|cx| {
            TextInput::new(window, cx)
                .clear_on_escape()
                .placeholder(tr!("console.search_placeholder"))
        });
        cx.subscribe_in(&prompt, window, |this, _, event, _, cx| match event {
            InputEvent::Submit(prompt) => this.submit(prompt.trim().to_owned(), cx),
            InputEvent::Edited => {
                let content = this.prompt.read(cx).content();
                if this
                    .notice
                    .take_if(|notice| notice.prompt != content)
                    .is_some()
                {
                    cx.notify();
                }
            }
            _ => {}
        })
        .detach();
        cx.subscribe_in(&search, window, |this, _, event, _, cx| match event {
            InputEvent::Submit(_) => this.open_target(cx),
            InputEvent::Edited => this.search_edited(cx),
            _ => {}
        })
        .detach();
        cx.observe(&waku, |this, waku, cx| {
            this.rows_stale = true;
            if !waku.read(cx).console.failures.is_empty() {
                let failures =
                    waku.update(cx, |waku, _| std::mem::take(&mut waku.console.failures));
                this.show_failures(failures, cx);
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                // Ages are written into the rows.
                this.rows_stale = true;
                this.focus_prompt(window, cx);
            }
        })
        .detach();
        let mut this = Self {
            waku,
            prompt,
            search,
            target: Target::New(None),
            rows: Vec::new(),
            rows_stale: true,
            matches: HashMap::new(),
            search_generation: 0,
            matcher: crate::composer_complete::matcher(),
            notice: None,
            scroll: ScrollHandle::new(),
        };
        this.focus_prompt(window, cx);
        this
    }

    pub fn focus_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.prompt.read(cx).focus();
        window.focus(&focus, cx);
        cx.notify();
    }

    fn show_failures(&mut self, failures: Vec<Failure>, cx: &mut Context<Self>) {
        for Failure { prompt, error } in failures {
            // Never lose the text, and never overwrite what was typed since.
            let typed = self.prompt.read(cx).content();
            let restored = if typed.is_empty() {
                prompt
            } else {
                format!("{prompt}\n\n{typed}")
            };
            self.notice = Some(Notice {
                text: tr!("console.not_sent", error = error),
                failed: true,
                prompt: restored.clone(),
                _expiry: None,
            });
            self.prompt
                .update(cx, |input, cx| input.set_content(restored, cx));
        }
    }

    fn refresh_rows(&mut self, cx: &App) {
        self.rows_stale = false;
        let query = self.search.read(cx).content().trim().to_owned();
        self.rows = self
            .waku
            .read(cx)
            .console_rows(&query, &self.matches, &mut self.matcher);
    }

    fn search_edited(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).content().trim().to_owned();
        self.search_generation = self.search_generation.wrapping_add(1);
        let generation = self.search_generation;
        self.matches.clear();
        self.take_first_row(cx);
        cx.notify();
        if query.is_empty() {
            return;
        }
        let search = self
            .waku
            .read(cx)
            .store
            .session_message_search(query, MESSAGE_SEARCH_LIMIT);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(MESSAGE_SEARCH_DEBOUNCE)
                .await;
            let current = this.update(cx, |this, _| this.search_generation == generation);
            if !matches!(current, Ok(true)) {
                return;
            }
            let found = cx
                .background_executor()
                .spawn(async move { search().unwrap_or_default() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.search_generation != generation {
                    return;
                }
                this.matches = found
                    .into_iter()
                    .map(|found| (found.session_id, found.snippet))
                    .collect();
                // Only take over the selection when titles found no session.
                if matches!(this.target, Target::New(_)) {
                    this.take_first_row(cx);
                } else {
                    this.rows_stale = true;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn take_first_row(&mut self, cx: &App) {
        self.refresh_rows(cx);
        if let Some(row) = self.rows.first() {
            self.target = row.target;
        }
        self.scroll.scroll_to_item(0);
    }

    fn select(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(target) = step(&self.rows, self.target, delta) {
            self.target = target;
            if let Some(index) = self.rows.iter().position(|row| row.target == target) {
                self.scroll.scroll_to_item(index);
            }
            cx.notify();
        }
    }

    /// The selected row, even when a search or a deletion took it off the list.
    fn target_title(&self, cx: &App) -> String {
        let state = &self.waku.read(cx).state;
        match self.target {
            Target::New(None) => tr!("console.new"),
            Target::New(Some(id)) => state
                .projects
                .iter()
                .find(|project| project.id == id)
                .map(|project| tr!("console.new_in", project = project.display_name()))
                .unwrap_or_else(|| tr!("console.new")),
            Target::Session(id) => state
                .sessions
                .iter()
                .find(|session| session.id == id)
                .map(|session| session.display_title().to_owned())
                .unwrap_or_else(|| tr!("console.session_gone")),
        }
    }

    fn submit(&mut self, prompt: String, cx: &mut Context<Self>) {
        if prompt.is_empty() {
            return;
        }
        let target = self.target;
        let expiry = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SENT_NOTICE_DURATION).await;
            let _ = this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            });
        });
        self.notice = Some(Notice {
            text: tr!("console.sent", target = self.target_title(cx)),
            failed: false,
            prompt: String::new(),
            _expiry: Some(expiry),
        });
        self.prompt.update(cx, |input, cx| input.clear(cx));
        self.search.update(cx, |input, cx| input.clear(cx));
        self.search_generation = self.search_generation.wrapping_add(1);
        self.matches.clear();
        // The next idea is a new one unless said otherwise.
        self.target = Target::New(None);
        self.scroll.scroll_to_item(0);
        self.rows_stale = true;
        self.waku.update(cx, |waku, cx| {
            waku.dispatch_from_console(target, prompt, cx)
        });
        cx.notify();
    }

    fn open_target(&mut self, cx: &mut Context<Self>) {
        let target = self.target;
        self.waku
            .update(cx, |waku, cx| waku.open_from_console(target, cx));
        // Or the next idea would land in the session that was only looked at.
        self.target = Target::New(None);
        self.scroll.scroll_to_item(0);
        self.search.update(cx, |input, cx| input.clear(cx));
        crate::console::show_main_window(cx);
        cx.notify();
    }

    fn render_row(
        &self,
        index: usize,
        row: &Row,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let target = row.target;
        let selected = target == self.target;
        let mark = match row.provider {
            Some(provider) => {
                provider_mark(provider, 15.0, provider_color(&theme, provider)).into_any_element()
            }
            None => icon("icons/plus.svg", 15.0, theme.text_secondary).into_any_element(),
        };
        let note_color = match row.status {
            SessionStatus::Idle => theme.text_tertiary,
            status => status_color(&theme, status),
        };
        div()
            .id(("console-row", index))
            .flex_none()
            .px(px(12.0))
            .py(px(7.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .border_l_2()
            .border_color(if selected {
                theme.accent
            } else {
                gpui::transparent_black()
            })
            .cursor_default()
            .when(selected, |row| row.bg(theme.overlay_strong))
            .when(!selected, |row| row.hover(|row| row.bg(theme.overlay)))
            .child(mark)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(sp(13.0))
                            .text_color(theme.text)
                            .child(row.title.clone()),
                    )
                    .when(!row.detail.is_empty(), |column| {
                        column.child(
                            div()
                                .truncate()
                                .text_size(sp(11.5))
                                .text_color(theme.text_tertiary)
                                .child(row.detail.replace('\n', " ")),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(sp(11.5))
                    .text_color(note_color)
                    .child(row.note.clone()),
            )
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    this.target = target;
                    if event.click_count() > 1 {
                        this.open_target(cx);
                    } else {
                        this.focus_prompt(window, cx);
                    }
                }),
            )
    }
}

impl Render for Console {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.rows_stale {
            self.refresh_rows(cx);
        }
        let theme = Theme::current(cx);
        let prompt_focused = self.prompt.read(cx).is_visually_focused(window);
        let rows = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| self.render_row(index, row, theme, cx))
            .collect::<Vec<_>>();
        let (footer, footer_color) = match &self.notice {
            Some(notice) if notice.failed => (notice.text.clone(), theme.danger),
            Some(notice) => (notice.text.clone(), theme.success),
            None => (tr!("console.hint"), theme.text_tertiary),
        };
        div()
            .key_context(CONTEXT)
            .size_full()
            .bg(theme.canvas)
            .text_color(theme.text)
            .font_family(crate::md::render::SANS_FAMILY)
            .border_b_1()
            .border_color(theme.border_strong)
            .flex()
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.select(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.select(-1, cx)))
            // The app-wide shortcuts outrank any binding made here, so their
            // actions are taken over instead. Quitting would stop every
            // running agent; from here it only puts the console away.
            .on_action(cx.listener(|_, _: &crate::Quit, _, cx| crate::console::hide(cx)))
            .on_action(cx.listener(|_, _: &crate::CloseWindow, _, cx| crate::console::hide(cx)))
            .on_action(cx.listener(|this, _: &crate::NewProject, _, cx| this.open_target(cx)))
            .on_action(cx.listener(|this, _: &SwitchField, window, cx| {
                let search = this.search.read(cx).focus();
                if search.is_focused(window) {
                    this.focus_prompt(window, cx);
                } else {
                    window.focus(&search, cx);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| crate::console::hide(cx)))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .text_size(sp(13.0))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme.text_tertiary)
                                    .child(tr!("console.send_to")),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.accent)
                                    .child(self.target_title(cx)),
                            ),
                    )
                    .child(
                        div()
                            .id("console-prompt")
                            .min_h_0()
                            .flex_1()
                            .p(px(12.0))
                            .border_1()
                            .border_color(if prompt_focused {
                                theme.accent
                            } else {
                                theme.border_strong
                            })
                            .bg(theme.composer)
                            .text_size(sp(14.0))
                            .line_height(sp(21.0))
                            .child(self.prompt.clone()),
                    )
                    .child(
                        div()
                            .text_size(sp(11.5))
                            .text_color(footer_color)
                            .child(footer),
                    ),
            )
            .child(
                div()
                    .w(gpui::relative(0.4))
                    .flex_none()
                    .border_l_1()
                    .border_color(theme.border)
                    .flex()
                    .flex_col()
                    .child(
                        div().key_context("WakuConsoleSearch").p(px(16.0)).child(
                            TextField::new("console-search", self.search.clone())
                                .icon("icons/search.svg", 13.0),
                        ),
                    )
                    .child(
                        div()
                            .id("console-rows")
                            .min_h_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .children(rows),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepping_stays_on_the_list_and_recovers_a_lost_selection() {
        let project = Uuid::new_v4();
        let rows = [
            new_session_row(None),
            new_session_row(Some((project, "waku".into()))),
        ];
        let (first, second) = (Target::New(None), Target::New(Some(project)));
        assert_eq!(step(&rows, first, 1), Some(second));
        assert_eq!(step(&rows, second, 1), Some(second));
        assert_eq!(step(&rows, first, -1), Some(first));
        assert_eq!(step(&rows, Target::Session(Uuid::new_v4()), 1), Some(first));
        assert_eq!(step(&[], first, 1), None);
    }
}
