// Added by ibis inc. (ibisOffice, K0129): lines whose glyphs do not stand in the order of the text.
//
// What every text system (DirectWrite, Core Text, cosmic-text) gives: the glyphs of a line from the left, `ShapedGlyph::index` the letter's true place in the text, the line itself a left to right one
// (UAX #9 with the base level 0). In a right to left word the indexes therefore go down. Where a letter, the caret and a selection are in such a line is worked out here and nowhere else, so that no text
// system is fitted to it:
//
// - `LineLayout::x_for_index` is the width of the text before an index, in the order of the text. It only grows, and the width of a range is the difference of its ends.
// - `LineLayout::caret_x_for_index` is where the caret is seen. `LineLayout::visual_spans` is where a range is seen.
// - `LineLayout::closest_index_for_x` and `index_for_x` are the letters as they are seen.
//
// In a line that goes from left to right the first two are the same.
use super::{LineLayout, ShapedGlyph, ShapedRun, WrapBoundary};
use crate::{Pixels, point};
use std::ops::Range;

/// A letter (the glyphs that share an index) of a line with right to left text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BidiCluster {
    /// The bytes of the line's text it shows.
    pub start: usize,
    /// The end of them.
    pub end: usize,
    /// Its leftmost glyph.
    glyph: WrapBoundary,
    /// The text goes on at its left.
    pub right_to_left: bool,
}

/// Whether `c` is a letter of a right to left script (or a mark of it). Their digits go from left to right.
fn is_right_to_left(c: char) -> bool {
    matches!(u32::from(c), 0x0590..=0x08FF | 0x200F | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFE | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
        && !matches!(u32::from(c), 0x0660..=0x0669 | 0x06F0..=0x06F9)
}

/// The letters of `layout` from the left, when it has right to left text (or its glyphs are not in the order of the text); empty in any other line.
pub(crate) fn find_bidi(layout: &LineLayout, text: &str) -> Vec<BidiCluster> {
    let glyphs = || layout.runs.iter().enumerate().flat_map(|(run_ix, run)| run.glyphs.iter().enumerate().map(move |(glyph_ix, glyph)| (WrapBoundary { run_ix, glyph_ix }, glyph.index)));
    if glyphs().map(|(_, index)| index).is_sorted() && (text.is_ascii() || !text.chars().any(is_right_to_left)) {
        return Vec::new();
    }
    let mut starts: Vec<usize> = glyphs().map(|(_, index)| index).collect();
    starts.sort_unstable();
    starts.dedup();
    let mut found: Vec<BidiCluster> = Vec::with_capacity(starts.len());
    let mut seen = vec![false; starts.len()];
    for (glyph, start) in glyphs() {
        let Ok(k) = starts.binary_search(&start) else { continue };
        if std::mem::replace(&mut seen[k], true) {
            continue;
        }
        let end = starts.get(k + 1).copied().unwrap_or(layout.len.max(start));
        found.push(BidiCluster { start, end, glyph, right_to_left: text.get(start..).and_then(|t| t.chars().next()).is_some_and(is_right_to_left) });
    }
    // A space or a sign among right to left letters goes with them: the text before it is at its right, or the text after it at its left.
    for i in 0..found.len() {
        let before_at_right = found.get(i + 1).is_some_and(|right| right.end == found[i].start);
        let after_at_left = i > 0 && found[i - 1].start == found[i].end;
        if before_at_right || after_at_left {
            found[i].right_to_left = true;
        }
    }
    found
}

impl LineLayout {
    fn glyph_at(&self, at: WrapBoundary) -> &ShapedGlyph {
        &self.runs[at.run_ix].glyphs[at.glyph_ix]
    }

    /// The left and right edges of letter `i` from the left.
    fn bidi_edges(&self, i: usize) -> (Pixels, Pixels) {
        let left = if i == 0 { Pixels::ZERO } else { self.glyph_at(self.bidi[i].glyph).position.x };
        let right = self.bidi.get(i + 1).map_or(self.width, |next| self.glyph_at(next.glyph).position.x);
        (left, right)
    }

    /// How much of the letter `cluster` is before `index`, from 0 to 1: the letters of a ligature share it equally.
    fn bidi_part(&self, cluster: &BidiCluster, index: usize) -> f32 {
        if index <= cluster.start {
            return 0.;
        }
        if index >= cluster.end {
            return 1.;
        }
        let ligature = self.ligatures.iter().find(|l| l.start == cluster.start && index < l.end);
        match ligature.and_then(|l| l.interior.iter().position(|&b| b == index).map(|k| (k + 1, l.interior.len() + 1))) {
            Some((k, n)) => k as f32 / n as f32,
            None => 1.,
        }
    }

    /// `x_for_index` of a line with right to left text: the widths of the letters before `index`.
    pub(super) fn bidi_advance_to(&self, index: usize) -> Pixels {
        if index >= self.len {
            return self.width;
        }
        let mut x = Pixels::ZERO;
        for (i, cluster) in self.bidi.iter().enumerate() {
            let (left, right) = self.bidi_edges(i);
            x += (right - left) * self.bidi_part(cluster, index);
        }
        x
    }

    /// The x where the caret before the letter at `index` is seen: at the right edge of a right to left letter. At the end of the text it is after the last letter.
    pub fn caret_x_for_index(&self, index: usize) -> Pixels {
        if self.bidi.is_empty() {
            return self.x_for_index(index);
        }
        match self.bidi.iter().position(|c| (c.start..c.end).contains(&index)) {
            Some(i) => self.bidi_x_in(i, index),
            None => self.caret_x_after(index),
        }
    }

    /// The x where the caret after the text before `index` is seen: what the end of a wrapped row needs, where the letter at `index` is on the next row.
    pub(super) fn caret_x_after(&self, index: usize) -> Pixels {
        if self.bidi.is_empty() {
            return self.x_for_index(index);
        }
        // (The letter that ends there, else the last one before it.)
        let last = self.bidi.iter().enumerate().filter(|(_, c)| c.end <= index).max_by_key(|(_, c)| c.end);
        match last {
            Some((i, cluster)) => self.bidi_x_in(i, cluster.end),
            None => Pixels::ZERO,
        }
    }

    /// The x of `index` in letter `i` from the left, which it is in or at an end of.
    fn bidi_x_in(&self, i: usize, index: usize) -> Pixels {
        let cluster = &self.bidi[i];
        let (left, right) = self.bidi_edges(i);
        let part = (right - left) * self.bidi_part(cluster, index);
        if cluster.right_to_left { right - part } else { left + part }
    }

    /// Where the text of `range` is seen, from the left: one span in a line that goes from left to right, as many as the runs of the two ways make in one with right to left text.
    pub fn visual_spans(&self, range: Range<usize>) -> Vec<(Pixels, Pixels)> {
        if range.is_empty() {
            return Vec::new();
        }
        if self.bidi.is_empty() {
            return vec![(self.x_for_index(range.start), self.x_for_index(range.end))];
        }
        let mut spans: Vec<(Pixels, Pixels)> = Vec::new();
        for (i, cluster) in self.bidi.iter().enumerate() {
            if cluster.end <= range.start || cluster.start >= range.end {
                continue;
            }
            let (a, b) = (self.bidi_x_in(i, range.start.max(cluster.start)), self.bidi_x_in(i, range.end.min(cluster.end)));
            let (left, right) = (a.min(b), a.max(b));
            match spans.last_mut() {
                Some(last) if last.1 == left => last.1 = right,
                _ => spans.push((left, right)),
            }
        }
        spans
    }

    /// The letter seen at `x`, as its place from the left: the first or the last one past the line's ends.
    fn bidi_letter_at(&self, x: Pixels) -> usize {
        (0..self.bidi.len()).find(|&i| x < self.bidi_edges(i).1).unwrap_or(self.bidi.len() - 1)
    }

    pub(super) fn bidi_index_for_x(&self, x: Pixels) -> usize {
        self.bidi[self.bidi_letter_at(x)].start
    }

    /// The boundary of the letter seen at `x` (or inside it, of a ligature) nearest to `x`; the earlier one halfway.
    pub(super) fn bidi_closest_index_for_x(&self, x: Pixels) -> usize {
        let i = self.bidi_letter_at(x);
        let cluster = &self.bidi[i];
        let interior = self.ligatures.iter().find(|l| l.start == cluster.start).map_or(&[][..], |l| &l.interior);
        let mut best = cluster.start;
        for &index in interior.iter().chain([&cluster.end]) {
            if (self.bidi_x_in(i, index) - x).abs() < (self.bidi_x_in(i, best) - x).abs() {
                best = index;
            }
        }
        best
    }

    /// The index of the text a wrapped row begins with, whose leftmost glyph `boundary` is.
    pub fn index_of_boundary(&self, boundary: &WrapBoundary) -> usize {
        if self.bidi.is_empty() {
            return self.glyph_at(*boundary).index;
        }
        // (The rows follow one another: what comes after is of this row or a later one.)
        let rest = self.runs[boundary.run_ix].glyphs[boundary.glyph_ix..].iter().chain(self.runs[boundary.run_ix + 1..].iter().flat_map(|run| &run.glyphs));
        rest.map(|glyph| glyph.index).min().unwrap_or(self.len)
    }

    /// The line made of `rows`, one after the other from the left: the letters of each (their places in `bidi`), from its left. With the first glyph of each row.
    fn bidi_rows(&self, rows: &[Vec<usize>]) -> (LineLayout, Vec<WrapBoundary>) {
        let mut runs: Vec<ShapedRun> = Vec::new();
        let mut letters: Vec<BidiCluster> = Vec::new();
        let mut starts = Vec::new();
        let mut pen = Pixels::ZERO;
        for row in rows {
            let mut first = true;
            for &i in row {
                let cluster = &self.bidi[i];
                let (left, right) = self.bidi_edges(i);
                let end = self.bidi.get(i + 1).map(|next| next.glyph);
                let mut placed = None;
                for (run_ix, run) in self.runs.iter().enumerate().skip(cluster.glyph.run_ix) {
                    if end.is_some_and(|end| run_ix > end.run_ix) {
                        break;
                    }
                    let from = if run_ix == cluster.glyph.run_ix { cluster.glyph.glyph_ix } else { 0 };
                    let to = end.filter(|end| end.run_ix == run_ix).map_or(run.glyphs.len(), |end| end.glyph_ix);
                    if from >= to {
                        continue;
                    }
                    if first || runs.last().is_none_or(|last| last.font_id != run.font_id) {
                        if first {
                            starts.push(WrapBoundary { run_ix: runs.len(), glyph_ix: 0 });
                        }
                        first = false;
                        runs.push(ShapedRun { font_id: run.font_id, glyphs: Vec::new() });
                    }
                    placed = placed.or(runs.last().map(|last| WrapBoundary { run_ix: runs.len() - 1, glyph_ix: last.glyphs.len() }));
                    let glyphs = run.glyphs[from..to].iter().map(|glyph| ShapedGlyph { position: point(glyph.position.x - left + pen, glyph.position.y), ..glyph.clone() });
                    runs.last_mut().expect("just pushed").glyphs.extend(glyphs);
                }
                pen += right - left;
                letters.extend(placed.map(|glyph| BidiCluster { glyph, ..cluster.clone() }));
            }
        }
        (LineLayout { runs, width: pen, bidi: letters, font_size: self.font_size, ascent: self.ascent, descent: self.descent, len: self.len, ligatures: self.ligatures.clone() }, starts)
    }

    /// The same letters in the order of the text, one after the other from the left: what the code that goes through the text from its start needs (where to wrap it).
    pub(super) fn in_text_order(&self) -> LineLayout {
        let mut letters: Vec<usize> = (0..self.bidi.len()).collect();
        letters.sort_by_key(|&i| self.bidi[i].start);
        self.bidi_rows(&[letters]).0
    }

    /// The line wrapped before each index of `breaks`: its rows one after the other, each as it is seen, and the glyph each row after the first begins with. The order of two letters does not depend on where the line is cut
    /// (UAX #9, rule L2: it is that of the lowest level between them), so that of the whole line holds in each row.
    pub(super) fn bidi_wrapped(&self, breaks: &[usize]) -> (LineLayout, Vec<WrapBoundary>) {
        let mut letters: Vec<Vec<usize>> = vec![Vec::new(); breaks.len() + 1];
        for (i, cluster) in self.bidi.iter().enumerate() {
            letters[breaks.partition_point(|&at| at <= cluster.start)].push(i);
        }
        let (wrapped, rows) = self.bidi_rows(&letters);
        (wrapped, rows.into_iter().skip(1).collect())
    }

    /// The part of the line whose text is `range`, its letters as they are seen in it, with their indexes from its start.
    pub(super) fn bidi_part_of(&self, range: Range<usize>) -> LineLayout {
        let (mut part, _) = self.bidi_rows(&[(0..self.bidi.len()).filter(|&i| range.contains(&self.bidi[i].start)).collect()]);
        for glyph in part.runs.iter_mut().flat_map(|run| &mut run.glyphs) {
            glyph.index -= range.start;
        }
        for letter in &mut part.bidi {
            (letter.start, letter.end) = (letter.start - range.start, letter.end.min(range.end) - range.start);
        }
        part.len = range.len();
        part.ligatures.clear();
        part
    }
}

#[cfg(test)]
mod tests {
    use super::super::line_layout::find_ligatures;
    use super::*;
    use crate::{FontId, GlyphId, px};

    /// A line of `text` whose glyphs, from the left, are `(index, width)`; the glyph's number is its index.
    fn line(text: &str, glyphs: &[(usize, f32)]) -> LineLayout {
        let mut x = 0.;
        let shaped = glyphs.iter().map(|&(index, width)| { let at = x; x += width; ShapedGlyph { id: GlyphId(index as u32), position: point(px(at), px(0.)), index, is_emoji: false } }).collect();
        let mut layout = LineLayout { width: px(x), len: text.len(), runs: vec![ShapedRun { font_id: FontId(0), glyphs: shaped }], ..Default::default() };
        layout.ligatures = find_ligatures(&layout, text);
        layout.bidi = find_bidi(&layout, text);
        layout
    }

    fn at(layout: &LineLayout, read: impl Fn(&LineLayout, usize) -> Pixels, indexes: &[usize]) -> Vec<f32> {
        indexes.iter().map(|&i| f32::from(read(layout, i))).collect()
    }

    // "a" of 5, "אבג" of 10, 20 and 30, "b" of 7.
    fn mixed() -> LineLayout {
        line("a\u{5d0}\u{5d1}\u{5d2}b", &[(0, 5.), (5, 30.), (3, 20.), (1, 10.), (7, 7.)])
    }

    #[test]
    fn widths_go_by_the_text_and_the_caret_by_what_is_seen() {
        let l = mixed();
        let all = [0, 1, 3, 5, 7, 8];
        assert_eq!(at(&l, LineLayout::x_for_index, &all), [0., 5., 15., 35., 65., 72.]);
        // Before א at its right edge, before ג between ב and ג; before b at b, after it at the end.
        assert_eq!(at(&l, LineLayout::caret_x_for_index, &all), [0., 65., 55., 35., 65., 72.]);
        assert_eq!(f32::from(l.caret_x_after(7)), 5., "after ג, at its left edge");
    }

    #[test]
    fn a_range_is_seen_in_as_many_spans_as_it_has_ways() {
        let l = mixed();
        let spans = |r: Range<usize>| l.visual_spans(r).into_iter().map(|(a, b)| (f32::from(a), f32::from(b))).collect::<Vec<_>>();
        assert_eq!(spans(1..5), [(35., 65.)]);
        assert_eq!(spans(0..3), [(0., 5.), (55., 65.)]);
        assert_eq!(spans(0..8), [(0., 72.)]);
        assert!(spans(3..3).is_empty());
    }

    #[test]
    fn a_press_is_on_the_letter_seen_there() {
        let l = mixed();
        let closest = |x: f32| l.closest_index_for_x(px(x));
        assert_eq!((closest(64.), closest(57.)), (1, 3), "the right and the left half of א");
        assert_eq!((closest(6.), closest(34.)), (7, 5), "the left and the right end of ג");
        assert_eq!((closest(-9.), closest(99.)), (0, 8));
        assert_eq!((l.index_for_x(px(6.)), l.index_for_x(px(60.)), l.index_for_x(px(72.))), (Some(5), Some(1), None));
    }

    #[test]
    fn the_letters_of_a_right_to_left_ligature_share_it_from_the_right() {
        // ד, the ligature of ל and א (here one glyph of 12), ר.
        let l = line("\u{62f}\u{644}\u{627}\u{631}", &[(6, 8.), (2, 12.), (0, 18.)]);
        assert_eq!(at(&l, LineLayout::caret_x_for_index, &[0, 2, 4, 6, 8]), [38., 20., 14., 8., 0.]);
        assert_eq!(at(&l, LineLayout::x_for_index, &[0, 2, 4, 6, 8]), [0., 18., 24., 30., 38.]);
        assert_eq!(l.closest_index_for_x(px(13.)), 4);
    }

    #[test]
    fn each_wrapped_row_begins_with_its_own_text() {
        // Two words of two letters, seen גד אב from the left backwards; the second on a row of its own.
        let text = "\u{5d0}\u{5d1} \u{5d2}\u{5d3}";
        let l = line(text, &[(7, 4.), (5, 3.), (4, 9.), (2, 2.), (0, 1.)]);
        let order: Vec<usize> = l.in_text_order().runs.iter().flat_map(|r| r.glyphs.iter().map(|g| g.index)).collect();
        assert_eq!(order, [0, 2, 4, 5, 7]);
        let (wrapped, rows) = l.bidi_wrapped(&[5]);
        let seen: Vec<(usize, f32)> = wrapped.runs.iter().flat_map(|r| r.glyphs.iter().map(|g| (g.index, f32::from(g.position.x)))).collect();
        assert_eq!(seen, [(4, 0.), (2, 9.), (0, 11.), (7, 12.), (5, 16.)]);
        assert_eq!(rows, [WrapBoundary { run_ix: 1, glyph_ix: 0 }]);
        assert_eq!(wrapped.index_of_boundary(&rows[0]), 5);
        assert_eq!(f32::from(wrapped.caret_x_after(5)), 0., "the end of the first row, at its left");
        assert_eq!(f32::from(wrapped.caret_x_for_index(5)), 19., "the start of the second, at its right");
    }

    #[test]
    fn a_line_in_the_order_of_the_text_has_nothing_of_this() {
        let l = line("abc", &[(0, 5.), (1, 6.), (2, 7.)]);
        assert!(l.bidi.is_empty());
        assert_eq!(at(&l, LineLayout::caret_x_for_index, &[0, 1, 2, 3]), [0., 5., 11., 18.]);
    }
}
