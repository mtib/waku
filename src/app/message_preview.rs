//! Where a very long message is cut until the reader asks for the rest.

/// Messages longer than this many characters start as a preview.
const PREVIEW_CHARS: usize = 2_000;

/// Byte length of the preview, or `None` when the message is short enough to
/// show whole.
///
/// Only the first [`PREVIEW_CHARS`] characters are ever inspected: visible rows
/// ask on every frame, and a streaming message must not move its cut as it
/// grows. The cut prefers a gap between Markdown blocks, then a line end, then
/// a word gap, as long as at least half of the preview survives.
pub(super) fn preview_end(text: &str) -> Option<usize> {
    if text.len() <= PREVIEW_CHARS {
        return None;
    }
    let limit = text.char_indices().nth(PREVIEW_CHARS)?.0;
    if text[limit..].trim_start().is_empty() {
        return None;
    }

    let head = &text[..limit];
    let mut block_gap = 0;
    let mut line_gap = 0;
    let mut fence: Option<(char, usize)> = None;
    let mut start = 0;
    for line in head.split_inclusive('\n') {
        line_gap = start;
        let marker = fence_marker(line);
        match fence {
            Some((open, width)) => {
                if marker.is_some_and(|(ch, run, rest)| {
                    ch == open && run >= width && rest.trim().is_empty()
                }) {
                    fence = None;
                }
            }
            None => {
                if let Some((ch, run, _)) = marker {
                    block_gap = start;
                    fence = Some((ch, run));
                } else if line.ends_with('\n') && line.trim().is_empty() {
                    block_gap = start;
                }
            }
        }
        start += line.len();
    }
    if head.ends_with('\n') {
        line_gap = limit;
    }

    let word_gap = head.rfind(char::is_whitespace).unwrap_or(0);
    let cut = [block_gap, line_gap, word_gap]
        .into_iter()
        .find(|gap| *gap >= limit / 2)
        .unwrap_or(limit);
    Some(cut)
}

/// The fence character, its run length and the rest of the line.
fn fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let line = line.trim_start();
    let ch = line.chars().next().filter(|ch| matches!(ch, '`' | '~'))?;
    let run = line.bytes().take_while(|byte| *byte == ch as u8).count();
    let rest = &line[run..];
    (run >= 3 && !(ch == '`' && rest.contains('`'))).then_some((ch, run, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_messages_are_shown_whole() {
        assert_eq!(preview_end(""), None);
        assert_eq!(preview_end(&"x".repeat(PREVIEW_CHARS)), None);
        // Counted in characters, not bytes.
        assert_eq!(preview_end(&"界".repeat(PREVIEW_CHARS)), None);
        let padded = format!("{}\n\n  ", "x".repeat(PREVIEW_CHARS));
        assert_eq!(preview_end(&padded), None);
    }

    #[test]
    fn the_cut_prefers_a_block_gap() {
        let first = "word ".repeat(300);
        let text = format!("{first}\n\n{}", "more\n".repeat(300));
        assert_eq!(&text[..preview_end(&text).unwrap()], format!("{first}\n"));
    }

    #[test]
    fn a_fence_is_left_whole_when_enough_text_precedes_it() {
        let intro = "word ".repeat(300);
        let text = format!("{intro}\n```rust\n{}```\n", "let x = 1;\n\n".repeat(200));
        assert_eq!(&text[..preview_end(&text).unwrap()], format!("{intro}\n"));
    }

    #[test]
    fn a_leading_long_fence_is_cut_at_a_line() {
        let text = format!("```\n{}```\n", "let x = 1;\n".repeat(400));
        let preview = &text[..preview_end(&text).unwrap()];
        assert!(preview.ends_with("let x = 1;\n"));
        assert!(preview.len() > PREVIEW_CHARS - 20);
    }

    #[test]
    fn unbroken_text_falls_back_to_words_then_characters() {
        let words = "word ".repeat(1_000);
        let preview = &words[..preview_end(&words).unwrap()];
        assert!(preview.ends_with("word"));

        let glyphs = "界".repeat(PREVIEW_CHARS + 1);
        assert_eq!(preview_end(&glyphs), Some(PREVIEW_CHARS * "界".len()));
    }

    #[test]
    fn the_cut_does_not_move_while_a_message_streams() {
        let text = "Some **bold** words.\n\n- item\n- item\n\n".repeat(200);
        let cut = preview_end(&text[..PREVIEW_CHARS + 1]);
        assert!(cut.is_some());
        for end in (PREVIEW_CHARS + 2..text.len()).step_by(97) {
            assert_eq!(preview_end(&text[..end]), cut);
        }
    }
}
