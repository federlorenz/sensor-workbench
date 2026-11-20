//! The **Design panels** window: how many columns a panel grid has, and the
//! order its panels (and any blank cells) fill it in.
use eframe::egui;
use sensor_workbench::plot_view::{arrange_panels, PlotPanel};

pub(in crate::desktop) struct PanelDesigner {
    automatic: bool,
    columns: u32,
    /// Each grid cell's panel title, or None for a blank cell.
    cells: Vec<Option<String>>,
    /// The plot's panel titles, in sorted order.
    titles: Vec<String>,
}

pub(in crate::desktop) enum Outcome {
    Apply(PlotPanel),
    Cancel,
}

/// The size of a panel's card in the window's grid.
const CARD: egui::Vec2 = egui::vec2(150.0, 46.0);

impl PanelDesigner {
    /// Start from the applied panel settings, for a plot with these panels.
    pub fn new(panel: &PlotPanel, titles: Vec<String>) -> Self {
        let cells = arrange_panels(&titles, &panel.order)
            .into_iter()
            .map(|cell| cell.map(|index| titles[index].clone()))
            .collect();
        Self {
            automatic: panel.columns.is_none(),
            columns: panel
                .columns
                .unwrap_or_else(|| Self::square_columns(titles.len())),
            cells,
            titles,
        }
    }

    /// Columns for a grid about as wide as it is tall.
    fn square_columns(count: usize) -> u32 {
        ((count.max(1) as f64).sqrt().ceil() as u32).clamp(1, PlotPanel::MAX_COLUMNS)
    }

    /// The panel settings designed here, keeping `panel`'s variables. Blank
    /// cells at the end are dropped, and the sorted order without blanks is
    /// kept as no order, as a plot without a design has.
    pub fn settings(&self, panel: &PlotPanel) -> PlotPanel {
        let mut order = self.cells.clone();
        while order.last() == Some(&None) {
            order.pop();
        }
        if order.len() == self.titles.len()
            && order
                .iter()
                .zip(&self.titles)
                .all(|(cell, title)| cell.as_ref() == Some(title))
        {
            order.clear();
        }
        PlotPanel {
            columns: (!self.automatic).then_some(self.columns),
            order,
            ..panel.clone()
        }
    }

    /// Move a cell to another position, shifting those between.
    fn move_cell(&mut self, from: usize, to: usize) {
        if from < self.cells.len() && from != to {
            let cell = self.cells.remove(from);
            self.cells.insert(to.min(self.cells.len()), cell);
        }
    }

    fn reset(&mut self) {
        self.cells = self.titles.iter().cloned().map(Some).collect();
    }

    /// Columns the preview shows: the chosen number, or for automatic
    /// columns a square grid.
    fn preview_columns(&self) -> usize {
        let columns = if self.automatic {
            Self::square_columns(self.cells.len())
        } else {
            self.columns
        };
        (columns as usize).clamp(1, self.cells.len().max(1))
    }

    /// Show the window. Returns what to do once Apply or Cancel is pressed.
    pub fn show(&mut self, ctx: &egui::Context, applied: &PlotPanel) -> Option<Outcome> {
        let modal = egui::Modal::new(egui::Id::new("panel_designer")).show(ctx, |ui| {
            ui.heading("Design panels");
            ui.horizontal(|ui| {
                ui.label("Columns");
                ui.radio_value(&mut self.automatic, true, "Automatic");
                ui.radio_value(&mut self.automatic, false, "Fixed");
                let most = (self.cells.len() as u32).clamp(1, PlotPanel::MAX_COLUMNS);
                self.columns = self.columns.clamp(1, most);
                ui.add_enabled(
                    !self.automatic,
                    egui::DragValue::new(&mut self.columns).range(1..=most),
                );
            });
            let columns = self.preview_columns();
            let rows = self.cells.len().div_ceil(columns);
            let blanks = self.cells.iter().filter(|cell| cell.is_none()).count();
            let mut cells = format!("{} panels", self.titles.len());
            if blanks > 0 {
                let plural = if blanks == 1 { "" } else { "s" };
                cells.push_str(&format!(" and {blanks} blank cell{plural}"));
            }
            ui.weak(if self.automatic {
                format!(
                    "{cells}. The plot chooses the columns that fit the canvas; the order below \
                     is kept."
                )
            } else {
                format!("{cells} in {columns} columns × {rows} rows.")
            });
            ui.weak("Drag a panel by its title, or use ◀ ▶, to change its place.");
            ui.separator();

            let mut moved = None;
            let mut removed = None;
            let last = self.cells.len().saturating_sub(1);
            egui::ScrollArea::both()
                .max_height(ctx.screen_rect().height() * 0.6)
                .max_width(ctx.screen_rect().width() * 0.8)
                .show(ui, |ui| {
                    egui::Grid::new("panel_design_grid")
                        .spacing([6.0, 6.0])
                        .show(ui, |ui| {
                            for (position, cell) in self.cells.iter().enumerate() {
                                let card = ui.scope(|ui| {
                                    egui::Frame::group(ui.style()).show(ui, |ui| {
                                        ui.set_min_size(CARD);
                                        ui.set_max_width(CARD.x);
                                        ui.vertical(|ui| {
                                            let id = egui::Id::new(("panel_cell", position));
                                            ui.dnd_drag_source(id, position, |ui| {
                                                let text = match cell {
                                                    Some(title) => egui::RichText::new(title),
                                                    None => egui::RichText::new("Blank").weak(),
                                                };
                                                ui.add(egui::Label::new(text).truncate());
                                            })
                                            .response
                                            .on_hover_text(cell.as_deref().unwrap_or("Blank"));
                                            ui.horizontal(|ui| {
                                                if ui
                                                    .add_enabled(
                                                        position > 0,
                                                        egui::Button::new("◀").small(),
                                                    )
                                                    .on_hover_text("Earlier")
                                                    .clicked()
                                                {
                                                    moved = Some((position, position - 1));
                                                }
                                                if ui
                                                    .add_enabled(
                                                        position < last,
                                                        egui::Button::new("▶").small(),
                                                    )
                                                    .on_hover_text("Later")
                                                    .clicked()
                                                {
                                                    moved = Some((position, position + 1));
                                                }
                                                if cell.is_none()
                                                    && ui
                                                        .small_button("×")
                                                        .on_hover_text("Remove this blank cell")
                                                        .clicked()
                                                {
                                                    removed = Some(position);
                                                }
                                            });
                                        });
                                    });
                                });
                                let response = card.response;
                                if response.dnd_hover_payload::<usize>().is_some() {
                                    ui.painter().rect_stroke(
                                        response.rect,
                                        4.0,
                                        ui.visuals().selection.stroke,
                                        egui::StrokeKind::Outside,
                                    );
                                }
                                if let Some(from) = response.dnd_release_payload::<usize>() {
                                    moved = Some((*from, position));
                                }
                                if (position + 1) % columns == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                });
            if let Some((from, to)) = moved {
                self.move_cell(from, to);
            }
            if let Some(position) = removed {
                self.cells.remove(position);
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui
                    .button("Add blank cell")
                    .on_hover_text("Adds an empty cell at the end, to drag where a gap is wanted")
                    .clicked()
                {
                    self.cells.push(None);
                }
                if ui
                    .button("Reset order")
                    .on_hover_text("Sorted order, without blank cells")
                    .clicked()
                {
                    self.reset();
                }
            });
            ui.separator();
            let designed = self.settings(applied);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(designed != *applied, egui::Button::new("Apply"))
                    .clicked()
                {
                    return Some(Outcome::Apply(designed));
                }
                ui.button("Cancel").clicked().then_some(Outcome::Cancel)
            })
            .inner
        });
        if modal.should_close() {
            return Some(Outcome::Cancel);
        }
        modal.inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn designs_keep_their_order_columns_and_blanks() {
        let titles: Vec<String> = ["A", "B", "C"].map(str::to_owned).into();
        let applied = PlotPanel {
            enabled: true,
            variables: vec!["site".into()],
            ..PlotPanel::default()
        };
        let mut designer = PanelDesigner::new(&applied, titles.clone());
        assert!(designer.automatic);
        assert_eq!(designer.columns, 2);
        // Untouched, the design is what is applied.
        assert_eq!(designer.settings(&applied), applied);

        designer.move_cell(2, 0);
        designer.cells.insert(1, None);
        designer.cells.push(None);
        designer.automatic = false;
        designer.columns = 2;
        let designed = designer.settings(&applied);
        assert_eq!(designed.columns, Some(2));
        assert_eq!(designed.variables, applied.variables);
        // The blank at the end is dropped.
        assert_eq!(
            designed.order,
            [Some("C".into()), None, Some("A".into()), Some("B".into())]
        );
        assert_eq!(designer.preview_columns(), 2);

        // Reopening shows the design; resetting gives sorted order again.
        let mut reopened = PanelDesigner::new(&designed, titles);
        assert_eq!(reopened.cells, designed.order);
        assert!(!reopened.automatic);
        reopened.reset();
        assert!(reopened.settings(&designed).order.is_empty());
    }
}
