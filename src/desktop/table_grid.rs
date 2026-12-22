use super::{table_controls::heading, RowCache, TableRange, TABLE_ROW_HEIGHT};
use crate::{dataset::FieldKind, model::IDENTIFIER, table_view::ColumnHighlight};
use eframe::egui::{self, pos2, Rect};
use egui_extras::{Column, TableBuilder};

const TYPE_HEIGHT: f32 = 18.0;
const HEADER_HEIGHT: f32 = 25.0;
/// The notes row: three lines of text.
const NOTES_HEIGHT: f32 = 50.0;
const CELL_GAP: f32 = 8.0;
const MIN_WIDTH: f32 = 32.0;

/// A cell's highlight: the colour behind it, and black or white text,
/// whichever reads better on it.
pub(super) type Tint = (egui::Color32, egui::Color32);

/// A view's highlights as the grid paints them: each one's colour, blended
/// a little with the table's background, with text that contrasts with it.
#[derive(Default)]
pub(super) struct Highlights {
    colors: Vec<Tint>,
    whole_columns: Vec<(String, Tint)>,
}

impl Highlights {
    pub(super) fn new(highlights: &[ColumnHighlight], visuals: &egui::Visuals) -> Self {
        let under = visuals.extreme_bg_color;
        // Mostly the chosen colour, so that it is recognisable.
        let share = if visuals.dark_mode { 0.7 } else { 0.55 };
        let tint = |[r, g, b]: [u8; 3]| -> Tint {
            let mix = |top: u8, bottom: u8| {
                (f32::from(bottom) + (f32::from(top) - f32::from(bottom)) * share).round() as u8
            };
            let fill =
                egui::Color32::from_rgb(mix(r, under.r()), mix(g, under.g()), mix(b, under.b()));
            // Relative luminance, by the sRGB weights.
            let linear = |channel: u8| {
                let value = f32::from(channel) / 255.0;
                if value <= 0.040_45 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            let luminance =
                0.2126 * linear(fill.r()) + 0.7152 * linear(fill.g()) + 0.0722 * linear(fill.b());
            // Black text contrasts more above about 0.18, white below.
            let text = if luminance > 0.18 {
                egui::Color32::BLACK
            } else {
                egui::Color32::WHITE
            };
            (fill, text)
        };
        Self {
            colors: highlights
                .iter()
                .map(|highlight| tint(highlight.color))
                .collect(),
            whole_columns: highlights
                .iter()
                .filter(|highlight| highlight.condition.is_none())
                .map(|highlight| (highlight.field.clone(), tint(highlight.color)))
                .collect(),
        }
    }

    fn color(&self, highlight: usize) -> Option<Tint> {
        self.colors.get(highlight).copied()
    }

    /// The colour of the latest whole-column highlight on `field`, for its
    /// header.
    fn whole_column(&self, field: &str) -> Option<Tint> {
        self.whole_columns
            .iter()
            .rev()
            .find(|(name, _)| name == field)
            .map(|(_, color)| *color)
    }
}

/// What was clicked in the grid.
#[derive(Default)]
pub(super) struct Clicked {
    /// A link cell's row and column.
    pub(super) link: Option<(usize, usize)>,
    /// A row and column, and which of the actions was chosen there.
    pub(super) action: Option<(usize, usize, usize)>,
}

/// Column positions for the entire table. egui lays out one strip per row,
/// with labels and resize handles only for the intersecting columns.
pub(super) struct TableGrid {
    edges: Vec<f32>,
    kinds: Vec<FieldKind>,
}

impl TableGrid {
    pub(super) fn new(names: &[&str], kinds: Vec<FieldKind>) -> Self {
        debug_assert_eq!(names.len(), kinds.len());
        let mut edges = vec![0.0];
        for &name in names {
            let width = match name {
                "timestamp" | "timestamp_utc" | crate::table_view::WINDOW_START => 180.0,
                "source" | "Source" => 240.0,
                "length" => 138.0,
                IDENTIFIER => 290.0,
                _ => 115.0,
            };
            edges.push(edges.last().unwrap() + width + CELL_GAP);
        }
        Self { edges, kinds }
    }

    fn visible_columns(&self, left: f32, right: f32) -> TableRange {
        let count = self.edges.len() - 1;
        let start = self.edges[1..].partition_point(|&edge| edge <= left);
        let end = self.edges[..count].partition_point(|&edge| edge < right);
        start..end.max(start)
    }

    fn draw_cell(&self, ui: &mut egui::Ui, column: usize, label: egui::Label) -> egui::Response {
        self.draw_tinted_cell(ui, column, label, None)
    }

    /// A cell, with a highlight's colour behind it, across the gap to the
    /// next column so that a highlighted column reads as one band.
    fn draw_tinted_cell(
        &self,
        ui: &mut egui::Ui,
        column: usize,
        label: egui::Label,
        tint: Option<Tint>,
    ) -> egui::Response {
        let row = ui.max_rect();
        let rect = Rect::from_min_max(
            pos2(row.left() + self.edges[column], row.top()),
            pos2(row.left() + self.edges[column + 1] - CELL_GAP, row.bottom()),
        );
        if let Some((fill, _)) = tint {
            let band = Rect::from_min_max(
                pos2(rect.left() - CELL_GAP / 2.0, rect.top()),
                pos2(rect.right() + CELL_GAP / 2.0, rect.bottom()),
            );
            ui.painter()
                .with_clip_rect(ui.clip_rect())
                .rect_filled(band, 0.0, fill);
        }
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(column)
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        cell.set_clip_rect(rect.intersect(ui.clip_rect()));
        cell.add(label.truncate())
    }

    /// A column's note in the notes row, in up to three lines, with all of it
    /// on hovering.
    fn draw_note(&self, ui: &mut egui::Ui, row: Rect, column: usize, note: &str) {
        let rect = Rect::from_min_max(
            pos2(row.left() + self.edges[column], row.top()),
            pos2(row.left() + self.edges[column + 1] - CELL_GAP, row.bottom()),
        );
        let mut text = egui::text::LayoutJob::simple(
            note.to_owned(),
            egui::FontId::proportional(12.0),
            ui.visuals().text_color(),
            rect.width(),
        );
        text.wrap.max_rows = 3;
        let galley = ui.fonts(|fonts| fonts.layout_job(text));
        ui.painter()
            .with_clip_rect(rect.intersect(ui.clip_rect()))
            .galley(rect.min, galley, ui.visuals().text_color());
        ui.interact(rect, ui.id().with(("note", column)), egui::Sense::hover())
            .on_hover_text(note);
    }

    /// Draw the grid; returns the rows and columns drawn, and what was
    /// clicked. Cells of columns named in `links` that hold a value are
    /// links, and `actions` are in every cell's right-click menu. With
    /// `notes`, a row under the names says what each column holds.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        id: egui::Id,
        names: &[&str],
        row_count: usize,
        cache: &RowCache,
        highlights: &Highlights,
        links: &std::collections::BTreeSet<String>,
        actions: &[String],
        notes: Option<&std::collections::BTreeMap<String, String>>,
    ) -> (TableRange, TableRange, Clicked) {
        let notes_height = notes.map_or(0.0, |_| NOTES_HEIGHT);
        let mut rows = 0..0;
        let mut columns = 0..0;
        let mut clicked = Clicked::default();
        egui::ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
            let left = ui.cursor().left();
            let top = ui.cursor().top();
            columns =
                self.visible_columns(ui.clip_rect().left() - left, ui.clip_rect().right() - left);
            // Keep vertical scrolling and the sticky header in egui's table.
            ui.spacing_mut().item_spacing.y = 0.0;
            TableBuilder::new(ui)
                .id_salt(id)
                .striped(true)
                .column(Column::exact(*self.edges.last().unwrap()).clip(true))
                .header(TYPE_HEIGHT + HEADER_HEIGHT + notes_height, |mut row| {
                    row.col(|ui| {
                        let header = ui.max_rect();
                        let split = header.top() + TYPE_HEIGHT;
                        let types = Rect::from_min_max(header.min, pos2(header.right(), split));
                        let under = split + HEADER_HEIGHT;
                        let names_rect = Rect::from_min_max(
                            pos2(header.left(), split),
                            pos2(header.right(), under),
                        );
                        let notes_rect = Rect::from_min_max(pos2(header.left(), under), header.max);
                        ui.painter()
                            .rect_filled(types, 0.0, ui.visuals().faint_bg_color);
                        let mut type_row =
                            ui.new_child(egui::UiBuilder::new().id_salt("types").max_rect(types));
                        let mut name_row = ui.new_child(
                            egui::UiBuilder::new().id_salt("names").max_rect(names_rect),
                        );
                        for column in columns.clone() {
                            let kind = datatype_label(self.kinds[column]);
                            let label = egui::RichText::new(kind).small();
                            self.draw_cell(&mut type_row, column, egui::Label::new(label))
                                .on_hover_text(kind);
                            let tint = highlights.whole_column(names[column]);
                            let mut title = egui::RichText::new(heading(names[column])).strong();
                            if let Some((_, text)) = tint {
                                title = title.color(text);
                            }
                            self.draw_tinted_cell(
                                &mut name_row,
                                column,
                                egui::Label::new(title),
                                tint,
                            );
                            if let Some(note) = notes.and_then(|notes| notes.get(names[column])) {
                                self.draw_note(ui, notes_rect, column, note);
                            }
                        }
                    });
                })
                .body(|body| {
                    body.rows(TABLE_ROW_HEIGHT, row_count, |mut row| {
                        let index = row.index();
                        if rows.is_empty() {
                            rows.start = index;
                        }
                        rows.end = index + 1;
                        let record = cache.row(index);
                        row.col(|ui| {
                            for column in columns.clone() {
                                let position =
                                    record.and_then(|(start, _)| column.checked_sub(start));
                                let value = record
                                    .zip(position)
                                    .and_then(|((_, row), position)| row.cells.get(position));
                                let tint = record
                                    .zip(position)
                                    .and_then(|((_, row), position)| row.highlight(position))
                                    .and_then(|highlight| highlights.color(highlight));
                                let text = match value.map(String::as_str) {
                                    Some("") => "—",
                                    Some(value) => value,
                                    None if column == columns.start => "…",
                                    None => "",
                                };
                                let mut shown = egui::RichText::new(text);
                                if let Some((_, color)) = tint {
                                    shown = shown.color(color);
                                }
                                let link = links.contains(names[column])
                                    && value.is_some_and(|value| !value.is_empty());
                                let response = if link {
                                    let color = ui.visuals().hyperlink_color;
                                    let label = egui::Label::new(shown.color(color).underline())
                                        .sense(egui::Sense::click());
                                    let response = self
                                        .draw_tinted_cell(ui, column, label, tint)
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text(format!("{text}: click to open"));
                                    if response.clicked() {
                                        clicked.link = Some((index, column));
                                    }
                                    response
                                } else {
                                    self.draw_tinted_cell(ui, column, egui::Label::new(shown), tint)
                                        .on_hover_text(text)
                                };
                                if !actions.is_empty() && value.is_some() {
                                    response.interact(egui::Sense::click()).context_menu(|ui| {
                                        for (action, label) in actions.iter().enumerate() {
                                            if ui.button(label).clicked() {
                                                clicked.action = Some((index, column, action));
                                                ui.close_menu();
                                            }
                                        }
                                    });
                                }
                            }
                        });
                    });
                });
            let bottom = ui.min_rect().bottom();
            let mut resize = None;
            for column in columns.clone() {
                let x = left + self.edges[column + 1] - CELL_GAP / 2.0;
                let line = [pos2(x, top), pos2(x, bottom)];
                let rect = Rect::from_two_pos(line[0], line[1])
                    .expand(ui.style().interaction.resize_grab_radius_side);
                let response = ui.interact(
                    rect,
                    id.with(("resize", column)),
                    egui::Sense::click_and_drag(),
                );
                let stroke = if response.hovered() || response.dragged() {
                    ui.style().interact(&response).bg_stroke
                } else {
                    ui.visuals().widgets.noninteractive.bg_stroke
                };
                ui.painter().line_segment(line, stroke);
                if response.hovered() || response.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
                }
                if response.double_clicked() {
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let width = |text: &str| {
                        ui.fonts(|fonts| {
                            fonts
                                .layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE)
                                .size()
                                .x
                        })
                    };
                    let mut ideal = width(heading(names[column]))
                        .max(width(datatype_label(self.kinds[column])));
                    for row in rows.clone() {
                        if let Some(text) = cache
                            .row(row)
                            .and_then(|(start, row)| row.cells.get(column.checked_sub(start)?))
                        {
                            ideal = ideal.max(width(text));
                        }
                    }
                    resize = Some((column, ideal + CELL_GAP));
                } else if response.dragged() {
                    let width = self.edges[column + 1] - self.edges[column] - CELL_GAP;
                    resize = Some((column, width + response.drag_delta().x));
                }
            }
            if let Some((column, width)) = resize {
                let edge = self.edges[column] + width.max(MIN_WIDTH) + CELL_GAP;
                let delta = edge - self.edges[column + 1];
                for position in &mut self.edges[column + 1..] {
                    *position += delta;
                }
                ui.ctx().request_repaint();
            }
        });
        (rows, columns, clicked)
    }
}

fn datatype_label(kind: FieldKind) -> &'static str {
    match kind {
        FieldKind::Text => "Text",
        FieldKind::Number => "Number",
        FieldKind::Boolean => "Boolean",
        FieldKind::Timestamp => "Date/time",
        FieldKind::Record => "Integer",
        FieldKind::Duration => "Duration",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_columns_respect_boundaries_and_offsets_in_wide_tables() {
        let grid = TableGrid::new(&["value"; 300], vec![FieldKind::Number; 300]);
        let left = grid.edges[20];
        assert_eq!(grid.visible_columns(left, grid.edges[24]), 20..24);
        assert_eq!(grid.visible_columns(left - 1.0, left + 1.0), 19..21);
        assert_eq!(
            grid.visible_columns(*grid.edges.last().unwrap(), f32::INFINITY),
            300..300
        );
    }

    #[test]
    fn wide_grid_reports_only_viewport_rows_and_columns() {
        let ctx = egui::Context::default();
        let names = ["value"; 300];
        let mut grid = TableGrid::new(&names, vec![FieldKind::Number; names.len()]);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 390.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let id = egui::Id::new("test grid");
                    let mut horizontal = egui::scroll_area::State::default();
                    horizontal.offset.x = grid.edges[120];
                    horizontal.store(ctx, ui.make_persistent_id(egui::Id::new(id)));
                    let (rows, columns, _) = grid.show(
                        ui,
                        id,
                        &names,
                        1_000_000,
                        &RowCache::default(),
                        &Highlights::default(),
                        &Default::default(),
                        &[],
                        None,
                    );
                    assert!(rows.len() < 30 && rows.start == 0, "{rows:?}");
                    assert!(
                        (3..=6).contains(&columns.len()) && columns.contains(&120),
                        "{columns:?}"
                    );
                });
            },
        );
    }
}
