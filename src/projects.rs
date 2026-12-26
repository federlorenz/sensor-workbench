//! A project: datasets kept and worked on together, in a folder with a
//! readable `project.json`. Unlike [`crate::project`], which reads and
//! writes one dataset's file, this holds no data, only where each dataset
//! is and what it is called.
//!
//! Everything about a project is a step, as in a view: undone and redone,
//! and kept in the file. A step is written as it is made, so there is
//! nothing to save.
use crate::{
    linked::{self, DatasetLink, LinkColumn, LinkPair, LinkRule, Several},
    model::Revision,
    project,
    project_versions::UsedDataset,
    steps::{self, Applied, Steps},
    table_view::{links_in, OwnedFilter, StepContext, TableEdit, TableHistory, TableLayout},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
};

/// The file that makes a folder a project.
pub const FILE: &str = "project.json";
/// Identifies it among other JSON files.
/// From the app's earlier name, WBench: projects made with it open as before.
pub const FORMAT: &str = "wbench-project";
/// The newest format this build reads and the one it writes.
pub const VERSION: u32 = 1;

/// One change to a project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectStep {
    /// Call the project `name`; at first it has its folder's.
    Name {
        name: String,
    },
    /// Add the dataset file `file`: from the project's folder, with `/`
    /// between folders, or absolute if they share none.
    AddDataset {
        name: String,
        file: String,
    },
    /// Leave a dataset out; its file stays.
    RemoveDataset {
        name: String,
    },
    /// Call a dataset `to`.
    RenameDataset {
        name: String,
        to: String,
    },
    /// A dataset's file is now `file`.
    MoveDataset {
        name: String,
        file: String,
    },
    /// Copies of the datasets were made in the project's folder, and are its
    /// datasets from here on: each one's file, by its name.
    Collect {
        files: BTreeMap<String, String>,
    },
    /// Add the link `name`, or change the one that `was` called.
    SetLink {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        was: Option<String>,
        link: ProjectLink,
    },
    RemoveLink {
        name: String,
    },
    /// Of the links between two datasets, `link` is the main one, whatever
    /// their matches; or the one their matches tell, if none.
    SetMainLink {
        between: [String; 2],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<String>,
    },
    /// Whether filters are shared between the linked datasets. Turned off,
    /// they stay in the project, for turning it on again.
    SetLinksOn {
        on: bool,
    },
    /// Whether shared filters keep the rows without a match in the dataset
    /// filtered.
    KeepUnmatched {
        keep: bool,
    },
    /// Filter a dataset, and by the main links all others.
    AddSharedFilter {
        dataset: String,
        filter: OwnedFilter,
    },
    /// Remove one shared filter, by its position among all of them.
    RemoveSharedFilter {
        index: usize,
    },
    ClearSharedFilters,
    /// Of several ways as short between two datasets that no link joins,
    /// the one that filters take: the datasets between them, from the first.
    SetWay {
        between: [String; 2],
        through: Vec<String>,
    },
    /// Keep the view `name`, in place of the one it had if any.
    SetView {
        name: String,
        view: ProjectView,
    },
    RenameView {
        name: String,
        to: String,
    },
    RemoveView {
        name: String,
    },
    /// The view was looked at with its datasets as they are now.
    CheckView {
        name: String,
        used: Vec<UsedDataset>,
    },
}

/// A table view, and its plot, that belongs to the project: it starts from
/// one of the project's datasets and may link others in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectView {
    /// The dataset whose rows it starts from.
    pub dataset: String,
    /// Which columns it starts with.
    pub layout: TableLayout,
    /// Its applied steps. Their links name the project's datasets
    /// `project:name`, and other files from the project's folder.
    pub steps: Vec<TableEdit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contexts: Vec<StepContext>,
    /// The datasets it reads, as they were when it was last checked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used: Vec<UsedDataset>,
}

/// Before the name of a project's dataset, in the links of its views.
pub(crate) const OWN: &str = "project:";

impl ProjectView {
    /// Whether `other` makes the same view, whatever its datasets were when
    /// each was checked.
    pub fn same_steps(&self, other: &Self) -> bool {
        self.dataset == other.dataset
            && self.layout == other.layout
            && self.steps == other.steps
            && self.contexts == other.contexts
    }

    /// What its links lead to: the project's datasets by name, and other
    /// files.
    pub fn linked(&self) -> BTreeSet<&str> {
        self.steps
            .iter()
            .filter_map(TableEdit::link)
            .flat_map(|link| link.datasets())
            .map(|dataset| dataset.strip_prefix(OWN).unwrap_or(dataset))
            .collect()
    }

    fn links_to(&self, name: &str) -> bool {
        self.steps
            .iter()
            .filter_map(TableEdit::link)
            .flat_map(|link| link.datasets())
            .any(|dataset| dataset.strip_prefix(OWN) == Some(name))
    }
}

/// How two of a project's datasets match: a rule to use in their views,
/// which bring in the columns they need by it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectLink {
    /// The dataset whose rows are matched.
    pub from: String,
    /// The dataset they are matched with, or a view saved in it.
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// Each pair's `column` is one of `from`, and `other` one of `to`.
    #[serde(default)]
    pub pairs: Vec<LinkPair>,
    /// A formula to match by as well, in which `this` is a row of `from`
    /// and `other` one of `to`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default)]
    pub several: Several,
    /// Whether each row of `to` may match only one row of `from`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub once: bool,
}

impl ProjectLink {
    /// The same pairs for the views of `to`. What to do with several matches
    /// is said of one direction, so it is to be chosen again.
    pub fn reversed(&self) -> Self {
        Self {
            from: self.to.clone(),
            to: self.from.clone(),
            view: None,
            pairs: self
                .pairs
                .iter()
                .map(|pair| LinkPair {
                    column: pair.other.clone(),
                    other: pair.column.clone(),
                    rule: match pair.rule {
                        LinkRule::AtOrBefore => LinkRule::AtOrAfter,
                        LinkRule::AtOrAfter => LinkRule::AtOrBefore,
                        rule => rule,
                    },
                    within: pair.within,
                })
                .collect(),
            condition: self
                .condition
                .as_deref()
                .map(crate::query::link_formula::swapped),
            several: Several::Stop,
            once: self.once,
        }
    }

    /// The link of a view that uses this rule to bring `columns` in from the
    /// file `dataset`.
    pub fn with_columns(&self, dataset: String, columns: Vec<LinkColumn>) -> DatasetLink {
        DatasetLink {
            dataset,
            view: self.view.clone(),
            pairs: self.pairs.clone(),
            condition: self.condition.clone(),
            columns,
            several: self.several.clone(),
            once: self.once,
            through: Vec::new(),
            joined: false,
        }
    }

    /// Whether it is between these two datasets, either way round.
    pub fn is_between(&self, datasets: &[String; 2]) -> bool {
        let [a, b] = datasets;
        (self.from == *a && self.to == *b) || (self.from == *b && self.to == *a)
    }

    /// The rule in words: `home equals household and …`.
    pub fn rule(&self) -> String {
        let pairs: Vec<_> = self
            .pairs
            .iter()
            .map(|pair| format!("{} {} {}", pair.other, pair.rule.label(), pair.column))
            .chain(self.condition.clone())
            .collect();
        pairs.join(" and ")
    }
}

impl ProjectStep {
    pub fn label(&self) -> String {
        match self {
            Self::Name { name } => format!("Name the project {name}"),
            Self::AddDataset { name, .. } => format!("Add {name}"),
            Self::RemoveDataset { name } => format!("Remove {name}"),
            Self::RenameDataset { name, to } => format!("Rename {name} to {to}"),
            Self::MoveDataset { name, file } => format!("Find {name} at {file}"),
            Self::Collect { files } => {
                let names: Vec<_> = files.keys().map(String::as_str).collect();
                format!("Collect {} into the folder", names.join(", "))
            }
            Self::SetLink {
                name, was: None, ..
            } => format!("Link {name}"),
            Self::SetLink { name, .. } => format!("Change the link {name}"),
            Self::RemoveLink { name } => format!("Remove the link {name}"),
            Self::SetMainLink {
                between: [a, b],
                link: Some(link),
            } => format!("Make {link} the main link of {a} and {b}"),
            Self::SetMainLink {
                between: [a, b], ..
            } => format!("Let the matches tell the main link of {a} and {b}"),
            Self::SetLinksOn { on: true } => "Turn links on".into(),
            Self::SetLinksOn { on: false } => "Turn links off".into(),
            Self::KeepUnmatched { keep: true } => "Keep rows without a match".into(),
            Self::KeepUnmatched { keep: false } => "Hide rows without a match".into(),
            Self::AddSharedFilter { dataset, filter } => {
                format!("Filter all by {dataset}: {}", filter.label())
            }
            Self::RemoveSharedFilter { index } => format!("Remove shared filter {}", index + 1),
            Self::ClearSharedFilters => "Remove all shared filters".into(),
            Self::SetWay {
                between: [a, b],
                through,
            } => format!("Filter between {a} and {b} through {}", through.join(", ")),
            Self::SetView { name, .. } => format!("Save the view {name}"),
            Self::RenameView { name, to } => format!("Rename the view {name} to {to}"),
            Self::RemoveView { name } => format!("Remove the view {name}"),
            Self::CheckView { name, .. } => format!("Check the view {name}"),
        }
    }
}

/// A dataset of a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectDataset {
    pub name: String,
    /// As the step that placed it has it.
    pub file: String,
}

/// What the applied steps make.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contents {
    pub name: Option<String>,
    pub datasets: Vec<ProjectDataset>,
    /// The links, by name, in the order made.
    pub links: Vec<(String, ProjectLink)>,
    /// Those of them chosen as the main link of their two datasets.
    pub main: Vec<String>,
    /// Whether filters are shared, and whether rows without a match are
    /// kept.
    pub links_on: bool,
    pub keep_unmatched: bool,
    /// The shared filters, each with the dataset it is on.
    pub shared: Vec<(String, OwnedFilter)>,
    /// The ways chosen between two datasets.
    pub ways: Vec<([String; 2], Vec<String>)>,
    /// The views, likewise.
    pub views: Vec<(String, ProjectView)>,
}

impl Contents {
    fn apply(&mut self, step: &ProjectStep) -> Result<()> {
        match step {
            ProjectStep::Name { name } => {
                ensure!(!name.trim().is_empty(), "Enter a name for the project");
                self.name = Some(name.clone());
            }
            ProjectStep::AddDataset { name, file } => {
                self.check_name(name)?;
                self.check_file(file)?;
                self.datasets.push(ProjectDataset {
                    name: name.clone(),
                    file: file.clone(),
                });
            }
            ProjectStep::RemoveDataset { name } => {
                let at = self.position(name)?;
                let mut views = self.views.iter();
                if let Some((view, _)) =
                    views.find(|(_, view)| view.dataset == *name || view.links_to(name))
                {
                    anyhow::bail!("The project's view {view:?} uses {name}. Remove the view first");
                }
                self.datasets.remove(at);
                // A link needs both its datasets.
                self.links
                    .retain(|(_, link)| link.from != *name && link.to != *name);
                self.keep_main_links();
                self.shared.retain(|(of, _)| of != name);
                self.ways
                    .retain(|(ends, through)| !ends.contains(name) && !through.contains(name));
            }
            ProjectStep::RenameDataset { name, to } => {
                let at = self.position(name)?;
                self.check_name(to)?;
                self.datasets[at].name.clone_from(to);
                for (_, link) in &mut self.links {
                    for end in [&mut link.from, &mut link.to] {
                        if end == name {
                            end.clone_from(to);
                        }
                    }
                }
                let filtered = self.shared.iter_mut().map(|(of, _)| of);
                let on_ways = self
                    .ways
                    .iter_mut()
                    .flat_map(|(ends, through)| ends.iter_mut().chain(through));
                for dataset in filtered.chain(on_ways).filter(|of| *of == name) {
                    dataset.clone_from(to);
                }
                for (_, view) in &mut self.views {
                    if view.dataset == *name {
                        view.dataset.clone_from(to);
                    }
                    let links = links_in(&mut view.steps);
                    for dataset in links.flat_map(|link| link.datasets_mut()) {
                        if dataset.strip_prefix(OWN) == Some(name) {
                            *dataset = format!("{OWN}{to}");
                        }
                    }
                    for used in &mut view.used {
                        if used.dataset.strip_prefix(OWN) == Some(name) {
                            used.dataset = format!("{OWN}{to}");
                        }
                    }
                }
            }
            ProjectStep::MoveDataset { name, file } => {
                let at = self.position(name)?;
                self.check_file(file)?;
                self.datasets[at].file.clone_from(file);
            }
            ProjectStep::Collect { files } => {
                for (name, file) in files {
                    let at = self.position(name)?;
                    self.check_file(file)?;
                    self.datasets[at].file.clone_from(file);
                }
            }
            ProjectStep::SetLink { name, was, link } => {
                ensure!(!name.trim().is_empty(), "Enter a name for the link");
                self.position(&link.from)?;
                self.position(&link.to)?;
                linked::check_rule(&link.pairs, link.condition.as_deref(), &link.several)?;
                let at = was
                    .as_deref()
                    .map(|was| self.link_position(was))
                    .transpose()?;
                ensure!(
                    self.link_position(name)
                        .ok()
                        .is_none_or(|of| at == Some(of)),
                    "The project already has a link {name:?}"
                );
                let made = (name.clone(), link.clone());
                match at {
                    Some(at) => {
                        let (was, old) = std::mem::replace(&mut self.links[at], made);
                        let same = link.is_between(&[old.from, old.to]);
                        self.main.retain(|main| *main != was || same);
                        for main in self.main.iter_mut().filter(|main| **main == was) {
                            main.clone_from(name);
                        }
                    }
                    None => self.links.push(made),
                }
            }
            ProjectStep::RemoveLink { name } => {
                let at = self.link_position(name)?;
                self.links.remove(at);
                self.keep_main_links();
            }
            ProjectStep::SetLinksOn { on } => self.links_on = *on,
            ProjectStep::KeepUnmatched { keep } => self.keep_unmatched = *keep,
            ProjectStep::AddSharedFilter { dataset, filter } => {
                self.position(dataset)?;
                self.shared.push((dataset.clone(), filter.clone()));
            }
            ProjectStep::RemoveSharedFilter { index } => {
                ensure!(
                    *index < self.shared.len(),
                    "The project has no shared filter {}",
                    index + 1
                );
                self.shared.remove(*index);
            }
            ProjectStep::ClearSharedFilters => self.shared.clear(),
            ProjectStep::SetWay { between, through } => {
                for name in between.iter().chain(through) {
                    self.position(name)?;
                }
                let [a, b] = between;
                self.ways
                    .retain(|(ends, _)| !(ends.contains(a) && ends.contains(b)));
                self.ways.push((between.clone(), through.clone()));
            }
            ProjectStep::SetMainLink { between, link } => {
                for name in between {
                    self.position(name)?;
                }
                if let Some(name) = link {
                    let at = self.link_position(name)?;
                    ensure!(
                        self.links[at].1.is_between(between),
                        "The link {name:?} is not between {} and {}",
                        between[0],
                        between[1]
                    );
                }
                let links = &self.links;
                self.main.retain(|main| {
                    let mut links = links.iter();
                    !links.any(|(name, link)| name == main && link.is_between(between))
                });
                self.main.extend(link.clone());
            }
            ProjectStep::SetView { name, view } => {
                ensure!(!name.trim().is_empty(), "Enter a name for the view");
                self.position(&view.dataset)?;
                match self.view_position(name) {
                    Ok(at) => self.views[at].1 = view.clone(),
                    Err(_) => self.views.push((name.clone(), view.clone())),
                }
            }
            ProjectStep::RenameView { name, to } => {
                let at = self.view_position(name)?;
                ensure!(!to.trim().is_empty(), "Enter a name for the view");
                ensure!(
                    self.view_position(to).is_err(),
                    "The project already has a view {to:?}"
                );
                self.views[at].0.clone_from(to);
            }
            ProjectStep::RemoveView { name } => {
                let at = self.view_position(name)?;
                self.views.remove(at);
            }
            ProjectStep::CheckView { name, used } => {
                let at = self.view_position(name)?;
                self.views[at].1.used.clone_from(used);
            }
        }
        Ok(())
    }

    /// Forget the choice of links that are gone.
    fn keep_main_links(&mut self) {
        let links = &self.links;
        self.main
            .retain(|main| links.iter().any(|(name, _)| name == main));
    }

    fn position(&self, name: &str) -> Result<usize> {
        self.datasets
            .iter()
            .position(|dataset| dataset.name == name)
            .with_context(|| format!("The project has no dataset {name:?}"))
    }

    fn view_position(&self, name: &str) -> Result<usize> {
        self.views
            .iter()
            .position(|(view, _)| view == name)
            .with_context(|| format!("The project has no view {name:?}"))
    }

    fn link_position(&self, name: &str) -> Result<usize> {
        self.links
            .iter()
            .position(|(link, _)| link == name)
            .with_context(|| format!("The project has no link {name:?}"))
    }

    fn check_name(&self, name: &str) -> Result<()> {
        ensure!(!name.trim().is_empty(), "Enter a name for the dataset");
        ensure!(
            self.position(name).is_err(),
            "The project already has a dataset {name:?}"
        );
        Ok(())
    }

    fn check_file(&self, file: &str) -> Result<()> {
        if let Some(dataset) = self.datasets.iter().find(|dataset| dataset.file == file) {
            anyhow::bail!("The project already has that file, as {:?}", dataset.name);
        }
        Ok(())
    }
}

/// `project.json`.
#[derive(Serialize, Deserialize)]
struct ProjectFile {
    format: String,
    version: u32,
    /// How many of the steps are applied; the rest were undone.
    applied: usize,
    steps: Vec<ProjectStep>,
    #[serde(default, skip_serializing_if = "ProjectMap::is_empty")]
    map: ProjectMap,
}

/// What the map of a project's datasets remembers. It changes nothing in the
/// project, so it is no step.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectMap {
    /// Where each dataset is, by name: from 0 to 1 across and down.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub places: BTreeMap<String, [f32; 2]>,
    /// The main links that matches told, to say when new data tells another.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub told: Vec<ToldMain>,
}

/// Of `links`, all those between two datasets, `main` was told as the main
/// one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToldMain {
    pub links: BTreeSet<String>,
    pub main: String,
}

impl ProjectMap {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// An open project.
#[derive(Debug)]
pub struct Project {
    folder: PathBuf,
    steps: Vec<ProjectStep>,
    applied: usize,
    contents: Contents,
    map: ProjectMap,
    /// The file as last read or written, to notice someone else's changes.
    text: String,
}

fn contents(steps: &[ProjectStep]) -> Result<Contents> {
    let mut contents = Contents::default();
    for (index, step) in steps.iter().enumerate() {
        contents
            .apply(step)
            .with_context(|| format!("Step {}, {}", index + 1, step.label()))?;
    }
    Ok(contents)
}

impl Project {
    /// Make `folder`, created if need be, a project.
    pub fn create(folder: &Path) -> Result<Self> {
        ensure!(
            !folder.as_os_str().is_empty(),
            "Choose the project's folder"
        );
        std::fs::create_dir_all(folder)
            .with_context(|| format!("Could not make the folder {}", folder.display()))?;
        let folder = folder.canonicalize()?;
        ensure!(
            !folder.join(FILE).exists(),
            "{} is a project already; open it instead",
            folder.display()
        );
        let mut project = Self {
            folder,
            steps: Vec::new(),
            applied: 0,
            contents: Contents::default(),
            map: ProjectMap::default(),
            text: String::new(),
        };
        project.write(Vec::new(), 0)?;
        Ok(project)
    }

    /// Open the project in a folder, or by its `project.json`.
    pub fn open(path: &Path) -> Result<Self> {
        let file = if path.is_dir() {
            path.join(FILE)
        } else {
            path.to_owned()
        };
        ensure!(
            file.is_file(),
            "{} is not a project: it has no {FILE}",
            path.display()
        );
        let file = file.canonicalize()?;
        let text = std::fs::read_to_string(&file)
            .with_context(|| format!("Could not read {}", file.display()))?;
        let read = read(&text).with_context(|| format!("Could not open {}", file.display()))?;
        Ok(Self {
            folder: file.parent().map(Path::to_owned).unwrap_or_default(),
            contents: contents(&read.steps[..read.applied])?,
            steps: read.steps,
            applied: read.applied,
            map: read.map,
            text,
        })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn name(&self) -> String {
        self.contents.name.clone().unwrap_or_else(|| {
            self.folder
                .file_name()
                .map_or_else(|| "Project".into(), |name| name.to_string_lossy().into())
        })
    }

    pub fn datasets(&self) -> &[ProjectDataset] {
        &self.contents.datasets
    }

    /// The links, by name.
    pub fn links(&self) -> &[(String, ProjectLink)] {
        &self.contents.links
    }

    /// The links chosen as the main one of their two datasets.
    pub fn main_links(&self) -> &[String] {
        &self.contents.main
    }

    /// Whether filters are shared between the linked datasets.
    pub fn links_on(&self) -> bool {
        self.contents.links_on
    }

    /// Whether shared filters keep the rows without a match.
    pub fn keeps_unmatched(&self) -> bool {
        self.contents.keep_unmatched
    }

    /// The shared filters, each with the dataset it is on, whether or not
    /// the links are on.
    pub fn shared_filters(&self) -> &[(String, OwnedFilter)] {
        &self.contents.shared
    }

    /// The datasets that filters go through from one to another, if chosen.
    pub fn way(&self, from: &str, to: &str) -> Option<Vec<String>> {
        self.contents.ways.iter().find_map(|([a, b], through)| {
            if a == from && b == to {
                Some(through.clone())
            } else if a == to && b == from {
                Some(through.iter().rev().cloned().collect())
            } else {
                None
            }
        })
    }

    pub fn map(&self) -> &ProjectMap {
        &self.map
    }

    /// Put the datasets on the map, and keep it with the project.
    pub fn place_on_map(&mut self, places: BTreeMap<String, [f32; 2]>) -> Result<()> {
        // Those of datasets since removed or renamed stay, for undoing it.
        self.map.places.extend(places);
        self.write(self.steps.clone(), self.applied)
    }

    /// Remember the main link that matches told.
    pub fn told_main(&mut self, told: ToldMain) -> Result<()> {
        // One of links since changed is of no use.
        self.map
            .told
            .retain(|old| old.links.is_disjoint(&told.links));
        self.map.told.push(told);
        self.write(self.steps.clone(), self.applied)
    }

    /// The views, by name.
    pub fn views(&self) -> &[(String, ProjectView)] {
        &self.contents.views
    }

    pub fn view(&self, name: &str) -> Option<&ProjectView> {
        let mut views = self.views().iter();
        views.find(|(view, _)| view == name).map(|(_, view)| view)
    }

    /// The applied steps of `history`, a view of the project's `dataset`
    /// open with `workspace`, as a view of the project.
    pub fn view_of(
        &self,
        dataset: &str,
        workspace: &Path,
        history: &TableHistory,
    ) -> Result<ProjectView> {
        let steps = Steps::from_history(history);
        let mut view = ProjectView {
            dataset: dataset.to_owned(),
            layout: steps.layout,
            steps: steps.steps,
            contexts: steps.contexts,
            used: Vec::new(),
        };
        for dataset in links_in(&mut view.steps).flat_map(|link| link.datasets_mut()) {
            let path = linked::resolve(workspace, dataset)?;
            *dataset = self.reference(&path);
        }
        Ok(view)
    }

    /// The steps of a view applied to its dataset, open with `workspace`.
    pub fn open_view(&self, view: &ProjectView, workspace: &Path, revision: &Revision) -> Applied {
        let mut edits = view.steps.clone();
        for dataset in links_in(&mut edits).flat_map(|link| link.datasets_mut()) {
            let path = self.linked_path(dataset);
            // One that is missing is named where it should be, for the view
            // to say so.
            if let Some(path) = path {
                *dataset = linked::reference(workspace, &path)
                    .unwrap_or_else(|_| path.to_string_lossy().into_owned());
            }
        }
        steps::apply(
            &Steps {
                format: steps::FORMAT.into(),
                version: steps::VERSION,
                layout: view.layout,
                steps: edits,
                contexts: view.contexts.clone(),
            },
            revision,
        )
    }

    /// What the project's views call the dataset at `path`.
    pub(crate) fn reference(&self, path: &Path) -> String {
        match self.dataset_of(path) {
            Some(dataset) => format!("{OWN}{}", dataset.name),
            None => match path.canonicalize() {
                Ok(path) => linked::from_folder(&self.folder, &path),
                Err(_) => linked::from_folder(&self.folder, path),
            },
        }
    }

    /// Where a dataset is that one of the project's views links to.
    pub(crate) fn linked_path(&self, dataset: &str) -> Option<PathBuf> {
        match dataset.strip_prefix(OWN) {
            Some(name) => self.path_of(name),
            None => Some(self.folder.join(dataset)),
        }
    }

    /// Where the dataset called `name` is.
    pub fn path_of(&self, name: &str) -> Option<PathBuf> {
        let mut datasets = self.datasets().iter();
        let dataset = datasets.find(|dataset| dataset.name == name)?;
        Some(self.path(dataset))
    }

    /// Whether a dataset's file is outside the project's folder.
    pub fn is_outside(&self, dataset: &ProjectDataset) -> bool {
        self.path(dataset)
            .canonicalize()
            .is_ok_and(|path| !path.starts_with(&self.folder))
    }

    /// Where a dataset's file is; it may be missing.
    pub fn path(&self, dataset: &ProjectDataset) -> PathBuf {
        self.folder.join(&dataset.file)
    }

    /// The dataset whose file is `path`.
    pub fn dataset_of(&self, path: &Path) -> Option<&ProjectDataset> {
        let path = path.canonicalize().ok()?;
        self.datasets()
            .iter()
            .find(|dataset| self.path(dataset).canonicalize().is_ok_and(|at| at == path))
    }

    /// Every step, and how many are applied.
    pub fn steps(&self) -> (&[ProjectStep], usize) {
        (&self.steps, self.applied)
    }

    /// Apply a step after those applied, in place of any undone, and write
    /// the project. Nothing changes if it cannot.
    pub fn push(&mut self, step: ProjectStep) -> Result<()> {
        let mut steps = self.steps[..self.applied].to_vec();
        let renamed = match &step {
            ProjectStep::RenameDataset { name, to } => {
                let place = self.map.places.get(name);
                place.map(|place| (to.clone(), *place))
            }
            _ => None,
        };
        steps.push(step);
        let applied = steps.len();
        // Checked first, for an invalid step to change nothing.
        contents(&steps)?;
        self.map.places.extend(renamed);
        // A link with another rule may well tell another main link.
        if let Some(ProjectStep::SetLink { name, was, .. }) = steps.last() {
            let changed = was.as_ref().unwrap_or(name);
            self.map.told.retain(|told| !told.links.contains(changed));
        }
        self.write(steps, applied)
    }

    /// The step that adds the dataset file at `path`, called after it.
    pub fn adding(&self, path: &Path) -> Result<ProjectStep> {
        let file = self.place(path)?;
        let stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut name = stem.clone();
        let mut number = 2;
        while self.contents.position(&name).is_ok() {
            name = format!("{stem} {number}");
            number += 1;
        }
        Ok(ProjectStep::AddDataset { name, file })
    }

    /// How a step names the dataset file at `path`.
    pub fn place(&self, path: &Path) -> Result<String> {
        let path = path
            .canonicalize()
            .with_context(|| format!("Could not find {}", path.display()))?;
        ensure!(
            project::is_project_path(&path) && path.is_file(),
            "Choose a saved dataset, a .swb file"
        );
        Ok(linked::from_folder(&self.folder, &path))
    }

    pub fn can_undo(&self) -> bool {
        self.applied > 0
    }

    pub fn can_redo(&self) -> bool {
        self.applied < self.steps.len()
    }

    pub fn undo(&mut self) -> Result<()> {
        ensure!(self.can_undo(), "Nothing to undo in the project");
        self.write(self.steps.clone(), self.applied - 1)
    }

    pub fn redo(&mut self) -> Result<()> {
        ensure!(self.can_redo(), "Nothing to redo in the project");
        self.write(self.steps.clone(), self.applied + 1)
    }

    fn write(&mut self, steps: Vec<ProjectStep>, applied: usize) -> Result<()> {
        // Before the file is touched, so an invalid step changes nothing.
        let contents = contents(&steps[..applied])?;
        let path = self.folder.join(FILE);
        if !self.text.is_empty() {
            let now = std::fs::read_to_string(&path)
                .with_context(|| format!("Could not read {}", path.display()))?;
            ensure!(
                now == self.text,
                "{} was changed since it was opened, perhaps on another computer. Close the \
                 project and open it again",
                path.display()
            );
        }
        let file = ProjectFile {
            format: FORMAT.into(),
            version: VERSION,
            applied,
            steps,
            map: self.map.clone(),
        };
        let text = serde_json::to_string_pretty(&file)? + "\n";
        let mut staging = tempfile::NamedTempFile::new_in(&self.folder)?;
        staging.write_all(text.as_bytes())?;
        staging.as_file().sync_all()?;
        staging
            .persist(&path)
            .with_context(|| format!("Could not write {}", path.display()))?;
        self.steps = file.steps;
        self.applied = applied;
        self.contents = contents;
        self.text = text;
        Ok(())
    }
}

/// The subfolder of a project that collected datasets go into.
const COLLECTED: &str = "datasets";

/// What [`collect`] did.
#[derive(Debug, Default)]
pub struct Collected {
    /// The copies made: each dataset's name, and its file from the folder.
    pub files: BTreeMap<String, String>,
    /// Datasets already in the folder that were saved again, for their views
    /// to link to the copies.
    pub relinked: Vec<PathBuf>,
    /// Files that views link to and the folder still lacks: they are not of
    /// the project's datasets, or are missing.
    pub lacking: BTreeSet<String>,
}

/// Copy the datasets of a project that are outside its folder into it, for
/// the folder to be all there is to send. Views that link one of the
/// project's datasets to another link to the copies. The originals stay as
/// they are.
///
/// `datasets` are all of the project's, by name; the step is still to be
/// made. Nothing is left behind if it fails before datasets in the folder
/// are saved again.
pub fn collect(folder: &Path, datasets: &[(String, PathBuf)]) -> Result<Collected> {
    let mut collected = Collected::default();
    // Each dataset's file now, and where it will be.
    let mut places = BTreeMap::new();
    for (name, path) in datasets {
        let from = path
            .canonicalize()
            .with_context(|| format!("The file of {name} is missing: {}", path.display()))?;
        let to = if from.starts_with(folder) {
            from.clone()
        } else {
            let to = free_name(&folder.join(COLLECTED), &from, &places);
            let file = linked::from_folder(folder, &to);
            collected.files.insert(name.clone(), file);
            to
        };
        places.insert(from, to);
    }
    if collected.files.is_empty() {
        return Ok(collected);
    }
    std::fs::create_dir_all(folder.join(COLLECTED))?;
    let mut made = Vec::new();
    let copied = (|| {
        for (from, to) in places.iter().filter(|(from, to)| from != to) {
            made.push(to.clone());
            std::fs::copy(from, to)
                .with_context(|| format!("Could not copy {}", from.display()))?;
        }
        // Once every copy is there to link to.
        for (from, to) in places.iter().filter(|(from, to)| from != to) {
            relink(from, to, &places, &mut collected.lacking)?;
        }
        Ok(())
    })();
    if let Err(error) = copied {
        for path in made {
            let _ = std::fs::remove_file(path);
        }
        return Err(error);
    }
    for (from, to) in places.iter().filter(|(from, to)| from == to) {
        if relink(from, to, &places, &mut collected.lacking)? {
            collected.relinked.push(to.clone());
        }
    }
    Ok(collected)
}

/// A name in `folder` for a copy of `from` that no file has or will have.
fn free_name(folder: &Path, from: &Path, places: &BTreeMap<PathBuf, PathBuf>) -> PathBuf {
    let stem = from.file_stem().unwrap_or_default().to_string_lossy();
    (1..)
        .map(|number| match number {
            1 => folder.join(format!("{stem}.{}", project::EXTENSION)),
            number => folder.join(format!("{stem} {number}.{}", project::EXTENSION)),
        })
        .find(|path| !path.exists() && !places.values().any(|taken| taken == path))
        .unwrap_or_else(|| folder.join(from.file_name().unwrap_or_default()))
}

/// Save the dataset at `from` as `to`, with its links to datasets that move
/// following them. Returns whether there was a need to.
fn relink(
    from: &Path,
    to: &Path,
    places: &BTreeMap<PathBuf, PathBuf>,
    lacking: &mut BTreeSet<String>,
) -> Result<bool> {
    let (mut document, revision, _workspace) = project::open(from)?;
    let workspace = document.workspace.clone();
    // A copy's links are named from another folder.
    let mut changed = false;
    for dataset in document.links_mut().flat_map(|link| link.datasets_mut()) {
        changed |= from != to;
        match linked::resolve(&workspace, dataset) {
            Ok(path) => match places.get(&path) {
                Some(place) if *place != path => {
                    // The save names it from the dataset's folder.
                    *dataset = place.to_string_lossy().into_owned();
                    changed = true;
                }
                Some(_) => {}
                None => {
                    lacking.insert(path.display().to_string());
                }
            },
            Err(_) => {
                lacking.insert(dataset.clone());
            }
        }
    }
    if changed {
        project::save(to, &document, &revision)
            .with_context(|| format!("Could not save {}", to.display()))?;
    }
    Ok(changed)
}

fn read(text: &str) -> Result<ProjectFile> {
    #[derive(Deserialize)]
    struct Header {
        format: Option<String>,
        version: Option<u32>,
    }
    let header: Header = serde_json::from_str(text).context("This file is not valid JSON")?;
    ensure!(
        header.format.as_deref() == Some(FORMAT),
        "This file is not an SWBench project"
    );
    let version = header.version.context("The project has no version")?;
    ensure!(
        version <= VERSION,
        "This project was made by a newer version of SWBench (project format {version}); this \
         version reads format {VERSION}"
    );
    let file: ProjectFile =
        serde_json::from_str(text).context("The project file is damaged or incomplete")?;
    ensure!(
        file.applied <= file.steps.len(),
        "The project file says more steps are applied than it has"
    );
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dataset_file(path: &Path) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
        path.to_owned()
    }

    fn names(project: &Project) -> Vec<&str> {
        project
            .datasets()
            .iter()
            .map(|dataset| dataset.name.as_str())
            .collect()
    }

    #[test]
    fn steps_are_written_as_made_and_read_back_with_those_undone() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("work/trial");
        let mut project = Project::create(&folder).unwrap();
        assert_eq!(project.name(), "trial");
        let inside = dataset_file(&folder.join("data/visits.swb"));
        let beside = dataset_file(&temp.path().join("work/odk/visits.swb"));
        for path in [&inside, &beside] {
            let step = project.adding(path).unwrap();
            project.push(step).unwrap();
        }
        assert_eq!(names(&project), ["visits", "visits 2"]);
        assert_eq!(project.datasets()[1].file, "../odk/visits.swb");
        project
            .push(ProjectStep::RenameDataset {
                name: "visits 2".into(),
                to: "Survey".into(),
            })
            .unwrap();
        project
            .push(ProjectStep::Name {
                name: "Stove trial".into(),
            })
            .unwrap();
        project.undo().unwrap();
        assert_eq!(project.name(), "trial");
        assert_eq!(project.dataset_of(&beside).unwrap().name, "Survey");

        let text = std::fs::read_to_string(folder.join(FILE)).unwrap();
        assert!(text.contains("\"step\": \"add_dataset\""), "{text}");
        // The folder can move, with what is near it.
        let moved = temp.path().join("moved");
        std::fs::rename(temp.path().join("work"), &moved).unwrap();
        let mut project = Project::open(&moved.join("trial")).unwrap();
        assert_eq!(names(&project), ["visits", "Survey"]);
        assert!(project
            .datasets()
            .iter()
            .all(|dataset| project.path(dataset).is_file()));
        project.redo().unwrap();
        assert_eq!(project.name(), "Stove trial");
        assert!(!project.can_redo());
        // By its file too. A new step takes the place of those undone.
        let mut project = Project::open(&moved.join("trial").join(FILE)).unwrap();
        project.undo().unwrap();
        project.undo().unwrap();
        project
            .push(ProjectStep::RemoveDataset {
                name: "visits 2".into(),
            })
            .unwrap();
        assert_eq!(
            (names(&project), project.can_redo()),
            (vec!["visits"], false)
        );
    }

    #[test]
    fn a_step_that_cannot_apply_changes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let mut project = Project::create(temp.path()).unwrap();
        let path = dataset_file(&temp.path().join("a.swb"));
        let step = project.adding(&path).unwrap();
        project.push(step).unwrap();
        let before = std::fs::read_to_string(temp.path().join(FILE)).unwrap();
        let again = project.adding(&path).unwrap();
        assert!(project.push(again).is_err());
        for step in [
            ProjectStep::RemoveDataset { name: "b".into() },
            ProjectStep::RenameDataset {
                name: "a".into(),
                to: " ".into(),
            },
            ProjectStep::Name { name: "".into() },
        ] {
            assert!(project.push(step).is_err());
        }
        assert_eq!(project.steps().0.len(), 1);
        assert_eq!(
            std::fs::read_to_string(temp.path().join(FILE)).unwrap(),
            before
        );
        assert!(project.adding(&temp.path().join("gone.swb")).is_err());
        assert!(Project::create(temp.path()).is_err());
    }

    #[test]
    fn someone_elses_changes_are_not_overwritten() {
        let temp = tempfile::tempdir().unwrap();
        let mut mine = Project::create(temp.path()).unwrap();
        let mut theirs = Project::open(temp.path()).unwrap();
        let name = |name: &str| ProjectStep::Name { name: name.into() };
        theirs.push(name("Theirs")).unwrap();
        let error = mine.push(name("Mine")).unwrap_err().to_string();
        assert!(error.contains("was changed"), "{error}");
        assert_eq!(Project::open(temp.path()).unwrap().name(), "Theirs");
    }

    #[test]
    fn other_files_are_refused() {
        let why = |text: &str| format!("{:#}", read(text).err().unwrap());
        assert!(why("no").contains("valid JSON"));
        assert!(why("{}").contains("not an SWBench project"));
        assert!(why(r#"{"format":"wbench-project","version":99}"#).contains("newer"));
        let damaged = r#"{"format":"wbench-project","version":1,"applied":2,"steps":[]}"#;
        assert!(why(damaged).contains("more steps"));
    }

    fn link(from: &str, to: &str) -> ProjectLink {
        ProjectLink {
            from: from.into(),
            to: to.into(),
            view: None,
            pairs: vec![LinkPair {
                column: "day".into(),
                other: "since".into(),
                rule: LinkRule::AtOrBefore,
                within: Some(5.0),
            }],
            condition: None,
            several: Several::Last { by: "since".into() },
            once: false,
        }
    }

    #[test]
    fn links_follow_their_datasets() {
        let temp = tempfile::tempdir().unwrap();
        let mut project = Project::create(temp.path()).unwrap();
        for name in ["a", "b"] {
            let path = dataset_file(&temp.path().join(format!("{name}.swb")));
            let step = project.adding(&path).unwrap();
            project.push(step).unwrap();
        }
        let set = |name: &str, was: Option<&str>, link: ProjectLink| ProjectStep::SetLink {
            name: name.into(),
            was: was.map(str::to_owned),
            link,
        };
        assert!(project.push(set("x", None, link("a", "gone"))).is_err());
        let mut blank = link("a", "b");
        blank.pairs.clear();
        assert!(project.push(set("x", None, blank)).is_err());
        project.push(set("stoves", None, link("a", "b"))).unwrap();
        assert!(project.push(set("stoves", None, link("b", "a"))).is_err());
        project
            .push(set("fuels", Some("stoves"), link("a", "b")))
            .unwrap();
        project
            .push(ProjectStep::RenameDataset {
                name: "b".into(),
                to: "Survey".into(),
            })
            .unwrap();
        let mut project = Project::open(temp.path()).unwrap();
        assert_eq!(project.links(), [("fuels".into(), link("a", "Survey"))]);
        assert_eq!(project.links()[0].1.rule(), "since is at or before day");
        let back = project.links()[0].1.reversed();
        assert_eq!((back.from.as_str(), back.to.as_str()), ("Survey", "a"));
        assert_eq!(back.rule(), "day is at or after since");
        assert_eq!(back.several, Several::Stop);

        project
            .push(ProjectStep::RemoveDataset { name: "a".into() })
            .unwrap();
        assert!(project.links().is_empty());
        project.undo().unwrap();
        assert_eq!(project.links().len(), 1);
    }
}
