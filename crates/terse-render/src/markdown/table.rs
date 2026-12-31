//! GFM pipe-table grid layout, painting, and cell/link hit-testing.

use std::ops::Range;

use magimark::block::{TableAlign, parse_table};
use magimark::projection::Projection;
use magimark::span::SpanKind;
use optics_gfx::{CornerRadii, Encoder};

use crate::color::Rgba;
use crate::layout::{VisualLine, wrap_editable_runs};
use crate::markdown::runs::{DrawItem, inline_items, line_visual_width, run_specs_for};
use crate::style::{BODY_WEIGHT, BOLD_WEIGHT};
use crate::text::{Style, TextEngine, style as text_style};
use crate::theme::DocumentTheme;

pub const TABLE_CELL_PAD_X: f32 = 10.0;
pub const TABLE_CELL_PAD_Y: f32 = 6.0;
const TABLE_RADIUS: f32 = 4.0;
const TABLE_MIN_COL_W: f32 = 48.0;

/// One laid cell inside an unfocused rendered GFM table.
#[derive(Debug, Clone)]
pub struct LaidTableCell {
    pub src_range: Range<usize>,
    pub align: TableAlign,
    pub proj: Projection,
    pub runs: Vec<DrawItem>,
    pub lines: Vec<VisualLine>,
    pub x_off: f32,
    pub w: f32,
}

/// One laid row inside an unfocused rendered GFM table.
#[derive(Debug, Clone)]
pub struct LaidTableRow {
    pub y_off: f32,
    pub h: f32,
    pub cells: Vec<LaidTableCell>,
}

/// Rendered grid layout for an unfocused `BlockKind::Table` block.
#[derive(Debug, Clone)]
pub struct LaidTable {
    pub col_widths: Vec<f32>,
    pub rows: Vec<LaidTableRow>,
    pub total_w: f32,
    pub total_h: f32,
}

impl LaidTable {
    /// Map table-local `(local_x, local_y)` to a source byte offset inside the
    /// clicked cell.
    pub fn hit_offset(&self, engine: &TextEngine, local_x: f32, local_y: f32) -> Option<usize> {
        let local_y = local_y.max(0.0);
        let row = self
            .rows
            .iter()
            .find(|r| local_y < r.y_off + r.h)
            .or_else(|| self.rows.last())?;
        let cell = row
            .cells
            .iter()
            .find(|c| local_x < c.x_off + c.w)
            .or_else(|| row.cells.last())?;
        if cell.lines.is_empty() {
            return Some(cell.src_range.start);
        }
        let cell_ly = (local_y - row.y_off - TABLE_CELL_PAD_Y).max(0.0);
        let line_idx = cell
            .lines
            .partition_point(|l| l.top + l.height <= cell_ly)
            .min(cell.lines.len() - 1);
        let line = &cell.lines[line_idx];
        let align_x = table_cell_line_x(cell, line);
        let disp = line.caret_byte(engine.shaper(), &cell.proj.text, local_x - align_x);
        Some((cell.src_range.start + cell.proj.to_doc(disp)).min(cell.src_range.end))
    }

    /// Map entering the table from above (`from_below == false`) or below
    /// (`from_below == true`) at table-local `local_x` to a source byte offset.
    pub fn enter_offset(
        &self,
        engine: &TextEngine,
        from_below: bool,
        local_x: f32,
    ) -> Option<usize> {
        let row = if from_below {
            self.rows.last()
        } else {
            self.rows.first()
        }?;
        let cell = row
            .cells
            .iter()
            .find(|c| local_x < c.x_off + c.w)
            .or_else(|| row.cells.last())?;
        let Some(line) = (if from_below {
            cell.lines.last()
        } else {
            cell.lines.first()
        }) else {
            return Some(cell.src_range.start);
        };
        let align_x = table_cell_line_x(cell, line);
        let disp = line.caret_byte(engine.shaper(), &cell.proj.text, local_x - align_x);
        Some((cell.src_range.start + cell.proj.to_doc(disp)).min(cell.src_range.end))
    }

    /// If table-local `(local_x, local_y)` lies over a Markdown link inside a
    /// rendered table cell, return its destination URL.
    pub fn hit_link(&self, engine: &TextEngine, local_x: f32, local_y: f32) -> Option<String> {
        let row = self
            .rows
            .iter()
            .find(|r| local_y >= r.y_off && local_y <= r.y_off + r.h)?;
        let cell = row
            .cells
            .iter()
            .find(|c| local_x >= c.x_off && local_x <= c.x_off + c.w)?;
        let cell_ly = (local_y - row.y_off - TABLE_CELL_PAD_Y).max(0.0);
        let line_idx = cell
            .lines
            .partition_point(|l| l.top + l.height <= cell_ly)
            .min(cell.lines.len().saturating_sub(1));
        let line = cell.lines.get(line_idx)?;
        let align_x = table_cell_line_x(cell, line);
        let rel_x = local_x - align_x;
        let line_w = line_visual_width(line);
        if rel_x < 0.0 || rel_x > line_w {
            return None;
        }
        let disp = line.caret_byte(engine.shaper(), &cell.proj.text, rel_x);
        let doc_off = cell.proj.to_doc(disp);
        cell.proj.link_at(doc_off).and_then(|s| s.url.clone())
    }
}

pub(crate) fn layout_table(
    engine: &TextEngine,
    source: &str,
    avail: f32,
    size: f32,
    line_h: f32,
) -> Option<LaidTable> {
    let shape = parse_table(source)?;
    let ncols = shape.alignments.len();
    if ncols == 0 {
        return None;
    }

    // Measure natural single-line widths per column so columns allocate space
    // proportionally without wasting room on narrow numeric columns.
    let mut natural = vec![TABLE_MIN_COL_W; ncols];
    let base_st = text_style(size, Rgba::hex(0));
    let bold_st = base_st.with_weight(BOLD_WEIGHT);
    for (c, r) in shape.header.cells.iter().enumerate().take(ncols) {
        let proj = Projection::preview(&source[r.clone()]);
        let w = engine.measure(&proj.text, &bold_st).width + 2.0 * TABLE_CELL_PAD_X;
        natural[c] = natural[c].max(w);
    }
    for row in &shape.rows {
        for (c, r) in row.cells.iter().enumerate().take(ncols) {
            let proj = Projection::preview(&source[r.clone()]);
            let w = engine.measure(&proj.text, &base_st).width + 2.0 * TABLE_CELL_PAD_X;
            natural[c] = natural[c].max(w);
        }
    }

    let sum: f32 = natural.iter().sum();
    let total_w = avail
        .max(TABLE_MIN_COL_W * ncols as f32)
        .min(avail.max(120.0));
    let col_widths: Vec<f32> = if sum > 0.0 {
        let scale = total_w / sum;
        let mut widths: Vec<f32> = natural
            .iter()
            .map(|&w| (w * scale).max(TABLE_MIN_COL_W.min(total_w / ncols as f32)))
            .collect();
        let wsum: f32 = widths.iter().sum();
        if wsum > 0.0 {
            let fix = total_w / wsum;
            for w in &mut widths {
                *w *= fix;
            }
        }
        widths
    } else {
        vec![total_w / ncols as f32; ncols]
    };

    let build_row = |row_line: Range<usize>,
                     cells_src: &[Range<usize>],
                     is_header: bool,
                     y_off: f32|
     -> LaidTableRow {
        let weight = if is_header { BOLD_WEIGHT } else { BODY_WEIGHT };
        let wrap_st = text_style(size, Rgba::hex(0)).with_weight(weight);
        let mut cells = Vec::with_capacity(ncols);
        let mut x_off = 0.0f32;
        let mut max_text_h = line_h;
        for col in 0..ncols {
            let col_w = col_widths[col];
            let src_range = cells_src
                .get(col)
                .cloned()
                .unwrap_or(row_line.end..row_line.end);
            let cell_src = source.get(src_range.clone()).unwrap_or("");
            let proj = Projection::preview(cell_src);
            let runs = inline_items(&proj, 0, proj.text.len());
            let specs = run_specs_for(&runs, size, weight, false);
            let inner_w = (col_w - 2.0 * TABLE_CELL_PAD_X).max(16.0);
            let lines = wrap_editable_runs(
                engine.shaper(),
                &proj.text,
                &wrap_st,
                inner_w,
                &specs,
                line_h,
            );
            let th = lines.last().map_or(line_h, |l| l.top + l.height);
            max_text_h = max_text_h.max(th);
            cells.push(LaidTableCell {
                src_range,
                align: shape.alignments[col],
                proj,
                runs,
                lines,
                x_off,
                w: col_w,
            });
            x_off += col_w;
        }
        LaidTableRow {
            y_off,
            h: max_text_h + 2.0 * TABLE_CELL_PAD_Y,
            cells,
        }
    };

    let mut rows = Vec::with_capacity(1 + shape.rows.len());
    let mut y_off = 0.0f32;
    let header_row = build_row(shape.header.line.clone(), &shape.header.cells, true, y_off);
    y_off += header_row.h;
    rows.push(header_row);
    for r in &shape.rows {
        let laid = build_row(r.line.clone(), &r.cells, false, y_off);
        y_off += laid.h;
        rows.push(laid);
    }

    Some(LaidTable {
        col_widths,
        rows,
        total_w,
        total_h: y_off,
    })
}

pub fn table_cell_line_x(cell: &LaidTableCell, line: &VisualLine) -> f32 {
    let line_w = line_visual_width(line);
    let inner_w = (cell.w - 2.0 * TABLE_CELL_PAD_X).max(0.0);
    let pad = match cell.align {
        TableAlign::Left => 0.0,
        TableAlign::Center => ((inner_w - line_w) * 0.5).max(0.0),
        TableAlign::Right => (inner_w - line_w).max(0.0),
    };
    cell.x_off + TABLE_CELL_PAD_X + pad
}

pub(crate) fn paint_table(
    encoder: &mut Encoder,
    engine: &TextEngine,
    theme: DocumentTheme,
    text_x: f32,
    font_size: f32,
    table: &LaidTable,
    top: f32,
) {
    let tx = text_x;
    let border = theme.table_border.to_packed();

    // Header row fill.
    if let Some(header) = table.rows.first() {
        encoder.fill_rrect(
            tx,
            top,
            table.total_w,
            header.h,
            CornerRadii::new(TABLE_RADIUS, TABLE_RADIUS, 0.0, 0.0),
            0.0,
            theme.table_header_bg.to_packed(),
        );
    }

    // Row separators and cell text.
    for (r_idx, row) in table.rows.iter().enumerate() {
        let ry = top + row.y_off;
        if r_idx > 0 {
            encoder.fill_rect(tx, ry, table.total_w, 1.0, border);
        }
        for cell in &row.cells {
            for line in &cell.lines {
                let ly = ry + TABLE_CELL_PAD_Y + line.top;
                let lx = tx + table_cell_line_x(cell, line);
                for run in &line.pieces {
                    let it = &cell.runs[run.style_index];
                    let rx = lx + run.x;
                    let ry_glyph = ly + line.baseline - run.metrics.baseline;
                    let text = &cell.proj.text[run.bytes.clone()];
                    let link = it.kinds.contains(&SpanKind::Link);
                    let code = it.kinds.contains(&SpanKind::Code);
                    let highlight = it.kinds.contains(&SpanKind::Highlight);
                    let strike = it.kinds.contains(&SpanKind::Strike);
                    let color = if it.is_delimiter() {
                        theme.muted
                    } else if link {
                        theme.accent
                    } else {
                        theme.text
                    };
                    let st = Style {
                        color: color.to_packed(),
                        ..run.style
                    };
                    if highlight && !it.is_delimiter() {
                        encoder.fill_rrect(
                            lx + run.box_x,
                            ry_glyph - 1.0,
                            run.box_w,
                            run.metrics.height + 2.0,
                            CornerRadii::uniform(2.5),
                            0.0,
                            theme.highlight_bg.to_packed(),
                        );
                    }
                    if code && !it.is_delimiter() {
                        encoder.fill_rrect(
                            lx + run.box_x,
                            ry_glyph - 1.0,
                            run.box_w,
                            run.metrics.height + 2.0,
                            CornerRadii::uniform(3.0),
                            0.0,
                            theme.inline_code_bg.to_packed(),
                        );
                    }
                    engine.record(encoder, rx, ry_glyph, text, &st);
                    if strike && !it.is_delimiter() {
                        encoder.fill_rect(
                            rx,
                            ly + line.baseline - font_size * 0.32,
                            run.metrics.width,
                            1.25,
                            theme.muted.to_packed(),
                        );
                    }
                    if link && !it.is_delimiter() {
                        encoder.fill_rect(
                            rx,
                            ly + line.baseline + 2.0,
                            run.metrics.width,
                            1.0,
                            theme.accent.to_packed(),
                        );
                    }
                }
            }
        }
    }

    // Vertical column separators.
    let mut cx = tx;
    for &w in table
        .col_widths
        .iter()
        .take(table.col_widths.len().saturating_sub(1))
    {
        cx += w;
        encoder.fill_rect(cx, top, 1.0, table.total_h, border);
    }

    // Outer table frame.
    encoder.stroke_rrect(
        tx,
        top,
        table.total_w,
        table.total_h,
        CornerRadii::uniform(TABLE_RADIUS),
        0.0,
        border,
        1.0,
    );
}
