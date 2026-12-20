//! Text selection spanning many painted text elements.
//!
//! GPUI has no built-in selection for text. Zed's markdown selects
//! continuously because its whole document is one element over one text model;
//! the transcript instead renders a *tree* of text elements inside a
//! virtualized list, so this module rebuilds that continuity.
//!
//! Every frame the renderer registers each painted text element in paint order
//! — which is document order — into a [`SelectionRegistry`]. A drag anchored in
//! one element resolves against that registry into per-element [`Span`]s:
//! partial in the anchor and head elements, whole for everything between. The
//! wash paints per element from its span, and copy joins the spans in order.
//!
//! This half is pure and gpui-free so it can be unit-tested; the geometry and
//! mouse listeners live in [`super::render`].

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

/// Stable identity for one painted text element. `row` scopes it to a
/// transcript row so ids survive virtualized remounts; `index` orders elements
/// within that row.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TextKey {
    pub row: Rc<str>,
    pub index: usize,
}

impl TextKey {
    pub fn new(row: impl Into<Rc<str>>, index: usize) -> Self {
        Self {
            row: row.into(),
            index,
        }
    }
}

/// One element's slice of the selection, in document order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Span {
    pub key: TextKey,
    /// Selected byte range of the element's flat text.
    pub range: Range<usize>,
    /// The element's full flat text. Snapshotted when the drag resolves, so
    /// copy still works after the element scrolls out of the registry.
    pub text: Rc<str>,
    /// True when this element starts a new block, so joined copy inserts a
    /// paragraph break rather than a single newline.
    pub block_break: bool,
}

/// What a drag extends by: characters after a single click, whole words
/// after a double click, whole lines after a triple click.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Granularity {
    #[default]
    Character,
    Word,
    Line,
}

/// Where a drag is anchored: the range the mouse-down selected (empty for a
/// single click; the word or line for a double or triple click) and how the
/// moving end snaps. Dragging never shrinks the selection below this range.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DragAnchor {
    pub range: Range<usize>,
    pub granularity: Granularity,
}

/// The selection state for one transcript.
#[derive(Debug, Default)]
pub struct Selection {
    /// Element that owns the drag: where the mouse went down.
    anchor: Option<TextKey>,
    /// What the mouse-down selected within the anchor element.
    drag: DragAnchor,
    dragging: bool,
    /// Resolved spans in document order. Empty until a drag moves.
    spans: Vec<Span>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.spans.iter().all(|span| span.range.is_empty())
    }

    /// Begin a drag anchored at `offset` in `key`.
    pub fn begin(&mut self, key: TextKey, offset: usize) {
        self.anchor = Some(key);
        self.drag = DragAnchor {
            range: offset..offset,
            granularity: Granularity::Character,
        };
        self.dragging = true;
        self.spans.clear();
    }

    /// Begin with an immediate span: double- or triple-click in one element.
    /// A following drag keeps the whole span and extends by `granularity`.
    pub fn begin_with_span(
        &mut self,
        key: TextKey,
        text: Rc<str>,
        range: Range<usize>,
        granularity: Granularity,
    ) {
        self.anchor = Some(key.clone());
        self.drag = DragAnchor {
            range: range.clone(),
            granularity,
        };
        self.dragging = true;
        self.spans = vec![Span {
            key,
            range,
            text,
            block_break: false,
        }];
    }

    /// The live drag's anchor, if `key` owns the drag.
    pub fn drag_anchor(&self, key: &TextKey) -> Option<&DragAnchor> {
        (self.dragging && self.anchor.as_ref() == Some(key)).then_some(&self.drag)
    }

    pub fn anchor(&self) -> Option<&TextKey> {
        self.anchor.as_ref()
    }

    /// Replace the resolved spans. True when they changed and a repaint is due.
    pub fn set_spans(&mut self, spans: Vec<Span>) -> bool {
        if self.spans == spans {
            return false;
        }
        self.spans = spans;
        true
    }

    /// Finish `key`'s drag. Returns the selected text when non-empty.
    pub fn end_drag(&mut self, key: &TextKey) -> Option<String> {
        if self.anchor.as_ref() != Some(key) || !self.dragging {
            return None;
        }
        self.dragging = false;
        if self.is_empty() {
            self.clear();
            return None;
        }
        Some(self.text())
    }

    pub fn clear(&mut self) {
        self.anchor = None;
        self.drag = DragAnchor::default();
        self.dragging = false;
        self.spans.clear();
    }

    /// The wash range for `key` this frame. `None` means nothing to paint.
    pub fn wash_range(&self, key: &TextKey) -> Option<Range<usize>> {
        self.spans
            .iter()
            .find(|span| span.key == *key && !span.range.is_empty())
            .map(|span| span.range.clone())
    }

    /// The full selected text, or `None` when nothing is selected.
    pub fn selected_text(&self) -> Option<String> {
        (!self.is_empty()).then(|| self.text())
    }

    /// The full selected text, spans joined in document order.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let mut has_span = false;
        for span in &self.spans {
            if has_span {
                out.push('\n');
                if span.block_break {
                    out.push('\n');
                }
            }
            out.push_str(&span.text[span.range.clone()]);
            has_span = true;
        }
        out
    }
}

/// One painted text element as seen by the current frame. `G` carries whatever
/// geometry the renderer needs to hit-test it — a `TextLayout` in practice, and
/// `()` in tests, which keeps this module free of any UI dependency.
#[derive(Clone, Debug)]
pub struct RegisteredText<G = ()> {
    pub key: TextKey,
    pub text: Rc<str>,
    /// True when this element begins a markdown block, for copy spacing.
    pub block_break: bool,
    pub geometry: G,
}

/// The frame's document-ordered text elements. Paint order is document order,
/// so the renderer simply pushes as it paints and clears at the frame's start.
///
/// Holding the geometry here — rather than in each element's own closures — is
/// what lets the transcript install exactly one set of mouse listeners per
/// frame instead of three per painted text element.
#[derive(Debug)]
pub struct SelectionRegistry<G = ()> {
    entries: Vec<RegisteredText<G>>,
}

impl<G> Default for SelectionRegistry<G> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<G> SelectionRegistry<G> {
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn push(&mut self, entry: RegisteredText<G>) {
        self.entries.push(entry);
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[RegisteredText<G>] {
        &self.entries
    }

    pub fn position(&self, key: &TextKey) -> Option<usize> {
        self.entries.iter().position(|entry| entry.key == *key)
    }

    /// Resolve a selection between two `(element index, byte offset)` points
    /// into per-element spans. Either direction works; empty slices are
    /// skipped, and the first span never carries a block break.
    pub fn resolve(&self, a: (usize, usize), b: (usize, usize)) -> Vec<Span> {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        let mut spans = Vec::new();
        let last = self.entries.len().saturating_sub(1);
        for index in start.0..=end.0.min(last) {
            let entry = &self.entries[index];
            let from = if index == start.0 { start.1 } else { 0 };
            let to = if index == end.0 {
                end.1
            } else {
                entry.text.len()
            };
            let from = clamp_boundary(&entry.text, from);
            let to = clamp_boundary(&entry.text, to);
            // A fully crossed empty code line carries no glyph range to wash,
            // but keeping its span preserves the blank line when copying.
            let crossed_empty = entry.text.is_empty() && index > start.0 && index < end.0;
            if from < to || crossed_empty {
                spans.push(Span {
                    key: entry.key.clone(),
                    range: from..to,
                    text: entry.text.clone(),
                    block_break: entry.block_break && !spans.is_empty(),
                });
            }
        }
        spans
    }
}

impl<G> SelectionRegistry<G> {
    /// Resolve a live drag from the anchor element at `anchor_index` to the
    /// mouse at `head`. The anchor's whole range stays selected, and after a
    /// double or triple click the moving end snaps outward to the word or
    /// line under the mouse, in whichever direction the drag goes.
    pub fn resolve_drag(
        &self,
        anchor_index: usize,
        anchor: &DragAnchor,
        head: (usize, usize),
    ) -> Vec<Span> {
        let snapped =
            self.entries
                .get(head.0)
                .map_or(head.1..head.1, |entry| match anchor.granularity {
                    Granularity::Character => head.1..head.1,
                    Granularity::Word => word_range(&entry.text, head.1),
                    Granularity::Line => line_range(&entry.text, head.1),
                });
        let anchor_start = (anchor_index, anchor.range.start);
        let anchor_end = (anchor_index, anchor.range.end);
        if head >= anchor_start {
            self.resolve(anchor_start, anchor_end.max((head.0, snapped.end)))
        } else {
            self.resolve((head.0, snapped.start), anchor_end)
        }
    }
}

/// Clamp a byte offset into `text` and snap it down to a char boundary. Mouse
/// hit-testing lands on boundaries already; this guards the arithmetic paths.
fn clamp_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Shared handles the renderer clones into paint closures.
pub struct SelectionState<G = ()> {
    pub selection: Rc<RefCell<Selection>>,
    pub registry: Rc<RefCell<SelectionRegistry<G>>>,
}

impl<G> Clone for SelectionState<G> {
    fn clone(&self) -> Self {
        Self {
            selection: self.selection.clone(),
            registry: self.registry.clone(),
        }
    }
}

impl<G> Default for SelectionState<G> {
    fn default() -> Self {
        Self {
            selection: Rc::default(),
            registry: Rc::default(),
        }
    }
}

impl<G> SelectionState<G> {
    /// Drop both the persisted spans and this frame's hit-test geometry.
    pub fn clear(&self) {
        self.selection.borrow_mut().clear();
        self.registry.borrow_mut().clear();
    }
}

/// Byte range around `offset` for a double click: a word-ish run, or the
/// single non-space character under the cursor.
pub fn word_range(text: &str, offset: usize) -> Range<usize> {
    let offset = clamp_boundary(text, offset);
    let is_word = |ch: char| ch.is_alphanumeric() || ch == '_';
    let before = text[..offset].chars().next_back();
    let at = text[offset..].chars().next();

    if !at.is_some_and(is_word) && !before.is_some_and(is_word) {
        return match at {
            Some(ch) if !ch.is_whitespace() => offset..offset + ch.len_utf8(),
            _ => offset..offset,
        };
    }
    let start = text[..offset]
        .char_indices()
        .rev()
        .take_while(|(_, ch)| is_word(*ch))
        .last()
        .map_or(offset, |(index, _)| index);
    let end = text[offset..]
        .char_indices()
        .take_while(|(_, ch)| is_word(*ch))
        .last()
        .map_or(offset, |(index, ch)| offset + index + ch.len_utf8());
    start..end
}

/// Byte range of the logical line containing `offset`, for a triple click.
pub fn line_range(text: &str, offset: usize) -> Range<usize> {
    let offset = clamp_boundary(text, offset);
    let start = text[..offset].rfind('\n').map_or(0, |newline| newline + 1);
    let end = text[offset..]
        .find('\n')
        .map_or(text.len(), |newline| offset + newline);
    start..end
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry(entries: &[(&str, &str)]) -> SelectionRegistry {
        // Geometry defaults to `()` here: resolve() is pure index arithmetic.
        let mut registry = SelectionRegistry::default();
        for (index, (row, text)) in entries.iter().enumerate() {
            registry.push(RegisteredText {
                key: TextKey::new(*row, index),
                text: Rc::from(*text),
                block_break: index > 0,
                geometry: (),
            });
        }
        registry
    }

    fn sample() -> SelectionRegistry {
        registry(&[
            ("r1", "first paragraph"),
            ("r1", "second"),
            ("r2", "third one"),
        ])
    }

    fn selected(registry: &SelectionRegistry, spans: &[Span]) -> Vec<String> {
        let _ = registry;
        spans
            .iter()
            .map(|span| span.text[span.range.clone()].to_owned())
            .collect()
    }

    #[test]
    fn resolves_within_one_element() {
        let registry = sample();
        let spans = registry.resolve((0, 6), (0, 15));
        assert_eq!(selected(&registry, &spans), vec!["paragraph"]);
        // Direction does not matter.
        assert_eq!(registry.resolve((0, 15), (0, 6)), spans);
    }

    #[test]
    fn resolves_across_elements_covering_middles_whole() {
        let registry = sample();
        let spans = registry.resolve((0, 6), (2, 5));
        assert_eq!(
            selected(&registry, &spans),
            vec!["paragraph", "second", "third"]
        );
        // A bottom-up drag resolves identically.
        assert_eq!(registry.resolve((2, 5), (0, 6)), spans);
    }

    #[test]
    fn resolve_clamps_offsets_and_indexes() {
        let registry = sample();
        let spans = registry.resolve((0, 0), (99, 999));
        assert_eq!(
            selected(&registry, &spans),
            vec!["first paragraph", "second", "third one"]
        );
    }

    #[test]
    fn resolve_snaps_offsets_to_char_boundaries() {
        let registry = registry(&[("r1", "héllo")]);
        // Byte 2 is inside the 'é'; snapping down keeps the slice valid.
        let spans = registry.resolve((0, 2), (0, 5));
        assert_eq!(spans[0].range.start, 1);
        assert!(!spans.is_empty());
    }

    #[test]
    fn drag_lifecycle_and_copy_joining() {
        let registry = sample();
        let mut selection = Selection::default();
        let anchor = TextKey::new("r1", 0);

        selection.begin(anchor.clone(), 6);
        assert_eq!(
            selection.drag_anchor(&anchor),
            Some(&DragAnchor {
                range: 6..6,
                granularity: Granularity::Character
            })
        );
        assert_eq!(selection.drag_anchor(&TextKey::new("r1", 1)), None);

        let spans = registry.resolve((0, 6), (1, 6));
        assert!(selection.set_spans(spans.clone()));
        // An unchanged resolve must not force a repaint.
        assert!(!selection.set_spans(spans));

        assert_eq!(selection.wash_range(&anchor), Some(6..15));
        assert_eq!(selection.wash_range(&TextKey::new("r1", 1)), Some(0..6));
        assert_eq!(selection.wash_range(&TextKey::new("r2", 2)), None);

        // Elements starting a new block join with a paragraph break.
        assert_eq!(
            selection.end_drag(&anchor).as_deref(),
            Some("paragraph\n\nsecond")
        );
        assert_eq!(selection.text(), "paragraph\n\nsecond");

        // A mouse-down outside every text element clears the settled selection.
        selection.clear();
        assert!(selection.is_empty());
        assert_eq!(selection.anchor(), None);
    }

    #[test]
    fn line_oriented_copy_uses_single_newlines_and_preserves_blank_rows() {
        let registry = registry(&[("line-1", "one"), ("line-2", ""), ("line-3", "two")]);
        let mut selection = Selection::default();
        selection.set_spans(registry.resolve((0, 0), (2, 3)));

        // The fixture marks later elements as block starts; Review overrides
        // that flag because every registered element is one logical code line.
        for span in &mut selection.spans {
            span.block_break = false;
        }
        assert_eq!(selection.text(), "one\n\ntwo");
    }

    #[test]
    fn a_click_without_movement_clears_on_release() {
        let mut selection = Selection::default();
        let key = TextKey::new("r1", 0);
        selection.begin(key.clone(), 3);
        assert_eq!(selection.end_drag(&key), None);
        assert!(selection.is_empty());
        assert_eq!(selection.anchor(), None);
    }

    #[test]
    fn double_and_triple_click_spans() {
        let mut selection = Selection::default();
        let key = TextKey::new("r1", 0);
        let text: Rc<str> = Rc::from("hello world");
        selection.begin_with_span(key.clone(), text.clone(), 6..11, Granularity::Word);
        assert_eq!(selection.wash_range(&key), Some(6..11));
        assert_eq!(selection.end_drag(&key).as_deref(), Some("world"));
    }

    #[test]
    fn dragging_after_a_double_click_keeps_the_word_and_extends_by_words() {
        let registry = registry(&[
            ("r1", "let foo_bar = compute(value);"),
            ("r1", "return foo_bar + other;"),
        ]);
        // Double click on "compute" (14..21).
        let anchor = DragAnchor {
            range: 14..21,
            granularity: Granularity::Word,
        };
        let text_of = |spans: Vec<Span>| selected(&registry, &spans).join("|");

        // Inside the word itself: still the whole word.
        assert_eq!(
            text_of(registry.resolve_drag(0, &anchor, (0, 16))),
            "compute"
        );
        // Rightward, ending mid-word: the whole word under the mouse joins.
        assert_eq!(
            text_of(registry.resolve_drag(0, &anchor, (0, 24))),
            "compute(value"
        );
        // Leftward: the double-clicked word stays selected.
        assert_eq!(
            text_of(registry.resolve_drag(0, &anchor, (0, 6))),
            "foo_bar = compute"
        );
        // Across elements, both ways.
        assert_eq!(
            text_of(registry.resolve_drag(0, &anchor, (1, 9))),
            "compute(value);|return foo_bar"
        );

        // A single-click drag is unchanged: character precise from the click.
        let click = DragAnchor {
            range: 16..16,
            granularity: Granularity::Character,
        };
        assert_eq!(
            text_of(registry.resolve_drag(0, &click, (0, 6))),
            "o_bar = co"
        );
        assert_eq!(
            text_of(registry.resolve_drag(0, &click, (0, 24))),
            "mpute(va"
        );
    }

    #[test]
    fn dragging_after_a_triple_click_extends_by_lines() {
        let registry = registry(&[("r1", "one\ntwo\nthree")]);
        let anchor = DragAnchor {
            range: 4..7,
            granularity: Granularity::Line,
        };
        let spans = registry.resolve_drag(0, &anchor, (0, 9));
        assert_eq!(selected(&registry, &spans), vec!["two\nthree"]);
        let spans = registry.resolve_drag(0, &anchor, (0, 1));
        assert_eq!(selected(&registry, &spans), vec!["one\ntwo"]);
    }

    #[test]
    fn word_ranges_follow_word_characters() {
        let text = "let foo_bar = 12;";
        assert_eq!(word_range(text, 5), 4..11);
        assert_eq!(word_range(text, 4), 4..11);
        assert_eq!(word_range(text, 11), 4..11);
        assert_eq!(word_range(text, 15), 14..16);
        assert_eq!(&text[word_range(text, 12)], "=");
        assert_eq!(word_range(text, 3), 0..3);

        // Mid-character offsets snap down rather than panicking.
        let unicode = "héllo wörld";
        assert_eq!(&unicode[word_range(unicode, 2)], "héllo");
    }

    #[test]
    fn line_ranges_cover_the_surrounding_logical_line() {
        let text = "first line\nsecond line\nthird";
        assert_eq!(line_range(text, 3), 0..10);
        assert_eq!(line_range(text, 15), 11..22);
        assert_eq!(line_range(text, text.len()), 23..28);
    }

    #[test]
    fn registry_positions_survive_rebuilds() {
        let mut registry = SelectionRegistry::default();
        registry.push(RegisteredText {
            key: TextKey::new("row-a", 0),
            text: Rc::from("a"),
            block_break: false,
            geometry: (),
        });
        assert_eq!(registry.position(&TextKey::new("row-a", 0)), Some(0));
        assert_eq!(registry.position(&TextKey::new("row-b", 0)), None);
        registry.clear();
        assert!(registry.is_empty());
        assert_eq!(registry.position(&TextKey::new("row-a", 0)), None);
    }
}
