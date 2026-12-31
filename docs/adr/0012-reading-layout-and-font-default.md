---
id: ADR-0012
title: "Reading layout and workspace font fallback"
status: draft
date: 2026-12-29
scope: [app, render, editor, store]
superseded_by: null
negative_knowledge: true
---

# ADR-0012 Reading layout and workspace font fallback

## Context and Problem Statement

In a note containing prose and a shell transcript, the selected toolbar
button drew more attention than the text. At the previous default size the
code was only one pixel smaller than the body. A long option could break
after its last hyphen. Resizing an editor from 1399 to 1400 logical pixels
increased the page width from 800 to 964 pixels in a single frame.
The existing [line height decision](0011-workspace-line-height.md) already
protects explicit workspace choices.

The goal is to keep place while reading, editing, resizing and switching
between Markdown source and preview. The example note alone cannot establish
an optimal font size for individual readers.

## Evidence and limits

- [Visual crowding and reading](https://pubmed.ncbi.nlm.nih.gov/18217835/)
  links recognition to nearby letters and their distance from fixation.
  [Eye movements during spaced reading](https://pubmed.ncbi.nlm.nih.gov/37821744/)
  show trade-offs between fixation duration and accuracy when returning to
  the start of the next line. Preserve user control of leading, avoid
  arbitrary tracking and limit line length on wide displays.
- [Display polarity and proofreading](https://pubmed.ncbi.nlm.nih.gov/25135324/)
  reports smaller pupils and better proofreading with dark text on a bright
  background under the study conditions. Keep light as the fallback, with
  dark and system modes available. A dark palette alone cannot establish a
  long-term benefit.
- Use WCAG 2.2 [contrast](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html)
  and [target size](https://www.w3.org/WAI/WCAG22/Understanding/target-size-minimum.html)
  as engineering references for a native desktop application. Logical pixels
  are an approximation here. Theme tests cover specific colour pairs, not
  every rendered state or full accessibility conformance.

## Decision

### Ownership and persistence

- The store owns the fallback of 16 logical pixels for missing, malformed
  or non-finite `settings.font_size`. Finite sizes still clamp to 12–28.
  Effective-value comparison keeps explicit 17 and unknown strings intact
  when another preference changes. Opening a workspace never writes a default.
  This changes no schema, format version, SQL fixture or backup admission rule.
- The editor owns source interpretation, including code body boundaries.
  Optics owns shaping, script spacing, cluster positions and line-break hints.
  Its Rust binding maps cluster cells to extended graphemes, including
  ligatures and emoji split across fallback fonts. Terse retains the measured
  style, padded box and editable extent of each visible fragment.
  The desktop typography module derives line boxes, margins and gaps from
  effective settings. One retained layout supplies painting, hit tests and
  keyboard motion. Native controls use the same palette through the chrome
  adapter. The app routes input and clipboard requests.
- Hover changes a native control outside the cached document display list.
  It must not reshape text, enter undo history or move the selection.

### Design review and alternatives

| Area | Choice and trade-off |
| --- | --- |
| Light and dark surfaces | Share the rail and sidebar background. Keep the canvas distinct. A single subdued pressed fill and accent icon identify the active tool. Explicit pressed colour avoids a second brightening step in the native button. |
| Readability | Check body, secondary text and code at 7:1 on their base surfaces. Check small text and syntax at 4.5:1 including selection. Use opaque selection behind glyphs to avoid colour accumulation over highlights. |
| Heading hierarchy | Use 22, 20, 18, 17, 16 and 16 px at default zoom, with quieter ink for level six. Keep compact headings. Remove automatic heading rules. Deriving a sidebar title does not turn an ordinary first line into a heading. |
| Prose rhythm | Keep the 1.5 default and four saved presets. Adding 1.55 for one screenshot would expand the stored choices without evidence of an advantage. A single newline often comes from pasted output, so use a 4 px gap at default size instead of 6–8 px per line. Blank rows supply their own height. |
| Grouping | Use 20 px before a heading, 8 px to the prose it introduces, 16 px beside a code block or other group and 2 px within a task list at default size. Adjacent rules never add together. Keep checked and unchecked items aligned. |
| Page and zoom | Centre a continuous 44 em column with responsive insets of 16–32 px. This fits roughly 80 monospace columns at default size with the tested font. Actual glyph counts depend on the font. Full-width mode accommodates longer code and tables. |
| Code | Use 14 px at default zoom, 1.5 leading and a 12 px floor. Inline fragments use 15 px. Use 14 px horizontal padding, 6 px corners and a compact 11 px language label. The 24 px header leaves room for the copy target. Preserve the closing row on reveal to avoid movement. |
| Wrapping and mixed scripts | Prefer intact command options where they fit. Bound hanging indents, retain Unicode break hints and measure graphemes across style changes. Avoid horizontal scrolling, manual whitespace insertion and fixed character counts. |
| Copy | Show an action only for a nonempty code block with room in its visible header. Offer the same action through the command palette at the caret. Exclude the structural newline before the closing fence, preserving deliberate whitespace. |
| Navigation | Start at 212 px with a draggable divider. Use 13 px list labels, 14 px section titles, 12 px counts and 32 px rows. Keep controls reachable when the list is hidden. |
| Preferences and feedback | Named switches use the whole row. Radio controls expose their checked state. Leave space for native focus cues and prioritise notices over counts. Avoid animated changes to layout and extra decorative surfaces. |

### Editing mixed scripts

A synthetic 17 px sample at 2× showed ten clear pixel columns before the
caret and none after it at the boundary in `sfa题库`. The old hit path also
lost 0.25 em for each automatic gap. A fixed search among three nearby
graphemes could not recover the intended position on long alternating lines.

Optics assigns half the automatic gap to each neighbouring cell. The two
ends of a typed space stay separate. Terse asks Optics for the same gap
between unpadded fragments and uses their shared edge for hits and selection.
It keeps the unsnapped insertion axis for the IME and vertical navigation.

Optics applies a single spacing policy after shaping and before measuring
lines. Terse chooses the following settings for proportional document text.

| Boundary | Extra advance |
| --- | --- |
| Adjacent Latin letter clusters | 0.02 em |
| Adjacent CJK letter clusters | 0.03 em |
| CJK and another script | 0.06 em |

Keep kerning and ligatures. Leave typed spaces, punctuation and digits out
of letter tracking. Decimal digits take the mixed gap beside CJK. A CJK
stop can carry the gap to following Latin text. Classifying the adjacent
bases keeps `题。a` and `题123库` stable across changes of colour or style.
Code in the built-in mono family keeps its original script-run spacing,
including across syntax-colour changes.

For painting, the line asks Optics for the neighbouring foreground edges
at their actual draw origins. Snap a two-thirds logical pixel stroke to
whole device columns, with a minimum of one. This gives one column at 1×
through 2× and two at 3×. Changing thickness for individual glyphs would
make the cursor pulse as it moves. Balance the clear columns between the
stroke and both ink edges within half a logical pixel of the insertion
axis before rounding. On ties prefer the position closer to the axis.
At blanks and inside ligatures use the snapped axis directly.

Paint the stroke after all row backgrounds and before the glyphs. This
preserves an overhang such as the top of `f` in `sfa`. Part of the stroke
may pass behind ink. Changing letter spacing on blink would move text.

### Spacing experiments

We compared CJK tracking at 0, 0.02, 0.03 and 0.04 em. At 17 px and 2× the
chosen 0.03 em adds 1.02 device pixels per eligible pair. With the original
one-logical-pixel stroke, increasing tracking from 0.02 to 0.03 em raised
the clear placements from 1,042 to 1,114 in 1,280 samples of the ten CJK
pairs in `sfa题库优化需要继续的对话：`.

For the slimmer stroke we sampled 14, 15, 16, 17, 18 and 20 px on the
local Noto stack at 1×, 1.25×, 1.5×, 1.75×, 2×, 2.5× and 3× with eight
origins spaced an eighth of a logical pixel apart.

- Latin tracking at 0.02 em let the stroke fit between the masks in 10,957
  of 12,432 placements in `The quick brown fox jumps over the lazy dog.
  Office staff, AV tales`, up from 9,759 with zero tracking. We also
  compared 0.01, 0.015, 0.025, 0.03 and 0.04 em. The largest setting
  increased the width of `A difficult decision about office typography and
  everyday reading.` by 5.7% and still left
  the stroke touching a mask in 309 of 336 `sf|a` placements. At 0.02 em
  the width increase was 2.8%.
- The initial 0.20 em gap left at least one clear column on each side of
  the caret in 2,520 of 2,688 mixed placements. This measure rewarded wider
  gaps even when the hidden caret left an apparent word break. At 17 px
  and 2×, the Noto Sans sample had ten empty columns between `a` and `题`
  in `sfa题库`. At 0.06 em it has five. The one-column caret leaves two
  on each side, while `题|库` still has one on each side.
- To check overhangs, render `sfa题库` and `sdf我` at 17 px on the seven
  scales above with four horizontal origins a quarter device pixel apart.
  We used Noto Sans, Inter, DejaVu Sans, Cantarell and Roboto with Noto
  Sans SC fallback, plus Noto Sans SC alone. With zero gap the two glyph
  masks at `f我` shared pixels in 12 of 168 placements. At 0.06 em neither
  pair shared pixels in any of the 336 placements. The caret still passed
  behind part of a glyph in 39 of 168 `f我` placements, down from 72 at
  0.04 em. A wider gap of 0.08 em reduced this to 20 but added space at
  every transition. We chose 0.06 em for the tighter reading rhythm.

These measurements depend on the fonts and raster origin. A separate
Noto Serif SC sample at 1× showed one faint shared pixel in `f丁` at two
origins. The tests measure spacing and coverage. Reading performance
requires separate study.

## Consequences

Workspaces without a stored size reflow on upgrade. Older builds can apply
their own fallback to the same missing key. Rewriting old 17 px rows would
erase an explicit choice. Persisting derived metrics would duplicate the
source of truth and require migrations for purely visual changes.

## Verification

- `font_size_fallback_does_not_overwrite_saved_choices` checks raw setting
  preservation, including missing and unknown values.
- Typography tests sweep window widths and zoom levels. Editor tests cover
  IME, prefix reveal, task alignment, clicks and reuse of unedited lines.
- Palette contrast tests and headless CPU pixel tests check the two themes.
  `copy_code_action_uses_the_visible_header_without_moving_the_caret` exercises
  the native button and keyboard command on a GPU-backed synthetic note.
- `mixed_prose_adds_one_small_gap_and_preserves_typed_spaces` checks the
  added advance and distinct stops at a typed space in sans and serif text.
  `document_spacing_is_stable_across_styled_runs_and_pointer_hits` checks
  positions and clicks on both sides of a style change at four scales.
  `blink_preserves_overhangs_and_keeps_mixed_script_strokes_on_the_pixel_grid`
  checks offscreen pixels at the Latin, mixed and CJK boundaries with the
  caret hidden and shown at seven scales. It also detects movement
  outside the stroke. `styled_boundaries_use_actual_neighbours_and_leave_code_alone`
  verifies tracking, mixed spacing, hits and selection across face changes.
- Run the [desktop checks](../dev/standards/persistence-guardrails.md).
  For visual review use a synthetic note with Chinese and Latin prose, lists,
  long commands and explicit blank lines at narrow and wide sizes and 1×/2×.
  Longer reading sessions and other OS font stacks still require user testing.

[ADR index](index.md) · [Settings reference](../reference/settings.md)
