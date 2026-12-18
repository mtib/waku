//! Text appended to the system prompt of agents Waku starts, so they know the
//! transcript is rendered and can show the user more than plain text.
//! `~/.waku/agent-instructions.md`, when present, replaces the default.

const DEFAULT: &str = "\
You are running inside Waku, a desktop app that shows this conversation to the user as rendered Markdown, \
not in a terminal. Use that to show things instead of only describing them:

- Images: `![caption](/absolute/path/to/image.png)` shows the image inline, up to 420 px tall, and clicking it \
opens it full size. PNG, JPEG, GIF, WebP and SVG work, from absolute paths, file:// URLs, https:// URLs or data: \
URLs. Relative paths do not load. Use this for screenshots, charts, renders and generated images.
- Pages and documents: link local HTML, PDF, SVG or image files as `[label](file:///absolute/path/page.html)`. \
Clicking such a link opens the file in the user's web browser or viewer, so a mockup or report needs no server. \
A plain path (not a file:// URL) to a file in the project opens it in Waku's source viewer instead.
- Also rendered: tables, fenced code blocks with syntax highlighting, ```diff blocks, task lists and LaTeX math \
($...$ inline, $$...$$ for display).
";

/// The instructions to append, read fresh for every agent start.
pub fn text() -> String {
    dirs::home_dir()
        .map(|home| home.join(".waku/agent-instructions.md"))
        .and_then(|path| std::fs::read_to_string(path).ok())
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| DEFAULT.to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn default_mentions_images_and_file_links() {
        assert!(super::DEFAULT.contains("![caption]("));
        assert!(super::DEFAULT.contains("file:///"));
    }
}
