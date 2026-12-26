//! Filters shared between linked datasets: which rows of one dataset are kept
//! by filters on others, passed on from row to matching row by the links
//! between them.
use super::pairs::PlacedLink;
use super::*;
use crate::{
    dataset::Condition,
    model::{Revision, Shard, Source},
    table_view::OwnedFilter,
};
use std::collections::HashMap;

/// Rows of a dataset that filters shared with it keep: for each data file of
/// each source, whether each of its rows is.
type Shards = Arc<HashMap<(String, String), Vec<bool>>>;

#[derive(Debug, Default)]
struct KeptRows {
    /// None if all are kept.
    shards: Option<Shards>,
    /// Those of the datasets it may link to, by file.
    others: Arc<BTreeMap<PathBuf, Shards>>,
}

impl KeptRows {
    /// The rows of a data file, or none if it wasn't there when they were
    /// worked out.
    fn of(&self, source: &Source, shard: &Shard) -> Option<&[bool]> {
        let key = (source.key.clone(), shard.file.clone());
        Some(self.shards.as_ref()?.get(&key).map_or(&[], Vec::as_slice))
    }
}

/// The rows a view starts from, if not all of its dataset's, and those that
/// its links find in others. Not one of the view's steps: the open project
/// says so while it is open.
#[derive(Clone, Debug, Default)]
pub struct Kept(Option<Arc<KeptRows>>);

impl PartialEq for Kept {
    fn eq(&self, other: &Self) -> bool {
        let (Some(one), Some(two)) = (&self.0, &other.0) else {
            return self.is_all() && other.is_all();
        };
        let same = |(a, b): (&Shards, &Shards)| Arc::ptr_eq(a, b);
        one.shards.is_some() == two.shards.is_some()
            && one.shards.iter().zip(&two.shards).all(same)
            && one.others.len() == two.others.len()
            && one.others.keys().eq(two.others.keys())
            && one.others.values().zip(two.others.values()).all(same)
    }
}

impl Kept {
    fn only(shards: Shards) -> Self {
        Self(Some(Arc::new(KeptRows {
            shards: Some(shards),
            others: Arc::default(),
        })))
    }

    /// These rows, with links to the datasets in `others`, by file, finding
    /// only theirs.
    #[must_use]
    pub fn with_others<'a>(&self, others: impl Iterator<Item = (PathBuf, &'a Self)>) -> Self {
        let others: BTreeMap<_, _> = others
            .filter_map(|(file, kept)| {
                let shards = kept.0.as_ref()?.shards.clone()?;
                Some((file.canonicalize().unwrap_or(file), shards))
            })
            .collect();
        if others.is_empty() {
            return self.clone();
        }
        let own = self.0.as_ref();
        Self(Some(Arc::new(KeptRows {
            shards: own.and_then(|own| own.shards.clone()),
            others: Arc::new(others),
        })))
    }

    /// What a link reads of the dataset at `file`, whose table may have
    /// links of its own if it is a view's.
    pub(super) fn of_dataset(&self, file: &Path, view: bool) -> Self {
        let Some(all) = &self.0 else {
            return Self(None);
        };
        let shards = all.others.get(file).cloned();
        if shards.is_none() && !view {
            return Self(None);
        }
        let others = if view {
            Arc::clone(&all.others)
        } else {
            Arc::default()
        };
        Self(Some(Arc::new(KeptRows { shards, others })))
    }

    pub fn is_all(&self) -> bool {
        self.0.is_none()
    }

    /// Whether each of a data file's rows is kept, unless all are.
    pub(crate) fn rows(&self, source: &Source, shard: &Shard) -> Option<&[bool]> {
        self.0.as_ref()?.of(source, shard)
    }
}

/// A link that a filter passes on its way, and whether it goes with it, from
/// the rows of `from` to those of `to`, or against it.
#[derive(Clone, Debug, PartialEq)]
pub struct Hop {
    pub link: PlacedLink,
    pub forward: bool,
}

/// The filters on one dataset, and the way to another from there: none, if
/// it is the same.
#[derive(Clone, Debug, PartialEq)]
pub struct Restriction {
    pub file: PathBuf,
    pub filters: Vec<OwnedFilter>,
    pub way: Vec<Hop>,
}

/// What shared filters make of a dataset.
#[derive(Clone, Debug)]
pub struct Shared {
    pub kept: Kept,
    pub rows: usize,
    pub shown: usize,
    /// The rows not shown that have no match in a dataset with filters.
    pub without_match: usize,
    read: Vec<Stamp>,
}

impl Shared {
    /// Whether the files it was made from are still as they were.
    pub fn is_current(&self) -> bool {
        self.read.iter().all(Stamp::is_current)
    }
}

/// The most matches a filter may pass through.
const PASSED: usize = 2_000_000_000;

impl Hop {
    /// Pass two sets of rows on: those kept, and those there is a way from.
    fn pass(&self, [kept, known]: [&[bool]; 2]) -> Result<[Vec<bool>; 2]> {
        let rule = &self.link.rule;
        ensure!(
            rule.view.is_none(),
            "The link goes to a saved view of {}, whose rows are not the dataset's own. Make a \
             main link that matches all its data",
            rule.to
        );
        let mut next = [Vec::new(), Vec::new()];
        let mut passed = 0;
        let rows = self.link.for_each(|row, found| {
            passed += found.len();
            ensure!(
                passed <= PASSED,
                "It makes more than {PASSED} matches. Match by another column too, such as the \
                 day"
            );
            for (next, set) in next.iter_mut().zip([kept, known]) {
                if self.forward {
                    if !set.get(row).copied().unwrap_or(false) {
                        continue;
                    }
                    for &at in found {
                        let at = at as usize;
                        if next.len() <= at {
                            next.resize(at + 1, false);
                        }
                        next[at] = true;
                    }
                } else {
                    let mut found = found.iter();
                    next.push(found.any(|&at| set.get(at as usize) == Some(&true)));
                }
            }
            Ok(true)
        })?;
        let len = rows[usize::from(self.forward)];
        for next in &mut next {
            next.resize(len, false);
        }
        Ok(next)
    }
}

/// The data files of a dataset with rows, in the order of its whole table.
fn data_files(revision: &Revision) -> impl Iterator<Item = (&Source, &Shard)> {
    let sources = revision.sources.iter();
    let files = sources.flat_map(|source| source.shards.iter().map(move |shard| (source, shard)));
    files.filter(|(_, shard)| shard.rows > 0)
}

/// Which rows of the whole table `filters` keep, in order.
fn passing(file: &Path, filters: &[OwnedFilter]) -> Result<Vec<bool>> {
    note(&[Stamp::of(&file.canonicalize()?)?]);
    let (document, revision, _workspace) = project::open(file)?;
    let mut settings = table_settings(&document, None)?;
    let available = view_columns(&revision, &settings).available;
    for filter in filters {
        ensure!(
            available.contains(&filter.field),
            "It has no column {:?}",
            filter.field
        );
        settings = settings.after(&crate::table_view::TableEdit::AddFilter {
            filter: filter.clone(),
        })?;
    }
    let index = ViewIndex::new(&document.workspace, &revision, &settings)?;
    Ok(index.rows_selected(&revision))
}

/// The rows of `target` that all the restrictions keep. A row that matches
/// nothing in a dataset with filters is not kept, unless `keep_unmatched`.
pub fn shared(target: &Path, by: &[Restriction], keep_unmatched: bool) -> Result<Shared> {
    let (mut shared, read) = tracked(|| {
        note(&[Stamp::of(&target.canonicalize()?)?]);
        let (_, revision) = project::contents(target)?;
        let rows: usize = data_files(&revision).map(|(_, shard)| shard.rows).sum();
        let mut kept = vec![true; rows];
        let mut lost = vec![false; rows];
        for restriction in by {
            check_cancelled()?;
            let mut passing = passing(&restriction.file, &restriction.filters)
                .with_context(|| format!("In {}", restriction.file.display()))?;
            let mut known = vec![true; passing.len()];
            for hop in &restriction.way {
                [passing, known] = hop.pass([&passing, &known]).with_context(|| {
                    format!("Between {} and {}", hop.link.rule.from, hop.link.rule.to)
                })?;
            }
            ensure!(
                passing.len() == rows,
                "The dataset changed while its rows were worked out"
            );
            for (row, (passes, known)) in passing.into_iter().zip(known).enumerate() {
                kept[row] &= passes || (keep_unmatched && !known);
                lost[row] |= !known;
            }
        }
        let shown = kept.iter().filter(|kept| **kept).count();
        let hidden = kept.iter().zip(&lost);
        let without_match = hidden.filter(|(kept, lost)| !**kept && **lost).count();
        let mut rest = kept.into_iter();
        let shards = data_files(&revision)
            .map(|(source, shard)| {
                let key = (source.key.clone(), shard.file.clone());
                (key, rest.by_ref().take(shard.rows).collect())
            })
            .collect();
        Ok(Shared {
            kept: Kept::only(Arc::new(shards)),
            rows,
            shown,
            without_match,
            read: Vec::new(),
        })
    })?;
    shared.read = read;
    Ok(shared)
}

/// The values of a column of a dataset's whole table, to choose from.
pub fn values_of(file: &Path, column: &str) -> Result<Vec<Value>> {
    let (document, revision, _workspace) = project::open(file)?;
    let mut settings = table_settings(&document, None)?;
    settings.fields = Some(vec![column.to_owned()]);
    let index = ViewIndex::new(&document.workspace, &revision, &settings)?;
    let values = index.set_variable(&document.workspace, &revision, column)?;
    Ok(values.into_iter().collect())
}

/// A filter's condition on a column of a dataset's whole table, from one
/// value to another as typed.
pub fn range_of(
    file: &Path,
    column: &str,
    [from, to]: [&str; 2],
    include_missing: bool,
    time_only: bool,
) -> Result<Condition> {
    let (document, revision) = project::contents(file)?;
    let settings = table_settings(&document, None)?;
    crate::query::table_range_condition(
        &revision,
        &settings,
        column,
        from,
        to,
        include_missing,
        time_only,
    )
}
