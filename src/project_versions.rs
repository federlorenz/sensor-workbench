//! Which version of each dataset a project's view was last checked with, to
//! tell when one has changed since, as after a newer export.
//!
//! A version is of what the view reads: a dataset's data, its columns and
//! source edits, and the steps of the saved views that links go through. The
//! other views, figures and notes saved in a dataset are no part of it, nor
//! is where its file is.
use crate::{
    linked::Stamp,
    model::{digest, Document, Revision},
    project,
    projects::{Project, ProjectView, OWN},
    steps::Steps,
    table_view::{links_in, TableEdit},
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// A dataset as a view of the project was last checked with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsedDataset {
    /// `project:name`, or a file from the project's folder.
    pub dataset: String,
    /// The view saved in it that a link goes through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// Identifies its data.
    pub data: String,
    pub rows: usize,
    /// Identifies the steps of `view`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<String>,
}

impl UsedDataset {
    fn is_of(&self, now: &DatasetNow) -> bool {
        self.dataset == now.dataset && self.view == now.view
    }
}

/// A dataset that a view uses, as it is now.
struct DatasetNow {
    dataset: String,
    view: Option<String>,
    used: Result<UsedDataset>,
}

/// The data of a dataset.
#[derive(Clone)]
struct Data {
    id: String,
    rows: usize,
}

impl Data {
    fn of(revision: &Revision) -> Result<Self> {
        let mut sources = revision.sources.clone();
        let mut rows = 0;
        for source in &mut sources {
            // The same files read again from another folder are no change.
            source.imported_from = None;
            rows += source.shards.iter().map(|shard| shard.rows).sum::<usize>();
        }
        Ok(Self {
            id: digest(&(sources, &revision.columns))?,
            rows,
        })
    }
}

/// A dataset file as last read.
struct FileNow {
    stamp: Stamp,
    data: Data,
    document: Document,
}

/// The versions of datasets, read again only once their files change.
#[derive(Default)]
pub struct Versions {
    files: BTreeMap<PathBuf, FileNow>,
    /// Of the datasets open, by revision.
    open: BTreeMap<String, Data>,
}

impl Versions {
    fn file(&mut self, path: &Path) -> Result<&FileNow> {
        let path = path
            .canonicalize()
            .with_context(|| format!("The file is missing: {}", path.display()))?;
        if !self
            .files
            .get(&path)
            .is_some_and(|file| file.stamp.is_current())
        {
            let stamp = Stamp::of(&path)?;
            let (document, revision) = project::contents(&path)?;
            let data = Data::of(&revision)?;
            let file = FileNow {
                stamp,
                data,
                document,
            };
            self.files.insert(path.clone(), file);
        }
        self.files.get(&path).context("The file was not read")
    }

    fn open(&mut self, revision: &Revision) -> Result<Data> {
        if let Some(data) = self.open.get(&revision.id) {
            return Ok(data.clone());
        }
        let data = Data::of(revision)?;
        self.open.insert(revision.id.clone(), data.clone());
        Ok(data)
    }

    /// Every dataset that `view` reads, itself or through the saved views
    /// it links to. `open` is the dataset it starts from, if that is open.
    fn now(
        &mut self,
        project: &Project,
        view: &ProjectView,
        open: Option<&Revision>,
    ) -> Vec<DatasetNow> {
        let dataset = format!("{OWN}{}", view.dataset);
        let data = match (open, project.path_of(&view.dataset)) {
            (Some(revision), _) => self.open(revision),
            (None, Some(path)) => self.file(&path).map(|file| file.data.clone()),
            (None, None) => Err(anyhow::anyhow!("It is not in the project")),
        };
        let mut all = vec![DatasetNow {
            used: data.map(|data| UsedDataset {
                dataset: dataset.clone(),
                view: None,
                data: data.id,
                rows: data.rows,
                steps: None,
            }),
            dataset,
            view: None,
        }];
        let mut next: Vec<(PathBuf, Option<String>)> = view
            .steps
            .iter()
            .filter_map(TableEdit::link)
            .flat_map(|link| link.datasets().map(|dataset| (dataset, link.view.clone())))
            .filter_map(|(dataset, view)| Some((project.linked_path(dataset)?, view)))
            .collect();
        while let Some((path, view)) = next.pop() {
            let dataset = project.reference(&path);
            if all
                .iter()
                .any(|seen| seen.dataset == dataset && seen.view == view)
            {
                continue;
            }
            let used = self.linked(&path, &dataset, view.as_deref(), &mut next);
            all.push(DatasetNow {
                dataset,
                view,
                used,
            });
        }
        all
    }

    /// The dataset at `path` as a link reads it, adding those that its saved
    /// `view` links to in turn to `next`.
    fn linked(
        &mut self,
        path: &Path,
        dataset: &str,
        view: Option<&str>,
        next: &mut Vec<(PathBuf, Option<String>)>,
    ) -> Result<UsedDataset> {
        let file = self.file(path)?;
        let steps = view
            .map(|name| {
                let history = file.document.table_view_named(name);
                let history =
                    history.with_context(|| format!("It has no saved view named {name:?}"))?;
                let mut steps = Steps::from_history(&history);
                steps.steps.retain(TableEdit::changes_table);
                let folder = path.parent().unwrap_or(Path::new(""));
                for link in links_in(&mut steps.steps) {
                    // Named from the file's folder, which may move.
                    let view = link.view.clone();
                    for dataset in link.datasets_mut() {
                        let linked = std::mem::take(dataset);
                        next.push((folder.join(linked), view.clone()));
                    }
                }
                digest(&(steps.layout, steps.steps))
            })
            .transpose()?;
        Ok(UsedDataset {
            dataset: dataset.to_owned(),
            view: view.map(str::to_owned),
            data: file.data.id.clone(),
            rows: file.data.rows,
            steps,
        })
    }

    /// The datasets `view` uses, for the project to keep with it. Those in
    /// `kept`, from when it was last checked, stay as they were, so that
    /// saving its steps does not pass over a change.
    pub fn used(
        &mut self,
        project: &Project,
        view: &ProjectView,
        open: Option<&Revision>,
        kept: &[UsedDataset],
    ) -> Vec<UsedDataset> {
        self.now(project, view, open)
            .into_iter()
            .filter_map(|now| {
                let kept = kept.iter().find(|kept| kept.is_of(&now));
                kept.cloned().or_else(|| now.used.ok())
            })
            .collect()
    }

    /// The datasets `view` uses as they are now, or as they were for one
    /// that can't be read.
    pub fn checked(
        &mut self,
        project: &Project,
        view: &ProjectView,
        open: Option<&Revision>,
    ) -> Vec<UsedDataset> {
        self.now(project, view, open)
            .into_iter()
            .filter_map(|now| {
                let was = view.used.iter().find(|was| was.is_of(&now));
                now.used.ok().or_else(|| was.cloned())
            })
            .collect()
    }

    /// What changed in the datasets of `view` since it was last checked, a
    /// sentence for each. Nothing is said of one not recorded then.
    pub fn changes(
        &mut self,
        project: &Project,
        view: &ProjectView,
        open: Option<&Revision>,
    ) -> Vec<String> {
        self.now(project, view, open)
            .iter()
            .filter_map(|now| {
                let was = view.used.iter().find(|used| used.is_of(now))?;
                change(was, now)
            })
            .collect()
    }
}

fn change(was: &UsedDataset, now: &DatasetNow) -> Option<String> {
    let name = was.dataset.strip_prefix(OWN).unwrap_or(&was.dataset);
    let is = match &now.used {
        Ok(is) => is,
        Err(error) => return Some(format!("{name} can't be read: {error:#}.")),
    };
    let data = (was.data != is.data).then(|| {
        if was.rows == is.rows {
            format!("{name} has changed, with {} as before", rows(is.rows))
        } else {
            format!("{name} has changed: {}, was {}", rows(is.rows), was.rows)
        }
    });
    let steps = (was.steps != is.steps).then(|| {
        let view = was.view.as_deref().unwrap_or_default();
        format!("the view “{view}” saved in {name} has other steps")
    });
    let parts: Vec<_> = data.into_iter().chain(steps).collect();
    let mut said = parts.join("; ");
    if said.starts_with("the view") {
        said.replace_range(..1, "T");
    }
    (!said.is_empty()).then(|| said + ".")
}

fn rows(count: usize) -> String {
    format!("{count} {}", if count == 1 { "row" } else { "rows" })
}
