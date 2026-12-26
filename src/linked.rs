//! Links between datasets: columns brought into a view from another
//! dataset, or from a view saved in it, by a rule over any columns the user
//! chooses. A link's step keeps the rule, never a copy of the data: the
//! other dataset is read, and every row matched again, whenever the table is
//! prepared.
//!
//! A row is expected to match one row of the other dataset. Where one
//! matches several, the link does not apply until it says what to do with
//! them ([`Several`]), and it stops again if several newly appear.
pub mod pairs;
pub mod shared;
pub mod through;

use crate::{
    dataset::{FieldKind, Value},
    model::SourceTimeZone,
    project,
    projects::ProjectLink,
    query::{
        display_view_value,
        link_formula::{self, LinkFormula},
        view_columns, Clock, ViewIndex,
    },
    records::check_cancelled,
    table_view::{ColumnEdit, ColumnKind, TableLayout, TableSettings, TimeBasis},
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use shared::Kept;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};
use through::Way;

/// The most rows a linked dataset or view may have: the columns a link reads
/// are held in memory.
pub const MAX_ROWS: usize = 5_000_000;
const EXAMPLES: usize = 5;

/// A link to another dataset, as a view's step keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DatasetLink {
    /// The other dataset's file: relative to this dataset's folder, with
    /// `/` between folders, or absolute when they share none.
    pub dataset: String,
    /// The view saved in it whose table is linked; its whole table if none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// What a row of the other dataset must meet, all of them, to match.
    #[serde(default)]
    pub pairs: Vec<LinkPair>,
    /// A formula that must also be true of the two rows, whose columns it
    /// names as `this.column` and `other.column`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// The columns brought in.
    pub columns: Vec<LinkColumn>,
    #[serde(default)]
    pub several: Several,
    /// The link does not apply while two rows of the view match the same row
    /// of the other dataset.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub once: bool,
    /// The way to the other dataset if it is matched through others, one
    /// after the other: the last hop is to `dataset` itself. Such a link has
    /// no pairs or formula of its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub through: Vec<LinkHop>,
    /// Whether its columns join those of a step before it that repeated the
    /// rows for the same matches, rather than repeating them for each again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub joined: bool,
}

/// A step on the way to a dataset matched through others: from the view, or
/// from the dataset of the hop before, to the whole table of another.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkHop {
    /// Named as [`DatasetLink::dataset`] is.
    pub dataset: String,
    #[serde(default)]
    pub pairs: Vec<LinkPair>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// Which match to go on from if a row has several: all of them, unless
    /// it takes one.
    #[serde(default)]
    pub several: Several,
}

/// One condition of a link, between a column of the view and one of the
/// other dataset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkPair {
    /// The view's column.
    pub column: String,
    /// The other dataset's.
    pub other: String,
    #[serde(default)]
    pub rule: LinkRule,
    /// For rules other than equal, how far apart the two may be: in
    /// milliseconds for datetimes and durations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkRule {
    #[default]
    Equal,
    /// The other dataset's value is at or before the row's.
    AtOrBefore,
    /// The other dataset's value is at or after the row's.
    AtOrAfter,
    /// Of the rows that meet the other conditions, those nearest to the
    /// row's value.
    Nearest,
}

impl LinkRule {
    pub const ALL: [Self; 4] = [
        Self::Equal,
        Self::AtOrBefore,
        Self::AtOrAfter,
        Self::Nearest,
    ];

    /// Said of the other dataset's column, before the view's.
    pub fn label(self) -> &'static str {
        match self {
            Self::Equal => "equals",
            Self::AtOrBefore => "is at or before",
            Self::AtOrAfter => "is at or after",
            Self::Nearest => "is nearest to",
        }
    }
}

/// A column a link brings in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkColumn {
    /// Its name in the other dataset.
    pub column: String,
    /// Its name in the view.
    pub name: String,
    /// The type of the values brought in.
    pub kind: ColumnKind,
    /// How several matches make one value, with [`Several::Summarise`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<LinkSummary>,
}

/// What a link does with a row that matches several.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Several {
    /// Nothing: the link does not apply while any row does.
    #[default]
    Stop,
    /// Take the match with the lowest value of one of its columns.
    First { by: String },
    /// Take the match with the highest.
    Last { by: String },
    /// Take the match with the smallest value of a formula over the two rows,
    /// whose columns it names as `this.column` and `other.column`, such as
    /// `abs(this.time - other.time)`.
    Smallest { of: String },
    /// Repeat the row, once for each match.
    Repeat,
    /// Work each column out from all the matches.
    Summarise,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LinkSummary {
    /// How many matches have a value.
    Count,
    #[default]
    Mean,
    Median,
    Min,
    Max,
    Sum,
    /// The different values, in order, with commas between.
    List,
}

impl LinkSummary {
    pub const ALL: [Self; 7] = [
        Self::Count,
        Self::Mean,
        Self::Median,
        Self::Min,
        Self::Max,
        Self::Sum,
        Self::List,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Count => "Count",
            Self::Mean => "Mean",
            Self::Median => "Median",
            Self::Min => "Minimum",
            Self::Max => "Maximum",
            Self::Sum => "Sum",
            Self::List => "List of values",
        }
    }

    /// The summaries a column of `kind` can have.
    pub fn for_kind(kind: FieldKind) -> impl Iterator<Item = Self> {
        Self::ALL
            .into_iter()
            .filter(move |summary| brought_kind(kind, Some(*summary)).is_ok())
    }
}

/// The type of the values a link brings from a column of `kind`.
pub fn brought_kind(kind: FieldKind, summary: Option<LinkSummary>) -> Result<ColumnKind> {
    let own = match kind {
        FieldKind::Text => ColumnKind::Text,
        FieldKind::Number | FieldKind::Record => ColumnKind::Number,
        FieldKind::Boolean => ColumnKind::Boolean,
        FieldKind::Duration => ColumnKind::Duration,
        FieldKind::Timestamp => ColumnKind::Datetime,
    };
    Ok(match (summary, own) {
        (None, _) => own,
        (Some(LinkSummary::Count), _) => ColumnKind::Number,
        (Some(LinkSummary::List), _) => ColumnKind::Text,
        (Some(_), ColumnKind::Number | ColumnKind::Duration)
        | (Some(LinkSummary::Min | LinkSummary::Max), ColumnKind::Datetime) => own,
        (Some(summary), _) => bail!("{} needs a column of numbers or durations", summary.label()),
    })
}

/// Check a link's rule on its own: the pairs, and what decides between
/// several matches.
pub(crate) fn check_rule(
    pairs: &[LinkPair],
    condition: Option<&str>,
    several: &Several,
) -> Result<()> {
    ensure!(
        !pairs.is_empty() || condition.is_some(),
        "Choose the columns to match"
    );
    if let Some(condition) = condition {
        link_formula::names(condition).context("The formula to match by")?;
    }
    if let Several::Smallest { of } = several {
        link_formula::names(of).context("The formula that decides between matches")?;
    }
    for pair in pairs {
        ensure!(
            !pair.column.is_empty() && !pair.other.is_empty(),
            "Choose both columns of each pair to match"
        );
        if let Some(within) = pair.within {
            ensure!(
                pair.rule != LinkRule::Equal,
                "Columns matched as equal have no distance"
            );
            ensure!(
                within.is_finite() && within >= 0.0,
                "Enter how far apart the values may be, zero or more"
            );
        }
    }
    ensure!(
        pairs
            .iter()
            .filter(|pair| pair.rule == LinkRule::Nearest)
            .count()
            <= 1,
        "Only one pair of columns can be matched as nearest"
    );
    if let Several::First { by } | Several::Last { by } = several {
        ensure!(
            !by.is_empty(),
            "Choose the column that decides which match to take"
        );
    }
    Ok(())
}

impl DatasetLink {
    /// The other dataset's name, for people: its file's, without folder or
    /// extension, and the view's.
    pub fn source_name(&self) -> String {
        let name = file_name(&self.dataset);
        match &self.view {
            Some(view) => format!("{name} ({view})"),
            None => name.to_owned(),
        }
    }

    pub(crate) fn label(&self) -> String {
        let what = match self.columns.as_slice() {
            [column] => column.name.clone(),
            columns => format!("{} columns", columns.len()),
        };
        if let [between @ .., _] = self.through.as_slice() {
            let between: Vec<_> = between.iter().map(|hop| file_name(&hop.dataset)).collect();
            return format!(
                "Link {what} from {} through {}",
                self.source_name(),
                between.join(", ")
            );
        }
        let mut by: Vec<_> = self.pairs.iter().map(|pair| pair.column.as_str()).collect();
        if self.condition.is_some() {
            by.push("a formula");
        }
        format!(
            "Link {what} from {} by {}",
            self.source_name(),
            by.join(", ")
        )
    }

    /// Check what can be without reading the other dataset.
    pub(crate) fn check(&self) -> Result<()> {
        ensure!(!self.dataset.trim().is_empty(), "Choose a dataset to link");
        if self.through.is_empty() {
            check_rule(&self.pairs, self.condition.as_deref(), &self.several)?;
        } else {
            self.check_way()?;
        }
        ensure!(
            !self.columns.is_empty(),
            "Choose at least one column to bring in"
        );
        let mut names = BTreeSet::new();
        for column in &self.columns {
            ensure!(
                names.insert(&column.name),
                "Two columns brought in are named {:?}",
                column.name
            );
            ensure!(
                column.summary.is_some() == (self.several == Several::Summarise),
                "Choose a summary for each column when several matches are summarised, and only \
                 then"
            );
        }
        Ok(())
    }

    /// The columns its formulas name, in each dataset. One that cannot be
    /// read names none: [`Self::check`] refuses it.
    fn formula_names(&self) -> (Vec<String>, Vec<String>) {
        let decides = match &self.several {
            Several::Smallest { of } => Some(of),
            _ => None,
        };
        let (mut this, mut other) = (Vec::new(), Vec::new());
        for formula in self.condition.iter().chain(decides) {
            let names = link_formula::names(formula).unwrap_or_default();
            this.extend(names.this);
            other.extend(names.other);
        }
        (this, other)
    }

    /// The view's columns the link reads: each pair's, in order, and then
    /// the others its formulas name.
    pub fn inputs(&self) -> Vec<String> {
        if let Some(first) = self.through.first() {
            return first.link(Vec::new()).inputs();
        }
        let pairs = self.pairs.iter().map(|pair| pair.column.clone());
        with_others(pairs.collect(), self.formula_names().0)
    }

    /// The other dataset's columns it matches by, likewise.
    fn matched_by(&self) -> Vec<String> {
        if let Some(last) = self.through.last() {
            return last.link(Vec::new()).matched_by();
        }
        let pairs = self.pairs.iter().map(|pair| pair.other.clone());
        with_others(pairs.collect(), self.formula_names().1)
    }

    /// The other dataset's columns the link reads.
    fn fields(&self) -> Vec<String> {
        let by = match &self.several {
            Several::First { by } | Several::Last { by } => Some(by),
            Several::Stop | Several::Smallest { .. } | Several::Repeat | Several::Summarise => None,
        };
        self.matched_by()
            .into_iter()
            .chain(self.columns.iter().map(|column| column.column.clone()))
            .chain(by.cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

/// `names` and those of `others` not among them.
fn with_others(mut names: Vec<String>, others: Vec<String>) -> Vec<String> {
    for name in others {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// A dataset's name in a link, without folder or extension.
fn file_name(dataset: &str) -> &str {
    let file = dataset.rsplit(['/', '\\']).next().unwrap_or_default();
    file.strip_suffix(".swb").unwrap_or(file)
}

// Where the other dataset is.

/// How a link in the dataset of `workspace` names the dataset file `path`:
/// from its own folder if it is saved near it, so that the two can move
/// together.
pub fn reference(workspace: &Path, path: &Path) -> Result<String> {
    let path = path
        .canonicalize()
        .with_context(|| format!("Could not find {}", path.display()))?;
    ensure!(
        project::is_project_path(&path),
        "Choose a saved dataset, a .swb file"
    );
    Ok(folder_of(project::dataset_file(workspace).as_deref())
        .and_then(|folder| relative(&folder, &path))
        .unwrap_or_else(|| path.to_string_lossy().into_owned()))
}

/// The file a link in the dataset of `workspace` names.
pub fn resolve(workspace: &Path, dataset: &str) -> Result<PathBuf> {
    let named = Path::new(dataset);
    let path = if named.is_absolute() {
        named.to_owned()
    } else {
        folder_of(project::dataset_file(workspace).as_deref())
            .with_context(|| {
                format!(
                    "Save this dataset first: the linked dataset {dataset} is found from its folder"
                )
            })?
            .join(named)
    };
    ensure!(
        path.is_file(),
        "Could not find the linked dataset {}. Put it back there, or link it again from where it \
         is now",
        path.display()
    );
    Ok(path.canonicalize()?)
}

/// `dataset` as a dataset saved as `to` names it, when the one saved as
/// `from`, or not saved yet, did; None if it stays as it is.
pub(crate) fn moved(dataset: &str, from: Option<&Path>, to: &Path) -> Option<String> {
    let named = Path::new(dataset);
    let path = if named.is_absolute() {
        named.to_owned()
    } else {
        folder_of(from)?.join(named)
    };
    // One that is not there now is left as it was written.
    let path = path.canonicalize().ok()?;
    let to = to.parent().filter(|folder| !folder.as_os_str().is_empty());
    let folder = to.unwrap_or(Path::new(".")).canonicalize().ok()?;
    let renamed = relative(&folder, &path).unwrap_or_else(|| path.to_string_lossy().into_owned());
    (renamed != dataset).then_some(renamed)
}

fn folder_of(file: Option<&Path>) -> Option<PathBuf> {
    file?.parent().map(Path::to_owned)
}

/// How a file kept with `folder` names `path`: from there, or absolute if
/// they share none.
pub(crate) fn from_folder(folder: &Path, path: &Path) -> String {
    relative(folder, path).unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// `path` from `folder`, if they share more than the root of a disk.
fn relative(folder: &Path, path: &Path) -> Option<String> {
    let from: Vec<_> = folder.components().collect();
    let to: Vec<_> = path.components().collect();
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let named = |component: &&Component| matches!(component, Component::Normal(_));
    if from != to[..to.len() - 1] && !from[..shared].iter().any(|part| named(&part)) {
        return None;
    }
    let mut parts = vec!["..".to_owned(); from.len() - shared];
    for part in &to[shared..] {
        parts.push(part.as_os_str().to_str()?.to_owned());
    }
    Some(parts.join("/"))
}

// Noticing changes.

/// A dataset file as it was when read, to tell when it has changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    path: PathBuf,
    bytes: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    pub(crate) fn of(path: &Path) -> Result<Self> {
        let file = std::fs::metadata(path)
            .with_context(|| format!("Could not read the linked dataset {}", path.display()))?;
        Ok(Self {
            path: path.to_owned(),
            bytes: file.len(),
            modified: file.modified().ok(),
        })
    }

    pub fn is_current(&self) -> bool {
        Self::of(&self.path).is_ok_and(|now| now == *self)
    }
}

/// The linked datasets of a document as last seen, to notice when one is
/// saved, replaced, moved away or put back.
#[derive(Default)]
pub struct Watch {
    workspace: PathBuf,
    seen: BTreeMap<String, Option<Stamp>>,
}

impl Watch {
    /// Look at the files again. Returns whether any changed since the last
    /// look; one linked since then has not.
    pub fn changed(&mut self, document: &crate::model::Document) -> bool {
        if self.workspace != document.workspace {
            self.seen.clear();
            self.workspace.clone_from(&document.workspace);
        }
        let now: BTreeMap<String, Option<Stamp>> = document
            .linked_datasets()
            .into_iter()
            .map(|dataset| {
                let stamp = resolve(&document.workspace, dataset).and_then(|path| Stamp::of(&path));
                (dataset.to_owned(), stamp.ok())
            })
            .collect();
        let changed = now
            .iter()
            .any(|(dataset, stamp)| self.seen.get(dataset).is_some_and(|seen| seen != stamp));
        self.seen = now;
        changed
    }
}

thread_local! {
    /// The datasets read by the work [`tracked`] on this thread, for each
    /// level of it.
    static READ: RefCell<Vec<Vec<Stamp>>> = const { RefCell::new(Vec::new()) };
    /// The datasets and views being read, to stop links that lead back.
    static READING: RefCell<Vec<(PathBuf, Option<String>)>> = const { RefCell::new(Vec::new()) };
}

/// Do `work`, and say which linked datasets it read, itself or from what it
/// reused.
pub(crate) fn tracked<T>(work: impl FnOnce() -> Result<T>) -> Result<(T, Vec<Stamp>)> {
    READ.with_borrow_mut(|levels| levels.push(Vec::new()));
    let result = work();
    let read = READ.with_borrow_mut(|levels| levels.pop().unwrap_or_default());
    note(&read);
    Ok((result?, read))
}

/// Count linked datasets as read by the work being tracked.
pub(crate) fn note(stamps: &[Stamp]) {
    READ.with_borrow_mut(|levels| {
        if let Some(level) = levels.last_mut() {
            for stamp in stamps {
                if !level.contains(stamp) {
                    level.push(stamp.clone());
                }
            }
        }
    });
}

// Reading the other dataset.

/// How a link compares datetimes. Before an aggregation, both datasets' are
/// instants, whatever clock each is shown on. After one, rows mix sources
/// and have only the clock times shown, so those are compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Times {
    Instants,
    Shown(TimeBasis),
}

/// The columns a link reads from the other dataset.
struct LinkedRows {
    kinds: BTreeMap<String, (usize, FieldKind)>,
    /// By column, then row.
    values: Vec<Vec<Value>>,
    rows: usize,
    /// Whether datetimes are clock times rather than instants.
    shown: bool,
    /// The clocks of the sources that instants are from, and which is each
    /// row's.
    zones: Vec<SourceTimeZone>,
    zone_of: Vec<u32>,
    /// The time its view shows, if it is a view's table.
    basis: Option<TimeBasis>,
}

struct Held {
    stamp: Stamp,
    /// The rows it is limited to.
    kept: Kept,
    view: Option<String>,
    fields: Vec<String>,
    times: Times,
    /// The datasets it links to in turn.
    read: Vec<Stamp>,
    rows: Arc<LinkedRows>,
}

/// The tables read last, most recent first, for a table and its plot to
/// share.
static RECENT: Mutex<Vec<Held>> = Mutex::new(Vec::new());
const KEPT_TABLES: usize = 4;
const KEPT_CELLS: usize = 8_000_000;

/// Forget the tables kept, such as when another dataset opens.
pub fn forget_cached() {
    if let Ok(mut recent) = RECENT.lock() {
        recent.clear();
    }
}

fn load(
    workspace: &Path,
    link: &DatasetLink,
    times: Times,
    limits: &Kept,
) -> Result<Arc<LinkedRows>> {
    let path = resolve(workspace, &link.dataset)?;
    let limits = limits.of_dataset(&path, link.view.is_some());
    let stamp = Stamp::of(&path)?;
    let fields = link.fields();
    if let Ok(mut recent) = RECENT.lock() {
        let found = recent.iter().position(|kept| {
            kept.stamp == stamp
                && kept.kept == limits
                && kept.view == link.view
                && kept.fields == fields
                && kept.times == times
                && kept.read.iter().all(Stamp::is_current)
        });
        if let Some(found) = found {
            let kept = recent.remove(found);
            note(std::slice::from_ref(&kept.stamp));
            note(&kept.read);
            let rows = Arc::clone(&kept.rows);
            recent.insert(0, kept);
            return Ok(rows);
        }
    }
    let place = (path.clone(), link.view.clone());
    ensure!(
        !READING.with_borrow(|reading| reading.contains(&place)),
        "The links lead back to {}, which cannot be worked out",
        link.source_name()
    );
    READING.with_borrow_mut(|reading| reading.push(place));
    let read = tracked(|| read(&path, link, &fields, times, &limits));
    READING.with_borrow_mut(|reading| reading.pop());
    let (rows, read) =
        read.with_context(|| format!("Could not read the linked dataset {}", link.source_name()))?;
    note(std::slice::from_ref(&stamp));
    let rows = Arc::new(rows);
    if rows.rows * fields.len() <= KEPT_CELLS {
        if let Ok(mut recent) = RECENT.lock() {
            recent.retain(|kept| kept.stamp.path != stamp.path || kept.stamp == stamp);
            recent.insert(
                0,
                Held {
                    stamp,
                    kept: limits,
                    view: link.view.clone(),
                    fields,
                    times,
                    read,
                    rows: Arc::clone(&rows),
                },
            );
            let mut cells = 0;
            let keep = recent
                .iter()
                .take(KEPT_TABLES)
                .take_while(|kept| {
                    cells += kept.rows.rows * kept.fields.len();
                    cells <= KEPT_CELLS
                })
                .count();
            recent.truncate(keep.max(1));
        }
    }
    Ok(rows)
}

/// The table of a dataset, or of a view saved in it.
fn table_settings(document: &crate::model::Document, view: Option<&str>) -> Result<TableSettings> {
    match view {
        None => Ok(TableSettings {
            layout: TableLayout::Full,
            ..TableSettings::default()
        }),
        Some(name) => document
            .table_view_named(name)
            .with_context(|| format!("It has no saved table view named {name:?}"))?
            .settings(),
    }
}

fn read(
    path: &Path,
    link: &DatasetLink,
    fields: &[String],
    times: Times,
    limits: &Kept,
) -> Result<LinkedRows> {
    let (document, revision, _workspace) = project::open(path)?;
    let mut settings = table_settings(&document, link.view.as_deref())?;
    settings.keep_rows(limits.clone());
    if link.view.is_none() {
        settings.time_basis = match times {
            Times::Instants => TimeBasis::Utc,
            Times::Shown(basis) => basis,
        };
    }
    let available = view_columns(&revision, &settings).available;
    for field in fields {
        ensure!(available.contains(field), "It has no column {field:?}");
    }
    settings.fields = Some(fields.to_vec());
    settings.sort = None;
    let index = ViewIndex::new(&document.workspace, &revision, &settings)?;
    ensure!(
        index.row_count() <= MAX_ROWS,
        "It has {} rows; up to {MAX_ROWS} can be linked. Save a view of it with fewer, such as \
         filtered or aggregated, and link that",
        index.row_count()
    );
    let shown = times != Times::Instants || settings.is_aggregated();
    // Datetimes a view shows on each source's clock become instants, except
    // the column that is always in UTC.
    let on_clock: Vec<usize> = (0..fields.len())
        .filter(|&column| {
            !shown
                && settings.time_basis == TimeBasis::SourceLocal
                && index.field_kinds()[column] == FieldKind::Timestamp
                && fields[column] != "timestamp_utc"
        })
        .collect();
    let mut values = vec![Vec::with_capacity(index.row_count()); fields.len()];
    let has_times = !shown && index.field_kinds().contains(&FieldKind::Timestamp);
    let (mut zones, mut zone_of) = (Vec::new(), Vec::new());
    index.for_each_batch(&document.workspace, &revision, |source, rows| {
        let zone = source.map(crate::model::Source::time_zone);
        let place = zone.filter(|_| has_times).map(|zone| {
            let known = zones.iter().position(|known| *known == zone);
            known.unwrap_or_else(|| {
                zones.push(zone);
                zones.len() - 1
            }) as u32
        });
        for mut row in rows {
            zone_of.extend(place);
            for &column in &on_clock {
                if let (Some(zone), Value::Timestamp(wall)) = (zone, &row[column]) {
                    row[column] = zone
                        .exact_utc_from_wall(*wall)
                        .map_or(Value::Missing, Value::Timestamp);
                }
            }
            for (column, value) in values.iter_mut().zip(row) {
                column.push(value);
            }
        }
        Ok(())
    })?;
    Ok(LinkedRows {
        kinds: fields
            .iter()
            .zip(index.field_kinds())
            .enumerate()
            .map(|(column, (field, &kind))| (field.clone(), (column, kind)))
            .collect(),
        values,
        rows: index.row_count(),
        shown,
        zones,
        zone_of,
        basis: link.view.as_ref().map(|_| settings.time_basis),
    })
}

/// What a dataset offers to link to: its saved table views, and the columns
/// of its table or of one of them.
#[derive(Debug)]
pub struct Linkable {
    pub views: Vec<String>,
    pub columns: Vec<(String, FieldKind)>,
}

pub fn linkable(path: &Path, view: Option<&str>) -> Result<Linkable> {
    let (document, revision) = project::contents(path)?;
    let settings = table_settings(&document, view)?;
    let available = view_columns(&revision, &settings).available;
    let kinds = crate::query::table_field_kinds(&revision, &settings, &available)?;
    Ok(Linkable {
        views: document
            .saved_table_names()
            .filter(|name| document.table_view_named(name).is_some())
            .map(str::to_owned)
            .collect(),
        columns: available.into_iter().zip(kinds).collect(),
    })
}

// Matching.

/// How a link's rows matched.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkCounts {
    /// The other dataset, as [`DatasetLink::source_name`] names it, and how
    /// many rows it has.
    pub source: String,
    pub other_rows: usize,
    /// The view's rows at the link's step: with a match, with none, and
    /// with several that nothing decides between.
    pub rows: usize,
    pub matched: usize,
    pub unmatched: usize,
    pub several: usize,
    /// The view's rows repeated for their matches, and how many rows it has
    /// after the link.
    pub repeated: usize,
    pub made: usize,
    /// The other dataset's rows that more than one of the view's took; not
    /// counted when matches are summarised, unless each may be used only
    /// once.
    pub shared: usize,
    /// The other dataset's rows that none did.
    pub unused: usize,
    /// A few of the values, different ones, without a match and with
    /// several.
    pub unmatched_examples: Vec<String>,
    pub several_examples: Vec<String>,
    /// A few of the other dataset's rows, by what they are matched by: with
    /// how many took each, and that none took.
    pub shared_examples: Vec<String>,
    pub unused_examples: Vec<String>,
    /// Some of the matches, to look at: with a rule on distance, those
    /// furthest apart first; with a formula that decides, those with its
    /// largest values. None when matches are summarised.
    pub pairs: Arc<Vec<MatchedPair>>,
    /// The columns matched by, in the view and in the other dataset.
    pub here: Vec<String>,
    pub there: Vec<String>,
    /// The formula that decides between matches, whose value each pair then
    /// has as how far apart it is.
    pub measure: Option<String>,
    /// Whether datetimes above are in UTC, rather than as the tables show
    /// them.
    pub utc: bool,
    datetimes: bool,
    /// Whether each of the other dataset's rows is to be used only once, so
    /// that the link does not apply while any is shared.
    pub once: bool,
}

impl LinkCounts {
    /// Whether the rule compares datetimes, which examples then show.
    pub fn has_datetimes(&self) -> bool {
        self.datetimes
    }
}

/// A row of the view and the row it matched, by the columns compared.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchedPair {
    pub here: Vec<Value>,
    pub there: Vec<Value>,
    /// How far the other dataset's value is after the view's, or before it
    /// if negative, for the rule on distance if there is one.
    pub apart: Option<Value>,
}

impl LinkCounts {
    /// `10 rows became 14`, if rows were repeated.
    pub fn repeated_in_words(&self) -> Option<String> {
        (self.repeated > 0).then(|| {
            format!(
                "{} match several and are repeated: {} rows become {}",
                self.repeated, self.rows, self.made
            )
        })
    }
}

/// The most matches kept to look at.
const PAIRS: usize = 100;

/// Why a link does not apply: some rows match several, or several match
/// one that is to be used only once.
#[derive(Debug)]
pub struct SeveralMatches {
    pub counts: LinkCounts,
    /// The column that was to decide, but is the same or blank in several.
    by: Option<String>,
    /// Whether a formula was to.
    measured: bool,
}

impl fmt::Display for SeveralMatches {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let counts = &self.counts;
        if counts.several == 0 {
            return write!(
                f,
                "{} {} of {} matched by several rows, such as {}. Add another column or a \
                 shorter distance to the rule, or let its rows be used more than once",
                counts.shared,
                if counts.shared == 1 { "row" } else { "rows" },
                if counts.shared == 1 {
                    format!("{} is", counts.source)
                } else {
                    format!("{} are", counts.source)
                },
                counts.shared_examples.join("; ")
            );
        }
        write!(
            f,
            "{} of {} rows match several rows of {}, such as {}. ",
            counts.several,
            counts.rows,
            counts.source,
            counts.several_examples.join("; ")
        )?;
        match &self.by {
            Some(by) => write!(
                f,
                "{by} does not decide between them, as it is blank or the same. Choose another \
                 column, or summarise the matches"
            ),
            None if self.measured => write!(
                f,
                "The formula that decides between them is blank or the same for several. Change \
                 it, or match by another column too"
            ),
            None => write!(
                f,
                "Match by another column too, or choose what to do if several match"
            ),
        }
    }
}

impl std::error::Error for SeveralMatches {}

/// How two columns are compared.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Compared {
    /// Without the spaces around it.
    Text,
    /// By value; text is read as a number, so `07` matches 7.
    Number,
    Boolean,
    Timestamp,
    Duration,
}

impl Compared {
    fn of(pair: &LinkPair, here: FieldKind, there: FieldKind) -> Result<Self> {
        use FieldKind::*;
        let compared = match (here, there) {
            (Text, Text) => Self::Text,
            (Text | Number | Record, Text | Number | Record) => Self::Number,
            (Boolean, Boolean) => Self::Boolean,
            (Timestamp, Timestamp) => Self::Timestamp,
            (Duration, Duration) => Self::Duration,
            _ => bail!(
                "{:?} and the linked dataset's {:?} hold different types of values; cast one of \
                 them first",
                pair.column,
                pair.other
            ),
        };
        ensure!(
            pair.rule == LinkRule::Equal || !matches!(compared, Self::Text | Self::Boolean),
            "Match {:?} as equal: only numbers, durations and datetimes can be before, after or \
             nearest",
            pair.column
        );
        Ok(compared)
    }

    fn read(self, value: &Value) -> Option<Value> {
        match (self, value) {
            (_, Value::Missing) => None,
            (Self::Text, Value::Text(text)) => {
                let text = text.trim();
                (!text.is_empty()).then(|| Value::Text(text.to_owned()))
            }
            (Self::Number, value) => {
                let number = match value {
                    Value::Number(number) => *number,
                    Value::Record(number) => *number as f64,
                    Value::Text(text) => text.trim().parse().ok()?,
                    _ => return None,
                };
                // Zero and minus zero are the same number.
                number.is_finite().then_some(Value::Number(number + 0.0))
            }
            (_, value) => Some(value.clone()),
        }
    }

    fn number(self, value: &Value) -> Option<f64> {
        amount(&self.read(value)?)
    }
}

/// A number, or milliseconds, which a float holds exactly.
fn amount(value: &Value) -> Option<f64> {
    match *value {
        Value::Number(number) => Some(number),
        Value::Record(number) | Value::Timestamp(number) | Value::Duration(number) => {
            Some(number as f64)
        }
        _ => None,
    }
}

/// `amount`'s value again, as the type `kind`.
fn from_amount(amount: f64, kind: ColumnKind) -> Value {
    match kind {
        ColumnKind::Duration => Value::Duration(amount.round() as i64),
        ColumnKind::Datetime => Value::Timestamp(amount.round() as i64),
        _ => Value::Number(amount),
    }
}

/// A pair compared by order, with the other dataset's values, by row: NaN
/// for a blank.
struct Ordered {
    input: usize,
    compared: Compared,
    rule: LinkRule,
    within: f64,
    values: Vec<f64>,
}

impl Ordered {
    fn distance(&self, row: u32, at: f64) -> f64 {
        (self.values[row as usize] - at).abs()
    }

    /// Whether a row meets the condition; for nearest, whether it may.
    fn meets(&self, row: u32, at: f64) -> bool {
        let value = self.values[row as usize];
        self.distance(row, at) <= self.within
            && match self.rule {
                LinkRule::AtOrBefore => value <= at,
                LinkRule::AtOrAfter => value >= at,
                LinkRule::Equal | LinkRule::Nearest => true,
            }
    }

    /// The candidates in `rows`, which are in the order of this pair's
    /// values: a stretch of them, or two for values equally near on each
    /// side.
    fn stretch(&self, rows: &[u32], at: f64) -> [std::ops::Range<usize>; 2] {
        let value = |row: &u32| self.values[*row as usize];
        let before = rows.partition_point(|row| value(row) < at);
        let none = 0..0;
        match self.rule {
            LinkRule::AtOrBefore => {
                let end = rows.partition_point(|row| value(row) <= at);
                let start = rows.partition_point(|row| at - value(row) > self.within);
                [start..end.max(start), none]
            }
            LinkRule::AtOrAfter => {
                let end = rows.partition_point(|row| value(row) - at <= self.within);
                [before..end.max(before), none]
            }
            LinkRule::Equal | LinkRule::Nearest => {
                let low = before.checked_sub(1).map(|index| value(&rows[index]));
                let high = rows.get(before).map(value);
                let below = low.map_or(f64::INFINITY, |low| at - low);
                let above = high.map_or(f64::INFINITY, |high| high - at);
                let nearest = below.min(above);
                if nearest > self.within || nearest.is_infinite() {
                    return [none.clone(), none];
                }
                let lower = low
                    .filter(|_| below == nearest)
                    .map_or(none.clone(), |low| {
                        rows.partition_point(|row| value(row) < low)..before
                    });
                let upper = high.filter(|_| above == nearest).map_or(none, |high| {
                    before..rows.partition_point(|row| value(row) <= high)
                });
                [lower, upper]
            }
        }
    }
}

/// The values a link brings in, by column and then by match: the numbers
/// [`Matcher::find`] gives.
pub(crate) struct Brought {
    pub(crate) columns: Vec<Vec<Value>>,
    /// Whether datetimes are clock times rather than instants.
    pub(crate) shown: bool,
}

/// No match, among the numbers [`Matcher::find`] gives.
pub(crate) const UNMATCHED: u32 = u32::MAX;

/// Matches rows with the other dataset's, one at a time.
pub(crate) struct Matcher {
    rows: Arc<LinkedRows>,
    /// The pairs compared as equal: which of the inputs, and how.
    equal: Vec<(usize, Compared)>,
    /// The others. The first gives the order of each group's rows.
    ordered: Vec<Ordered>,
    /// The other dataset's rows by the values of the equal pairs.
    groups: BTreeMap<Vec<Value>, Arc<[u32]>>,
    /// The way to the other dataset, if it is through others.
    way: Option<Way>,
    decide: Decide,
    /// For each column summarised: its place, its summary and result type.
    summaries: Vec<(usize, LinkSummary, ColumnKind)>,
    /// What was found for the last inputs, which often repeat.
    last: Option<(Vec<Value>, Found)>,
    /// With only equal pairs, the summary of each group.
    known: BTreeMap<Vec<Value>, u32>,
    brought: Brought,
    counts: LinkCounts,
    by: Option<String>,
    /// The other dataset's columns, in the order of the link's pairs.
    others: Vec<usize>,
    /// How many of the view's rows took each of the other dataset's rows.
    /// When matches are summarised, only whether any did, unless `once`.
    uses: Vec<u32>,
    once: bool,
    pairs: Vec<(f64, MatchedPair)>,
    condition: Option<Tried>,
    measure: Option<Tried>,
    /// The time zone the view's rows are now shown in, if they are instants
    /// shown on their source's clock.
    zone: Option<SourceTimeZone>,
    /// Pairs of rows that formulas were tried on.
    tried: u64,
    /// The matches of the row last looked up, if it has several: those to
    /// repeat it for, or that nothing decides between.
    each: Vec<u32>,
    /// The most rows to make.
    most: usize,
}

/// A formula of the link's, with its parts for each row of the other
/// dataset.
struct Tried {
    formula: LinkFormula,
    /// Where the view's columns it names are among the inputs.
    inputs: Vec<usize>,
    /// Which of those is `timestamp_utc`.
    utc: Option<usize>,
    /// By the other dataset's row, then part.
    others: Vec<Vec<Value>>,
    /// The parts of the row being matched, then of a row tried with it.
    row: Vec<Value>,
}

impl Tried {
    fn new(
        formula: LinkFormula,
        link: &DatasetLink,
        rows: &LinkedRows,
        basis: TimeBasis,
    ) -> Result<Self> {
        let names = formula.names();
        let read = link.inputs();
        let inputs: Vec<_> = names
            .this
            .iter()
            .filter_map(|name| read.iter().position(|input| input == name))
            .collect();
        let columns: Vec<_> = names.other.iter().map(|name| rows.kinds[name].0).collect();
        let utc = |names: &[String]| names.iter().position(|name| name == "timestamp_utc");
        // All its data is shown as the view's own rows are.
        let on_clock = !rows.shown && rows.basis.unwrap_or(basis) == TimeBasis::SourceLocal;
        let utc_there = utc(&names.other);
        let mut others = Vec::with_capacity(rows.rows);
        let mut values = Vec::with_capacity(columns.len());
        for row in 0..rows.rows {
            if row % 4096 == 0 {
                check_cancelled()?;
            }
            values.clear();
            values.extend(
                columns
                    .iter()
                    .map(|&column| rows.values[column][row].clone()),
            );
            let clock = rows
                .zone_of
                .get(row)
                .filter(|_| on_clock)
                .map(|&zone| Clock::new(rows.zones[zone as usize], utc_there));
            others.push(formula.other_parts(&values, clock.as_ref()));
        }
        Ok(Self {
            inputs,
            utc: utc(&names.this),
            formula,
            others,
            row: Vec::new(),
        })
    }

    /// Take a row of the view, to try others with.
    fn take(&mut self, inputs: &[Value], zone: Option<SourceTimeZone>) {
        let values: Vec<_> = self.inputs.iter().map(|&at| inputs[at].clone()).collect();
        let clock = zone.map(|zone| Clock::new(zone, self.utc));
        self.row = self.formula.this_parts(&values, clock.as_ref());
    }

    /// The formula's value for the row taken and one of the other dataset.
    fn value(&mut self, row: u32) -> Value {
        let own = self.row.len();
        self.row.extend_from_slice(&self.others[row as usize]);
        let value = self.formula.value(&self.row);
        self.row.truncate(own);
        value
    }
}

/// The most pairs of rows formulas are tried on.
const TRIES: u64 = 500_000_000;

enum Decide {
    Stop,
    /// The smallest value of the formula in [`Matcher::measure`].
    Smallest,
    /// The place of the deciding column, and whether the highest is taken.
    By(usize, bool),
    Repeat,
    Summarise,
}

#[derive(Clone, Copy, PartialEq)]
enum Found {
    None,
    One(u32),
    /// Those in [`Matcher::each`].
    Each,
    Several,
}

impl Matcher {
    /// `inputs` are the types of the view's columns, in the order of the
    /// link's pairs.
    pub(crate) fn new(
        workspace: &Path,
        link: &DatasetLink,
        inputs: &[FieldKind],
        times: Times,
        basis: TimeBasis,
        limits: &Kept,
    ) -> Result<Self> {
        link.check()?;
        Self::build(workspace, link, inputs, times, basis, limits, true)
    }

    /// Without `brings`, only to find which rows match.
    fn build(
        workspace: &Path,
        link: &DatasetLink,
        inputs: &[FieldKind],
        times: Times,
        basis: TimeBasis,
        limits: &Kept,
        brings: bool,
    ) -> Result<Self> {
        let rows = load(workspace, link, times, limits)?;
        let way = if link.through.is_empty() {
            None
        } else {
            Some(Way::new(workspace, link, inputs, times, basis, limits)?)
        };
        let place = |name: &String| rows.kinds[name];
        let here = link.inputs();
        let there = link.matched_by();
        let kind_here = |name: &str| {
            let at = here.iter().position(|input| input == name);
            Ok(inputs[at.with_context(|| format!("The view has no column {name:?}"))?])
        };
        let kind_there = |name: &str| Ok(rows.kinds[name].1);
        let tried = |formula: LinkFormula| Tried::new(formula, link, &rows, basis);
        let condition = link
            .condition
            .as_deref()
            .map(|formula| LinkFormula::condition(formula, kind_here, kind_there))
            .transpose()
            .context("The formula to match by")?
            .map(tried)
            .transpose()?;
        let measure = match &link.several {
            Several::Smallest { of } => Some(tried(
                LinkFormula::measure(of, kind_here, kind_there)
                    .context("The formula that decides between matches")?,
            )?),
            _ => None,
        };
        let mut equal = Vec::new();
        let mut other = Vec::new();
        let others = there.iter().map(|name| place(name).0).collect();
        let mut ordered = Vec::new();
        for (input, (pair, &here)) in link.pairs.iter().zip(inputs).enumerate() {
            let (column, there) = place(&pair.other);
            let compared = Compared::of(pair, here, there)?;
            if pair.rule == LinkRule::Equal {
                equal.push((input, compared));
                other.push(column);
            } else {
                ordered.push(Ordered {
                    input,
                    compared,
                    rule: pair.rule,
                    within: pair.within.unwrap_or(f64::INFINITY),
                    values: rows.values[column]
                        .iter()
                        .map(|value| compared.number(value).unwrap_or(f64::NAN))
                        .collect(),
                });
            }
        }
        // Nearest is worked out last, among the rows the others leave.
        ordered.sort_by_key(|pair| pair.rule == LinkRule::Nearest);
        let mut groups = BTreeMap::<Vec<Value>, Vec<u32>>::new();
        for row in 0..rows.rows {
            if row % 4096 == 0 {
                check_cancelled()?;
            }
            // A row with a blank in a column matched by matches nothing.
            if ordered.iter().any(|pair| pair.values[row].is_nan()) {
                continue;
            }
            let key = equal
                .iter()
                .zip(&other)
                .map(|((_, compared), &column)| compared.read(&rows.values[column][row]))
                .chain(condition.iter().flat_map(|tried: &Tried| {
                    let parts = &tried.others[row];
                    let equal = tried.formula.equal.iter();
                    equal.map(|&(_, part)| link_formula::key(&parts[part]))
                }))
                .collect::<Option<Vec<_>>>();
            if let Some(key) = key {
                groups.entry(key).or_default().push(row as u32);
            }
        }
        if let Some(first) = ordered.first() {
            for group in groups.values_mut() {
                check_cancelled()?;
                group.sort_by(|&a, &b| {
                    first.values[a as usize].total_cmp(&first.values[b as usize])
                });
            }
        }
        let mut columns = Vec::new();
        let mut summaries = Vec::new();
        for column in link.columns.iter().filter(|_| brings) {
            let (at, kind) = place(&column.column);
            ensure!(
                brought_kind(kind, column.summary)? == column.kind,
                "The type of {:?} has changed in {} since it was linked; link it again",
                column.column,
                link.source_name()
            );
            if let Some(summary) = column.summary {
                summaries.push((at, summary, column.kind));
                columns.push(Vec::new());
            } else {
                columns.push(
                    rows.values[at]
                        .iter()
                        .map(|value| match value {
                            Value::Record(number) => Value::Number(*number as f64),
                            value => value.clone(),
                        })
                        .collect(),
                );
            }
        }
        let (decide, by) = match &link.several {
            Several::Stop => (Decide::Stop, None),
            Several::First { by } => (Decide::By(place(by).0, false), Some(by.clone())),
            Several::Last { by } => (Decide::By(place(by).0, true), Some(by.clone())),
            Several::Smallest { .. } => (Decide::Smallest, None),
            Several::Repeat => (Decide::Repeat, None),
            Several::Summarise => (Decide::Summarise, None),
        };
        Ok(Self {
            brought: Brought {
                columns,
                shown: rows.shown,
            },
            counts: LinkCounts {
                source: link.source_name(),
                other_rows: rows.rows,
                here,
                there,
                measure: match &link.several {
                    Several::Smallest { of } => Some(of.clone()),
                    _ => None,
                },
                utc: !rows.shown,
                datetimes: inputs.contains(&FieldKind::Timestamp),
                once: link.once,
                ..LinkCounts::default()
            },
            uses: vec![0; rows.rows],
            others,
            once: link.once,
            pairs: Vec::new(),
            condition,
            measure,
            zone: None,
            tried: 0,
            each: Vec::new(),
            // Those of an aggregated table are held whole.
            most: match times {
                Times::Instants => 20_000_000,
                Times::Shown(_) => MAX_ROWS,
            },
            rows,
            equal,
            ordered,
            groups: groups
                .into_iter()
                .map(|(key, rows)| (key, rows.into()))
                .collect(),
            way,
            decide,
            summaries,
            last: None,
            known: BTreeMap::new(),
            by,
        })
    }

    /// Whether the view's datetimes are to be given as shown, not as
    /// instants.
    pub(crate) fn shown(&self) -> bool {
        self.brought.shown
    }

    /// Take the rows that follow as from a source shown in `zone`, or as
    /// shown already.
    pub(crate) fn read_on(&mut self, zone: Option<SourceTimeZone>) {
        if self.zone != zone {
            self.zone = zone;
            self.last = None;
        }
    }

    /// Add the match of a row with these values in the columns matched by to
    /// `found`, or [`UNMATCHED`]; all of them if the row is to be repeated.
    pub(crate) fn find(&mut self, inputs: &[Value], found: &mut Vec<u32>) -> Result<()> {
        let before = found.len();
        self.find_matches(inputs, found)?;
        self.counts.made += found.len() - before;
        ensure!(
            self.counts.made <= self.most,
            "Repeating the rows would make more than {} of them. Match by another column too, \
             such as the day, or choose something else to do if a row matches several",
            self.most
        );
        Ok(())
    }

    fn find_matches(&mut self, inputs: &[Value], matches: &mut Vec<u32>) -> Result<()> {
        let found = match &self.last {
            // Each use counts, when each of its rows is to be used once.
            Some((last, found)) if last == inputs && !(self.once && self.summarises()) => *found,
            _ => {
                let found = self.look_up(inputs)?;
                self.last = Some((inputs.to_vec(), found));
                found
            }
        };
        self.counts.rows += 1;
        if self.counts.rows.is_multiple_of(1024) {
            check_cancelled()?;
        }
        let (count, examples) = match found {
            Found::One(at) => {
                self.counts.matched += 1;
                if !self.summarises() {
                    self.uses[at as usize] = self.uses[at as usize].saturating_add(1);
                    self.keep_pair(at, inputs);
                }
                matches.push(at);
                return Ok(());
            }
            Found::Each => {
                self.counts.matched += 1;
                self.counts.repeated += 1;
                let each = std::mem::take(&mut self.each);
                for &at in &each {
                    self.uses[at as usize] = self.uses[at as usize].saturating_add(1);
                    self.keep_pair(at, inputs);
                }
                matches.extend_from_slice(&each);
                self.each = each;
                return Ok(());
            }
            Found::None => (
                &mut self.counts.unmatched,
                &mut self.counts.unmatched_examples,
            ),
            Found::Several => (&mut self.counts.several, &mut self.counts.several_examples),
        };
        *count += 1;
        if examples.len() < EXAMPLES {
            let text = in_words(inputs);
            if !examples.contains(&text) {
                examples.push(text);
            }
        }
        matches.push(UNMATCHED);
        Ok(())
    }

    /// Put every match of a row with these values in `found`, in order. If
    /// the link takes one of several and nothing decides, all are.
    fn find_every(&mut self, inputs: &[Value], found: &mut Vec<u32>) -> Result<()> {
        found.clear();
        match self.look_up(inputs)? {
            Found::None => {}
            Found::One(at) => found.push(at),
            Found::Each | Found::Several => found.extend_from_slice(&self.each),
        }
        Ok(())
    }

    fn other_rows(&self) -> usize {
        self.rows.rows
    }

    fn summarises(&self) -> bool {
        matches!(self.decide, Decide::Summarise)
    }

    /// Keep the match for the user to look at, if it is among the furthest
    /// apart, or the first ones where the rule has no distance.
    fn keep_pair(&mut self, at: u32, inputs: &[Value]) {
        // Nearest is the last of the ordered pairs.
        let apart = match &mut self.measure {
            Some(measure) => {
                measure.take(inputs, self.zone);
                Some(measure.value(at))
            }
            None => self.ordered.last().and_then(|pair| {
                let here = pair.compared.number(&inputs[pair.input])?;
                let apart = pair.values[at as usize] - here;
                Some(match pair.compared {
                    Compared::Timestamp | Compared::Duration => Value::Duration(apart as i64),
                    _ => Value::Number(apart),
                })
            }),
        };
        let distance = match (&self.measure, &apart) {
            (Some(_), Some(value)) => amount(value).unwrap_or(f64::NEG_INFINITY),
            (None, Some(apart)) => amount(apart).map_or(0.0, f64::abs),
            (_, None) => 0.0,
        };
        if self.pairs.len() >= PAIRS && distance <= self.pairs[PAIRS - 1].0 {
            return;
        }
        let pair = MatchedPair {
            here: inputs.to_vec(),
            there: self.values_of(at),
            apart,
        };
        let place = self.pairs.partition_point(|(kept, _)| *kept >= distance);
        self.pairs.insert(place, (distance, pair));
        self.pairs.truncate(PAIRS);
    }

    /// What a row of the other dataset is matched by.
    fn values_of(&self, at: u32) -> Vec<Value> {
        self.others
            .iter()
            .map(|&column| self.rows.values[column][at as usize].clone())
            .collect()
    }

    fn look_up(&mut self, inputs: &[Value]) -> Result<Found> {
        if let Some(way) = &mut self.way {
            let rows = way.reach(inputs, self.zone)?;
            if !self.summarises() {
                return self.choose(&rows, inputs);
            }
            if let Some(&at) = self.way.as_ref().and_then(|way| way.known.get(&rows)) {
                return Ok(Found::One(at));
            }
            let found = self.choose(&rows, inputs)?;
            if let (Some(way), Found::One(at)) = (&mut self.way, found) {
                if !self.once {
                    way.known.insert(rows, at);
                }
            }
            return Ok(found);
        }
        let key = self
            .equal
            .iter()
            .map(|(input, compared)| compared.read(&inputs[*input]))
            .chain(self.condition.iter_mut().flat_map(|tried| {
                tried.take(inputs, self.zone);
                let equal = tried.formula.equal.iter();
                equal.map(|&(part, _)| link_formula::key(&tried.row[part]))
            }))
            .collect::<Option<Vec<_>>>();
        let Some(key) = key else {
            return Ok(Found::None);
        };
        if let Some(&at) = self.known.get(&key) {
            return Ok(Found::One(at));
        }
        let Some(group) = self.groups.get(&key).map(Arc::clone) else {
            return Ok(Found::None);
        };
        let candidates = match self.candidates(&group, inputs)? {
            None => return Ok(Found::None),
            Some(candidates) => candidates,
        };
        let found = self.choose(&candidates, inputs)?;
        if let Found::One(at) = found {
            if self.summarises() && self.ordered.is_empty() && !self.has_rest() && !self.once {
                self.known.insert(key, at);
            }
        }
        Ok(found)
    }

    /// What the link makes of a row's matches.
    fn choose(&mut self, candidates: &[u32], inputs: &[Value]) -> Result<Found> {
        match (&self.decide, candidates) {
            (_, []) => Ok(Found::None),
            (Decide::Summarise, rows) => {
                for &row in rows {
                    let uses = &mut self.uses[row as usize];
                    *uses = uses.saturating_add(1);
                }
                let values = self
                    .summaries
                    .iter()
                    .map(|&(column, summary, kind)| {
                        let values = &self.rows.values[column];
                        summarise(rows.iter().map(|&row| &values[row as usize]), summary, kind)
                    })
                    .collect::<Vec<_>>();
                let at = u32::try_from(self.brought.columns[0].len())
                    .ok()
                    .filter(|&at| at != UNMATCHED)
                    .context("Too many different matches to summarise")?;
                for (column, value) in self.brought.columns.iter_mut().zip(values) {
                    column.push(value);
                }
                Ok(Found::One(at))
            }
            (_, [row]) => Ok(Found::One(*row)),
            (Decide::Stop, _) => Ok(Found::Several),
            (Decide::Repeat, rows) => {
                // In the other dataset's order, whatever they are found by.
                self.each = rows.to_vec();
                self.each.sort_unstable();
                Ok(Found::Each)
            }
            (Decide::Smallest, rows) => {
                self.count_tries(rows.len())?;
                let measure = self.measure.as_mut().context("No formula decides")?;
                measure.take(inputs, self.zone);
                let mut best: Option<(u32, f64)> = None;
                let mut tied = false;
                for &row in rows {
                    let Some(value) = amount(&measure.value(row)) else {
                        continue;
                    };
                    if best.is_none_or(|(_, best)| value < best) {
                        best = Some((row, value));
                        tied = false;
                    } else if best.is_some_and(|(_, best)| value == best) {
                        tied = true;
                    }
                }
                Ok(match best {
                    Some((row, _)) if !tied => Found::One(row),
                    _ => {
                        self.each = rows.to_vec();
                        self.each.sort_unstable();
                        Found::Several
                    }
                })
            }
            (Decide::By(column, highest), rows) => {
                let values = &self.rows.values[*column];
                let mut best: Option<(u32, &Value)> = None;
                let mut tied = false;
                for &row in rows {
                    let value = &values[row as usize];
                    if matches!(value, Value::Missing) {
                        continue;
                    }
                    let order = best.map(|(_, best)| {
                        let order = value.cmp(best);
                        if *highest {
                            order.reverse()
                        } else {
                            order
                        }
                    });
                    match order {
                        None | Some(std::cmp::Ordering::Less) => {
                            best = Some((row, value));
                            tied = false;
                        }
                        Some(std::cmp::Ordering::Equal) => tied = true,
                        Some(std::cmp::Ordering::Greater) => {}
                    }
                }
                Ok(match best {
                    Some((row, _)) if !tied => Found::One(row),
                    _ => {
                        self.each = rows.to_vec();
                        self.each.sort_unstable();
                        Found::Several
                    }
                })
            }
        }
    }

    fn has_rest(&self) -> bool {
        self.condition
            .as_ref()
            .is_some_and(|condition| condition.formula.has_rest())
    }

    fn count_tries(&mut self, rows: usize) -> Result<()> {
        self.tried += rows as u64;
        ensure!(
            self.tried <= TRIES,
            "The formula would have to be tried on more than {TRIES} pairs of rows. Match a \
             column as equal too, such as the household, so that it is tried only within each"
        );
        if rows > 4096 {
            check_cancelled()?;
        }
        Ok(())
    }

    /// The rows of `group` that meet the ordered pairs and the formula; None
    /// if the inputs have a blank.
    fn candidates<'a>(
        &mut self,
        group: &'a [u32],
        inputs: &[Value],
    ) -> Result<Option<std::borrow::Cow<'a, [u32]>>> {
        let mut at = Vec::with_capacity(self.ordered.len());
        for pair in &self.ordered {
            match pair.compared.number(&inputs[pair.input]) {
                Some(value) => at.push(value),
                None => return Ok(None),
            }
        }
        let has_rest = self.has_rest();
        let mut rows = match self.ordered.first() {
            None if !has_rest => return Ok(Some(group.into())),
            None => group.to_vec(),
            // Nearest is of the rows that meet the formula, so all that may
            // be are tried.
            Some(first) if has_rest && first.rule == LinkRule::Nearest => {
                let value = |row: &u32| first.values[*row as usize];
                let start = group.partition_point(|row| at[0] - value(row) > first.within);
                let end = group.partition_point(|row| value(row) - at[0] <= first.within);
                group[start..end.max(start)].to_vec()
            }
            Some(first) => {
                let [low, high] = first.stretch(group, at[0]);
                if self.ordered.len() == 1 && high.is_empty() && !has_rest {
                    return Ok(Some(group[low].into()));
                }
                [&group[low], &group[high]].concat()
            }
        };
        for (pair, &at) in self.ordered.iter().zip(&at).skip(1) {
            rows.retain(|&row| pair.meets(row, at));
        }
        if has_rest {
            self.count_tries(rows.len())?;
            if let Some(condition) = &mut self.condition {
                rows.retain(|&row| condition.value(row) == Value::Bool(true));
            }
        }
        for (pair, &at) in self.ordered.iter().zip(&at) {
            if pair.rule == LinkRule::Nearest {
                let nearest = rows
                    .iter()
                    .map(|&row| pair.distance(row, at))
                    .fold(f64::INFINITY, f64::min);
                rows.retain(|&row| pair.distance(row, at) == nearest);
            }
        }
        Ok(Some(rows.into()))
    }

    /// The values found, once every row is matched; an error if any row had
    /// several matches.
    pub(crate) fn finish(mut self) -> Result<(Brought, LinkCounts)> {
        let counted = self.once || !self.summarises();
        for (row, &uses) in (0..).zip(&self.uses) {
            let (count, examples) = match uses {
                0 => (&mut self.counts.unused, &mut self.counts.unused_examples),
                1 => continue,
                _ if !counted => continue,
                _ => (&mut self.counts.shared, &mut self.counts.shared_examples),
            };
            *count += 1;
            if examples.len() < EXAMPLES {
                let values: Vec<_> = self
                    .others
                    .iter()
                    .map(|&column| self.rows.values[column][row].clone())
                    .collect();
                let mut text = in_words(&values);
                if uses > 1 {
                    text += &format!(" (by {uses} rows)");
                }
                examples.push(text);
            }
        }
        self.counts.pairs = Arc::new(self.pairs.into_iter().map(|(_, pair)| pair).collect());
        if self.counts.several > 0 || (self.once && self.counts.shared > 0) {
            return Err(SeveralMatches {
                counts: self.counts,
                by: self.by,
                measured: self.measure.is_some(),
            }
            .into());
        }
        Ok((self.brought, self.counts))
    }
}

/// `H1 · 2026-01-05 08:21:00.000`.
fn in_words(values: &[Value]) -> String {
    values
        .iter()
        .map(|value| match value {
            Value::Missing => "(blank)".to_owned(),
            value => display_view_value(value.clone()),
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// One value from all the matches'; blanks are left out.
fn summarise<'a>(
    values: impl Iterator<Item = &'a Value>,
    summary: LinkSummary,
    kind: ColumnKind,
) -> Value {
    let values = values.filter(|value| !matches!(value, Value::Missing));
    match summary {
        LinkSummary::Count => Value::Number(values.count() as f64),
        LinkSummary::List => {
            let different: BTreeSet<&Value> = values.collect();
            if different.is_empty() {
                return Value::Missing;
            }
            let texts: Vec<String> = different
                .into_iter()
                .map(|value| display_view_value(value.clone()))
                .collect();
            Value::Text(texts.join(", "))
        }
        _ => {
            let mut numbers: Vec<f64> = values.filter_map(amount).collect();
            if numbers.is_empty() {
                return Value::Missing;
            }
            let count = numbers.len();
            let sum = |numbers: &[f64]| numbers.iter().sum::<f64>();
            from_amount(
                match summary {
                    LinkSummary::Mean => sum(&numbers) / count as f64,
                    LinkSummary::Sum => sum(&numbers),
                    LinkSummary::Min => numbers.iter().copied().fold(f64::INFINITY, f64::min),
                    LinkSummary::Max => numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                    _ => {
                        numbers.sort_by(f64::total_cmp);
                        let middle = count / 2;
                        if count.is_multiple_of(2) {
                            (numbers[middle - 1] + numbers[middle]) / 2.0
                        } else {
                            numbers[middle]
                        }
                    }
                },
                kind,
            )
        }
    }
}

/// How `link` matches the table `settings` make, before its step is added.
pub fn link_matches(
    workspace: &Path,
    revision: &crate::model::Revision,
    settings: &TableSettings,
    link: &DatasetLink,
) -> Result<LinkCounts> {
    let mut settings = settings.after(&crate::table_view::TableEdit::ColumnValues {
        edit: ColumnEdit::Link {
            link: Box::new(link.clone()),
        },
    })?;
    settings.sort = None;
    match ViewIndex::new(workspace, revision, &settings) {
        Ok(index) => index
            .links()
            .last()
            .cloned()
            .context("The link was not worked out"),
        Err(error) => match error.downcast::<SeveralMatches>() {
            // An earlier link's problem is not this one's count.
            Ok(several) if several.counts.source == link.source_name() => Ok(several.counts),
            Ok(several) => Err(several.into()),
            Err(error) => Err(error),
        },
    }
}

/// How the whole table of the dataset file `from` matches the one at `to`,
/// or the table of a view saved in it, by a rule that is in no view yet.
pub fn rule_matches(from: &Path, to: &Path, rule: &ProjectLink) -> Result<LinkCounts> {
    let link = whole_table(to, rule)?;
    let (document, revision, _workspace) = project::open(from)?;
    let settings = table_settings(&document, None)?;
    link_matches(&document.workspace, &revision, &settings, &link)
}

/// A link by `rule` to the dataset file `to`, that brings in the first
/// column it matches by, as a link needs one.
fn whole_table(to: &Path, rule: &ProjectLink) -> Result<DatasetLink> {
    let mut link = rule.with_columns(
        to.canonicalize()?.to_string_lossy().into_owned(),
        Vec::new(),
    );
    check_rule(&link.pairs, link.condition.as_deref(), &link.several)?;
    let matched_by = link.matched_by();
    let column = matched_by
        .first()
        .context("The formula must name a column of the linked dataset, as other.column")?;
    let (_, kind) = linkable(to, link.view.as_deref())?
        .columns
        .into_iter()
        .find(|(name, _)| name == column)
        .with_context(|| format!("The linked dataset has no column {column:?}"))?;
    let summary = (link.several == Several::Summarise).then_some(LinkSummary::Count);
    link.columns = vec![LinkColumn {
        column: column.clone(),
        name: "matched value".into(),
        kind: brought_kind(kind, summary)?,
        summary,
    }];
    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datasets_are_named_from_the_folder_when_they_share_one() {
        let from = |folder: &str, path: &str| relative(Path::new(folder), Path::new(path));
        assert_eq!(from("/work/trial", "/work/trial/b.swb").unwrap(), "b.swb");
        assert_eq!(
            from("/work/trial", "/work/odk/b.swb").unwrap(),
            "../odk/b.swb"
        );
        assert_eq!(from("/work/trial", "/other/b.swb"), None);
        assert_eq!(from("/", "/b.swb").unwrap(), "b.swb");
    }
}
