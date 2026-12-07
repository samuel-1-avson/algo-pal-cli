//! Theme palettes, semantic colour roles, and terminal capability fallbacks.
//!
//! The eight palettes are ported verbatim from the web reference
//! (`app/globals.css`, `[data-theme="..."]`) into `crates/ap-tui/themes/*.toml`
//! and embedded at compile time. Every file carries the same eleven semantic
//! slots: `bg`, `fg`, `muted`, `accent`, `up`, `down`, `warn`, `danger`,
//! `border`, `focus`, and `selection`.
//!
//! [`resolve`] is the pure seam between a palette and what a terminal can
//! actually paint. It applies [`NO_COLOR`](https://no-color.org/) and degrades
//! truecolor to 256 colours, then to the 16 ANSI colours, without ever
//! consulting a clock or touching the network. [`detect_color_capability`] and
//! [`detect_image_protocol`] take an injected environment lookup so both can be
//! tested without mutating process state.
//!
//! Colour is never the only signal: [`Movement::glyph`] and [`Movement::sign`]
//! pair every up/down role with `▲`/`▼` and `+`/`−`.
//!
//! `selection` in the web reference is a translucent `rgba()` value. Terminals
//! paint opaque cells, so each TOML stores the same colour composited over that
//! theme's background; the TOML comment records the source value.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;
use std::sync::OnceLock;

use ratatui::style::{Color, Style};
use serde::Deserialize;

/// Environment variable that selects a built-in theme by name.
pub const THEME_ENV: &str = "ALGO_PAL_THEME";

/// Environment variable that requests monochrome output when non-empty.
pub const NO_COLOR_ENV: &str = "NO_COLOR";

/// One of the eight built-in palettes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeName {
    /// Dark slate with an emerald accent.
    #[default]
    Obsidian,
    /// Light, paper-like palette with near-black accents.
    Alabaster,
    /// Warm amber-on-black CRT palette.
    Amber,
    /// Green phosphor terminal palette.
    Green,
    /// Neutral monochrome palette.
    Mono,
    /// Blue-and-cyan DOS palette.
    Dos,
    /// Cool blue palette with an amber accent (Nordic Cyan).
    Cyber,
    /// Maximum-contrast black, white, and yellow palette.
    Contrast,
}

impl ThemeName {
    /// Every built-in theme in display order.
    pub const ALL: [Self; 8] = [
        Self::Obsidian,
        Self::Alabaster,
        Self::Amber,
        Self::Green,
        Self::Mono,
        Self::Dos,
        Self::Cyber,
        Self::Contrast,
    ];

    /// The stable lowercase id used in TOML files and `ALGO_PAL_THEME`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Obsidian => "obsidian",
            Self::Alabaster => "alabaster",
            Self::Amber => "amber",
            Self::Green => "green",
            Self::Mono => "mono",
            Self::Dos => "dos",
            Self::Cyber => "cyber",
            Self::Contrast => "contrast",
        }
    }

    /// The human-readable label used by the theme picker.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Obsidian => "Obsidian",
            Self::Alabaster => "Alabaster Light",
            Self::Amber => "Amber CRT",
            Self::Green => "Phosphor",
            Self::Mono => "Mono Slate",
            Self::Dos => "DOS Blue",
            Self::Cyber => "Nordic Cyan",
            Self::Contrast => "High Contrast",
        }
    }

    /// Position in [`Self::ALL`], used to index the embedded theme array.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Obsidian => 0,
            Self::Alabaster => 1,
            Self::Amber => 2,
            Self::Green => 3,
            Self::Mono => 4,
            Self::Dos => 5,
            Self::Cyber => 6,
            Self::Contrast => 7,
        }
    }
}

impl fmt::Display for ThemeName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for ThemeName {
    type Err = ThemeError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let normalised = value.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|name| name.as_str() == normalised)
            .ok_or_else(|| ThemeError::UnknownName(value.trim().to_owned()))
    }
}

/// One opaque 8-bit-per-channel colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rgb {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
}

impl Rgb {
    /// Builds a colour from its three channels.
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parses `#rrggbb` or `rrggbb` (case-insensitive).
    ///
    /// Alpha is deliberately rejected: a terminal cell is opaque, and the
    /// theme files carry pre-composited selection colours.
    #[must_use]
    pub fn from_hex(value: &str) -> Option<Self> {
        let digits = value.strip_prefix('#').unwrap_or(value);
        if digits.len() != 6 || !digits.is_ascii() {
            return None;
        }
        let r = u8::from_str_radix(&digits[0..2], 16).ok()?;
        let g = u8::from_str_radix(&digits[2..4], 16).ok()?;
        let b = u8::from_str_radix(&digits[4..6], 16).ok()?;
        Some(Self { r, g, b })
    }

    /// Formats the colour as `#rrggbb`.
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// The exact truecolor value.
    #[must_use]
    pub const fn to_color(self) -> Color {
        Color::Rgb(self.r, self.g, self.b)
    }

    /// The nearest entry in the xterm 256-colour cube, as an index.
    ///
    /// Greys use the dedicated 24-step ramp; everything else snaps to the
    /// 6×6×6 cube. This is the standard xterm mapping and is deterministic, so
    /// a degradation never changes between frames.
    #[must_use]
    pub fn to_ansi256(self) -> u8 {
        if self.r == self.g && self.g == self.b {
            if self.r < 8 {
                return 16;
            }
            if self.r > 248 {
                return 231;
            }
            let step = (u16::from(self.r) - 8) * 24 / 247;
            return u8::try_from(232 + step).unwrap_or(231);
        }
        let quantise = |channel: u8| u16::from(channel) * 5 / 255;
        let index = 16 + 36 * quantise(self.r) + 6 * quantise(self.g) + quantise(self.b);
        u8::try_from(index).unwrap_or(231)
    }

    /// The nearest of the 16 standard ANSI colours.
    ///
    /// Uses squared Euclidean distance in RGB space with a fixed table, so the
    /// result is deterministic and always one of the named basic colours.
    #[must_use]
    pub fn to_ansi16(self) -> Color {
        const PALETTE: [(u8, u8, u8); 16] = [
            (0, 0, 0),
            (128, 0, 0),
            (0, 128, 0),
            (128, 128, 0),
            (0, 0, 128),
            (128, 0, 128),
            (0, 128, 128),
            (192, 192, 192),
            (128, 128, 128),
            (255, 0, 0),
            (0, 255, 0),
            (255, 255, 0),
            (0, 0, 255),
            (255, 0, 255),
            (0, 255, 255),
            (255, 255, 255),
        ];
        const COLORS: [Color; 16] = [
            Color::Black,
            Color::Red,
            Color::Green,
            Color::Yellow,
            Color::Blue,
            Color::Magenta,
            Color::Cyan,
            Color::Gray,
            Color::DarkGray,
            Color::LightRed,
            Color::LightGreen,
            Color::LightYellow,
            Color::LightBlue,
            Color::LightMagenta,
            Color::LightCyan,
            Color::White,
        ];

        let mut best = 0;
        let mut best_distance = u32::MAX;
        for (index, (r, g, b)) in PALETTE.iter().enumerate() {
            let dr = i32::from(self.r) - i32::from(*r);
            let dg = i32::from(self.g) - i32::from(*g);
            let db = i32::from(self.b) - i32::from(*b);
            let distance = u32::try_from(dr * dr + dg * dg + db * db).unwrap_or(u32::MAX);
            if distance < best_distance {
                best_distance = distance;
                best = index;
            }
        }
        COLORS[best]
    }
}

/// A semantic colour slot shared by every theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorRole {
    /// Page background.
    Bg,
    /// Primary foreground text.
    Fg,
    /// Secondary or de-emphasised text.
    Muted,
    /// Brand and primary-action accent.
    Accent,
    /// Positive price movement and success.
    Up,
    /// Negative price movement and losses.
    Down,
    /// Caution that is not yet a failure.
    Warn,
    /// Destructive or critical state.
    Danger,
    /// Unfocused pane borders and separators.
    Border,
    /// Focused border and keyboard ring.
    Focus,
    /// Selected row or text background.
    Selection,
}

impl ColorRole {
    /// Every slot, in the order the theme files declare them.
    pub const ALL: [Self; 11] = [
        Self::Bg,
        Self::Fg,
        Self::Muted,
        Self::Accent,
        Self::Up,
        Self::Down,
        Self::Warn,
        Self::Danger,
        Self::Border,
        Self::Focus,
        Self::Selection,
    ];

    /// The stable TOML key for this slot.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Bg => "bg",
            Self::Fg => "fg",
            Self::Muted => "muted",
            Self::Accent => "accent",
            Self::Up => "up",
            Self::Down => "down",
            Self::Warn => "warn",
            Self::Danger => "danger",
            Self::Border => "border",
            Self::Focus => "focus",
            Self::Selection => "selection",
        }
    }
}

/// The eleven colours of one theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Page background.
    pub bg: Rgb,
    /// Primary foreground text.
    pub fg: Rgb,
    /// Secondary or de-emphasised text.
    pub muted: Rgb,
    /// Brand and primary-action accent.
    pub accent: Rgb,
    /// Positive price movement and success.
    pub up: Rgb,
    /// Negative price movement and losses.
    pub down: Rgb,
    /// Caution that is not yet a failure.
    pub warn: Rgb,
    /// Destructive or critical state.
    pub danger: Rgb,
    /// Unfocused pane borders and separators.
    pub border: Rgb,
    /// Focused border and keyboard ring.
    pub focus: Rgb,
    /// Selected row or text background.
    pub selection: Rgb,
}

impl Palette {
    /// Reads one slot by role.
    #[must_use]
    pub const fn get(&self, role: ColorRole) -> Rgb {
        match role {
            ColorRole::Bg => self.bg,
            ColorRole::Fg => self.fg,
            ColorRole::Muted => self.muted,
            ColorRole::Accent => self.accent,
            ColorRole::Up => self.up,
            ColorRole::Down => self.down,
            ColorRole::Warn => self.warn,
            ColorRole::Danger => self.danger,
            ColorRole::Border => self.border,
            ColorRole::Focus => self.focus,
            ColorRole::Selection => self.selection,
        }
    }
}

/// A named palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    name: ThemeName,
    palette: Palette,
}

impl Theme {
    /// Builds a theme from a name and an explicit palette.
    #[must_use]
    pub const fn new(name: ThemeName, palette: Palette) -> Self {
        Self { name, palette }
    }

    /// The stable theme id.
    #[must_use]
    pub const fn name(&self) -> ThemeName {
        self.name
    }

    /// The human-readable label.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        self.name.label()
    }

    /// The semantic palette.
    #[must_use]
    pub const fn palette(&self) -> &Palette {
        &self.palette
    }

    /// Reads one semantic slot.
    #[must_use]
    pub const fn get(&self, role: ColorRole) -> Rgb {
        self.palette.get(role)
    }

    /// Parses one embedded TOML theme document.
    ///
    /// # Errors
    ///
    /// Returns [`ThemeError::Toml`] when a required slot is missing, an unknown
    /// key is present, the name is not one of the eight palettes, or a colour
    /// is not a six-digit hex string.
    pub fn from_toml(source: &str) -> Result<Self, ThemeError> {
        let file: ThemeFile = toml::from_str(source)?;
        let ThemeFile {
            name,
            bg,
            fg,
            muted,
            accent,
            up,
            down,
            warn,
            danger,
            border,
            focus,
            selection,
        } = file;

        let parse = |slot: &'static str, value: &str| {
            Rgb::from_hex(value).ok_or_else(|| ThemeError::Colour {
                theme: name,
                slot,
                value: value.to_owned(),
            })
        };

        Ok(Self {
            name,
            palette: Palette {
                bg: parse(ColorRole::Bg.key(), &bg)?,
                fg: parse(ColorRole::Fg.key(), &fg)?,
                muted: parse(ColorRole::Muted.key(), &muted)?,
                accent: parse(ColorRole::Accent.key(), &accent)?,
                up: parse(ColorRole::Up.key(), &up)?,
                down: parse(ColorRole::Down.key(), &down)?,
                warn: parse(ColorRole::Warn.key(), &warn)?,
                danger: parse(ColorRole::Danger.key(), &danger)?,
                border: parse(ColorRole::Border.key(), &border)?,
                focus: parse(ColorRole::Focus.key(), &focus)?,
                selection: parse(ColorRole::Selection.key(), &selection)?,
            },
        })
    }

    /// One built-in theme by name.
    ///
    /// The embedded documents are validated by the crate's tests; if a future
    /// edit breaks one, this falls back to a readable monochrome palette
    /// instead of panicking inside a render pass.
    #[must_use]
    pub fn builtin(name: ThemeName) -> &'static Self {
        &Self::all()[name.index()]
    }

    /// Every built-in theme in [`ThemeName::ALL`] order.
    #[must_use]
    pub fn all() -> &'static [Self] {
        static BUILTINS: OnceLock<[Theme; 8]> = OnceLock::new();
        BUILTINS
            .get_or_init(|| {
                ThemeName::ALL.map(|name| {
                    Self::from_toml(builtin_source(name)).unwrap_or_else(|_| Self::monochrome(name))
                })
            })
            .as_slice()
    }

    /// Rejects duplicate theme names.
    ///
    /// # Errors
    ///
    /// Returns [`ThemeError::DuplicateName`] when two entries share a name.
    pub fn validate(themes: &[Self]) -> Result<(), ThemeError> {
        let mut seen = BTreeSet::new();
        for theme in themes {
            if !seen.insert(theme.name) {
                return Err(ThemeError::DuplicateName(theme.name));
            }
        }
        Ok(())
    }

    /// The readable fallback used only when an embedded document is corrupt.
    fn monochrome(name: ThemeName) -> Self {
        let white = Rgb::new(0xff, 0xff, 0xff);
        let grey = Rgb::new(0x80, 0x80, 0x80);
        let black = Rgb::new(0, 0, 0);
        Self {
            name,
            palette: Palette {
                bg: black,
                fg: white,
                muted: grey,
                accent: white,
                up: white,
                down: white,
                warn: white,
                danger: white,
                border: grey,
                focus: white,
                selection: grey,
            },
        }
    }
}

/// The deserialised shape of one theme file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    name: ThemeName,
    bg: String,
    fg: String,
    muted: String,
    accent: String,
    up: String,
    down: String,
    warn: String,
    danger: String,
    border: String,
    focus: String,
    selection: String,
}

/// Returns the embedded TOML source for one built-in theme.
fn builtin_source(name: ThemeName) -> &'static str {
    match name {
        ThemeName::Obsidian => include_str!("../themes/obsidian.toml"),
        ThemeName::Alabaster => include_str!("../themes/alabaster.toml"),
        ThemeName::Amber => include_str!("../themes/amber.toml"),
        ThemeName::Green => include_str!("../themes/green.toml"),
        ThemeName::Mono => include_str!("../themes/mono.toml"),
        ThemeName::Dos => include_str!("../themes/dos.toml"),
        ThemeName::Cyber => include_str!("../themes/cyber.toml"),
        ThemeName::Contrast => include_str!("../themes/contrast.toml"),
    }
}

/// Errors from loading or validating a theme.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ThemeError {
    /// The TOML document is malformed or missing a required slot.
    #[error("invalid theme TOML: {0}")]
    Toml(#[from] toml::de::Error),
    /// A slot value is not a six-digit hex colour.
    #[error("theme `{theme}` slot `{slot}` has invalid colour `{value}`")]
    Colour {
        /// The theme that failed to parse.
        theme: ThemeName,
        /// The semantic slot key.
        slot: &'static str,
        /// The rejected value.
        value: String,
    },
    /// Two themes in one set share a name.
    #[error("duplicate theme name `{0}`")]
    DuplicateName(ThemeName),
    /// A theme name was not one of the eight built-ins.
    #[error(
        "unknown theme `{0}`; expected obsidian, alabaster, amber, green, mono, dos, cyber, or contrast"
    )]
    UnknownName(String),
}

/// What colour depth the terminal can paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorCapability {
    /// 24-bit RGB.
    TrueColor,
    /// The xterm 256-colour palette.
    Ansi256,
    /// The 16 standard ANSI colours.
    Ansi16,
    /// No colour at all.
    Monochrome,
}

impl ColorCapability {
    /// Whether this capability can express any colour.
    #[must_use]
    pub const fn colors(self) -> bool {
        !matches!(self, Self::Monochrome)
    }

    /// The stable name used in diagnostics.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::TrueColor => "truecolor",
            Self::Ansi256 => "ansi256",
            Self::Ansi16 => "ansi16",
            Self::Monochrome => "monochrome",
        }
    }
}

/// How the renderer should resolve a theme for the current terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolveOptions {
    /// Disable every colour while keeping glyph, sign, and bold cues.
    pub no_color: bool,
    /// The maximum colour depth the terminal can paint.
    pub capability: ColorCapability,
}

impl ResolveOptions {
    /// Builds explicit options.
    #[must_use]
    pub const fn new(no_color: bool, capability: ColorCapability) -> Self {
        Self {
            no_color,
            capability,
        }
    }

    /// Reads `NO_COLOR`, `COLORTERM`, and `TERM` from the process environment.
    #[must_use]
    pub fn from_env() -> Self {
        let capability = detect_color_capability(|key| std::env::var(key).ok());
        Self {
            no_color: no_color_requested(std::env::var(NO_COLOR_ENV).ok().as_deref()),
            capability,
        }
    }
}

impl Default for ResolveOptions {
    /// Truecolor with colour enabled; [`Self::from_env`] is the real default.
    fn default() -> Self {
        Self::new(false, ColorCapability::TrueColor)
    }
}

/// A theme plus the concrete colours the current terminal can paint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTheme {
    theme: Theme,
    no_color: bool,
    capability: ColorCapability,
}

impl ResolvedTheme {
    /// The source palette.
    #[must_use]
    pub const fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Whether any colour will be painted.
    #[must_use]
    pub const fn colors_enabled(&self) -> bool {
        !self.no_color && self.capability.colors()
    }

    /// The effective colour depth.
    #[must_use]
    pub const fn capability(&self) -> ColorCapability {
        self.capability
    }

    /// The colour for one semantic role, or `None` when colour is disabled.
    ///
    /// The returned colour is already degraded to the resolved capability, so
    /// a caller never has to wonder whether truecolor reached the terminal.
    #[must_use]
    pub fn color(&self, role: ColorRole) -> Option<Color> {
        if !self.colors_enabled() {
            return None;
        }
        let rgb = self.theme.get(role);
        Some(match self.capability {
            ColorCapability::TrueColor => rgb.to_color(),
            ColorCapability::Ansi256 => Color::Indexed(rgb.to_ansi256()),
            ColorCapability::Ansi16 => rgb.to_ansi16(),
            ColorCapability::Monochrome => return None,
        })
    }

    /// A foreground-only style for one semantic role.
    #[must_use]
    pub fn style(&self, role: ColorRole) -> Style {
        self.color(role)
            .map_or_else(Style::default, |color| Style::default().fg(color))
    }

    /// A style combining a foreground role and a background role.
    #[must_use]
    pub fn style_with_bg(&self, foreground: ColorRole, background: ColorRole) -> Style {
        let mut style = Style::default();
        if let Some(color) = self.color(foreground) {
            style = style.fg(color);
        }
        if let Some(color) = self.color(background) {
            style = style.bg(color);
        }
        style
    }

    /// The selected-row style: primary text over the selection colour.
    #[must_use]
    pub fn selection_style(&self) -> Style {
        self.style_with_bg(ColorRole::Fg, ColorRole::Selection)
    }

    /// The style attached to an up/down/flat change.
    #[must_use]
    pub fn movement_style(&self, movement: Movement) -> Style {
        self.style(movement.role())
    }
}

/// Resolves a palette to the concrete styles a terminal can paint.
///
/// Pure: the same `(theme, options)` pair always produces the same result.
#[must_use]
pub fn resolve(theme: &Theme, options: ResolveOptions) -> ResolvedTheme {
    ResolvedTheme {
        theme: theme.clone(),
        no_color: options.no_color,
        capability: options.capability,
    }
}

/// The process-wide theme selection, resolved once on first render.
///
/// `ALGO_PAL_THEME` picks one of the eight built-ins; an unknown value falls
/// back to [`ThemeName::Obsidian`]. `NO_COLOR` and the terminal colour depth
/// are read once at the same time, so every frame uses one consistent setting.
#[must_use]
pub fn active() -> &'static ResolvedTheme {
    static ACTIVE: OnceLock<ResolvedTheme> = OnceLock::new();
    ACTIVE.get_or_init(|| {
        let options = ResolveOptions::from_env();
        let name = std::env::var(THEME_ENV)
            .ok()
            .and_then(|value| value.parse::<ThemeName>().ok())
            .unwrap_or_default();
        resolve(Theme::builtin(name), options)
    })
}

/// `NO_COLOR` semantics: present and non-empty disables colour.
///
/// Per <https://no-color.org/>, the value is not interpreted; an empty string
/// does not count as present.
#[must_use]
pub fn no_color_requested(value: Option<&str>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

/// Detects the colour depth from an injected environment lookup.
///
/// Precedence: `NO_COLOR` → `COLORTERM` → modern terminal markers → `TERM`
/// (`-256color`) → 16 colours. `TERM=dumb` is monochrome. The lookup closure
/// keeps the function pure and lets tests avoid mutating the process.
#[must_use]
pub fn detect_color_capability<F>(lookup: F) -> ColorCapability
where
    F: Fn(&str) -> Option<String>,
{
    let variable = |key: &str| lookup(key);
    if no_color_requested(variable(NO_COLOR_ENV).as_deref()) {
        return ColorCapability::Monochrome;
    }

    let colorterm = variable("COLORTERM")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(colorterm.as_str(), "truecolor" | "24bit") {
        return ColorCapability::TrueColor;
    }

    if variable("WT_SESSION").is_some_and(|value| !value.is_empty()) {
        return ColorCapability::TrueColor;
    }

    let term = variable("TERM").unwrap_or_default().to_ascii_lowercase();
    if term == "dumb" {
        return ColorCapability::Monochrome;
    }

    let program = variable("TERM_PROGRAM")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(
        program.as_str(),
        "wezterm" | "kitty" | "ghostty" | "vscode" | "iterm.app"
    ) {
        return ColorCapability::TrueColor;
    }
    if ["kitty", "wezterm", "ghostty", "alacritty"]
        .iter()
        .any(|marker| term.contains(marker))
    {
        return ColorCapability::TrueColor;
    }

    if term.contains("256color") {
        return ColorCapability::Ansi256;
    }
    ColorCapability::Ansi16
}

/// The image protocol a terminal speaks, when one can be detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageProtocol {
    /// The Kitty graphics protocol (also used by `WezTerm` and Ghostty).
    Kitty,
    /// The iTerm2 inline-image protocol.
    Iterm2,
    /// The sixel bitmap protocol.
    Sixel,
    /// No supported protocol; callers must keep the text fallback.
    None,
}

impl ImageProtocol {
    /// Whether high-resolution images can be drawn.
    #[must_use]
    pub const fn supports_images(self) -> bool {
        !matches!(self, Self::None)
    }

    /// The stable protocol name used in diagnostics.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Kitty => "kitty",
            Self::Iterm2 => "iterm2",
            Self::Sixel => "sixel",
            Self::None => "none",
        }
    }
}

/// Detects an image protocol from an injected environment lookup.
///
/// This is capability detection only: no image dependency is pulled in, and an
/// unrecognised terminal answers [`ImageProtocol::None`] so every caller falls
/// back to the normal text renderer.
#[must_use]
pub fn detect_image_protocol<F>(lookup: F) -> ImageProtocol
where
    F: Fn(&str) -> Option<String>,
{
    let variable = |key: &str| lookup(key);
    let term = variable("TERM").unwrap_or_default().to_ascii_lowercase();
    let program = variable("TERM_PROGRAM")
        .unwrap_or_default()
        .to_ascii_lowercase();

    if variable("KITTY_WINDOW_ID").is_some_and(|value| !value.is_empty())
        || term.contains("kitty")
        || matches!(program.as_str(), "wezterm" | "ghostty" | "kitty")
    {
        return ImageProtocol::Kitty;
    }
    if program == "iterm.app"
        || variable("LC_TERMINAL").is_some_and(|value| value.eq_ignore_ascii_case("iterm2"))
    {
        return ImageProtocol::Iterm2;
    }
    if term.contains("sixel") || term.contains("mlterm") || term.contains("foot") {
        return ImageProtocol::Sixel;
    }
    ImageProtocol::None
}

/// The process environment's image-protocol capability.
#[must_use]
pub fn detect_image_protocol_from_env() -> ImageProtocol {
    detect_image_protocol(|key| std::env::var(key).ok())
}

/// Direction of a price or metric change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Movement {
    /// An increase.
    Up,
    /// A decrease.
    Down,
    /// No change.
    Flat,
}

impl Movement {
    /// The non-colour glyph paired with the movement.
    #[must_use]
    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Up => "▲",
            Self::Down => "▼",
            Self::Flat => "=",
        }
    }

    /// The signed prefix used next to a number.
    #[must_use]
    pub const fn sign(self) -> &'static str {
        match self {
            Self::Up => "+",
            Self::Down => "-",
            Self::Flat => "",
        }
    }

    /// The short word, for screen-reader-friendly output.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Flat => "flat",
        }
    }

    /// The semantic role that colours this movement.
    #[must_use]
    pub const fn role(self) -> ColorRole {
        match self {
            Self::Up => ColorRole::Up,
            Self::Down => ColorRole::Down,
            Self::Flat => ColorRole::Muted,
        }
    }
}
