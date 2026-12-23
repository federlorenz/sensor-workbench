//! Prepared tables and plots of views that are not on screen, kept so that
//! going back to a view shows it at once rather than preparing it again.
//! They share a memory cap; the least recently used goes first, and one that
//! would take more than half the cap is not kept.
use crate::{plot_view::PlotSettings, table_view::TableSettings};
use std::collections::BTreeMap;

/// A background view's table, or its plot.
pub(super) enum Kept {
    Table(Box<super::RawTable>),
    Plot(Box<super::plot_display::KeptPlot>),
}

/// What kept data was prepared from. A kept table or plot is used again only
/// while its view still has these settings over the same source revision.
#[derive(Clone, PartialEq)]
pub(super) struct Prepared {
    pub revision: String,
    pub table: TableSettings,
    /// For a plot, its settings; None for a table.
    pub plot: Option<PlotSettings>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Part {
    Table,
    Plot,
}

/// A view of an open dataset: the dataset's id, and the view's in it.
pub(super) type View = (u64, u64);

struct Entry<T> {
    prepared: Prepared,
    item: T,
    bytes: usize,
    /// When it was kept, in calls to `keep`: the smallest goes first.
    used: u64,
}

pub(super) struct KeptViews<T> {
    limit: usize,
    tick: u64,
    entries: BTreeMap<(View, Part), Entry<T>>,
}

impl<T> KeptViews<T> {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            tick: 0,
            entries: BTreeMap::new(),
        }
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Change the cap, dropping what no longer fits.
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
        self.entries
            .retain(|_, entry| entry.bytes.saturating_mul(2) <= limit);
        self.evict();
    }

    /// The memory kept, in bytes.
    pub fn bytes(&self) -> usize {
        self.entries.values().map(|entry| entry.bytes).sum()
    }

    /// How many tables and plots are kept.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Keep a view's table or plot, replacing what was kept for it. Returns
    /// whether it was kept: not when it would take more than half the cap.
    pub fn keep(
        &mut self,
        view: View,
        part: Part,
        prepared: Prepared,
        item: T,
        bytes: usize,
    ) -> bool {
        self.entries.remove(&(view, part));
        if bytes.saturating_mul(2) > self.limit {
            return false;
        }
        self.tick += 1;
        self.entries.insert(
            (view, part),
            Entry {
                prepared,
                item,
                bytes,
                used: self.tick,
            },
        );
        self.evict();
        true
    }

    /// Take back a view's table or plot if it was prepared from these
    /// settings. Anything kept for other settings is out of date, and is
    /// dropped.
    pub fn take(&mut self, view: View, part: Part, prepared: &Prepared) -> Option<T> {
        let entry = self.entries.remove(&(view, part))?;
        (entry.prepared == *prepared).then_some(entry.item)
    }

    /// Drop what is kept for a view, such as when it is deleted.
    pub fn forget_view(&mut self, view: View) {
        self.entries.retain(|(kept, _), _| *kept != view);
    }

    /// Drop what is kept for a dataset's views, as when it closes.
    pub fn forget_dataset(&mut self, dataset: u64) {
        self.entries.retain(|((kept, _), _), _| *kept != dataset);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn evict(&mut self) {
        while self.bytes() > self.limit {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

const MB: usize = 1024 * 1024;

/// The automatic cap: a tenth of the computer's memory, between 512 MB and
/// 4 GB, or 512 MB when the memory size is unknown.
pub(super) fn automatic_limit() -> usize {
    automatic_limit_for(total_memory())
}

fn automatic_limit_for(total: Option<u64>) -> usize {
    let tenth = total.map_or(512 * MB, |bytes| {
        usize::try_from(bytes / 10).unwrap_or(usize::MAX)
    });
    tenth.clamp(512 * MB, 4096 * MB)
}

/// The computer's physical memory, in bytes.
pub(super) fn total_memory() -> Option<u64> {
    use sysinfo::{MemoryRefreshKind, RefreshKind, System};
    let system = System::new_with_specifics(
        RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
    );
    Some(system.total_memory()).filter(|&bytes| bytes > 0)
}

/// A size in megabytes or gigabytes, for the settings menu.
pub(super) fn describe(bytes: usize) -> String {
    if bytes >= 1024 * MB {
        format!("{:.1} GB", bytes as f64 / (1024 * MB) as f64)
    } else {
        format!("{} MB", (bytes + MB / 2) / MB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(revision: &str) -> Prepared {
        Prepared {
            revision: revision.into(),
            table: TableSettings::default(),
            plot: None,
        }
    }

    #[test]
    fn least_recently_kept_views_go_first() {
        let mut kept = KeptViews::new(100);
        assert!(kept.keep((0, 1), Part::Table, prepared("r"), "one", 40));
        assert!(kept.keep((0, 2), Part::Table, prepared("r"), "two", 40));
        assert!(kept.keep((0, 2), Part::Plot, prepared("r"), "two plot", 10));
        assert_eq!((kept.len(), kept.bytes()), (3, 90));
        // A fourth pushes out the oldest, view 1's table.
        assert!(kept.keep((0, 3), Part::Table, prepared("r"), "three", 30));
        assert_eq!(kept.len(), 3);
        assert_eq!(kept.take((0, 1), Part::Table, &prepared("r")), None);
        assert_eq!(kept.take((0, 2), Part::Table, &prepared("r")), Some("two"));
        // Taking removes it.
        assert_eq!(kept.take((0, 2), Part::Table, &prepared("r")), None);
        assert_eq!(kept.bytes(), 40);

        // More than half the cap is not kept, and replaces nothing else.
        assert!(!kept.keep((0, 4), Part::Table, prepared("r"), "huge", 51));
        assert_eq!(kept.len(), 2);

        // Kept data for other settings is dropped when asked for.
        assert_eq!(kept.take((0, 3), Part::Table, &prepared("newer")), None);
        assert_eq!(kept.take((0, 3), Part::Table, &prepared("r")), None);

        // A smaller cap drops the oldest until the rest fit; none keeps
        // nothing.
        kept.keep((0, 5), Part::Table, prepared("r"), "five", 30);
        kept.keep((0, 6), Part::Table, prepared("r"), "six", 30);
        kept.set_limit(60);
        assert_eq!(kept.bytes(), 60);
        assert_eq!(kept.take((0, 2), Part::Plot, &prepared("r")), None);
        kept.forget_view((0, 6));
        // Another dataset's view of the same number is its own.
        kept.keep((1, 5), Part::Table, prepared("r"), "other five", 30);
        kept.forget_dataset(0);
        assert_eq!(kept.take((0, 5), Part::Table, &prepared("r")), None);
        assert_eq!(kept.bytes(), 30);
        kept.set_limit(0);
        assert_eq!(kept.len(), 0);
        assert!(!kept.keep((0, 7), Part::Plot, prepared("r"), "seven", 1));
    }

    #[test]
    fn the_automatic_cap_is_a_tenth_of_memory_within_bounds() {
        const GB: u64 = 1024 * 1024 * 1024;
        assert_eq!(automatic_limit_for(Some(16 * GB)), (16 * GB / 10) as usize);
        assert_eq!(automatic_limit_for(Some(2 * GB)), 512 * MB);
        assert_eq!(automatic_limit_for(Some(64 * GB)), 4096 * MB);
        assert_eq!(automatic_limit_for(None), 512 * MB);
        assert!(total_memory().is_some());
        assert_eq!(describe(1536 * MB), "1.5 GB");
        assert_eq!(describe(700 * MB), "700 MB");
    }
}
