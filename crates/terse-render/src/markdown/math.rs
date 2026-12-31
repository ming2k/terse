//! 2D display-math (`$$...$$`) measurement and GPU painting.

use magimark::math::{MathNode, parse_display_math};
use optics_gfx::Encoder;

use crate::color::Rgba;
use crate::text::{Family, Style, TextEngine};
use crate::theme::DocumentTheme;

const MATH_PAD_V: f32 = 12.0;
const MATH_LINE_GAP: f32 = 8.0;

/// One measured line of an unfocused display-math block (`$$...$$`).
#[derive(Debug, Clone)]
pub struct LaidMathLine {
    pub nodes: Vec<MathNode>,
    pub w: f32,
    pub asc: f32,
    pub y_off: f32,
}

/// Rendered centered formula preview for an unfocused `BlockKind::Math` block.
#[derive(Debug, Clone)]
pub struct LaidMath {
    pub lines: Vec<LaidMathLine>,
    pub size: f32,
    pub total_h: f32,
}

#[derive(Debug, Clone, Copy)]
struct MathBox {
    w: f32,
    asc: f32,
    desc: f32,
}

fn math_style_italic(size: f32, color: Rgba) -> Style {
    Style::new(size, color.to_packed())
        .with_family(Family::OPTICS_TEXT_FAMILY_SERIF)
        .with_italic(true)
}

fn math_style_roman(size: f32, color: Rgba) -> Style {
    Style::new(size, color.to_packed()).with_family(Family::OPTICS_TEXT_FAMILY_SERIF)
}

pub(crate) fn layout_display_math(
    engine: &TextEngine,
    latex: &str,
    base_size: f32,
    max_w: f32,
) -> LaidMath {
    let parsed = parse_display_math(latex);
    let max_line_w = parsed
        .iter()
        .map(|nodes| measure_math_nodes(engine, nodes, base_size).w)
        .fold(0.0f32, f32::max);
    // Scale down wide equations proportionally so they never overflow the card.
    let size = if max_w > 0.0 && max_line_w > max_w {
        (base_size * (max_w / max_line_w)).max(11.0)
    } else {
        base_size
    };

    let mut lines = Vec::with_capacity(parsed.len());
    let mut y_off = MATH_PAD_V;
    for (idx, nodes) in parsed.into_iter().enumerate() {
        if idx > 0 {
            y_off += MATH_LINE_GAP;
        }
        let b = measure_math_nodes(engine, &nodes, size);
        let asc = b.asc.max(size * 0.9);
        let desc = b.desc.max(size * 0.35);
        let h = asc + desc;
        lines.push(LaidMathLine {
            nodes,
            w: b.w,
            asc,
            y_off,
        });
        y_off += h;
    }
    y_off += MATH_PAD_V;
    LaidMath {
        lines,
        size,
        total_h: y_off,
    }
}

fn measure_math_nodes(engine: &TextEngine, nodes: &[MathNode], size: f32) -> MathBox {
    let mut w = 0.0f32;
    let mut asc = size * 0.8;
    let mut desc = size * 0.25;
    for n in nodes {
        let b = measure_math_node(engine, n, size);
        w += b.w;
        asc = asc.max(b.asc);
        desc = desc.max(b.desc);
    }
    MathBox { w, asc, desc }
}

fn measure_math_node(engine: &TextEngine, node: &MathNode, size: f32) -> MathBox {
    let dummy = Rgba::hex(0);
    match node {
        MathNode::Text(s) => {
            let m = engine.measure(s, &math_style_italic(size, dummy));
            MathBox {
                w: m.width,
                asc: m.baseline,
                desc: (m.height - m.baseline).max(0.0),
            }
        }
        MathNode::Roman(s) => {
            let m = engine.measure(s, &math_style_roman(size, dummy));
            MathBox {
                w: m.width,
                asc: m.baseline,
                desc: (m.height - m.baseline).max(0.0),
            }
        }
        MathNode::Group(inner) => measure_math_nodes(engine, inner, size),
        MathNode::Frac { num, den } => {
            let sub_sz = (size * 0.82).max(10.0);
            let nb = measure_math_nodes(engine, num, sub_sz);
            let db = measure_math_nodes(engine, den, sub_sz);
            let axis = size * 0.28;
            let gap = 3.0;
            let bar_w = nb.w.max(db.w) + 8.0;
            MathBox {
                w: bar_w + 4.0,
                asc: axis + gap + nb.asc + nb.desc,
                desc: (gap + db.asc + db.desc - axis).max(db.desc + 2.0),
            }
        }
        MathNode::Sqrt { index, body } => {
            let rad = engine.measure("√", &math_style_roman(size * 1.1, dummy));
            let bb = measure_math_nodes(engine, body, size);
            let idx_w = index.as_ref().map_or(0.0, |v| {
                let idx_sz = (size * 0.62).max(8.0);
                (measure_math_nodes(engine, v, idx_sz).w - rad.width * 0.35).max(0.0)
            });
            MathBox {
                w: idx_w + rad.width + bb.w + 4.0,
                asc: bb.asc.max(rad.baseline) + 3.0,
                desc: bb.desc.max((rad.height - rad.baseline).max(0.0)),
            }
        }
        MathNode::Script { base, sup, sub } => {
            let bb = measure_math_node(engine, base, size);
            let sc_sz = (size * 0.72).max(9.0);
            let sup_b = sup.as_ref().map(|v| measure_math_nodes(engine, v, sc_sz));
            let sub_b = sub.as_ref().map(|v| measure_math_nodes(engine, v, sc_sz));
            let extra_w = sup_b.map_or(0.0, |b| b.w).max(sub_b.map_or(0.0, |b| b.w));
            let asc = bb.asc.max(sup_b.map_or(0.0, |b| size * 0.38 + b.asc));
            let desc = bb.desc.max(sub_b.map_or(0.0, |b| size * 0.22 + b.desc));
            MathBox {
                w: bb.w + extra_w + 1.0,
                asc,
                desc,
            }
        }
    }
}

use crate::markdown::block::CODE_PAD_H;

pub(crate) fn paint_math_preview(
    encoder: &mut Encoder,
    engine: &TextEngine,
    theme: DocumentTheme,
    card_x: f32,
    card_w: f32,
    math: &LaidMath,
    top: f32,
) {
    for line in &math.lines {
        let start_x = card_x + ((card_w - line.w) * 0.5).max(CODE_PAD_H);
        let baseline_y = top + line.y_off + line.asc;
        paint_math_nodes(
            encoder,
            engine,
            theme,
            &line.nodes,
            start_x,
            baseline_y,
            math.size,
        );
    }
}

fn paint_math_nodes(
    encoder: &mut Encoder,
    engine: &TextEngine,
    theme: DocumentTheme,
    nodes: &[MathNode],
    mut x: f32,
    baseline_y: f32,
    size: f32,
) -> f32 {
    for n in nodes {
        x += paint_math_node(encoder, engine, theme, n, x, baseline_y, size);
    }
    x
}

fn paint_math_node(
    encoder: &mut Encoder,
    engine: &TextEngine,
    theme: DocumentTheme,
    node: &MathNode,
    x: f32,
    baseline_y: f32,
    size: f32,
) -> f32 {
    match node {
        MathNode::Text(s) => {
            let st = math_style_italic(size, theme.text);
            let m = engine.measure(s, &st);
            engine.record(encoder, x, baseline_y - m.baseline, s, &st);
            m.width
        }
        MathNode::Roman(s) => {
            let st = math_style_roman(size, theme.text);
            let m = engine.measure(s, &st);
            engine.record(encoder, x, baseline_y - m.baseline, s, &st);
            m.width
        }
        MathNode::Group(inner) => {
            let end_x = paint_math_nodes(encoder, engine, theme, inner, x, baseline_y, size);
            end_x - x
        }
        MathNode::Frac { num, den } => {
            let sub_sz = (size * 0.82).max(10.0);
            let nb = measure_math_nodes(engine, num, sub_sz);
            let db = measure_math_nodes(engine, den, sub_sz);
            let axis_y = baseline_y - size * 0.28;
            let gap = 3.0;
            let bar_w = nb.w.max(db.w) + 8.0;
            let bar_x = x + 2.0;
            let num_x = bar_x + (bar_w - nb.w) * 0.5;
            let num_base = axis_y - gap - nb.desc;
            paint_math_nodes(encoder, engine, theme, num, num_x, num_base, sub_sz);
            encoder.fill_rect(bar_x, axis_y, bar_w, 1.2, theme.text.to_packed());
            let den_x = bar_x + (bar_w - db.w) * 0.5;
            let den_base = axis_y + gap + 1.2 + db.asc;
            paint_math_nodes(encoder, engine, theme, den, den_x, den_base, sub_sz);
            bar_w + 4.0
        }
        MathNode::Sqrt { index, body } => {
            let rad_st = math_style_roman(size * 1.1, theme.text);
            let rad_m = engine.measure("√", &rad_st);
            let bb = measure_math_nodes(engine, body, size);
            let idx_sz = (size * 0.62).max(8.0);
            let idx_w = index.as_ref().map_or(0.0, |v| {
                let ib = measure_math_nodes(engine, v, idx_sz);
                let extra = (ib.w - rad_m.width * 0.35).max(0.0);
                paint_math_nodes(
                    encoder,
                    engine,
                    theme,
                    v,
                    x,
                    baseline_y - size * 0.48,
                    idx_sz,
                );
                extra
            });
            let rx = x + idx_w;
            let over_y = baseline_y - bb.asc - 2.0;
            let body_h = bb.asc + bb.desc;
            if body_h > rad_m.height * 1.15 {
                // Tall body (e.g. `\sqrt{\frac{a}{b}}`): draw a crisp vertical
                // radical stem connecting down to the body bottom plus hook.
                let stem_x = rx + rad_m.width - 1.5;
                let bot_y = baseline_y + bb.desc;
                let hook_y = baseline_y + bb.desc * 0.25;
                encoder.fill_rect(
                    rx + 1.0,
                    hook_y,
                    rad_m.width * 0.45,
                    1.3,
                    theme.text.to_packed(),
                );
                encoder.fill_rect(
                    stem_x - 1.2,
                    hook_y,
                    1.3,
                    (bot_y - hook_y).max(2.0),
                    theme.text.to_packed(),
                );
                encoder.fill_rect(
                    stem_x,
                    over_y,
                    1.3,
                    (bot_y - over_y).max(2.0),
                    theme.text.to_packed(),
                );
            } else {
                engine.record(encoder, rx, baseline_y - rad_m.baseline, "√", &rad_st);
            }
            encoder.fill_rect(
                rx + rad_m.width - 1.0,
                over_y,
                bb.w + 4.0,
                1.1,
                theme.text.to_packed(),
            );
            paint_math_nodes(
                encoder,
                engine,
                theme,
                body,
                rx + rad_m.width + 1.0,
                baseline_y,
                size,
            );
            idx_w + rad_m.width + bb.w + 4.0
        }
        MathNode::Script { base, sup, sub } => {
            let bw = paint_math_node(encoder, engine, theme, base, x, baseline_y, size);
            let sc_sz = (size * 0.72).max(9.0);
            let mut extra = 0.0f32;
            if let Some(sup_nodes) = sup {
                let sb = measure_math_nodes(engine, sup_nodes, sc_sz);
                paint_math_nodes(
                    encoder,
                    engine,
                    theme,
                    sup_nodes,
                    x + bw,
                    baseline_y - size * 0.38,
                    sc_sz,
                );
                extra = extra.max(sb.w);
            }
            if let Some(sub_nodes) = sub {
                let sb = measure_math_nodes(engine, sub_nodes, sc_sz);
                paint_math_nodes(
                    encoder,
                    engine,
                    theme,
                    sub_nodes,
                    x + bw,
                    baseline_y + size * 0.22,
                    sc_sz,
                );
                extra = extra.max(sb.w);
            }
            bw + extra + 1.0
        }
    }
}
