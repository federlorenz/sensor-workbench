//! Prepared plots shared between view tabs and combined figures: a plot is
//! prepared once for the same data, table steps and plot, whichever tab or
//! figure asks first, and the others take it from here. They count against
//! the background memory cap, with what is kept for tabs in the background;
//! the least recently used goes first.
use super::plot_render::PreparedPlot;
use sensor_workbench::{
    plot_view::{PlotGeneral, PlotSettings},
    table_view::TableSettings,
};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, MutexGuard},
};

/// What a prepared plot's series depend on: the dataset revision, the
/// table's settings, and the plot's type, axes and grouping. Legends,
/// appearance, axis limits and the like are drawn from the series, so a
/// plot that differs only in those shares them.
#[derive(Clone, PartialEq)]
pub(super) struct PlotData {
    revision: String,
    table: TableSettings,
    general: PlotGeneral,
    groups: BTreeSet<String>,
}

impl PlotData {
    pub fn new(revision: &str, table: &TableSettings, plot: &PlotSettings) -> Self {
        Self {
            revision: revision.to_owned(),
            table: table.clone(),
            general: plot.general.clone(),
            groups: plot.groups.clone(),
        }
    }
}

struct Entry {
    data: PlotData,
    plot: Arc<PreparedPlot>,
    bytes: usize,
    used: u64,
}

#[derive(Default)]
pub(super) struct PreparedPlots {
    entries: Vec<Entry>,
    tick: u64,
    /// The memory the shared plots may take: the background cap, less what
    /// is kept for tabs in the background.
    budget: usize,
    /// Plots prepared, and plots taken from here instead, since the app
    /// started: what the sharing saves.
    counts: ShareCounts,
}

/// How often a plot was prepared, and how often one kept here was taken
/// instead of preparing it again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ShareCounts {
    pub prepared: u64,
    pub reused: u64,
}

impl PreparedPlots {
    /// The plot prepared for this data, if it is kept.
    pub fn get(&mut self, data: &PlotData) -> Option<Arc<PreparedPlot>> {
        self.tick += 1;
        let tick = self.tick;
        self.entries
            .iter_mut()
            .find(|entry| entry.data == *data)
            .map(|entry| {
                entry.used = tick;
                Arc::clone(&entry.plot)
            })
    }

    /// Keep a prepared plot for others to use. Plots of other revisions are
    /// out of date and are dropped; one that would take more than half the
    /// budget is not kept.
    pub fn keep(&mut self, data: PlotData, plot: Arc<PreparedPlot>) {
        self.entries
            .retain(|entry| entry.data.revision == data.revision && entry.data != data);
        let bytes = plot.memory_bytes();
        if self.budget == 0 || bytes.saturating_mul(2) > self.budget {
            return;
        }
        self.tick += 1;
        self.entries.push(Entry {
            data,
            plot,
            bytes,
            used: self.tick,
        });
        self.evict();
    }

    /// Change the budget, dropping what no longer fits.
    pub fn set_budget(&mut self, budget: usize) {
        if budget != self.budget {
            self.budget = budget;
            if budget == 0 {
                self.entries.clear();
            }
            self.evict();
        }
    }

    pub fn bytes(&self) -> usize {
        self.entries.iter().map(|entry| entry.bytes).sum()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn counts(&self) -> ShareCounts {
        self.counts
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn evict(&mut self) {
        while self.bytes() > self.budget {
            let Some(oldest) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(index, _)| index)
            else {
                break;
            };
            self.entries.remove(oldest);
        }
    }
}

/// The shared plots, for the threads that prepare plots and figures.
#[derive(Clone, Default)]
pub(super) struct SharedPlots(Arc<Mutex<PreparedPlots>>);

impl SharedPlots {
    pub fn lock(&self) -> MutexGuard<'_, PreparedPlots> {
        // A thread that panicked while holding the lock leaves nothing half
        // done here worth refusing for.
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The plot prepared for this data, kept or prepared now and kept.
    pub fn get_or_prepare(
        &self,
        data: PlotData,
        prepare: impl FnOnce() -> anyhow::Result<Option<PreparedPlot>>,
    ) -> anyhow::Result<Option<Arc<PreparedPlot>>> {
        {
            let mut plots = self.lock();
            if let Some(plot) = plots.get(&data) {
                plots.counts.reused += 1;
                return Ok(Some(plot));
            }
        }
        // Prepared without holding the lock, so others can use the kept
        // plots meanwhile.
        let Some(plot) = prepare()? else {
            return Ok(None);
        };
        let plot = Arc::new(plot);
        let mut plots = self.lock();
        plots.counts.prepared += 1;
        plots.keep(data, Arc::clone(&plot));
        Ok(Some(plot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sensor_workbench::plot_view::PlotLegend;

    fn plot() -> PreparedPlot {
        PreparedPlot::new(Vec::new(), PlotGeneral::default(), Vec::new())
    }

    #[test]
    fn plots_are_shared_by_their_data_not_their_appearance() -> anyhow::Result<()> {
        let shared = SharedPlots::default();
        shared.lock().set_budget(1 << 20);
        let table = TableSettings::default();
        let mut settings = PlotSettings::default();
        let data = PlotData::new("r1", &table, &settings);
        let mut prepared = 0;
        let first = shared.get_or_prepare(data.clone(), || {
            prepared += 1;
            Ok(Some(plot()))
        })?;
        // A plot that differs only in its legend takes the same series.
        settings.legend = PlotLegend {
            show: false,
            ..PlotLegend::default()
        };
        let again = shared.get_or_prepare(PlotData::new("r1", &table, &settings), || {
            prepared += 1;
            Ok(Some(plot()))
        })?;
        assert_eq!(prepared, 1);
        assert_eq!(
            shared.lock().counts(),
            ShareCounts {
                prepared: 1,
                reused: 1
            }
        );
        assert!(Arc::ptr_eq(
            first.as_ref().unwrap(),
            again.as_ref().unwrap()
        ));
        // Another grouping is other data; another revision drops the old.
        settings.groups = ["identifier".to_owned()].into();
        shared.get_or_prepare(PlotData::new("r1", &table, &settings), || {
            prepared += 1;
            Ok(Some(plot()))
        })?;
        assert_eq!((prepared, shared.lock().len()), (2, 2));
        shared.get_or_prepare(PlotData::new("r2", &table, &settings), || {
            prepared += 1;
            Ok(Some(plot()))
        })?;
        assert_eq!((prepared, shared.lock().len()), (3, 1));
        // Nothing to plot is not kept.
        assert!(shared.get_or_prepare(data.clone(), || Ok(None))?.is_none());
        // No budget keeps nothing.
        shared.lock().set_budget(0);
        assert_eq!(shared.lock().len(), 0);
        Ok(())
    }
}
