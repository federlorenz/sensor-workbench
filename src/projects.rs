//! A project: datasets kept and worked on together, in a folder with a
//! readable `project.json`. Unlike [`crate::project`], which reads and
//! writes one dataset's file, this holds no data, only where each dataset
//! is and what it is called.
//!
//! Everything about a project is a step, as in a view: undone and redone,
//! and kept in the file. A step is written as it is made, so there is
//! nothing to save.
use crate::{linked, project};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

/// The file that makes a folder a project.
pub const FILE: &str = "project.json";
/// Identifies it among other JSON files.
pub const FORMAT: &str = "wbench-project";
/// The newest format this build reads and the one it writes.
pub const VERSION: u32 = 1;

/// One change to a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectStep {
    /// Call the project `name`; at first it has its folder's.
    Name { name: String },
    /// Add the dataset file `file`: from the project's folder, with `/`
    /// between folders, or absolute if they share none.
    AddDataset { name: String, file: String },
    /// Leave a dataset out; its file stays.
    RemoveDataset { name: String },
    /// Call a dataset `to`.
    RenameDataset { name: String, to: String },
    /// A dataset's file is now `file`.
    MoveDataset { name: String, file: String },
}

impl ProjectStep {
    pub fn label(&self) -> String {
        match self {
            Self::Name { name } => format!("Name the project {name}"),
            Self::AddDataset { name, .. } => format!("Add {name}"),
            Self::RemoveDataset { name } => format!("Remove {name}"),
            Self::RenameDataset { name, to } => format!("Rename {name} to {to}"),
            Self::MoveDataset { name, file } => format!("Find {name} at {file}"),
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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contents {
    pub name: Option<String>,
    pub datasets: Vec<ProjectDataset>,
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
                self.datasets.remove(at);
            }
            ProjectStep::RenameDataset { name, to } => {
                let at = self.position(name)?;
                self.check_name(to)?;
                self.datasets[at].name.clone_from(to);
            }
            ProjectStep::MoveDataset { name, file } => {
                let at = self.position(name)?;
                self.check_file(file)?;
                self.datasets[at].file.clone_from(file);
            }
        }
        Ok(())
    }

    fn position(&self, name: &str) -> Result<usize> {
        self.datasets
            .iter()
            .position(|dataset| dataset.name == name)
            .with_context(|| format!("The project has no dataset {name:?}"))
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
}

/// An open project.
#[derive(Debug)]
pub struct Project {
    folder: PathBuf,
    steps: Vec<ProjectStep>,
    applied: usize,
    contents: Contents,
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
        steps.push(step);
        let applied = steps.len();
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

fn read(text: &str) -> Result<ProjectFile> {
    #[derive(Deserialize)]
    struct Header {
        format: Option<String>,
        version: Option<u32>,
    }
    let header: Header = serde_json::from_str(text).context("This file is not valid JSON")?;
    ensure!(
        header.format.as_deref() == Some(FORMAT),
        "This file is not a WBench project"
    );
    let version = header.version.context("The project has no version")?;
    ensure!(
        version <= VERSION,
        "This project was made by a newer version of WBench (project format {version}); this \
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
        assert!(why("{}").contains("not a WBench project"));
        assert!(why(r#"{"format":"wbench-project","version":99}"#).contains("newer"));
        let damaged = r#"{"format":"wbench-project","version":1,"applied":2,"steps":[]}"#;
        assert!(why(damaged).contains("more steps"));
    }
}
