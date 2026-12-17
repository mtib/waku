//! Follow the active Omarchy theme: its `colors.toml` becomes Waku's palette
//! and the terminal's ANSI colors. Absent the file, the stock palettes apply.

use std::path::PathBuf;

use gpui::{Hsla, rgb};
use parking_lot::RwLock;

use super::Theme;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    background: u32,
    card: u32,
    inset: u32,
    popover: u32,
    line: u32,
    foreground: u32,
    code: u32,
    accent: u32,
    muted: u32,
    red: u32,
    yellow: u32,
    green: u32,
    ansi: [u32; 16],
}

static ACTIVE: RwLock<Option<Colors>> = RwLock::new(None);

fn colors_path() -> Option<PathBuf> {
    Some(dirs::home_dir()?.join(".local/state/omarchy/current/theme/colors.toml"))
}

/// Re-read the theme file; true when the colors changed. A missing or
/// half-written file keeps the last good colors, because a theme switch
/// replaces the directory.
pub fn reload() -> bool {
    let Some(colors) = colors_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|source| Colors::parse(&source))
    else {
        return false;
    };
    let mut active = ACTIVE.write();
    let changed = *active != Some(colors);
    *active = Some(colors);
    changed
}

pub fn is_dark() -> Option<bool> {
    (*ACTIVE.read()).map(|colors| colors.is_dark())
}

/// The Omarchy palette, when its mode is the one being asked for.
pub fn theme(is_dark: bool) -> Option<Theme> {
    (*ACTIVE.read())
        .filter(|colors| colors.is_dark() == is_dark)
        .map(|colors| colors.theme())
}

pub fn ansi(is_dark: bool) -> Option<[u32; 16]> {
    (*ACTIVE.read())
        .filter(|colors| colors.is_dark() == is_dark)
        .map(|colors| colors.ansi)
}

fn channels(color: u32) -> [u32; 3] {
    [(color >> 16) & 0xff, (color >> 8) & 0xff, color & 0xff]
}

fn mix(from: u32, to: u32, amount: f32) -> u32 {
    channels(from)
        .into_iter()
        .zip(channels(to))
        .fold(0, |mixed, (from, to)| {
            let value = from as f32 + (to as f32 - from as f32) * amount;
            (mixed << 8) | value.round() as u32
        })
}

fn hsla(color: u32) -> Hsla {
    rgb(color).into()
}

fn is_gray(color: u32) -> bool {
    let channels = channels(color);
    channels.iter().max().unwrap() - channels.iter().min().unwrap() < 24
}

impl Colors {
    /// The file is flat `key = "#rrggbb"` lines, so this needs no TOML parser.
    fn parse(source: &str) -> Option<Self> {
        let get = |name: &str| {
            source.lines().find_map(|line| {
                let (key, value) = line.split_once('=')?;
                if key.trim() != name {
                    return None;
                }
                let hex = value.trim().trim_start_matches('"').strip_prefix('#')?;
                u32::from_str_radix(hex.get(..6)?, 16).ok()
            })
        };
        let background = get("background")?;
        let foreground = get("foreground")?;
        let named = |name: &str, index: usize, fallback: u32| {
            get(name)
                .or_else(|| get(&format!("color{index}")))
                .unwrap_or(fallback)
        };
        let muted = named("muted", 8, mix(background, foreground, 0.48));
        let red = named("red", 1, foreground);
        let green = named("green", 2, foreground);
        let yellow = named("yellow", 3, foreground);
        let blue = named("blue", 4, foreground);
        let magenta = named("magenta", 5, foreground);
        let cyan = named("cyan", 6, foreground);
        let popover = get("lighter_background").unwrap_or(mix(background, foreground, 0.10));
        let code = get("light_foreground").unwrap_or(foreground);
        Some(Self {
            background,
            foreground,
            card: get("dark_background").unwrap_or(mix(background, foreground, 0.035)),
            inset: get("darker_background").unwrap_or(mix(background, foreground, 0.027)),
            popover,
            line: get("selection").unwrap_or(mix(background, foreground, 0.10)),
            code,
            accent: get("accent").unwrap_or(blue),
            muted,
            red,
            yellow,
            green,
            ansi: [
                popover,
                red,
                green,
                yellow,
                blue,
                magenta,
                cyan,
                code,
                muted,
                named("bright_red", 9, red),
                named("bright_green", 10, green),
                named("bright_yellow", 11, yellow),
                named("bright_blue", 12, blue),
                named("bright_magenta", 13, magenta),
                named("bright_cyan", 14, cyan),
                named("bright_foreground", 15, foreground),
            ],
        })
    }

    fn is_dark(&self) -> bool {
        let luminance = |color| channels(color).iter().sum::<u32>();
        luminance(self.background) < luminance(self.foreground)
    }

    fn theme(&self) -> Theme {
        let background = hsla(self.background);
        let foreground = hsla(self.foreground);
        let accent = hsla(self.accent);
        let muted = hsla(self.muted);
        let line = hsla(self.line);
        // A grayscale theme has no red or green to tell diff sides apart, so
        // additions are lit and deletions recede.
        let grayscale = is_gray(self.red) && is_gray(self.green);
        Theme {
            is_dark: self.is_dark(),
            canvas: background,
            sidebar: background,
            sidebar_drag_background: background,
            sidebar_item_background: foreground.opacity(0.10),
            surface: background,
            raised: hsla(self.popover),
            composer: hsla(self.card),
            inset: hsla(self.inset),
            terminal: background,
            overlay: foreground.opacity(0.06),
            overlay_strong: foreground.opacity(0.14),

            border: line,
            border_strong: hsla(mix(self.background, self.muted, 0.55)),
            sidebar_border: line,

            text: foreground,
            text_secondary: hsla(mix(self.background, self.foreground, 0.68)),
            text_tertiary: muted,
            text_ghost: hsla(mix(self.background, self.foreground, 0.40)),

            accent,
            resize_handle: accent,
            gauge: accent,

            selection: accent.opacity(0.45),
            code_text: hsla(self.code),
            code_wash: foreground.opacity(0.10),

            inverse: foreground,
            on_inverse: background,

            warning: hsla(self.yellow),
            success: hsla(self.green),
            favorite: hsla(self.yellow),
            danger: hsla(self.red),
            danger_soft: hsla(self.red).opacity(0.14),

            diff_added: if grayscale {
                foreground
            } else {
                hsla(self.green)
            },
            diff_removed: if grayscale { muted } else { hsla(self.red) },
            monochrome: grayscale,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_flat_color_file() {
        let colors = Colors::parse(
            "mode = \"dark\"\nbackground = \"#000000\"\nforeground = \"#ffffff\"\nred = \"#a4a4a4\"\ncolor2 = \"#b6b6b6\"\n",
        )
        .unwrap();
        assert!(colors.is_dark());
        assert_eq!(colors.ansi[1], 0xa4a4a4);
        assert_eq!(colors.ansi[2], 0xb6b6b6);
        assert!(colors.theme().monochrome);
        assert!(Colors::parse("background = \"#000").is_none());
    }
}
