//! The **Dataset** box over the inputs of both sidebars while a project's
//! links are on: a column of another dataset is chosen as the
//! view's own are, and a step of the view then brings it in by the main
//! links. Where rows match several, the user says what to make of them.
use super::link_rule::Task;
use super::project_map::{pairs_of, same_two, ProjectMap};
use super::shared_filters::{hops, show_hindrance, Hindrance};
use super::table_controls::{column_picker, heading};
use super::*;
use crate::{
    dataset::FieldKind,
    linked::{
        self, brought_kind,
        shared::Hop,
        through::{self, along},
        DatasetLink, LinkColumn, LinkSummary, Linkable, Several,
    },
    projects::{Project, ProjectStep},
    table_view::{ColumnEdit, ColumnKind, TableEdit, TableSettings},
};

/// The inputs that have a box of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Place {
    General,
    Grouping,
    Aggregate,
    Columns,
    Calculate,
    Window,
    Sort,
    Highlights,
}

impl Place {
    /// Whether a row can be repeated for each of its matches there. A row
    /// repeated only to sort or colour the table, or on a timeline, would
    /// change what it is about.
    fn repeats(self) -> bool {
        !matches!(self, Self::Window | Self::Sort | Self::Highlights)
    }
}

/// The view the inputs are of, and the project it can take columns from.
#[derive(Clone, Copy)]
pub(super) struct Here<'a> {
    pub(super) project: &'a Project,
    pub(super) map: &'a ProjectMap,
    /// The dataset's name in the project.
    pub(super) own: &'a str,
    pub(super) workspace: &'a Path,
    pub(super) settings: &'a TableSettings,
    /// The columns of the view's table.
    pub(super) available: &'a [String],
}

/// What the boxes hold, for the view shown.
#[derive(Default)]
pub(super) struct ColumnsFrom {
    view: Option<(u64, u64)>,
    forms: BTreeMap<Place, Form>,
    /// Whether a column is on its way into the view.
    arriving: bool,
}

#[derive(Default)]
struct Form {
    /// The other dataset chosen; empty for the view's own.
    dataset: String,
    columns: Option<Task<PathBuf, Linkable>>,
    /// A column chosen whose rows match several, waiting for what to make
    /// of them.
    asked: Option<Chosen>,
    /// The input that a column brought in is for, and its name in the view.
    ready: Option<(String, String)>,
}

/// A column chosen for an input.
#[derive(Clone, Debug, PartialEq)]
struct Chosen {
    input: String,
    column: String,
    kind: FieldKind,
    /// The types of columns the input takes.
    accepts: Vec<FieldKind>,
    /// Whether the row may be repeated for each match.
    repeats: bool,
}

/// What came of the box or of the inputs under it.
pub(super) enum Outcome {
    /// Bring the link's column into the view.
    Link(Box<DatasetLink>),
    Step(ProjectStep),
    ShowLinks,
}

/// What the inputs under a box take their columns from.
#[derive(Default)]
pub(super) struct Picks<'a> {
    form: Option<&'a mut Form>,
    repeats: bool,
    source: Option<Source<'a>>,
    chosen: Option<Chosen>,
    outcome: Option<Outcome>,
}

/// A column of the view, with its type.
type Named = (String, FieldKind);

/// Another dataset, with a way to it.
struct Source<'a> {
    here: Here<'a>,
    way: Vec<Hop>,
    /// Whether rows of the view can match several there.
    several: bool,
    /// Its columns, each with those the view already has of it.
    columns: Vec<(String, FieldKind, Vec<Named>)>,
}

/// What clicking a column of another dataset does to an input.
pub(super) enum Pick {
    Add(String),
    Remove(String),
}

impl ColumnsFrom {
    /// The box, and what is asked about a column chosen under it. Without
    /// `here`, as while links are off, inputs offer the view's columns only.
    pub(super) fn show<'a>(
        &'a mut self,
        ui: &mut egui::Ui,
        place: Place,
        here: Option<Here<'a>>,
    ) -> Picks<'a> {
        let Some(here) = here else {
            self.forms.clear();
            return Picks::default();
        };
        let form = self.forms.entry(place).or_default();
        let known = |name: &str| here.project.path_of(name).is_some();
        if !known(&form.dataset) {
            form.dataset.clear();
        }
        let own = here.own.to_owned();
        let before = form.dataset.clone();
        ui.horizontal(|ui| {
            ui.label("Dataset");
            let shown = if before.is_empty() { &own } else { &before };
            egui::ComboBox::from_id_salt(("columns_from", format!("{place:?}")))
                .selected_text(shown.as_str())
                .show_ui(ui, |ui| {
                    for dataset in here.project.datasets() {
                        let name = &dataset.name;
                        let value = if *name == own { "" } else { name };
                        ui.selectable_value(&mut form.dataset, value.to_owned(), name);
                    }
                });
        })
        .response
        .on_hover_text("Whose columns the inputs below offer");
        if form.dataset != before {
            form.columns = None;
            form.asked = None;
        }
        let mut picks = Picks {
            repeats: place.repeats(),
            ..Picks::default()
        };
        if !form.dataset.is_empty() {
            let (source, outcome) = source(ui, form, here);
            picks.source = source;
            picks.outcome = outcome;
        }
        if let (Some(source), Some(asked)) = (&picks.source, form.asked.clone()) {
            match ask(ui, here.own, &form.dataset, &asked) {
                None => {}
                Some(None) => form.asked = None,
                Some(Some((several, summary))) => {
                    form.asked = None;
                    picks.outcome = source.bring(ui, form, &asked, several, summary);
                }
            }
        }
        picks.form = Some(form);
        picks
    }

    /// Forget what was chosen for another view.
    pub(super) fn follow(&mut self, view: (u64, u64)) {
        if self.view != Some(view) {
            *self = Self {
                view: Some(view),
                ..Self::default()
            };
        }
    }

    pub(super) fn expect(&mut self) {
        self.arriving = true;
    }

    /// Whether a column was on its way; it is there now, or never will be.
    pub(super) fn arrived(&mut self) -> bool {
        std::mem::take(&mut self.arriving)
    }
}

/// The columns of the dataset chosen in the box and the way there, or what
/// is in between.
fn source<'a>(
    ui: &mut egui::Ui,
    form: &mut Form,
    here: Here<'a>,
) -> (Option<Source<'a>>, Option<Outcome>) {
    let pairs = pairs_of(here.project);
    let warn = ui.visuals().warn_fg_color;
    let way = match hops(here.project, here.map, &pairs, here.own, &form.dataset) {
        Ok(Some(way)) => way,
        Ok(None) => {
            let text = format!("No links lead from {} to {}.", here.own, form.dataset);
            ui.colored_label(warn, text);
            return (None, None);
        }
        Err(Hindrance::Looking) => {
            ui.weak("Looking at the links…");
            return (None, None);
        }
        Err(hindrance) => {
            let step = show_hindrance(ui, "No columns yet: ", &hindrance);
            let ask = !matches!(hindrance, Hindrance::Ways { .. });
            let links =
                (ask && ui.small_button("Show links").clicked()).then_some(Outcome::ShowLinks);
            return (None, step.map(Outcome::Step).or(links));
        }
    };
    // The rule, with no columns yet.
    let rule = match along(&way, Vec::new(), Several::Stop, |file| {
        linked::reference(here.workspace, file)
    }) {
        Ok(rule) => rule,
        Err(error) => {
            ui.colored_label(warn, format!("{error:#}"));
            return (None, None);
        }
    };
    let lacking: Vec<_> = rule
        .inputs()
        .into_iter()
        .filter(|input| !here.available.contains(input))
        .collect();
    if !lacking.is_empty() {
        let columns: Vec<_> = lacking.iter().map(|name| heading(name)).collect();
        let text = format!(
            "This table has no {} to match {} by. Keep it by grouping by it in Aggregate.",
            columns.join(", "),
            form.dataset
        );
        ui.colored_label(warn, text);
        return (None, None);
    }
    let Some(file) = here.project.path_of(&form.dataset) else {
        return (None, None);
    };
    if (form.columns.as_ref()).is_none_or(|columns| columns.made_for != file) {
        let read = file.clone();
        form.columns = Some(Task::start(file, move || linked::linkable(&read, None)));
    }
    let columns = form.columns.as_mut().expect("started above");
    let columns = match columns.show(ui, "Reading its columns…") {
        None => return (None, None),
        Some(Err(error)) => {
            ui.colored_label(ui.visuals().error_fg_color, error);
            return (None, None);
        }
        Some(Ok(linkable)) => &linkable.columns,
    };
    let columns = columns
        .iter()
        .map(|(name, kind)| (name.clone(), *kind, brought(here.settings, &rule, name)))
        .collect();
    let several = way.iter().any(|hop| matches_several(&here, hop));
    let source = Source {
        here,
        way,
        several,
        columns,
    };
    (Some(source), None)
}

/// Whether a row can match several over a link, from the data as last
/// looked at.
fn matches_several(here: &Here<'_>, hop: &Hop) -> bool {
    let pairs = pairs_of(here.project);
    let mut links = here.project.links().iter();
    let Some((name, rule)) = links.find(|(_, rule)| *rule == hop.link.rule) else {
        return true;
    };
    let between = [rule.from.clone(), rule.to.clone()];
    let pair = pairs.iter().find(|pair| same_two(&pair.between, &between));
    let shape = pair.and_then(|pair| here.map.shape(pair, name));
    // One not known is asked about: a link that stops is worse.
    shape
        .and_then(|shape| shape.as_ref().ok())
        .is_none_or(|shape| shape.stopped || shape.many[usize::from(hop.forward)])
}

/// The names and types of the view's columns that `column` was brought in as
/// by this rule.
fn brought(settings: &TableSettings, rule: &DatasetLink, column: &str) -> Vec<(String, FieldKind)> {
    let links = settings.column_edits.iter().filter_map(|edit| match edit {
        ColumnEdit::Link { link } => Some(link),
        _ => None,
    });
    links
        .filter(|link| through::same_matches(link, rule))
        .flat_map(|link| &link.columns)
        .filter(|brought| brought.column == column)
        .map(|brought| (brought.name.clone(), kind_of(brought.kind)))
        .collect()
}

fn kind_of(kind: ColumnKind) -> FieldKind {
    match kind {
        ColumnKind::Text => FieldKind::Text,
        ColumnKind::Number => FieldKind::Number,
        ColumnKind::Boolean => FieldKind::Boolean,
        ColumnKind::Duration => FieldKind::Duration,
        ColumnKind::Datetime => FieldKind::Timestamp,
    }
}

/// What to make of the several matches of a row, by one click each. Returns
/// None until there is an answer, and none in it if there is to be none.
fn ask(
    ui: &mut egui::Ui,
    own: &str,
    dataset: &str,
    asked: &Chosen,
) -> Option<Option<(Several, Option<LinkSummary>)>> {
    let mut answer = None;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(format!(
            "A row of {own} can match several of {dataset}. What should it get from {} for {}?",
            heading(&asked.column),
            asked.input
        ));
        ui.horizontal_wrapped(|ui| {
            for summary in asked.summaries() {
                let button = ui.button(match summary {
                    LinkSummary::Count => "How many",
                    summary => summary.label(),
                });
                let button = match summary {
                    LinkSummary::Count => button.on_hover_text("How many matches have a value"),
                    LinkSummary::List => {
                        button.on_hover_text("The different values in one text, such as gas, wood")
                    }
                    _ => button.on_hover_text("Of the values of all its matches"),
                };
                if button.clicked() {
                    answer = Some(Some((Several::Summarise, Some(summary))));
                }
            }
            if asked.takes_each() {
                let each = ui.button("Each value").on_hover_text(
                    "The row is repeated for each match. Grouped by this column, it counts once \
                     in each of its groups; without it, several times.",
                );
                if each.clicked() {
                    answer = Some(Some((Several::Repeat, None)));
                }
            }
            if ui.button("Cancel").clicked() {
                answer = Some(None);
            }
        });
    });
    answer
}

impl Chosen {
    /// Whether the input takes the column as it is, with the row repeated
    /// for each match.
    fn takes_each(&self) -> bool {
        self.repeats && self.accepts.contains(&self.kind)
    }

    /// The one thing that can be made of several matches, if there is no
    /// choice.
    fn only_summary(&self) -> Option<LinkSummary> {
        let mut summaries = self.summaries();
        let first = summaries.next()?;
        let only = summaries.next().is_none() && !self.takes_each();
        only.then_some(first)
    }

    /// The summaries that give a column the input takes.
    fn summaries(&self) -> impl Iterator<Item = LinkSummary> + '_ {
        LinkSummary::for_kind(self.kind).filter(|summary| {
            brought_kind(self.kind, Some(*summary))
                .is_ok_and(|kind| self.accepts.contains(&kind_of(kind)))
        })
    }
}

impl Source<'_> {
    /// The link that brings a chosen column in, for the input it is for.
    fn bring(
        &self,
        ui: &mut egui::Ui,
        form: &mut Form,
        chosen: &Chosen,
        several: Several,
        summary: Option<LinkSummary>,
    ) -> Option<Outcome> {
        let taken = |name: &str| {
            self.here.available.iter().any(|field| field == name)
                || crate::model::is_reserved_metadata_name(name)
        };
        let name = new_name(&chosen.column, summary, &form.dataset, taken);
        let link = brought_kind(chosen.kind, summary).and_then(|kind| {
            let column = LinkColumn {
                column: chosen.column.clone(),
                name: name.clone(),
                kind,
                summary,
            };
            along(&self.way, vec![column], several, |file| {
                linked::reference(self.here.workspace, file)
            })
        });
        match link {
            Ok(link) => {
                form.ready = Some((chosen.input.clone(), name));
                Some(Outcome::Link(Box::new(link)))
            }
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                None
            }
        }
    }
}

/// A name the view does not have for a column of another dataset: its own if
/// free, with what was made of several matches.
fn new_name(
    column: &str,
    summary: Option<LinkSummary>,
    dataset: &str,
    taken: impl Fn(&str) -> bool,
) -> String {
    let mut name = column.to_owned();
    if let Some(summary) = summary {
        name += match summary {
            LinkSummary::Count => "_count",
            LinkSummary::Mean => "_mean",
            LinkSummary::Median => "_median",
            LinkSummary::Min => "_min",
            LinkSummary::Max => "_max",
            LinkSummary::Sum => "_sum",
            LinkSummary::List => "_list",
        };
    }
    if !taken(&name) {
        return name;
    }
    name = format!("{name}_{dataset}");
    let numbered = (2..).map(|number| format!("{name}_{number}"));
    std::iter::once(name.clone())
        .chain(numbered)
        .find(|name| !taken(name))
        .expect("there are more numbers than columns")
}

impl Picks<'_> {
    /// Whether the inputs offer another dataset's columns.
    pub(super) fn elsewhere(&self) -> bool {
        self.source.is_some()
    }

    /// The column brought in for `input`, once the view has it.
    pub(super) fn arrived(&mut self, input: &str, fields: &[&String]) -> Option<String> {
        let form = self.form.as_mut()?;
        let (of, name) = form.ready.as_ref()?;
        if of != input || !fields.contains(&name) {
            return None;
        }
        form.ready.take().map(|(_, name)| name)
    }

    /// Whether the view's column `name` is one of the other dataset's, which
    /// lists it.
    pub(super) fn lists(&self, name: &str) -> bool {
        let mut columns = self.source.iter().flat_map(|source| &source.columns);
        columns.any(|(_, _, brought)| brought.iter().any(|(brought, _)| brought == name))
    }

    /// The other dataset's columns that `input` takes, to choose from.
    /// Columns that the view has yet to be brought are kept for
    /// [`Self::finish`].
    pub(super) fn list(
        &mut self,
        ui: &mut egui::Ui,
        input: &str,
        search: &str,
        accepts: &[FieldKind],
        selected: impl Fn(&str) -> bool,
    ) -> Option<Pick> {
        let source = self.source.as_ref()?;
        let mut pick = None;
        // Those that can only be counted come after the others.
        let mut columns: Vec<_> = source.columns.iter().collect();
        columns.sort_by_key(|(_, kind, _)| !accepts.contains(kind));
        for (column, kind, brought) in columns {
            let label = heading(column);
            if !super::column_matches(search, column, label) {
                continue;
            }
            let brought = brought.iter().filter(|(_, kind)| accepts.contains(kind));
            let mut any = false;
            for (name, _) in brought {
                any = true;
                let mut ticked = selected(name);
                if ui.checkbox(&mut ticked, heading(name)).changed() {
                    pick = Some(match ticked {
                        true => Pick::Add(name.clone()),
                        false => Pick::Remove(name.clone()),
                    });
                }
            }
            // It can come in once more, with something else made of it.
            let chosen = Chosen {
                input: input.to_owned(),
                column: column.clone(),
                kind: *kind,
                accepts: accepts.to_vec(),
                repeats: self.repeats,
            };
            let fits = if source.several {
                chosen.takes_each() || chosen.summaries().next().is_some()
            } else {
                accepts.contains(kind)
            };
            if !fits || (any && !source.several) {
                continue;
            }
            let label = match (any, chosen.only_summary()) {
                (true, Some(_)) => continue,
                (true, None) => format!("{label}, another way…"),
                (false, Some(LinkSummary::Count)) => format!("{label} (how many)"),
                (false, _) => label.to_owned(),
            };
            if ui.checkbox(&mut false, label).clicked() {
                self.chosen = Some(chosen);
                ui.memory_mut(|memory| memory.close_popup());
            }
        }
        pick
    }

    /// A picker of one column, of the view's `fields` or of the other
    /// dataset's that `input` takes. Returns whether another was chosen.
    pub(super) fn one<'a>(
        &mut self,
        ui: &mut egui::Ui,
        input: &str,
        accepts: &[FieldKind],
        current: &mut String,
        fields: impl IntoIterator<Item = &'a String>,
    ) -> bool {
        let fields: Vec<_> = fields.into_iter().collect();
        if let Some(name) = self.arrived(input, &fields) {
            *current = name;
            return true;
        }
        if !self.elsewhere() {
            return column_picker(ui, input, current, fields);
        }
        let mut pick = None;
        egui::ComboBox::from_id_salt(input)
            .selected_text(match current.as_str() {
                "" => "Choose column",
                name => heading(name),
            })
            .show_ui(ui, |ui| {
                let search = super::column_search(ui, input);
                pick = self.list(ui, input, &search, accepts, |name| name == current);
            });
        match pick {
            Some(Pick::Add(name)) => *current = name,
            Some(Pick::Remove(_)) => current.clear(),
            None => return false,
        }
        true
    }

    /// What is to be done, once the inputs are shown.
    pub(super) fn finish(self, ui: &mut egui::Ui) -> Option<Outcome> {
        if let (Some(form), Some(source), Some(chosen)) = (self.form, &self.source, self.chosen) {
            form.asked = None;
            if !source.several {
                return source.bring(ui, form, &chosen, Several::Stop, None);
            }
            if let Some(summary) = chosen.only_summary() {
                return source.bring(ui, form, &chosen, Several::Summarise, Some(summary));
            }
            form.asked = Some(chosen);
        }
        self.outcome
    }
}

impl Desktop {
    /// Do what was chosen in a Dataset box or under it.
    pub(super) fn bring_column(&mut self, ctx: &egui::Context, outcome: Outcome) {
        match outcome {
            Outcome::Step(step) => self.make_project_step(step),
            Outcome::ShowLinks => self.projects.shown = true,
            Outcome::Link(link) => {
                self.projects.columns.expect();
                self.start_table_edit(ctx, "Bringing in the column…", move |_, _| {
                    Ok(TableEdit::ColumnValues {
                        edit: ColumnEdit::Link { link },
                    })
                });
            }
        }
    }

    /// A view that takes columns from other datasets belongs to the project.
    pub(super) fn keep_linked_view(&mut self, view: u64) {
        if self.open.project_views.contains_key(&view) {
            return;
        }
        if let Err(error) = self.save_in_project(view) {
            self.show_error(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::project_map::tests::{project, set};
    use super::*;
    use crate::{desktop::project_views::ViewAct, table_view::TableLayout};

    const NUMBERS: [FieldKind; 1] = [FieldKind::Number];

    /// Show the inputs of a box once, doing `with` what they offer.
    fn show<T>(
        app: &mut Desktop,
        ctx: &egui::Context,
        with: impl FnOnce(&mut egui::Ui, &mut Picks<'_>, &[String]) -> T,
    ) -> (T, Option<Outcome>) {
        let document = app.open.document.as_ref().unwrap();
        let view = document.active_view();
        let settings = document.table_history(view).unwrap().settings().unwrap();
        let revision = app.open.revision.as_ref().unwrap();
        let columns = crate::query::view_columns(revision, &settings);
        let own = app.project_name_of(&app.open).unwrap();
        let project = app.projects.project.as_ref().unwrap();
        let here = Here {
            project,
            map: &app.projects.links.map,
            own: &own,
            workspace: &document.workspace,
            settings: &settings,
            available: &columns.available,
        };
        let from = &mut app.projects.columns;
        let (mut with, mut out) = (Some(with), None);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut picks = from.show(ui, Place::General, Some(here));
                if let Some(with) = with.take() {
                    let with = with(ui, &mut picks, &columns.selected);
                    out = Some((with, picks.finish(ui)));
                }
            });
        });
        out.unwrap()
    }

    /// Until the other dataset's columns are there. Returns what the input
    /// offers: each column, and the view's own of it.
    fn offered(app: &mut Desktop, ctx: &egui::Context) -> Vec<(String, Vec<String>)> {
        let start = std::time::Instant::now();
        loop {
            app.follow_shared_filters(ctx);
            let (offered, _) = show(app, ctx, |_, picks, _| {
                let source = picks.source.as_ref()?;
                let columns = source.columns.iter();
                Some(
                    columns
                        .map(|(name, _, brought)| {
                            let brought = brought.iter().map(|(name, _)| name.clone());
                            (name.clone(), brought.collect())
                        })
                        .collect(),
                )
            });
            if let Some(offered) = offered {
                return offered;
            }
            assert!(start.elapsed() < crate::desktop::TEST_LIMIT);
            thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn wait(app: &mut Desktop) {
        while app.job.is_some() {
            app.poll();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!app.error, "{}", app.status);
    }

    /// The numbers in the view's column, in order.
    fn numbers(app: &Desktop, column: &str) -> Vec<Option<f64>> {
        let document = app.open.document.as_ref().unwrap();
        let revision = app.open.revision.as_ref().unwrap();
        let history = document.table_history(document.active_view()).unwrap();
        let mut settings = history.settings().unwrap();
        settings.fields = Some(vec![column.to_owned()]);
        let index = crate::query::ViewIndex::new(&document.workspace, revision, &settings).unwrap();
        let rows = index
            .read(&document.workspace, revision, 0..index.row_count())
            .unwrap();
        rows.into_iter()
            .map(|row| match row[0] {
                crate::dataset::Value::Number(number) => Some(number),
                _ => None,
            })
            .collect()
    }

    fn choose(input: &str, column: &str, kind: FieldKind) -> Chosen {
        Chosen {
            input: input.into(),
            column: column.into(),
            kind,
            accepts: NUMBERS.to_vec(),
            repeats: true,
        }
    }

    #[test]
    fn an_input_takes_a_column_of_another_dataset() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut made = project(temp.path());
        made.push(set("home", "Monitors", "Homes", &[("h", "h")]))?;
        made.push(ProjectStep::SetLinksOn { on: true })?;
        drop(made);
        let ctx = egui::Context::default();
        let mut app = Desktop::default();
        app.open_project(&ctx, &temp.path().join("trial"));
        wait(&mut app);
        app.act_on_view(&ctx, ViewAct::New("Homes".into()))?;
        wait(&mut app);
        app.open_waiting_view(&ctx);
        // An ordinary tab, not one of the project's yet.
        let document = app.open.document.as_mut().unwrap();
        let view = document.add_table(TableLayout::Full)?;
        assert!(!app.open.project_views.contains_key(&view));

        // Under the box, the other dataset's columns are offered.
        let form = Form {
            dataset: "Monitors".into(),
            ..Form::default()
        };
        app.projects.columns.forms.insert(Place::General, form);
        let pm = |columns: Vec<(String, Vec<String>)>| {
            let mut columns = columns.into_iter();
            columns.find(|(name, _)| name == "pm").unwrap().1
        };
        assert!(pm(offered(&mut app, &ctx)).is_empty());

        // A home has several monitors, so it is asked what to make of them.
        let (_, outcome) = show(&mut app, &ctx, |_, picks, _| {
            picks.chosen = Some(choose("Y axis", "pm", FieldKind::Number));
        });
        assert!(outcome.is_none());
        let asked = app.projects.columns.forms[&Place::General].asked.clone();
        assert_eq!(asked, Some(choose("Y axis", "pm", FieldKind::Number)));
        let (link, _) = show(&mut app, &ctx, |ui, picks, _| {
            let (form, source) = (picks.form.as_mut().unwrap(), picks.source.as_ref());
            let mean = Some(LinkSummary::Mean);
            source
                .unwrap()
                .bring(ui, form, &asked.unwrap(), Several::Summarise, mean)
        });
        app.bring_column(&ctx, link.unwrap());
        wait(&mut app);
        assert_eq!(numbers(&app, "pm_mean"), [Some(45.0), Some(210.0)]);
        // The view is the project's now.
        assert!(app.open.project_views.contains_key(&view));

        // The input takes it, once, and lists it from then on.
        assert_eq!(pm(offered(&mut app, &ctx)), ["pm_mean"]);
        let arrived = |app: &mut Desktop, input: &str| {
            show(app, &ctx, |_, picks, fields| {
                picks.arrived(input, &fields.iter().collect::<Vec<_>>())
            })
            .0
        };
        assert_eq!(arrived(&mut app, "X axis"), None);
        assert_eq!(arrived(&mut app, "Y axis"), Some("pm_mean".into()));
        assert_eq!(arrived(&mut app, "Y axis"), None);

        // A shared filter on the monitors leaves only its rows to average.
        app.make_project_step(ProjectStep::AddSharedFilter {
            dataset: "Monitors".into(),
            filter: crate::table_view::OwnedFilter {
                field: "pm".into(),
                condition: crate::dataset::Condition::Ne(crate::dataset::Value::Number(40.0)),
            },
        });
        let start = std::time::Instant::now();
        while numbers(&app, "pm_mean") != [Some(50.0), Some(210.0)] {
            app.follow_shared_filters(&ctx);
            assert!(start.elapsed() < crate::desktop::TEST_LIMIT);
            thread::sleep(std::time::Duration::from_millis(5));
        }

        // With links off there is no box, and the column stays.
        app.make_project_step(ProjectStep::SetLinksOn { on: false });
        app.follow_shared_filters(&ctx);
        assert_eq!(numbers(&app, "pm_mean"), [Some(45.0), Some(210.0)]);
        Ok(())
    }

    #[test]
    fn what_is_asked_depends_on_the_input() {
        let text = choose("Y axis", "fuel", FieldKind::Text);
        assert_eq!(text.only_summary(), Some(LinkSummary::Count));
        let number = choose("Y axis", "pm", FieldKind::Number);
        assert_eq!(number.only_summary(), None);
        assert!(!number
            .summaries()
            .any(|summary| summary == LinkSummary::List));
        let mut group = text.clone();
        group.accepts = FieldKind::ALL.to_vec();
        assert_eq!(group.only_summary(), None);
        assert_eq!(
            group.summaries().collect::<Vec<_>>(),
            [LinkSummary::Count, LinkSummary::List]
        );
    }

    #[test]
    fn rows_are_not_repeated_to_sort_them() {
        let all = FieldKind::ALL.to_vec();
        for (place, repeats) in [
            (Place::Sort, false),
            (Place::Highlights, false),
            (Place::Window, false),
            (Place::Columns, true),
            (Place::Calculate, true),
            (Place::Aggregate, true),
        ] {
            let chosen = Chosen {
                accepts: all.clone(),
                repeats: place.repeats(),
                ..choose("the input", "fuel", FieldKind::Text)
            };
            assert_eq!(chosen.takes_each(), repeats, "{place:?}");
            // There is a choice to make either way.
            assert_eq!(chosen.only_summary(), None);
        }
    }

    #[test]
    fn a_picker_of_one_column_takes_what_arrives_for_it() {
        let ctx = egui::Context::default();
        let fields = ["village".to_owned(), "pm_mean".to_owned()];
        let mut form = Form {
            ready: Some(("the sort".into(), "pm_mean".into())),
            ..Form::default()
        };
        let mut current = "village".to_owned();
        let mut changed = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut picks = Picks {
                    form: Some(&mut form),
                    ..Picks::default()
                };
                let all = &FieldKind::ALL;
                // Not another input's, nor one the view doesn't have yet.
                changed.push(picks.one(ui, "the highlight", all, &mut current, &fields));
                changed.push(picks.one(ui, "the sort", all, &mut current, &fields[..1]));
                assert_eq!(current, "village");
                changed.push(picks.one(ui, "the sort", all, &mut current, &fields));
            });
        });
        assert_eq!(changed[..3], [false, false, true]);
        assert_eq!((current.as_str(), form.ready.is_none()), ("pm_mean", true));
    }

    #[test]
    fn a_column_gets_a_name_the_view_does_not_have() {
        let name = |taken: &[&str], summary| {
            new_name("pm", summary, "Monitors", |name| taken.contains(&name))
        };
        assert_eq!(name(&[], None), "pm");
        assert_eq!(name(&[], Some(LinkSummary::Mean)), "pm_mean");
        assert_eq!(name(&["pm"], None), "pm_Monitors");
        assert_eq!(name(&["pm", "pm_Monitors"], None), "pm_Monitors_2");
    }
}
