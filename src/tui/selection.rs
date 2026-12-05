use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Style},
    text::Line,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(super) struct Selection {
    area: Rect,
    lines: Vec<Line<'static>>,
    anchor: Option<Position>,
    end: Option<Position>,
    dragging: bool,
}
impl Selection {
    pub fn clear(&mut self) {
        self.anchor = None;
        self.end = None;
        self.dragging = false;
    }
    pub fn viewport(&mut self, area: Rect, lines: Vec<Line<'static>>) -> Vec<Line<'static>> {
        if self.area != area {
            self.clear();
        }
        self.area = area;
        // Keep selected text stable while model output continues to arrive.
        if self.anchor.is_none() {
            self.lines = lines;
        }
        self.lines.clone()
    }
    pub fn begin(&mut self, column: u16, row: u16) {
        self.clear();
        let position = Position::new(column, row);
        if self.area.contains(position) {
            self.anchor = Some(position);
            self.end = Some(position);
            self.dragging = true;
        }
    }
    pub fn drag(&mut self, column: u16, row: u16) {
        if self.dragging {
            self.end = Some(Position::new(
                column.clamp(self.area.x, self.area.right().saturating_sub(1)),
                row.clamp(self.area.y, self.area.bottom().saturating_sub(1)),
            ));
        }
    }
    pub fn release(&mut self, column: u16, row: u16) -> Option<String> {
        if !self.dragging {
            return None;
        }
        self.drag(column, row);
        self.dragging = false;
        // Only return selected text if the mouse moved from the anchor.
        // This allows single clicks to pass through (returning None),
        // so tool cards can be toggled on click but not during drag-to-copy.
        self.text()
    }
    fn bounds(&self) -> Option<(Position, Position)> {
        let (a, b) = (self.anchor?, self.end?);
        if a == b {
            return None;
        }
        Some(if (a.y, a.x) <= (b.y, b.x) {
            (a, b)
        } else {
            (b, a)
        })
    }
    pub fn text(&self) -> Option<String> {
        let (first, last) = self.bounds()?;
        let mut selected = Vec::new();
        for row in first.y..=last.y {
            let line = self.lines.get((row - self.area.y) as usize);
            let from = if row == first.y {
                first.x - self.area.x
            } else {
                0
            } as usize;
            let to = if row == last.y {
                last.x - self.area.x + 1
            } else {
                self.area.width
            } as usize;
            let mut column = 0;
            let mut text = String::new();
            if let Some(line) = line {
                let content = line
                    .spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>();
                for grapheme in content.graphemes(true) {
                    let width = grapheme.width();
                    if column + width > from && column < to {
                        text.push_str(grapheme);
                    }
                    column += width;
                }
            }
            selected.push(text.trim_end().to_owned());
        }
        let text = selected.join("\n");
        if text.trim().is_empty() {
            None
        } else {
            Some(text)
        }
    }
    pub fn highlight(&self, buffer: &mut Buffer) {
        let Some((first, last)) = self.bounds() else {
            return;
        };
        for row in first.y..=last.y {
            let from = if row == first.y { first.x } else { self.area.x };
            let to = if row == last.y {
                last.x + 1
            } else {
                self.area.right()
            };
            for column in from..to {
                buffer[(column, row)].set_style(
                    Style::default()
                        .bg(Color::Rgb(58, 82, 122))
                        .fg(Color::White),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copying_graphemes_across_spans_keeps_accents_emoji_and_following_columns() {
        use ratatui::text::Span;
        let mut selection = Selection::default();
        let area = Rect::new(0, 0, 30, 2);
        selection.viewport(
            area,
            vec![Line::from(vec![
                Span::raw("e"),
                Span::raw("\u{301} 👩"),
                Span::raw("‍💻 🇨🇳 end"),
            ])],
        );
        selection.begin(0, 0);
        assert_eq!(selection.release(1, 0).as_deref(), Some("e\u{301}"));
        selection.begin(2, 0);
        assert_eq!(selection.release(3, 0).as_deref(), Some("👩‍💻"));
        selection.begin(5, 0);
        assert_eq!(selection.release(6, 0).as_deref(), Some("🇨🇳"));
        selection.begin(8, 0);
        assert_eq!(selection.release(10, 0).as_deref(), Some("end"));
    }

    #[test]
    fn unicode_drag_selection_is_stable_during_streaming_and_works_backwards() {
        let mut selection = Selection::default();
        let area = Rect::new(0, 1, 30, 5);
        selection.viewport(
            area,
            vec![Line::from(" hello 中文🦀"), Line::from(" next line")],
        );
        selection.begin(1, 1);
        selection.drag(8, 2);
        selection.viewport(area, vec![Line::from("changed")]);
        assert_eq!(
            selection.release(8, 2).as_deref(),
            Some("hello 中文🦀\n next lin")
        );
        selection.begin(8, 2);
        selection.drag(1, 1);
        assert_eq!(
            selection.release(1, 1).as_deref(),
            Some("hello 中文🦀\n next lin")
        );
        selection.clear();
        selection.begin(0, 0);
        assert!(selection.release(10, 1).is_none());
    }
    #[test]
    fn single_click_returns_none_but_drag_copy_returns_text() {
        let mut selection = Selection::default();
        let area = Rect::new(0, 0, 20, 3);
        selection.viewport(
            area,
            vec![
                Line::from("line one"),
                Line::from("line two"),
                Line::from("line three"),
            ],
        );
        // Single click: begin and release at the same position
        selection.begin(5, 0);
        assert_eq!(selection.release(5, 0), None);
        // Drag: begin at one position and release at another
        selection.begin(0, 0);
        selection.drag(8, 0);
        assert_eq!(selection.release(8, 0), Some("line one".into()));
        // Click after drag clears selection
        selection.begin(2, 2);
        assert_eq!(selection.release(2, 2), None);
    }
}
