//! A table's rows as the table grid shows them: the imported records or a
//! prepared view, read in blocks in the background and cached around what
//! is on screen.
use super::*;
use crate::table_view::ColumnHighlight;

pub(super) const TABLE_ROW_HEIGHT: f32 = 18.0;
pub(super) const TABLE_BLOCK_ROWS: usize = 256;
pub(super) const TABLE_CACHE_BLOCKS: usize = 8;
pub(super) const TABLE_COLUMN_OVERSCAN: usize = 3;

/// A row's cells as shown, and which highlight colours each: none, or the
/// highlight's position in the view's list plus one. Rows of a table without
/// highlights have no marks.
#[derive(Default)]
pub(super) struct CachedRow {
    pub(super) cells: Vec<String>,
    pub(super) marks: Vec<u8>,
}

impl CachedRow {
    fn plain(cells: Vec<String>) -> Self {
        Self {
            cells,
            marks: Vec::new(),
        }
    }

    /// The highlight colouring cell `index`, by its position in the list.
    pub(super) fn highlight(&self, index: usize) -> Option<usize> {
        self.marks
            .get(index)
            .and_then(|&mark| usize::from(mark).checked_sub(1))
    }
}
pub(super) type TableRange = std::ops::Range<usize>;

pub(super) struct CachedBlock {
    pub(super) columns: TableRange,
    pub(super) rows: Vec<CachedRow>,
}

pub(super) struct PendingBlock {
    pub(super) block: usize,
    pub(super) columns: TableRange,
    pub(super) receiver: Receiver<Result<Vec<CachedRow>>>,
}

/// A table's rows: the imported records or a prepared view. Both indexes are
/// large and differ in size, so they are boxed.
pub(super) enum TableRows {
    Imported(Box<records::TableIndex>),
    View(Box<crate::query::ViewIndex>),
}

impl TableRows {
    /// How the rows of its links to other datasets matched.
    pub(super) fn links(&self) -> &[crate::linked::LinkCounts] {
        match self {
            Self::Imported(_) => &[],
            Self::View(index) => index.links(),
        }
    }

    pub(super) fn row_count(&self) -> usize {
        match self {
            Self::Imported(index) => index.row_count(),
            Self::View(index) => index.row_count(),
        }
    }

    pub(super) fn fields(&self) -> Vec<&str> {
        match self {
            Self::Imported(index) => ["timestamp_utc", "source"]
                .into_iter()
                .chain(index.columns().iter().map(String::as_str))
                .chain([IDENTIFIER])
                .collect(),
            Self::View(index) => index.fields().iter().map(String::as_str).collect(),
        }
    }

    pub(super) fn field_kinds(&self) -> Vec<FieldKind> {
        match self {
            Self::Imported(index) => [FieldKind::Timestamp, FieldKind::Text]
                .into_iter()
                .chain(index.column_kinds().iter().copied())
                .chain([FieldKind::Text])
                .collect(),
            Self::View(index) => index.field_kinds().to_vec(),
        }
    }

    pub(super) fn read(
        &self,
        workspace: &Path,
        revision: &Revision,
        range: TableRange,
        columns: TableRange,
        highlights: &[ColumnHighlight],
    ) -> Result<Vec<CachedRow>> {
        Ok(match self {
            Self::Imported(index) => {
                let width = index.columns().len();
                let offset = |column: usize| column.saturating_sub(2).min(width);
                index
                    .read_columns(
                        workspace,
                        revision,
                        range,
                        offset(columns.start)..offset(columns.end),
                    )?
                    .into_iter()
                    .map(|row| {
                        let mut cells = Vec::with_capacity(columns.len());
                        if columns.contains(&0) {
                            cells.push(row.time.map(time_label).unwrap_or_default());
                        }
                        if columns.contains(&1) {
                            cells.push(row.source);
                        }
                        cells.extend(row.values);
                        if columns.contains(&(width + 2)) {
                            cells.push(row.identifier);
                        }
                        CachedRow::plain(cells)
                    })
                    .collect()
            }
            Self::View(index) => {
                let fields = &index.fields()[columns.clone()];
                // Each column's highlights, latest first, with their
                // patterns compiled once for the block. At most 255 count.
                let rules: Vec<Vec<(u8, &ColumnHighlight, Option<regex::Regex>)>> = fields
                    .iter()
                    .map(|field| {
                        highlights
                            .iter()
                            .enumerate()
                            .take(usize::from(u8::MAX))
                            .rev()
                            .filter(|(_, highlight)| highlight.field == *field)
                            .map(|(position, highlight)| {
                                (position as u8 + 1, highlight, highlight.regex())
                            })
                            .collect()
                    })
                    .collect();
                let marked = rules.iter().any(|rules| !rules.is_empty());
                index
                    .read_columns(workspace, revision, range, columns.clone())?
                    .into_iter()
                    .map(|row| {
                        let mut marks = Vec::new();
                        if marked {
                            marks = rules
                                .iter()
                                .zip(&row)
                                .map(|(rules, value)| {
                                    rules
                                        .iter()
                                        .find(|(_, highlight, regex)| {
                                            highlight.colors(value, regex.as_ref())
                                        })
                                        .map_or(0, |(mark, _, _)| *mark)
                                })
                                .collect();
                        }
                        let cells = fields
                            .iter()
                            .zip(row)
                            .map(|(field, value)| crate::query::display_view_cell(field, value))
                            .collect();
                        CachedRow { cells, marks }
                    })
                    .collect()
            }
        })
    }
}

#[derive(Default)]
pub(super) struct RowCache {
    // Least recently used first. Each row block holds a horizontal window.
    pub(super) blocks: VecDeque<(usize, CachedBlock)>,
}

impl RowCache {
    pub(super) fn row(&self, index: usize) -> Option<(usize, &CachedRow)> {
        let block = index / TABLE_BLOCK_ROWS;
        let (_, cached) = self.blocks.iter().find(|(key, _)| *key == block)?;
        Some((
            cached.columns.start,
            cached.rows.get(index % TABLE_BLOCK_ROWS)?,
        ))
    }

    pub(super) fn touch(&mut self, block: usize, columns: &TableRange) -> bool {
        let Some(pos) = self.blocks.iter().position(|(key, cached)| {
            *key == block
                && cached.columns.start <= columns.start
                && cached.columns.end >= columns.end
        }) else {
            return false;
        };
        let entry = self.blocks.remove(pos).expect("block position exists");
        self.blocks.push_back(entry);
        true
    }

    pub(super) fn insert(&mut self, block: usize, columns: TableRange, rows: Vec<CachedRow>) {
        self.blocks.retain(|(key, _)| *key != block);
        self.blocks
            .push_back((block, CachedBlock { columns, rows }));
        if self.blocks.len() > TABLE_CACHE_BLOCKS {
            self.blocks.pop_front();
        }
    }
}

pub(super) struct RawTable {
    pub(super) index: Arc<TableRows>,
    pub(super) grid: table_grid::TableGrid,
    pub(super) cache: RowCache,
    pub(super) pending: Option<PendingBlock>,
    pub(super) cancellation: Arc<records::ReadCancellation>,
    pub(super) error: Option<String>,
    pub(super) last_top: usize,
    pub(super) scrolling_down: bool,
    /// The view's highlights the cached rows were marked with.
    pub(super) highlights: Arc<Vec<ColumnHighlight>>,
}

/// The dataset a background table read works on, kept alive while it runs.
#[derive(Clone, Copy)]
pub(super) struct ReadTarget<'a> {
    pub(super) workspace: &'a Path,
    pub(super) revision: &'a Arc<Revision>,
    pub(super) project_workspace: &'a Option<Arc<project::ProjectWorkspace>>,
}

impl RawTable {
    /// Roughly how much memory the table keeps: its index and the text of
    /// the rows read for the grid.
    pub(super) fn memory_bytes(&self) -> usize {
        let index = match &*self.index {
            TableRows::View(index) => index.memory_bytes(),
            TableRows::Imported(_) => 0,
        };
        let text: usize = self
            .cache
            .blocks
            .iter()
            .flat_map(|(_, block)| &block.rows)
            .map(|row| {
                row.marks.capacity()
                    + row
                        .cells
                        .iter()
                        .map(|cell| std::mem::size_of::<String>() + cell.capacity())
                        .sum::<usize>()
            })
            .sum();
        index + text
    }

    pub(super) fn new(index: records::TableIndex) -> Self {
        Self::with_index(TableRows::Imported(Box::new(index)))
    }

    pub(super) fn with_index(index: TableRows) -> Self {
        Self {
            grid: table_grid::TableGrid::new(&index.fields(), index.field_kinds()),
            index: Arc::new(index),
            cache: RowCache::default(),
            pending: None,
            cancellation: Arc::default(),
            error: None,
            last_top: 0,
            scrolling_down: true,
            highlights: Arc::default(),
        }
    }

    /// Mark rows with the view's current highlights: when they change, the
    /// rows on screen are read again (a block at a time, as when scrolling)
    /// and an in-flight read with the old ones is dropped.
    pub(super) fn set_highlights(&mut self, highlights: Vec<ColumnHighlight>) {
        if *self.highlights == highlights {
            return;
        }
        self.highlights = Arc::new(highlights);
        self.cache = RowCache::default();
        self.pending = None;
    }

    pub(super) fn poll(&mut self) {
        let Some(pending) = &self.pending else {
            return;
        };
        match pending.receiver.try_recv() {
            Ok(Ok(rows)) => self
                .cache
                .insert(pending.block, pending.columns.clone(), rows),
            Ok(Err(error)) => self.error = Some(format!("{error:#}")),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = Some("Table reader stopped unexpectedly".into());
            }
        }
        self.pending = None;
    }

    pub(super) fn prefetch(
        &mut self,
        drawn: TableRange,
        visible_columns: TableRange,
        column_count: usize,
        target: ReadTarget<'_>,
        ctx: &egui::Context,
    ) {
        let ReadTarget {
            workspace,
            revision,
            project_workspace,
        } = target;
        if drawn.start != self.last_top {
            self.scrolling_down = drawn.start > self.last_top;
            self.last_top = drawn.start;
        }

        let first_block = drawn.start / TABLE_BLOCK_ROWS;
        let last_block = (drawn.end - 1) / TABLE_BLOCK_ROWS;
        let mut missing = None;
        for block in first_block..=last_block {
            if !self.cache.touch(block, &visible_columns) {
                missing.get_or_insert(block);
            }
        }
        if self.pending.is_some() || self.error.is_some() {
            return;
        }

        let total = self.index.row_count();
        let adjacent = if self.scrolling_down {
            (last_block + 1 < total.div_ceil(TABLE_BLOCK_ROWS)).then_some(last_block + 1)
        } else {
            first_block.checked_sub(1)
        };
        let Some(block) = missing
            .or_else(|| adjacent.filter(|&block| !self.cache.touch(block, &visible_columns)))
        else {
            return;
        };
        let offset = block * TABLE_BLOCK_ROWS;
        let range = offset..offset.saturating_add(TABLE_BLOCK_ROWS).min(total);
        let (send, receiver) = mpsc::channel();
        let columns = visible_columns.start.saturating_sub(TABLE_COLUMN_OVERSCAN)
            ..(visible_columns.end + TABLE_COLUMN_OVERSCAN).min(column_count);
        self.pending = Some(PendingBlock {
            block,
            columns: columns.clone(),
            receiver,
        });
        let index = Arc::clone(&self.index);
        let revision = Arc::clone(revision);
        let workspace = workspace.to_path_buf();
        let project_workspace = project_workspace.clone();
        let cancellation = Arc::clone(&self.cancellation);
        let highlights = Arc::clone(&self.highlights);
        let ctx = ctx.clone();
        thread::spawn(move || {
            // Keep the extracted portable dataset alive through any in-flight read.
            let _project_workspace = project_workspace;
            let started = std::env::var_os("SENSOR_WORKBENCH_PROFILE_TABLE")
                .map(|_| std::time::Instant::now());
            let (rows, width) = (range.len(), columns.len());
            let result =
                cancellation.run(|| index.read(&workspace, &revision, range, columns, &highlights));
            if let Some(started) = started {
                eprintln!(
                    "Table viewport: {:.3}s ({rows} rows × {width} columns)",
                    started.elapsed().as_secs_f64()
                );
            }
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }
}

impl Drop for RawTable {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}
