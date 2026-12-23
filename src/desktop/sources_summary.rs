//! **Sources → Summary**: the dataset at a glance, and the metadata values
//! that can't be read.
use super::*;
use crate::summary::{count as plural, DatasetSummary, DiskUsage};

/// The summary worked out for one revision, kept until the revision changes.
pub(super) struct SummaryCache {
    revision: Arc<Revision>,
    summary: DatasetSummary,
    disk: Result<DiskUsage, String>,
}

impl Desktop {
    pub(super) fn sources_summary(&mut self, ui: &mut egui::Ui) {
        let (Some(revision), Some(doc)) = (&self.open.revision, &self.open.document) else {
            return;
        };
        if !self
            .open
            .summary_cache
            .as_ref()
            .is_some_and(|cache| Arc::ptr_eq(&cache.revision, revision))
        {
            self.open.summary_cache = Some(SummaryCache {
                revision: Arc::clone(revision),
                summary: DatasetSummary::new(revision),
                disk: DiskUsage::of(&doc.workspace, revision).map_err(|error| format!("{error:#}")),
            });
        }
        let Some(cache) = &self.open.summary_cache else {
            return;
        };
        let summary = &cache.summary;
        ui.label(format!(
            "{} · {}",
            plural(summary.sources, "source", "sources"),
            plural(summary.readings, "reading", "readings")
        ));
        if let Some((start, end, length)) = summary.span_parts() {
            ui.add_space(4.0);
            ui.weak("Time span (UTC)");
            ui.label(format!("{start} –"));
            ui.label(format!("{end} ({length})"));
        }
        if summary.span.is_some() || summary.untimed == 0 {
            ui.add_space(4.0);
            ui.weak("Logged without gaps")
                .on_hover_text("The sources' lengths added up: logging time, leaving out gaps.");
            ui.label(crate::duration::display(summary.logged_ms));
        }
        if summary.untimed > 0 {
            ui.add_space(4.0);
            ui.weak("Without times").on_hover_text(
                "Rows of tables imported without a timestamp column: they have no time, so \
                 time steps, time windows and plots over time leave them out.",
            );
            ui.label(summary.untimed_label());
        }
        ui.add_space(4.0);
        ui.weak("On disk").on_hover_text(
            "The readings as stored, compressed: the room they take in the saved dataset \
             file or the working folder.",
        );
        match &cache.disk {
            Ok(disk) => ui.label(disk.label()),
            Err(error) => ui.label("Unknown").on_hover_text(error),
        };
        ui.add_space(4.0);
        let groups = [
            ("Monitors", &summary.monitors),
            ("Schemas", &summary.schemas),
        ];
        for (heading, groups) in groups {
            egui::CollapsingHeader::new(format!("{heading} ({})", groups.len()))
                .id_salt(("sources_summary", heading))
                .show(ui, |ui| {
                    for group in groups {
                        ui.label(group.label());
                    }
                });
        }
        egui::CollapsingHeader::new(format!("Measurements ({})", summary.measurements.len()))
            .id_salt(("sources_summary", "Measurements"))
            .show(ui, |ui| {
                for measurement in &summary.measurements {
                    ui.label(measurement.heading());
                    ui.weak(measurement.details(summary.sources));
                }
            });
        egui::CollapsingHeader::new(format!("Time zones ({})", summary.time_zones.len()))
            .id_salt(("sources_summary", "Time zones"))
            .show(ui, |ui| {
                for group in &summary.time_zones {
                    ui.label(group.label());
                }
            });
        if ui
            .button("Copy summary")
            .on_hover_text("Copy this summary as text, such as for a methods section")
            .clicked()
        {
            ui.ctx()
                .copy_text(summary.text(cache.disk.as_ref().ok().copied()));
            self.status = "Copied the dataset summary.".into();
        }
        self.unreadable_metadata(ui);
    }

    fn unreadable_metadata(&self, ui: &mut egui::Ui) {
        let Some(revision) = &self.open.revision else {
            return;
        };
        let unreadable = revision.unreadable_metadata();
        if unreadable.is_empty() {
            return;
        }
        ui.add_space(4.0);
        ui.colored_label(
            ui.visuals().error_fg_color,
            if unreadable.len() == 1 {
                "1 metadata value can't be read".to_owned()
            } else {
                format!("{} metadata values can't be read", unreadable.len())
            },
        )
        .on_hover_text(
            "Values in number or datetime columns that don't read as that type. They are \
             kept as written, shown in red in the table, and count as missing in tables and \
             plots.",
        );
        egui::ScrollArea::vertical()
            .id_salt("unreadable_metadata")
            .max_height(160.0)
            .show(ui, |ui| {
                for item in &unreadable {
                    let source = revision
                        .sources
                        .iter()
                        .find(|source| source.key == item.source)
                        .map(records::source_label)
                        .unwrap_or_default();
                    ui.label(format!("{source} · {}: {}", item.column, item.value))
                        .on_hover_text(&item.reason);
                }
            });
    }
}
