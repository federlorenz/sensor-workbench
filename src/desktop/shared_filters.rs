//! Filters shared between a project's linked datasets: while its links are
//! on, a filter on one dataset also filters the others, by the main links.
//!
//! Which rows each open dataset keeps is worked out in the background, from
//! the datasets as last saved, and given to all its views at once.
use super::link_rule::Task;
use super::project_map::{pairs_of, Main, Pair, ProjectMap};
use super::*;
use crate::{
    linked::{
        pairs::PlacedLink,
        shared::{self, Hop, Kept, Restriction, Shared},
    },
    projects::{Project, ProjectStep},
    table_view::OwnedFilter,
};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(2);

/// What the rows of a dataset are worked out from.
#[derive(Clone, Debug, PartialEq)]
struct Plan {
    file: PathBuf,
    by: Vec<Restriction>,
    keep_unmatched: bool,
}

struct Look {
    task: Task<Plan, Shared>,
    /// Whether the files have changed since.
    stale: bool,
}

/// Why filters don't reach a dataset yet.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Hindrance {
    /// Its links are still being looked at.
    Looking,
    /// The links between two datasets match different rows: which is the main
    /// one is to be chosen.
    MainLink([String; 2]),
    /// The links between two datasets have no matches, or can't be worked
    /// out.
    NoMatches([String; 2]),
    /// There are several ways as short, each through other datasets.
    Ways {
        between: [String; 2],
        ways: Vec<Vec<String>>,
    },
}

/// How a dataset stands with the shared filters.
#[derive(Clone, Debug)]
pub(super) enum Standing {
    Working,
    Hindered(Hindrance),
    Failed(String),
    Done(Shared),
}

#[derive(Default)]
pub(super) struct SharedFilters {
    looks: BTreeMap<String, Look>,
    standing: BTreeMap<String, Standing>,
    /// The filtered datasets that each open one has no way to.
    apart: BTreeMap<String, Vec<String>>,
    /// The rows last given to each, which stay until others are known.
    given: BTreeMap<String, Kept>,
    looked: Option<Instant>,
    pub(super) form: table_controls::SharedForm,
}

/// The shortest ways from one dataset to another along the links, each as
/// the datasets it goes through and ends with.
fn ways(pairs: &[Pair<'_>], from: &str, to: &str) -> Vec<Vec<String>> {
    /// More than anyone would choose from.
    const MOST: usize = 10;
    let mut ways = vec![vec![from.to_owned()]];
    let mut seen = BTreeSet::from([from.to_owned()]);
    while !ways.is_empty() {
        let mut longer = Vec::new();
        for way in &ways {
            let last = way.last().expect("a way starts somewhere");
            for pair in pairs {
                let [a, b] = &pair.between;
                let next = match last {
                    last if last == a => b,
                    last if last == b => a,
                    _ => continue,
                };
                if !seen.contains(next) && longer.len() < 1_000 {
                    let mut way = way.clone();
                    way.push(next.clone());
                    longer.push(way);
                }
            }
        }
        let mut there: Vec<_> = longer
            .iter()
            .filter(|way| way.last().is_some_and(|last| last == to))
            .map(|way| way[1..].to_vec())
            .collect();
        if !there.is_empty() {
            there.truncate(MOST);
            return there;
        }
        seen.extend(longer.iter().filter_map(|way| way.last().cloned()));
        ways = longer;
    }
    Vec::new()
}

/// The links that filters pass from one dataset to another; none if there is
/// no way.
fn hops(
    project: &Project,
    map: &ProjectMap,
    pairs: &[Pair<'_>],
    from: &str,
    to: &str,
) -> Result<Option<Vec<Hop>>, Hindrance> {
    let mut ways = ways(pairs, from, to);
    if ways.len() > 1 {
        let through = |way: &Vec<String>| way[..way.len() - 1].to_vec();
        let chosen = project.way(from, to);
        match ways.iter().position(|way| Some(through(way)) == chosen) {
            Some(at) => ways = vec![ways.swap_remove(at)],
            None => {
                return Err(Hindrance::Ways {
                    between: [from.to_owned(), to.to_owned()],
                    ways: ways.iter().map(through).collect(),
                })
            }
        }
    }
    let Some(way) = ways.pop() else {
        return Ok(None);
    };
    let mut at = from.to_owned();
    let mut hops = Vec::new();
    for next in way {
        let between = [at.clone(), next.clone()];
        let pair = pairs
            .iter()
            .find(|pair| project_map::same_two(&pair.between, &between))
            .expect("a way follows the links");
        let main = map.main(project, pair);
        let name = match (&main, main.name()) {
            (_, Some(name)) => name,
            (Main::Ask, _) => return Err(Hindrance::MainLink(between)),
            (Main::Nothing, _) => return Err(Hindrance::NoMatches(between)),
            _ => return Err(Hindrance::Looking),
        };
        let mut links = project.links().iter();
        let link = links.find(|(link, _)| link == name);
        let (_, link) = link.ok_or(Hindrance::Looking)?;
        let file = |name: &str| project.path_of(name).ok_or(Hindrance::Looking);
        hops.push(Hop {
            forward: link.from == at,
            link: PlacedLink {
                from: file(&link.from)?,
                to: file(&link.to)?,
                rule: link.clone(),
            },
        });
        at = next;
    }
    Ok(Some(hops))
}

impl SharedFilters {
    /// Work out the rows of each of `targets`, the project's datasets that
    /// are open, the one shown first. Returns those known, by name.
    fn follow(
        &mut self,
        ctx: &egui::Context,
        project: &Project,
        map: &ProjectMap,
        targets: &[String],
    ) -> BTreeMap<String, Kept> {
        let pairs = pairs_of(project);
        let mut filters = BTreeMap::<&str, Vec<OwnedFilter>>::new();
        for (dataset, filter) in project.shared_filters() {
            filters.entry(dataset).or_default().push(filter.clone());
        }
        let look_again = self.looked.is_none_or(|looked| looked.elapsed() >= EVERY);
        if look_again {
            self.looked = Some(Instant::now());
        }
        let known = |name: &String| targets.contains(name);
        self.looks.retain(|name, _| known(name));
        self.standing.retain(|name, _| known(name));
        self.apart.retain(|name, _| known(name));
        let mut kept = BTreeMap::new();
        let mut busy = false;
        for look in self.looks.values_mut() {
            match look.task.poll() {
                None => busy = true,
                Some(Ok(shared)) if look_again => look.stale = !shared.is_current(),
                Some(Err(_)) if look_again => look.stale = true,
                Some(_) => {}
            }
        }
        for name in targets {
            let Some(file) = project.path_of(name) else {
                continue;
            };
            let mut by = Vec::new();
            let mut apart = Vec::new();
            let mut hindered = None;
            for (dataset, filters) in &filters {
                let way = if dataset == name {
                    Ok(Some(Vec::new()))
                } else {
                    hops(project, map, &pairs, dataset, name)
                };
                match (way, project.path_of(dataset)) {
                    (Ok(Some(way)), Some(file)) => by.push(Restriction {
                        file,
                        filters: filters.clone(),
                        way,
                    }),
                    (Ok(_), _) => apart.push((*dataset).to_owned()),
                    (Err(hindrance), _) => hindered = hindered.or(Some(hindrance)),
                }
            }
            self.apart.insert(name.clone(), apart);
            if let Some(hindrance) = hindered {
                if hindrance == Hindrance::Looking {
                    kept.extend(
                        self.given
                            .get(name)
                            .map(|rows| (name.clone(), rows.clone())),
                    );
                }
                self.looks.remove(name);
                self.standing
                    .insert(name.clone(), Standing::Hindered(hindrance));
                continue;
            }
            if by.is_empty() {
                self.looks.remove(name);
                self.standing.remove(name);
                continue;
            }
            let plan = Plan {
                file,
                by,
                keep_unmatched: project.keeps_unmatched(),
            };
            let look = self.looks.get(name);
            let same = look.is_some_and(|look| look.task.made_for == plan);
            if !same || look.is_some_and(|look| look.stale) {
                if !busy {
                    busy = true;
                    let made = plan.clone();
                    let task = Task::start(plan.clone(), move || {
                        shared::shared(&made.file, &made.by, made.keep_unmatched)
                    });
                    self.looks.insert(name.clone(), Look { task, stale: false });
                }
                if !same {
                    self.standing.insert(name.clone(), Standing::Working);
                }
            }
            // Another dataset's rows may be being worked out first.
            let look = self
                .looks
                .get(name)
                .filter(|look| look.task.made_for == plan);
            let standing = match look.and_then(|look| look.task.result()) {
                None => match self.standing.remove(name) {
                    Some(Standing::Done(shared)) => Standing::Done(shared),
                    _ => Standing::Working,
                },
                Some(Ok(shared)) => Standing::Done(shared.clone()),
                Some(Err(error)) => Standing::Failed(error.clone()),
            };
            // Views are not prepared twice for one change.
            let rows = match &standing {
                Standing::Done(shared) => Some(shared.kept.clone()),
                Standing::Working => self.given.get(name).cloned(),
                _ => None,
            };
            kept.extend(rows.map(|rows| (name.clone(), rows)));
            self.standing.insert(name.clone(), standing);
        }
        let wait = if busy {
            Duration::from_millis(50)
        } else {
            EVERY
        };
        ctx.request_repaint_after(wait);
        self.given.clone_from(&kept);
        kept
    }

    pub(super) fn standing(&self, dataset: &str) -> Option<&Standing> {
        self.standing.get(dataset)
    }

    /// The rows a dataset keeps, if shared filters leave some out.
    pub(super) fn shown(&self, dataset: &str) -> Option<usize> {
        match self.standing.get(dataset)? {
            Standing::Done(shared) => Some(shared.shown),
            _ => None,
        }
    }
}

/// The list of shared filters, each with a button to remove it. Returns the
/// step chosen.
pub(super) fn list(ui: &mut egui::Ui, project: &Project) -> Option<ProjectStep> {
    let mut step = None;
    for (index, (dataset, filter)) in project.shared_filters().iter().enumerate() {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{dataset}: {}", filter.label()));
            if ui
                .push_id(index, |ui| ui.small_button("×"))
                .inner
                .on_hover_text("Remove this filter")
                .clicked()
            {
                step = Some(ProjectStep::RemoveSharedFilter { index });
            }
        });
    }
    step
}

fn keep_unmatched(ui: &mut egui::Ui, project: &Project) -> Option<ProjectStep> {
    let mut keep = project.keeps_unmatched();
    ui.checkbox(&mut keep, "Keep rows without a match")
        .on_hover_text(
            "Rows that match nothing in the dataset filtered, so that it isn't known whether \
             the filter is for them",
        )
        .changed()
        .then_some(ProjectStep::KeepUnmatched { keep })
}

/// The shared filters on the project's screen.
pub(super) fn section(
    ui: &mut egui::Ui,
    project: &Project,
    shared: &SharedFilters,
) -> Option<ProjectStep> {
    if project.shared_filters().is_empty() {
        return None;
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.strong("Shared filters");
        if !project.links_on() {
            ui.weak("Paused, as links are off.");
        }
    });
    let mut step = list(ui, project);
    ui.horizontal(|ui| {
        if project.shared_filters().len() > 1 && ui.button("Remove all").clicked() {
            step = Some(ProjectStep::ClearSharedFilters);
        }
        step = keep_unmatched(ui, project).or(step.take());
    });
    if project.links_on() {
        for (name, standing) in &shared.standing {
            let looking = matches!(standing, Standing::Hindered(Hindrance::Looking));
            if looking || !matches!(standing, Standing::Hindered(_) | Standing::Failed(_)) {
                continue;
            }
            ui.horizontal_wrapped(|ui| {
                ui.strong(name);
                let chosen = ui.push_id(name, |ui| not_applied(ui, standing)).inner;
                step = chosen.or(step.take());
            });
        }
    }
    step
}

/// Says why shared filters don't reach a dataset, with the ways to choose
/// from.
fn not_applied(ui: &mut egui::Ui, standing: &Standing) -> Option<ProjectStep> {
    let (between, ways) = match standing {
        Standing::Failed(error) => {
            let color = ui.visuals().error_fg_color;
            let text = format!("Not applied, so all rows are shown: {error}");
            ui.colored_label(color, text);
            return None;
        }
        Standing::Hindered(Hindrance::MainLink([a, b])) => {
            let text = format!(
                "Not applied: the links between {a} and {b} match different rows. Choose which \
                 is the main one."
            );
            ui.colored_label(ui.visuals().warn_fg_color, text);
            return None;
        }
        Standing::Hindered(Hindrance::NoMatches([a, b])) => {
            let text = format!("Not applied: the links between {a} and {b} give no matches.");
            ui.colored_label(ui.visuals().warn_fg_color, text);
            return None;
        }
        Standing::Hindered(Hindrance::Ways { between, ways }) => (between, ways),
        _ => return None,
    };
    let [a, b] = between;
    let text = format!("Not applied: there are several ways from {a} to {b}. Go through");
    ui.colored_label(ui.visuals().warn_fg_color, text);
    let mut step = None;
    for through in ways {
        if ui.small_button(through.join(", ")).clicked() {
            step = Some(ProjectStep::SetWay {
                between: between.clone(),
                through: through.clone(),
            });
        }
    }
    step
}

impl Desktop {
    /// Give the views of each open dataset the rows that shared filters keep.
    pub(super) fn follow_shared_filters(&mut self, ctx: &egui::Context) {
        let names: Vec<Option<String>> = std::iter::once(&self.open)
            .chain(&self.others)
            .map(|dataset| self.project_name_of(dataset))
            .collect();
        let mut kept = BTreeMap::new();
        let projects = &mut self.projects;
        let on = |project: &&mut Project| project.links_on();
        if let Some(project) = projects.project.as_mut().filter(on) {
            projects.links.map.follow(ctx, project);
            let targets: Vec<_> = names.iter().flatten().cloned().collect();
            kept = projects
                .shared
                .follow(ctx, project, &projects.links.map, &targets);
        }
        let mut names = names.into_iter();
        let mut rows = || {
            let name = names.next().flatten()?;
            kept.remove(&name)
        };
        let shown = rows().unwrap_or_default();
        let others: Vec<_> = self.others.iter().map(|_| rows()).collect();
        for (dataset, kept) in self.others.iter_mut().zip(others) {
            if let Some(document) = &mut dataset.document {
                if document.keep_rows(&kept.unwrap_or_default()) {
                    dataset.table_state = None;
                    dataset.prepared_table = None;
                    dataset.figures.forget_prepared();
                }
            }
        }
        let document = self.open.document.as_mut();
        if document.is_some_and(|document| document.keep_rows(&shown)) {
            self.open.figures.forget_prepared();
            self.table_session = self.table_session.wrapping_add(1);
            ctx.request_repaint();
        }
    }

    /// Make a step of the project, saying so if it can't be.
    pub(super) fn make_project_step(&mut self, step: ProjectStep) {
        let Some(project) = &mut self.projects.project else {
            return;
        };
        match project.push(step) {
            Ok(()) => {
                self.status = "Project saved.".into();
                self.error = false;
            }
            Err(error) => self.show_error(error),
        }
    }

    /// The switch in the row of datasets.
    pub(super) fn links_switch(&self, ui: &mut egui::Ui) -> Option<ProjectStep> {
        let project = self.projects.project.as_ref()?;
        if project.links().is_empty() && !project.links_on() {
            return None;
        }
        let mut on = project.links_on();
        let label = if on { "Links on" } else { "Links off" };
        ui.toggle_value(&mut on, label)
            .on_hover_text(
                "While links are on, a filter on one of the project's datasets also filters \
                 those linked to it",
            )
            .changed()
            .then_some(ProjectStep::SetLinksOn { on })
    }

    /// Says over a view which shared filters its rows went through, and how
    /// many are left.
    pub(super) fn shared_filters_note(&mut self, ui: &mut egui::Ui) {
        let Some(name) = self.project_name_of(&self.open) else {
            return;
        };
        let Some(project) = &self.projects.project else {
            return;
        };
        if !project.links_on() || project.shared_filters().is_empty() {
            return;
        }
        let shared = &self.projects.shared;
        let mut step = None;
        let mut show_project = false;
        ui.horizontal_wrapped(|ui| {
            ui.strong("Shared filters");
            for (index, (dataset, filter)) in project.shared_filters().iter().enumerate() {
                ui.label(format!("{dataset}: {}", filter.label()));
                if ui
                    .push_id(index, |ui| ui.small_button("×"))
                    .inner
                    .on_hover_text("Remove this filter from all datasets")
                    .clicked()
                {
                    step = Some(ProjectStep::RemoveSharedFilter { index });
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            let warn = ui.visuals().warn_fg_color;
            match shared.standing(&name) {
                None => {
                    ui.weak(format!("They are of datasets not linked to {name}."));
                }
                Some(Standing::Working | Standing::Hindered(Hindrance::Looking)) => {
                    ui.spinner();
                    ui.weak("Working out which rows they keep…");
                }
                Some(
                    standing @ (Standing::Failed(_)
                    | Standing::Hindered(
                        Hindrance::MainLink(_) | Hindrance::NoMatches(_),
                    )),
                ) => {
                    not_applied(ui, standing);
                    show_project = matches!(standing, Standing::Hindered(_))
                        && ui.small_button("Show links").clicked();
                }
                Some(standing @ Standing::Hindered(Hindrance::Ways { .. })) => {
                    step = not_applied(ui, standing).or(step.take());
                }
                Some(Standing::Done(shared)) => {
                    let mut text = format!("{} of {} rows kept", shared.shown, shared.rows);
                    match shared.without_match {
                        0 => {}
                        1 => text += "; 1 has no match",
                        rows => text += &format!("; {rows} have no match"),
                    }
                    ui.label(text);
                    if shared.without_match > 0 || project.keeps_unmatched() {
                        step = keep_unmatched(ui, project).or(step.take());
                    }
                    let revision = self.open.revision.as_ref();
                    let rows = revision.map(|revision| imported_row_count(revision));
                    if rows.is_some_and(|rows| rows != shared.rows) {
                        ui.colored_label(
                            warn,
                            "Save the dataset: they are worked out from it as last saved.",
                        );
                    }
                }
            }
            if let Some(apart) = shared.apart.get(&name).filter(|apart| !apart.is_empty()) {
                if shared.standing(&name).is_some() {
                    ui.weak(format!("Not linked to {}.", apart.join(", ")));
                }
            }
        });
        ui.separator();
        if show_project {
            self.projects.shown = true;
        }
        if let Some(step) = step {
            self.make_project_step(step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::project_map::tests::{project, set, table};
    use super::*;
    use crate::dataset::{Condition, Value};

    fn filter(dataset: &str, field: &str, value: &str) -> ProjectStep {
        ProjectStep::AddSharedFilter {
            dataset: dataset.into(),
            filter: OwnedFilter {
                field: field.into(),
                condition: Condition::Eq(Value::Text(value.into())),
            },
        }
    }

    /// Until all is known. Returns the rows kept of those that keep some.
    fn wait(
        shared: &mut SharedFilters,
        map: &mut ProjectMap,
        project: &mut Project,
    ) -> BTreeMap<String, Kept> {
        let ctx = egui::Context::default();
        let targets: Vec<_> = project
            .datasets()
            .iter()
            .map(|dataset| dataset.name.clone())
            .collect();
        let start = Instant::now();
        loop {
            map.follow(&ctx, project);
            let kept = shared.follow(&ctx, project, map, &targets);
            let working = shared.standing.values().any(|standing| {
                matches!(
                    standing,
                    Standing::Working | Standing::Hindered(Hindrance::Looking)
                )
            });
            let looking = shared
                .looks
                .values()
                .any(|look| look.stale || look.task.result().is_none());
            if !working && !looking {
                return kept;
            }
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_filter_goes_to_all_linked_datasets() {
        let temp = tempfile::tempdir().unwrap();
        let mut project = project(temp.path());
        let (mut shared, mut map) = (SharedFilters::default(), ProjectMap::default());
        // Monitors and visits match by visit, which says the most: H1 1 and
        // H2 1. Nothing links the homes.
        project.push(filter("Monitors", "h", "H1")).unwrap();
        let kept = wait(&mut shared, &mut map, &mut project);
        assert_eq!(
            kept.keys().collect::<Vec<_>>(),
            ["Monitors", "Visits"],
            "{:?}",
            shared.standing
        );
        assert_eq!(
            (shared.shown("Monitors"), shared.shown("Visits")),
            (Some(2), Some(1))
        );
        assert_eq!(shared.apart["Homes"], ["Monitors"]);
        assert!(shared.standing("Homes").is_none());
        // Who is meant by the visits' links to the staff is not known.
        let staff = ["Visits".to_owned(), "Staff".to_owned()];
        let Some(Standing::Hindered(hindrance)) = shared.standing("Staff") else {
            panic!("{:?}", shared.standing("Staff"));
        };
        assert_eq!(*hindrance, Hindrance::MainLink(staff.clone()));
        project
            .push(ProjectStep::SetMainLink {
                between: staff,
                link: Some("seen".into()),
            })
            .unwrap();
        wait(&mut shared, &mut map, &mut project);
        assert_eq!(shared.shown("Staff"), Some(1));

        // The homes link to both monitors and visits, so there are two ways
        // to the staff's homes but one to each of these: the shortest.
        for (name, from) in [("home", "Monitors"), ("of visit", "Visits")] {
            project
                .push(set(name, from, "Homes", &[("h", "h")]))
                .unwrap();
        }
        let kept = wait(&mut shared, &mut map, &mut project);
        assert_eq!(kept.len(), 4);
        assert_eq!(shared.shown("Homes"), Some(1));

        // Without the link between monitors and visits, a filter on the
        // staff goes through the visits and the homes.
        project.push(ProjectStep::ClearSharedFilters).unwrap();
        for name in ["household", "visit"] {
            project
                .push(ProjectStep::RemoveLink { name: name.into() })
                .unwrap();
        }
        project.push(filter("Staff", "who", "B")).unwrap();
        wait(&mut shared, &mut map, &mut project);
        // B saw H1 alone, whose two readings stay.
        assert_eq!(shared.shown("Monitors"), Some(2));

        // Another link as short makes two ways, for the user to choose.
        project
            .push(set("other", "Monitors", "Staff", &[("h", "who")]))
            .unwrap();
        project
            .push(ProjectStep::ClearSharedFilters)
            .and_then(|()| project.push(filter("Homes", "h", "H2")))
            .unwrap();
        let pairs = pairs_of(&project);
        let two = ways(&pairs, "Homes", "Staff");
        assert_eq!(two, [["Monitors", "Staff"], ["Visits", "Staff"]]);
        wait(&mut shared, &mut map, &mut project);
        let between = ["Homes".to_owned(), "Staff".to_owned()];
        let Some(Standing::Hindered(hindrance)) = shared.standing("Staff") else {
            panic!("{:?}", shared.standing("Staff"));
        };
        assert_eq!(
            *hindrance,
            Hindrance::Ways {
                between: between.clone(),
                ways: vec![vec!["Monitors".into()], vec!["Visits".into()]],
            }
        );
        project
            .push(ProjectStep::SetWay {
                between: between.clone(),
                through: vec!["Visits".into()],
            })
            .unwrap();
        wait(&mut shared, &mut map, &mut project);
        // A saw H2.
        assert_eq!(shared.shown("Staff"), Some(1));

        // Renaming changes neither the filters nor the ways.
        project
            .push(ProjectStep::RenameDataset {
                name: "Visits".into(),
                to: "Calls".into(),
            })
            .unwrap();
        assert_eq!(project.way("Staff", "Homes"), Some(vec!["Calls".into()]));
        wait(&mut shared, &mut map, &mut project);
        assert_eq!(shared.shown("Staff"), Some(1));

        // New data is followed.
        table(&temp.path().join("Homes.swb"), "h,size\nH1,4\n");
        shared.looked = None;
        map.look_again();
        wait(&mut shared, &mut map, &mut project);
        assert_eq!(shared.shown("Monitors"), Some(0));

        // All of it is steps: undone, and read again from the file.
        project.push(ProjectStep::SetLinksOn { on: true }).unwrap();
        let read = Project::open(project.folder()).unwrap();
        assert!(read.links_on() && read.shared_filters().len() == 1);
        project.undo().unwrap();
        assert!(!project.links_on());
        project
            .push(ProjectStep::RemoveDataset {
                name: "Homes".into(),
            })
            .unwrap();
        assert!(project.shared_filters().is_empty());
        assert_eq!(project.way("Staff", "Homes"), None);
    }

    #[test]
    fn filters_are_told_in_words() {
        let label = |condition: Condition| {
            OwnedFilter {
                field: "fuel".into(),
                condition,
            }
            .label()
        };
        let texts = |all: &[&str]| all.iter().map(|text| Value::Text((*text).into())).collect();
        assert_eq!(
            label(Condition::SelectedCategories(texts(&["LPG", "wood"]))),
            "fuel is LPG or wood"
        );
        assert_eq!(
            label(Condition::SelectedCategories(texts(&["a", "b", "c", "d"]))),
            "fuel is a or b or 2 more"
        );
        assert_eq!(
            label(Condition::Range {
                min: Some(Value::Number(10.0)),
                max: None,
                include_missing: true,
                time_only: false,
            }),
            "fuel from 10, or missing"
        );
        assert_eq!(
            label(Condition::Negated(Box::new(Condition::Regex("^w".into())))),
            "not (fuel matches ^w)"
        );
    }
}
