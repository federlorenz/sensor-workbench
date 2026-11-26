use super::{table_controls::heading, RowCache, TableRange, TABLE_ROW_HEIGHT};
use eframe::egui::{self, pos2, Rect};
use egui_extras::{Column, TableBuilder};
use sensor_workbench::{dataset::FieldKind, model::IDENTIFIER};

const TYPE_HEIGHT: f32 = 18.0;
const HEADER_HEIGHT: f32 = 25.0;
const CELL_GAP: f32 = 8.0;
const MIN_WIDTH: f32 = 32.0;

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
                "timestamp" | "timestamp_utc" | sensor_workbench::table_view::WINDOW_START => 180.0,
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
        let row = ui.max_rect();
        let rect = Rect::from_min_max(
            pos2(row.left() + self.edges[column], row.top()),
            pos2(row.left() + self.edges[column + 1] - CELL_GAP, row.bottom()),
        );
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(column)
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        cell.set_clip_rect(rect.intersect(ui.clip_rect()));
        cell.add(label.truncate())
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        id: egui::Id,
        names: &[&str],
        row_count: usize,
        cache: &RowCache,
    ) -> (TableRange, TableRange) {
        let mut rows = 0..0;
        let mut columns = 0..0;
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
                .header(TYPE_HEIGHT + HEADER_HEIGHT, |mut row| {
                    row.col(|ui| {
                        let header = ui.max_rect();
                        let split = header.top() + TYPE_HEIGHT;
                        let types = Rect::from_min_max(header.min, pos2(header.right(), split));
                        let names_rect = Rect::from_min_max(pos2(header.left(), split), header.max);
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
                            let title = egui::RichText::new(heading(names[column])).strong();
                            self.draw_cell(&mut name_row, column, egui::Label::new(title));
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
                                let value = record.and_then(|(start, cells)| {
                                    cells.get(column.checked_sub(start)?)
                                });
                                let text = match value.map(String::as_str) {
                                    Some("") => "—",
                                    Some(value) => value,
                                    None if column == columns.start => "…",
                                    None => "",
                                };
                                self.draw_cell(ui, column, egui::Label::new(text))
                                    .on_hover_text(text);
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
                            .and_then(|(start, cells)| cells.get(column.checked_sub(start)?))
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
        (rows, columns)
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
                    let (rows, columns) =
                        grid.show(ui, id, &names, 1_000_000, &RowCache::default());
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
