//! The Artifacts surface: what the agent read in the selected session.
//!
//! Pictures come from file reads and from tools that return one; they keep the
//! snapshot the agent saw. Text is mostly read through the shell, so those
//! files are recovered from the command lines ([`super::command_reads`]) and
//! checked on disk. Both happen on the background executor, once per finished
//! activity; frames only read the resulting list.

use std::io::Cursor;

use super::command_reads::files_read_by_command;
use super::image_preview::image_format_for_name;
use super::right_panel::{file_icon_for_path, normalized_path, workspace_relative_file_path};
use super::sidebar::format_time_ago;
use super::transcript_view::decode_activity_image;
use super::*;
use crate::ui::ActivationExt;

const ROW_HEIGHT: f32 = 52.0;
const THUMBNAIL_WIDTH: f32 = 60.0;
const THUMBNAIL_HEIGHT: f32 = 40.0;
/// Decoded size, enough for a display scale of two.
const THUMBNAIL_PIXELS: (u32, u32) = (120, 80);
/// A full screenshot takes several megabytes while it is being scaled down.
const MAX_THUMBNAIL_LOADS: usize = 2;
const LIST_FOCUS: &str = "artifacts-list";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum ArtifactKind {
    Image,
    Log,
    Document,
    Data,
    Code,
    Other,
}

impl ArtifactKind {
    const ALL: [Self; 6] = [
        Self::Image,
        Self::Log,
        Self::Document,
        Self::Data,
        Self::Code,
        Self::Other,
    ];

    fn of(path: &Path) -> Self {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
        match extension {
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "tif" | "tiff" | "ico"
            | "avif" | "heic" => Self::Image,
            "log" | "out" | "output" | "err" | "trace" => Self::Log,
            // Claude Code saves long command output here.
            _ if path
                .components()
                .any(|part| part.as_os_str() == "tool-results") =>
            {
                Self::Log
            }
            // Rotated logs: `app.log.1`, `app.log.gz`.
            _ if name.contains(".log.") || path.starts_with("/var/log") => Self::Log,
            "md" | "mdx" | "markdown" | "txt" | "rst" | "adoc" | "org" | "tex" | "pdf" | "html"
            | "htm" | "doc" | "docx" | "odt" | "epub" | "rtf" => Self::Document,
            "json" | "jsonl" | "ndjson" | "yaml" | "yml" | "toml" | "csv" | "tsv" | "xml"
            | "ini" | "conf" | "cfg" | "env" | "lock" | "plist" | "sql" | "properties" => {
                Self::Data
            }
            "rs" | "py" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "vue" | "svelte" | "go"
            | "c" | "h" | "cc" | "cpp" | "hpp" | "cs" | "java" | "kt" | "kts" | "swift" | "rb"
            | "php" | "pl" | "lua" | "zig" | "ex" | "exs" | "erl" | "hs" | "ml" | "scala"
            | "dart" | "r" | "jl" | "nix" | "sh" | "bash" | "zsh" | "fish" | "ps1" | "bat"
            | "css" | "scss" | "less" | "qml" | "wgsl" | "glsl" | "gradle" | "patch" | "diff" => {
                Self::Code
            }
            _ => match name.as_str() {
                "readme" | "license" | "changelog" => Self::Document,
                "dockerfile" | "makefile" | "justfile" | "pkgbuild" => Self::Code,
                _ => Self::Other,
            },
        }
    }

    fn label(self) -> String {
        match self {
            Self::Image => tr!("artifacts.images"),
            Self::Log => tr!("artifacts.logs"),
            Self::Document => tr!("artifacts.documents"),
            Self::Data => tr!("artifacts.data"),
            Self::Code => tr!("artifacts.code"),
            Self::Other => tr!("artifacts.other"),
        }
    }
}

/// The picture as the agent saw it, which may since have changed on disk.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Snapshot {
    Blob(String),
    /// Pictures of older sessions sit inside the activity. They are large, so
    /// they stay there.
    Inline {
        activity_id: Uuid,
        index: usize,
    },
}

/// Something one activity read, before its place in the session is known.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Reading {
    path: Option<PathBuf>,
    name: String,
    kind: ArtifactKind,
    snapshot: Option<Snapshot>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Artifact {
    reading: Reading,
    /// Unix seconds, as close as the transcript records it.
    read_at: u64,
}

impl Artifact {
    /// The same file read twice is one entry, but another version of the same
    /// picture is another one.
    fn key(&self) -> (Option<&PathBuf>, Option<&Snapshot>) {
        (self.reading.path.as_ref(), self.reading.snapshot.as_ref())
    }

    fn picture(&self) -> Option<Picture> {
        if self.reading.kind != ArtifactKind::Image {
            return None;
        }
        match &self.reading.snapshot {
            Some(snapshot) => Some(Picture::Snapshot(snapshot.clone())),
            None => self.reading.path.clone().map(Picture::File),
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Picture {
    Snapshot(Snapshot),
    File(PathBuf),
}

/// What the background pass needs from an activity.
struct ReadingSource {
    activity_id: Uuid,
    /// The file a read tool named.
    path: Option<PathBuf>,
    command: Option<String>,
    snapshots: Vec<Snapshot>,
    title: String,
}

enum Thumbnail {
    Loading,
    Ready(Arc<gpui::RenderImage>),
    Unavailable,
}

pub(super) struct ArtifactsState {
    session_id: Option<Uuid>,
    /// Counts of blocks, activities, finished activities and messages at the
    /// last sync; the list only changes when one of them does.
    synced: Option<(usize, usize, usize, usize)>,
    readings: HashMap<Uuid, Vec<Reading>>,
    scanning: bool,
    /// Results for an earlier session are dropped.
    generation: u64,
    /// Newest first.
    entries: Vec<Artifact>,
    /// Indices into `entries` that pass the filter.
    rows: Vec<usize>,
    filter: Option<ArtifactKind>,
    cursor: usize,
    scroll: gpui::UniformListScrollHandle,
    scrollbar: Rc<ScrollbarState>,
    thumbnails: HashMap<Picture, Thumbnail>,
    thumbnail_loads: usize,
    home: Option<PathBuf>,
}

impl Default for ArtifactsState {
    fn default() -> Self {
        Self {
            session_id: None,
            synced: None,
            readings: HashMap::new(),
            scanning: false,
            generation: 0,
            entries: Vec::new(),
            rows: Vec::new(),
            filter: None,
            cursor: 0,
            scroll: gpui::UniformListScrollHandle::new(),
            scrollbar: ScrollbarState::new(),
            thumbnails: HashMap::new(),
            thumbnail_loads: 0,
            home: std::env::var_os("HOME").map(PathBuf::from),
        }
    }
}

impl ArtifactsState {
    fn reset(&mut self, session_id: Option<Uuid>, cx: &mut App) {
        for (_, thumbnail) in self.thumbnails.drain() {
            if let Thumbnail::Ready(image) = thumbnail {
                cx.defer(move |cx| cx.drop_image(image, None));
            }
        }
        // The filter stays: someone looking for pictures wants them in the
        // next session too.
        *self = Self {
            session_id,
            generation: self.generation.wrapping_add(1),
            filter: self.filter,
            ..Self::default()
        };
    }

    fn count(&self, kind: ArtifactKind) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.reading.kind == kind)
            .count()
    }

    /// The chosen filter, unless this session has nothing of that kind.
    fn active_filter(&self) -> Option<ArtifactKind> {
        self.filter.filter(|kind| self.count(*kind) > 0)
    }

    fn set_entries(&mut self, entries: Vec<Artifact>) {
        if self.entries == entries {
            return;
        }
        let scroll = self.scroll_handle();
        let offset = scroll.offset();
        let top = (-offset.y / px(ROW_HEIGHT)).max(0.0) as usize;
        let key_at = |row: usize| {
            self.rows
                .get(row)
                .map(|entry| self.entries[*entry].reading.clone())
        };
        // New entries arrive at the top; keep a scrolled list where it is.
        let anchor = (offset.y < px(0.0)).then(|| key_at(top)).flatten();
        let cursor = (self.cursor > 0).then(|| key_at(self.cursor)).flatten();
        self.entries = entries;
        self.refilter();
        let row_of = |reading: &Reading| {
            self.rows
                .iter()
                .position(|entry| self.entries[*entry].reading == *reading)
        };
        let anchor_row = anchor.as_ref().and_then(row_of);
        let cursor_row = cursor.as_ref().and_then(row_of);
        if let Some(row) = anchor_row {
            let moved = px((row as f32 - top as f32) * ROW_HEIGHT);
            scroll.set_offset(point(offset.x, offset.y - moved));
        }
        self.cursor = cursor_row.unwrap_or(0);
    }

    fn refilter(&mut self) {
        let filter = self.active_filter();
        self.rows = (0..self.entries.len())
            .filter(|entry| filter.is_none_or(|kind| self.entries[*entry].reading.kind == kind))
            .collect();
        self.cursor = 0;
        self.scroll_handle().set_offset(point(px(0.0), px(0.0)));
    }

    /// Shares its position with the list.
    fn scroll_handle(&self) -> ScrollHandle {
        self.scroll.0.borrow().base_handle.clone()
    }

    fn row(&self, row: usize) -> Option<&Artifact> {
        self.entries.get(*self.rows.get(row)?)
    }
}

fn reading_source(activity: &ActivityItem, workspace: Option<&Path>) -> ReadingSource {
    let path = (activity.kind == ActivityKind::FileRead && !activity.failed)
        .then_some(activity.display_target.as_deref())
        .flatten()
        .map(str::trim)
        // Long targets are shortened for display and name nothing.
        .filter(|target| !target.is_empty() && !target.ends_with('…'))
        .and_then(|target| {
            let path = Path::new(target);
            if path.is_absolute() {
                Some(normalized_path(path))
            } else {
                Some(normalized_path(&workspace?.join(path)))
            }
        });
    ReadingSource {
        activity_id: activity.id,
        path,
        command: (activity.kind == ActivityKind::Command)
            .then(|| activity.arguments.clone())
            .flatten(),
        snapshots: activity
            .image_urls
            .iter()
            .enumerate()
            .map(|(index, url)| {
                if url.starts_with("data:") {
                    Snapshot::Inline {
                        activity_id: activity.id,
                        index,
                    }
                } else {
                    Snapshot::Blob(url.clone())
                }
            })
            .collect(),
        title: single_line_label(activity.tool_name.as_deref().unwrap_or(&activity.title)),
    }
}

/// Touches the filesystem; `workspace` is `None` when the commands ran on
/// another machine, whose files cannot be checked from here.
fn readings_of(
    source: ReadingSource,
    workspace: Option<&Path>,
    home: Option<&Path>,
) -> Vec<Reading> {
    let file = |path: PathBuf, snapshot| Reading {
        name: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        kind: ArtifactKind::of(&path),
        path: Some(path),
        snapshot,
    };
    if let Some(path) = source.path {
        // The pages of a document may come back as pictures; it stays one entry.
        if ArtifactKind::of(&path) != ArtifactKind::Image || source.snapshots.is_empty() {
            return vec![file(path, None)];
        }
        return source
            .snapshots
            .into_iter()
            .map(|snapshot| file(path.clone(), Some(snapshot)))
            .collect();
    }
    let mut readings: Vec<Reading> = source
        .snapshots
        .into_iter()
        .map(|snapshot| Reading {
            path: None,
            name: source.title.clone(),
            kind: ArtifactKind::Image,
            snapshot: Some(snapshot),
        })
        .collect();
    if let (Some(command), Some(workspace)) = (source.command, workspace) {
        readings.extend(
            files_read_by_command(&command, workspace, home)
                .into_iter()
                .filter(|path| path.is_file())
                .map(|path| file(path, None)),
        );
    }
    readings
}

/// Everything read in the session, newest first.
///
/// Activities carry no time of their own, so an entry takes the latest time
/// known before it: a message, or a stretch of reasoning.
fn session_artifacts(
    session: &AgentSession,
    readings: &HashMap<Uuid, Vec<Reading>>,
) -> Vec<Artifact> {
    let mut blocks: Vec<_> = session.transcript_blocks.iter().collect();
    blocks.sort_by_key(|block| block.after_message);
    let mut messages = session.messages.iter().enumerate().peekable();
    let mut now = 0;
    let mut artifacts = Vec::new();
    for block in blocks {
        while let Some((_, message)) = messages.next_if(|(index, _)| *index < block.after_message) {
            now = now.max(message.created_at);
        }
        for activity in &block.activities {
            if let Some(reasoning) = &activity.reasoning {
                now = now.max(reasoning.finished_at_ms / 1_000);
            }
            for reading in readings.get(&activity.id).into_iter().flatten() {
                artifacts.push(Artifact {
                    reading: reading.clone(),
                    read_at: now,
                });
            }
        }
    }
    artifacts.reverse();
    let mut seen = HashSet::new();
    let keep: Vec<bool> = artifacts
        .iter()
        .map(|artifact| seen.insert(artifact.key()))
        .collect();
    let mut keep = keep.into_iter();
    artifacts.retain(|_| keep.next().unwrap_or(false));
    artifacts
}

fn home_relative(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn thumbnail(bytes: &[u8]) -> Option<Arc<gpui::RenderImage>> {
    let image = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let (width, height) = THUMBNAIL_PIXELS;
    // Icons are shown at their own size rather than blown up.
    let image = if image.width() > width || image.height() > height {
        image.thumbnail(width, height)
    } else {
        image
    };
    let mut pixels = image.into_rgba8();
    // GPUI uploads BGRA.
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(gpui::RenderImage::new(vec![image::Frame::new(
        pixels,
    )])))
}

/// Where the bytes of a picture are, ready to be fetched off the UI thread.
enum PictureSource {
    Reference(String),
    File(PathBuf),
}

impl PictureSource {
    fn load(self, daemon: &waku_client::DaemonSupervisor) -> Option<Arc<gpui::Image>> {
        match self {
            Self::Reference(url) if url.starts_with("data:") => decode_activity_image(&url),
            Self::Reference(reference) => {
                let format = image_format_for_name(&reference)?;
                let bytes =
                    waku_client::persistence::read_remote_reference(&reference, None, daemon)?;
                Some(Arc::new(gpui::Image::from_bytes(format, bytes)))
            }
            Self::File(path) => {
                let format = image_format_for_name(path.to_str()?)?;
                let bytes = std::fs::read(path).ok()?;
                Some(Arc::new(gpui::Image::from_bytes(format, bytes)))
            }
        }
    }
}

impl Waku {
    /// Brings the list up to date with the selected session. Runs every frame
    /// the surface is on screen, and only counts when nothing changed.
    fn sync_artifacts(&mut self, cx: &mut Context<Self>) {
        let session_id = self.state.selected_session;
        if self.artifacts.session_id != session_id {
            self.artifacts.reset(session_id, cx);
        }
        let Some(session) = self.selected_session() else {
            return;
        };
        let activities = || {
            session
                .transcript_blocks
                .iter()
                .flat_map(|block| &block.activities)
        };
        let counts = (
            session.transcript_blocks.len(),
            activities().count(),
            activities().filter(|activity| activity.complete).count(),
            session.messages.len(),
        );
        if self.artifacts.synced == Some(counts) {
            return;
        }

        let workspace = self.selected_workspace_path().map(Path::to_path_buf);
        let sources: Vec<_> = if self.artifacts.scanning {
            Vec::new()
        } else {
            activities()
                .filter(|activity| {
                    activity.complete && !self.artifacts.readings.contains_key(&activity.id)
                })
                .map(|activity| reading_source(activity, workspace.as_deref()))
                .collect()
        };
        let entries = session_artifacts(session, &self.artifacts.readings);
        self.artifacts.set_entries(entries);
        self.artifacts.synced = Some(counts);
        if sources.is_empty() {
            return;
        }

        self.artifacts.scanning = true;
        let generation = self.artifacts.generation;
        let workspace = workspace.filter(|_| !self.daemon.is_remote());
        let home = self.artifacts.home.clone();
        cx.spawn(async move |waku, cx| {
            let readings = cx
                .background_executor()
                .spawn(async move {
                    sources
                        .into_iter()
                        .map(|source| {
                            (
                                source.activity_id,
                                readings_of(source, workspace.as_deref(), home.as_deref()),
                            )
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = waku.update(cx, |waku, cx| {
                if waku.artifacts.generation != generation {
                    return;
                }
                waku.artifacts.scanning = false;
                waku.artifacts.readings.extend(readings);
                // Sync again: more may have finished in the meantime.
                waku.artifacts.synced = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn picture_source(&self, picture: &Picture) -> Option<PictureSource> {
        match picture {
            Picture::Snapshot(Snapshot::Blob(reference)) => {
                Some(PictureSource::Reference(reference.clone()))
            }
            Picture::Snapshot(Snapshot::Inline { activity_id, index }) => self
                .selected_session()?
                .transcript_blocks
                .iter()
                .flat_map(|block| &block.activities)
                .find(|activity| activity.id == *activity_id)?
                .image_urls
                .get(*index)
                .cloned()
                .map(PictureSource::Reference),
            Picture::File(path) => {
                (!self.daemon.is_remote()).then(|| PictureSource::File(path.clone()))
            }
        }
    }

    /// The thumbnail if it is in memory. A miss starts loading it, a few at a
    /// time; each one that lands redraws the list, which asks for the next.
    fn artifact_thumbnail(
        &mut self,
        picture: &Picture,
        cx: &mut Context<Self>,
    ) -> Option<Arc<gpui::RenderImage>> {
        match self.artifacts.thumbnails.get(picture) {
            Some(Thumbnail::Ready(image)) => return Some(image.clone()),
            Some(Thumbnail::Loading | Thumbnail::Unavailable) => return None,
            None if self.artifacts.thumbnail_loads >= MAX_THUMBNAIL_LOADS => return None,
            None => {}
        }
        let Some(source) = self.picture_source(picture) else {
            self.artifacts
                .thumbnails
                .insert(picture.clone(), Thumbnail::Unavailable);
            return None;
        };
        self.artifacts
            .thumbnails
            .insert(picture.clone(), Thumbnail::Loading);
        self.artifacts.thumbnail_loads += 1;
        let generation = self.artifacts.generation;
        let picture = picture.clone();
        let daemon = self.daemon.clone();
        cx.spawn(async move |waku, cx| {
            let image = cx
                .background_executor()
                .spawn(async move { thumbnail(source.load(&daemon)?.bytes()) })
                .await;
            let _ = waku.update(cx, |waku, cx| {
                if waku.artifacts.generation != generation {
                    return;
                }
                waku.artifacts.thumbnail_loads -= 1;
                waku.artifacts.thumbnails.insert(
                    picture,
                    image.map_or(Thumbnail::Unavailable, Thumbnail::Ready),
                );
                cx.notify();
            });
        })
        .detach();
        None
    }

    fn open_artifact(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(artifact) = self.artifacts.row(row).cloned() else {
            return;
        };
        let name = artifact.reading.name.clone();
        if let Some(picture) = artifact.picture() {
            self.open_artifact_picture(picture, name, window, cx);
            return;
        }
        let Some(path) = artifact.reading.path else {
            return;
        };
        let relative = self
            .selected_workspace_path()
            .and_then(|workspace| workspace_relative_file_path(workspace, &path));
        if self.daemon.is_remote() {
            match relative {
                Some(relative) => self.open_right_panel_file(relative, cx),
                None => {
                    self.show_toast(tr!("artifacts.remote", name = name));
                    cx.notify();
                }
            }
            return;
        }
        if !path.is_file() {
            self.show_toast(tr!("artifacts.missing", name = name));
            cx.notify();
            return;
        }
        // Pages are for looking at, not for reading their source.
        let is_page = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "html" | "htm" | "pdf"
                )
            });
        match relative {
            Some(relative) if !is_page => self.open_right_panel_file(relative, cx),
            _ => crate::platform::open_page_or_file(&path, cx),
        }
    }

    fn open_artifact_picture(
        &mut self,
        picture: Picture,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = self.picture_source(&picture);
        let daemon = self.daemon.clone();
        let window_handle = window.window_handle();
        cx.spawn(async move |waku, cx| {
            let image = cx
                .background_executor()
                .spawn(async move { source?.load(&daemon) })
                .await;
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = waku.update(cx, |waku, cx| match image {
                    Some(image) => waku.open_image_preview(image, name.into(), window, cx),
                    None => {
                        waku.show_toast(tr!("artifacts.image_unavailable", name = name));
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    pub(super) fn render_artifacts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.sync_artifacts(cx);
        if self.artifacts.entries.is_empty() {
            let title = if self.artifacts.scanning {
                tr!("artifacts.scanning")
            } else {
                tr!("artifacts.empty")
            };
            return self.render_right_panel_empty_message(
                title,
                tr!("artifacts.empty_description"),
                cx,
            );
        }
        let theme = Theme::current(cx);
        let focus = self.transcript_control_focus(LIST_FOCUS, cx);
        let focused = focus.is_focused(window);
        let entity = cx.entity().downgrade();
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(self.render_artifact_filters(cx))
            .child(
                div()
                    .id(LIST_FOCUS)
                    .track_focus(&focus)
                    .tab_index(0)
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .overflow_hidden()
                    .focus_visible(|style| style.border_1().border_color(theme.accent))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        this.artifacts_key_down(event, window, cx)
                    }))
                    .child(
                        gpui::uniform_list(
                            "artifacts-rows",
                            self.artifacts.rows.len(),
                            move |range, _, cx| {
                                let Some(entity) = entity.upgrade() else {
                                    return Vec::new();
                                };
                                entity.update(cx, |this, cx| {
                                    range
                                        .map(|row| this.render_artifact_row(row, focused, cx))
                                        .collect()
                                })
                            },
                        )
                        .track_scroll(&self.artifacts.scroll)
                        .size_full(),
                    )
                    .child(scrollbar::vertical(
                        &self.artifacts.scroll_handle(),
                        &self.artifacts.scrollbar,
                    )),
            )
    }

    fn render_artifact_filters(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        let active = self.artifacts.active_filter();
        let choices = std::iter::once((None, tr!("artifacts.all"), self.artifacts.entries.len()))
            .chain(ArtifactKind::ALL.into_iter().filter_map(|kind| {
                let count = self.artifacts.count(kind);
                (count > 0).then(|| (Some(kind), kind.label(), count))
            }))
            .collect::<Vec<_>>();
        let mut filters = div()
            .flex_none()
            .px(px(8.0))
            .py(px(8.0))
            .flex()
            .flex_wrap()
            .gap(px(4.0))
            .border_b_1()
            .border_color(theme.border);
        for (kind, label, count) in choices {
            let selected = kind == active;
            let id = format!("artifacts-filter-{kind:?}");
            let focus = self.transcript_control_focus(id.clone(), cx);
            filters = filters.child(
                div()
                    .id(SharedString::from(id))
                    .track_focus(&focus)
                    .tab_index(0)
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(if selected {
                        theme.border_strong
                    } else {
                        gpui::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_default()
                    .text_size(sp(12.5))
                    .text_color(if selected {
                        theme.text
                    } else {
                        theme.text_secondary
                    })
                    .when(selected, |chip| {
                        chip.bg(theme.overlay_strong)
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!selected, |chip| chip.hover(|chip| chip.bg(theme.overlay)))
                    .focus_visible(|style| style.border_color(theme.accent))
                    .child(label)
                    .child(
                        div()
                            .text_color(theme.text_tertiary)
                            .child(count.to_string()),
                    )
                    .on_activation(cx, move |this, _, cx| {
                        this.artifacts.filter = kind;
                        this.artifacts.refilter();
                        cx.notify();
                    }),
            );
        }
        filters
    }

    fn render_artifact_row(
        &mut self,
        row: usize,
        list_focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(artifact) = self.artifacts.row(row) else {
            return div().h(px(ROW_HEIGHT)).into_any_element();
        };
        let theme = Theme::current(cx);
        let name = artifact.reading.name.clone();
        let age = (artifact.read_at > 0)
            .then(|| format_time_ago(crate::model::unix_time().saturating_sub(artifact.read_at)));
        let icon_path = match &artifact.reading.path {
            Some(path) => file_icon_for_path(&path.to_string_lossy()),
            None => file_icon_for_path("picture.png"),
        };
        let full_path = artifact
            .reading
            .path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        let picture = artifact.picture();
        let directory = artifact.reading.path.as_ref().map(|path| {
            let directory = path.parent().unwrap_or(path);
            self.selected_workspace_path()
                .and_then(|workspace| workspace_relative_file_path(workspace, directory))
                .unwrap_or_else(|| home_relative(directory, self.artifacts.home.as_deref()))
        });
        let location = directory.unwrap_or_else(|| tr!("artifacts.from_tool"));
        let thumbnail = picture.and_then(|picture| self.artifact_thumbnail(&picture, cx));
        let cursor = list_focused && self.artifacts.cursor == row;

        div()
            .id(("artifact", row))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .cursor_default()
            .when(cursor, |row| row.bg(theme.overlay_strong))
            .when(!cursor, |row| row.hover(|row| row.bg(theme.overlay)))
            .when_some(full_path, |row, path| row.tooltip(Tooltip::text(path)))
            .child(
                div()
                    .w(px(THUMBNAIL_WIDTH))
                    .h(px(THUMBNAIL_HEIGHT))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .map(|frame| match thumbnail {
                        Some(image) => frame.child(
                            img(image)
                                .max_w_full()
                                .max_h_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                        None => frame.child(file_icon(icon_path, 18.0)),
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .truncate()
                            .text_size(sp(12.5))
                            .text_color(theme.text)
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(sp(11.5))
                            .text_color(theme.text_tertiary)
                            .child(location),
                    ),
            )
            .children(age.map(|age| {
                div()
                    .flex_none()
                    .text_size(sp(11.5))
                    .text_color(theme.text_tertiary)
                    .child(age)
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                let focus = this.transcript_control_focus(LIST_FOCUS, cx);
                focus.focus(window, cx);
                this.artifacts.cursor = row;
                this.open_artifact(row, window, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    fn artifacts_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.artifacts.rows.len();
        if rows == 0 || event.keystroke.modifiers.modified() {
            return;
        }
        let current = self.artifacts.cursor.min(rows - 1);
        let target = match event.keystroke.key.as_str() {
            "up" => current.saturating_sub(1),
            "down" => (current + 1).min(rows - 1),
            "home" => 0,
            "end" => rows - 1,
            "enter" | "space" => {
                self.open_artifact(current, window, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        self.artifacts.cursor = target;
        self.artifacts
            .scroll
            .scroll_to_item(target, gpui::ScrollStrategy::Nearest);
        cx.notify();
        cx.stop_propagation();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TranscriptBlock;

    fn read(path: &str, images: &[&str]) -> ActivityItem {
        let mut activity = ActivityItem::new(None, ActivityKind::FileRead, "Read", None, true)
            .with_image_urls(images.iter().map(|url| (*url).to_owned()).collect());
        activity.display_target = Some(path.to_owned());
        activity
    }

    fn command(command: &str) -> ActivityItem {
        let mut activity = ActivityItem::new(None, ActivityKind::Command, "Bash", None, true);
        activity.arguments = Some(command.to_owned());
        activity
    }

    fn session(messages: &[u64], blocks: Vec<(usize, Vec<ActivityItem>)>) -> AgentSession {
        let mut session = AgentSession::new(Uuid::new_v4(), crate::model::ProviderKind::Claude);
        for created_at in messages {
            let mut message = Message::new(MessageRole::Assistant, "text");
            message.created_at = *created_at;
            session.messages.push(message);
        }
        for (after_message, activities) in blocks {
            session.transcript_blocks.push(TranscriptBlock {
                after_message,
                turn_id: None,
                activities,
            });
        }
        session
    }

    fn artifacts(session: &AgentSession, workspace: &Path) -> Vec<Artifact> {
        let readings = session
            .transcript_blocks
            .iter()
            .flat_map(|block| &block.activities)
            .map(|activity| {
                let source = reading_source(activity, Some(workspace));
                (activity.id, readings_of(source, Some(workspace), None))
            })
            .collect();
        session_artifacts(session, &readings)
    }

    #[test]
    fn kinds_follow_the_file_name() {
        for (path, kind) in [
            ("/a/shot.PNG", ArtifactKind::Image),
            ("/a/build.log", ArtifactKind::Log),
            ("/a/app.log.1", ArtifactKind::Log),
            ("/var/log/syslog", ArtifactKind::Log),
            ("/tmp/tasks/b1.output", ArtifactKind::Log),
            ("/a/tool-results/b1.txt", ArtifactKind::Log),
            ("/a/README", ArtifactKind::Document),
            ("/a/notes.md", ArtifactKind::Document),
            ("/a/rows.jsonl", ArtifactKind::Data),
            ("/a/main.rs", ArtifactKind::Code),
            ("/a/blob.xyz", ArtifactKind::Other),
        ] {
            assert_eq!(ArtifactKind::of(Path::new(path)), kind, "{path}");
        }
    }

    #[test]
    fn newest_reading_comes_first_with_the_time_before_it() {
        let session = session(
            &[100, 200],
            vec![
                (2, vec![read("/a/late.png", &["waku-blob:2.png"])]),
                (
                    1,
                    vec![
                        read("/a/first.png", &["waku-blob:1.png"]),
                        read("notes.md", &[]),
                    ],
                ),
            ],
        );
        let found: Vec<_> = artifacts(&session, Path::new("/work"))
            .into_iter()
            .map(|artifact| (artifact.reading.path.unwrap(), artifact.read_at))
            .collect();
        assert_eq!(
            found,
            [
                (PathBuf::from("/a/late.png"), 200),
                (PathBuf::from("/work/notes.md"), 100),
                (PathBuf::from("/a/first.png"), 100),
            ]
        );
    }

    #[test]
    fn repeats_collapse_but_changed_pictures_stay() {
        let session = session(
            &[100, 200],
            vec![
                (
                    1,
                    vec![
                        read("/a/shot.png", &["waku-blob:1.png"]),
                        read("/a/notes.md", &[]),
                    ],
                ),
                (
                    2,
                    vec![
                        read("/a/shot.png", &["waku-blob:2.png"]),
                        read("/a/shot.png", &["waku-blob:2.png"]),
                        read("/a/notes.md", &[]),
                    ],
                ),
            ],
        );
        let found = artifacts(&session, Path::new("/work"));
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].reading.name, "notes.md");
        assert_eq!(found[0].read_at, 200);
        assert_eq!(found[2].read_at, 100);
    }

    #[test]
    fn commands_list_only_files_that_exist() {
        let directory = std::env::temp_dir().join(format!("waku-artifacts-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("run.log"), "x").unwrap();
        let session = session(
            &[100],
            vec![(1, vec![command("tail -5 run.log missing.log . 5")])],
        );
        let found = artifacts(&session, &directory);
        std::fs::remove_dir_all(&directory).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].reading.kind, ArtifactKind::Log);
    }

    #[test]
    fn tool_pictures_and_document_pages() {
        let mut screenshot = ActivityItem::new(None, ActivityKind::Tool, "Shot", None, true)
            .with_image_urls(vec!["data:image/png;base64,AAAA".into()]);
        screenshot.tool_name = Some("screenshot".into());
        let id = screenshot.id;
        let session = session(
            &[100],
            vec![(
                1,
                vec![
                    screenshot,
                    read("/a/paper.pdf", &["waku-blob:1.png", "waku-blob:2.png"]),
                ],
            )],
        );
        let found = artifacts(&session, Path::new("/work"));
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].reading.kind, ArtifactKind::Document);
        assert_eq!(found[1].reading.name, "screenshot");
        assert_eq!(
            found[1].reading.snapshot,
            Some(Snapshot::Inline {
                activity_id: id,
                index: 0
            })
        );
    }

    #[test]
    fn new_entries_leave_a_scrolled_list_in_place() {
        let mut activities = vec![read("/a/1.md", &[]), read("/a/2.md", &[])];
        let mut state = ArtifactsState::default();
        let list = |activities: &[ActivityItem]| {
            artifacts(
                &session(&[100], vec![(1, activities.to_vec())]),
                Path::new("/work"),
            )
        };
        state.set_entries(list(&activities));
        state.cursor = 1;
        state
            .scroll_handle()
            .set_offset(point(px(0.0), px(-ROW_HEIGHT - 5.0)));
        activities.push(read("/a/3.md", &[]));
        state.set_entries(list(&activities));
        assert_eq!(
            state.scroll_handle().offset().y,
            px(-2.0 * ROW_HEIGHT - 5.0)
        );
        assert_eq!(state.row(state.cursor).unwrap().reading.name, "1.md");
    }

    #[test]
    fn filter_falls_back_when_the_session_has_none_of_that_kind() {
        let session = session(&[100], vec![(1, vec![read("/a/notes.md", &[])])]);
        let mut state = ArtifactsState {
            filter: Some(ArtifactKind::Image),
            ..ArtifactsState::default()
        };
        state.set_entries(artifacts(&session, Path::new("/work")));
        assert_eq!(state.active_filter(), None);
        assert_eq!(state.rows, [0]);
    }

    #[test]
    fn thumbnails_shrink_and_swap_channels() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(1200, 400, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let image = thumbnail(&png).unwrap();
        assert_eq!(image.size(0).width.0, 120);
        assert_eq!(&image.as_bytes(0).unwrap()[..4], [30, 20, 10, 255]);
        assert!(thumbnail(b"not a picture").is_none());
    }
}
