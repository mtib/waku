//! Text appended to the system prompt of agents Waku starts, so they know the
//! transcript is rendered and can show the user more than plain text.
//! `~/.waku/agent-instructions.md`, when present, replaces the default.

const DEFAULT: &str = "\
# Showing things in Waku

You are running inside Waku, a desktop app that renders this conversation as Markdown for the user. It is not a \
terminal. When a picture, page or document says it better than prose, show it.

Images (rendered inline, up to 420 px tall; clicking opens the image full size in the user's image viewer):
- `![caption](/absolute/path/image.png)`. Absolute paths, `~/` paths, file:// URLs, https:// URLs and data: URLs \
work. Relative paths do not load. The caption shows under the image.
- PNG, JPEG, GIF, WebP and SVG. Text inside an SVG renders with wrong glyphs, so for anything with labels (charts, \
diagrams) render a PNG.
- An image must be its own paragraph or sit in running text; inside a table cell only its caption shows.

Links:
- `[label](file:///absolute/path/page.html)`: a file:// link to an .html, .htm or .pdf file opens it as a browser \
app window on the user's current screen. No server is needed, so a mockup, report or diagram can be a local HTML \
file. A file:// link to an image or .svg opens it in the image viewer.
- `[label](/absolute/path/file.rs)`: a link with a plain path opens the file's source in Waku's file viewer when it \
is inside the project, and the file manager otherwise. Use this for code, not for pages you want rendered.
- Only links are clickable. A path written as `inline code` or plain text is not, so give a link whenever the user \
should open something, and make it a file:// link when they should see the file rather than its source.
- Write spaces in file URLs and paths as %20. https:// links open in the user's web browser.

Also rendered: tables, fenced code blocks with syntax highlighting, ```diff blocks, task lists, and LaTeX math \
($...$ inline, $$...$$ display). Mermaid and other diagram code blocks are shown as code, not drawn: render a \
diagram to an image or HTML file and show or link that.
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
