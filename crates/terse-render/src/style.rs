//! Document typography, measure, and vertical rhythm in logical pixels.
//!
//! A block owns its line boxes; two adjacent blocks share exactly one gap.
//! All fields are plain values decoupled from any persistence layer.

use crate::text::Family;
use magimark::BlockKind;

/// Default body font size in logical pixels (ADR-0012).
pub const DEFAULT_FONT_SIZE: f32 = 16.0;
/// Floor for body and code font sizes in logical pixels.
pub const MIN_FONT_SIZE: f32 = 12.0;
/// Default vertical page inset above the first block and below the last.
pub const DEFAULT_PAGE_INSET_Y: f32 = 32.0;

pub const BODY_WEIGHT: f32 = 400.0;
pub const BOLD_WEIGHT: f32 = 700.0;
const HEADING_WEIGHT: f32 = 600.0;
const HEADING_SCALE: [f32; 6] = [1.375, 1.25, 1.125, 1.0625, 1.0, 1.0];

/// Generic body font family passed to the text shaper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontFamily {
    #[default]
    Sans,
    Serif,
    Mono,
}

impl FontFamily {
    pub fn to_optics(self) -> Family {
        match self {
            FontFamily::Sans => Family::OPTICS_TEXT_FAMILY_SANS,
            FontFamily::Serif => Family::OPTICS_TEXT_FAMILY_SERIF,
            FontFamily::Mono => Family::OPTICS_TEXT_FAMILY_MONO,
        }
    }
}

/// Pure visual and typographic configuration for Markdown rendering.
///
/// Split internally into layout-affecting fields (which require block relayout
/// when changed) and paint-only fields (`accent_quotes`, `code_background`,
/// which preserve the retained layout cache).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DocumentStyle {
    /// Body prose size in logical pixels.
    pub font_size: f32,
    /// Proportional / monospace body family.
    pub body_font: FontFamily,
    /// Body prose line-height multiplier (e.g. `1.5`).
    pub line_height: f32,
    /// When `false`, cap the centered column at `44 * font_size`; when `true`,
    /// fill the available viewport width minus horizontal insets.
    pub wide_page: bool,
    /// Use tighter heading scales (half-step emphasis).
    pub compact_headings: bool,
    /// Paint blockquote rules with `DocumentTheme::accent` instead of `quote_rule`.
    pub accent_quotes: bool,
    /// Paint shaded cards behind fenced code and display-math blocks.
    pub code_background: bool,
    /// Top and bottom vertical padding in logical pixels.
    pub page_inset_y: f32,
    /// Optional fixed horizontal inset. `None` uses the responsive page margin
    /// `(viewport * 0.045).clamp(16.0, 32.0)`.
    pub page_inset_x: Option<f32>,
}

impl Default for DocumentStyle {
    fn default() -> Self {
        Self {
            font_size: DEFAULT_FONT_SIZE,
            body_font: FontFamily::Sans,
            line_height: 1.5,
            wide_page: false,
            compact_headings: false,
            accent_quotes: false,
            code_background: true,
            page_inset_y: DEFAULT_PAGE_INSET_Y,
            page_inset_x: None,
        }
    }
}

impl DocumentStyle {
    /// Flush, full-width configuration suited to embedded cards, chat messages,
    /// tooltips, or panels where the parent container already supplies padding.
    pub fn embedded() -> Self {
        Self {
            wide_page: true,
            page_inset_y: 0.0,
            page_inset_x: Some(0.0),
            ..Self::default()
        }
    }

    /// True when changing from `self` to `other` alters text shaping, wrapping,
    /// or block coordinates (requiring relayout). Paint-only preferences return
    /// `false` so retained blocks are reused untouched (`[INV-BLOCK-12]`).
    pub fn layout_changed(&self, other: &Self) -> bool {
        self.body_font != other.body_font
            || self.font_size != other.font_size
            || self.line_height != other.line_height
            || self.wide_page != other.wide_page
            || self.compact_headings != other.compact_headings
            || self.page_inset_y != other.page_inset_y
            || self.page_inset_x != other.page_inset_x
    }
}

/// Compute `(page_x, page_w)` for `viewport` width under `style`.
///
/// A continuous measure keeps margins stable across window breakpoints.
/// At 16 px, 44 em accommodates about 80 monospace columns plus both insets.
pub fn column(viewport: f32, style: &DocumentStyle) -> (f32, f32) {
    let inset = match style.page_inset_x {
        Some(px) => px.max(0.0),
        None => (viewport * 0.045).clamp(16.0, 32.0),
    };
    let available = (viewport - 2.0 * inset).max(1.0);
    let width = if style.wide_page {
        available
    } else {
        available.min(44.0 * style.font_size)
    };
    ((viewport - width) * 0.5, width)
}

/// Derived font size, line height, and base weight for one [`BlockKind`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockMetrics {
    pub size: f32,
    pub line_h: f32,
    pub weight: f32,
}

/// Derive block-level typography metrics for `kind` under `style`.
pub fn metrics(kind: BlockKind, style: &DocumentStyle) -> BlockMetrics {
    let body = style.font_size;
    let (size, leading, weight) = match kind {
        BlockKind::Heading { level } => {
            let scale = HEADING_SCALE[level.clamp(1, 6) as usize - 1];
            let emphasis = if style.compact_headings { 0.5 } else { 1.0 };
            let size = body * (1.0 + (scale - 1.0) * emphasis);
            (size, 1.4, HEADING_WEIGHT)
        }
        BlockKind::Code | BlockKind::Math => ((body * 0.875).max(MIN_FONT_SIZE), 1.5, BODY_WEIGHT),
        _ => (body, style.line_height, BODY_WEIGHT),
    };
    BlockMetrics {
        size,
        line_h: size * leading,
        weight,
    }
}

/// Keep short inline code fragments close to the surrounding x-height.
pub fn inline_code_size(size: f32) -> f32 {
    (size * 0.9375).max(MIN_FONT_SIZE)
}

/// Compact size for fence labels and header bands.
pub fn fence_size(code_size: f32) -> f32 {
    (code_size * 0.75).max(11.0)
}

/// Vertical rhythm class of a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spacing {
    Blank,
    Heading,
    List,
    Quote,
    Group,
    Prose,
}

impl Spacing {
    pub fn of(kind: BlockKind, source: &str, has_media: bool) -> Self {
        match kind {
            BlockKind::Paragraph if source.trim().is_empty() => Self::Blank,
            BlockKind::Heading { .. } => Self::Heading,
            _ if has_media => Self::Group,
            BlockKind::Bullet | BlockKind::Ordered | BlockKind::Task { .. } => Self::List,
            BlockKind::Quote => Self::Quote,
            BlockKind::Code | BlockKind::Math | BlockKind::Table | BlockKind::Divider => {
                Self::Group
            }
            BlockKind::Paragraph => Self::Prose,
        }
    }

    pub fn gap_to(self, next: Self, body: f32) -> f32 {
        use Spacing::*;
        let em = match (self, next) {
            // A blank source row already supplies one full line of space.
            (Blank, _) | (_, Blank) => 0.0,
            (_, Heading) => 1.25,
            (_, Group) | (Group, _) => 1.0,
            (Heading, _) => 0.5,
            (List, List) | (Quote, Quote) => 0.125,
            // Pasted lines are individual source blocks, even in a single paragraph.
            _ => 0.25,
        };
        body * em
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_is_continuous_centered_and_respects_zoom_and_wide_mode() {
        for font_size in [12., 16., 17., 28.] {
            for wide_page in [false, true] {
                let style = DocumentStyle {
                    font_size,
                    wide_page,
                    ..Default::default()
                };
                let mut previous = 0.;
                for w in 160..=2400 {
                    let (margin, width) = column(w as f32, &style);
                    assert!(margin >= 16. && width > 0.);
                    assert!((margin * 2. + width - w as f32).abs() < 0.001);
                    if w > 160 {
                        assert!((0.0..=1.001).contains(&(width - previous)));
                    }
                    previous = width;
                }
                assert_eq!(previous, if wide_page { 2336. } else { 44. * font_size });
            }
        }
    }

    #[test]
    fn embedded_style_fills_exact_viewport_without_margins() {
        let style = DocumentStyle::embedded();
        assert_eq!(column(320.0, &style), (0.0, 320.0));
        assert_eq!(style.page_inset_y, 0.0);
    }

    #[test]
    fn heading_hierarchy_is_relative_and_never_smaller_than_body() {
        for font_size in [12., 16., 28.] {
            let normal = DocumentStyle {
                font_size,
                ..Default::default()
            };
            let compact = DocumentStyle {
                compact_headings: true,
                ..normal
            };
            let mut previous = f32::INFINITY;
            for level in 1..=6 {
                let kind = BlockKind::Heading { level };
                let size = metrics(kind, &normal).size;
                assert!((font_size..=size).contains(&metrics(kind, &compact).size));
                assert!(size <= previous);
                previous = size;
            }
        }
    }

    #[test]
    fn code_tracks_font_size_independently_of_prose_leading() {
        for (font_size, expected) in [(12., MIN_FONT_SIZE), (16., 14.), (28., 24.5)] {
            for line_height in [1.4, 1.5, 1.7, 2.0] {
                let style = DocumentStyle {
                    font_size,
                    line_height,
                    ..DocumentStyle::default()
                };
                let code = metrics(BlockKind::Code, &style);
                assert_eq!(code.size, expected);
                assert_eq!(code.line_h, code.size * 1.5);
                assert_eq!(
                    metrics(BlockKind::Paragraph, &style).line_h,
                    font_size * line_height
                );
            }
        }
    }

    #[test]
    fn adjacent_blocks_share_one_scaled_gap() {
        use Spacing::*;
        for body in [12., 16., 28.] {
            for (left, right, em) in [
                (Heading, Prose, 0.5),
                (Prose, Heading, 1.25),
                (Heading, Group, 1.),
                (Group, Group, 1.),
                (Group, Prose, 1.),
                (Quote, Quote, 0.125),
                (List, List, 0.125),
                (Prose, Prose, 0.25),
                (Group, Blank, 0.),
                (Blank, Heading, 0.),
                (Blank, Group, 0.),
            ] {
                assert_eq!(left.gap_to(right, body), body * em);
            }
        }
    }
}
