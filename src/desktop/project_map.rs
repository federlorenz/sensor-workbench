//! The map of a project's datasets: one circle each, and one line for the
//! links between two, all made and looked at by clicking.
use super::link_rule::Task;
use super::*;
use crate::{
    linked::pairs::{self, LinkShape, PlacedLink, Together},
    projects::{Project, ProjectLink, ToldMain},
};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

const RADIUS: f32 = 26.0;
const LOOP: f32 = 18.0;
/// How near a line a click has to be.
const REACH: f32 = 9.0;
/// How often the datasets' files are looked at for changes.
const EVERY: Duration = Duration::from_secs(2);

const ONE_TO_ONE: egui::Color32 = egui::Color32::from_rgb(38, 172, 124);
const MANY_TO_ONE: egui::Color32 = egui::Color32::from_rgb(66, 146, 230);
const MANY_TO_MANY: egui::Color32 = egui::Color32::from_rgb(232, 112, 58);
const UNKNOWN: egui::Color32 = egui::Color32::from_gray(135);

/// A dataset on the map.
pub(super) struct Node {
    pub(super) name: String,
    /// Its file, if it is there.
    pub(super) file: Option<PathBuf>,
    /// Its rows, if it is open.
    pub(super) rows: Option<usize>,
    /// Those that shared filters keep, if there are any.
    pub(super) shown: Option<usize>,
}

/// What was done on the map.
pub(super) enum MapAct {
    /// Two datasets were clicked, to link.
    Link([String; 2]),
    Open(PathBuf),
    Places(BTreeMap<String, [f32; 2]>),
    Told(ToldMain),
}

/// The links between two datasets, in either direction.
pub(super) struct Pair<'a> {
    pub(super) between: [String; 2],
    pub(super) links: Vec<(&'a String, &'a ProjectLink)>,
}

impl Pair<'_> {
    pub(super) fn title(&self) -> String {
        self.between.join(" – ")
    }
}

/// A project's links by the datasets they are between, in the order made.
pub(super) fn pairs_of(project: &Project) -> Vec<Pair<'_>> {
    let mut pairs = Vec::<Pair<'_>>::new();
    for (name, link) in project.links() {
        match pairs.iter_mut().find(|pair| link.is_between(&pair.between)) {
            Some(pair) => pair.links.push((name, link)),
            None => pairs.push(Pair {
                between: [link.from.clone(), link.to.clone()],
                links: vec![(name, link)],
            }),
        }
    }
    pairs
}

/// Which link stands for a pair.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Main {
    /// Not known yet.
    Unknown,
    /// None of the links has matches, or none could be worked out.
    Nothing,
    /// It is the only one.
    Only(String),
    /// The user chose it.
    Chosen(String),
    /// All its matches are matches of the others too.
    Told(String),
    /// `was` was told, and now the data tells `now`.
    Changed { was: String, now: String },
    /// No link says all the others do: the user is to choose.
    Ask,
}

impl Main {
    pub(super) fn name(&self) -> Option<&str> {
        match self {
            Self::Only(name) | Self::Chosen(name) | Self::Told(name) => Some(name),
            Self::Changed { was, .. } => Some(was),
            Self::Unknown | Self::Nothing | Self::Ask => None,
        }
    }
}

type Look = Task<Vec<(String, PlacedLink)>, Together>;

/// The links between two datasets being looked at, or as found.
struct Watched {
    look: Look,
    /// Whether the files have changed since.
    stale: bool,
}

#[derive(Default)]
pub(super) struct ProjectMap {
    /// The dataset clicked, to link with the next one.
    picked: Option<String>,
    /// The two whose links are shown.
    pub(super) line: Option<[String; 2]>,
    /// The dataset being moved, and where to.
    moving: Option<(String, [f32; 2])>,
    watched: BTreeMap<Vec<String>, Watched>,
    looked: Option<Instant>,
    /// Main links told that could not be kept with the project.
    told: Vec<ToldMain>,
}

impl ProjectMap {
    #[cfg(test)]
    pub(super) fn look_again(&mut self) {
        self.looked = None;
    }

    /// Look at the project's links while its screen isn't shown, for the
    /// filters that pass through them, and keep the main links told.
    pub(super) fn follow(&mut self, ctx: &egui::Context, project: &mut Project) {
        let pairs = pairs_of(project);
        self.look(ctx, project, &pairs);
        if let Some(told) = self.newly_told(project, &pairs) {
            if project.told_main(told.clone()).is_err() {
                self.remember(told);
            }
        }
    }

    /// Look at the links of the project in the background, one pair of
    /// datasets at a time, and again when their files change.
    fn look(&mut self, ctx: &egui::Context, project: &Project, pairs: &[Pair<'_>]) {
        let mut wanted = BTreeMap::new();
        for pair in pairs {
            let placed: Option<Vec<_>> = pair
                .links
                .iter()
                .map(|(name, link)| {
                    let placed = PlacedLink {
                        from: project.path_of(&link.from)?,
                        to: project.path_of(&link.to)?,
                        rule: (*link).clone(),
                    };
                    Some(((*name).clone(), placed))
                })
                .collect();
            if let Some(placed) = placed {
                wanted.insert(names(pair), placed);
            }
        }
        self.watched.retain(|names, watched| {
            wanted
                .get(names)
                .is_some_and(|now| *now == watched.look.made_for)
        });
        let look_again = self.looked.is_none_or(|looked| looked.elapsed() >= EVERY);
        if look_again {
            self.looked = Some(Instant::now());
        }
        let mut busy = false;
        for watched in self.watched.values_mut() {
            match watched.look.poll() {
                None => busy = true,
                Some(Ok(together)) if look_again => watched.stale = !together.is_current(),
                Some(Err(_)) if look_again => watched.stale = true,
                Some(_) => {}
            }
        }
        if !busy {
            let next = wanted.into_iter().find(|(names, _)| {
                let known = self.watched.get(names);
                known.is_none_or(|watched| watched.stale)
            });
            if let Some((names, placed)) = next {
                let links: Vec<_> = placed.iter().map(|(_, link)| link.clone()).collect();
                let look = Task::start(placed, move || pairs::together(&links));
                self.watched.insert(names, Watched { look, stale: false });
                busy = true;
            }
        }
        if !self.watched.is_empty() {
            let wait = if busy {
                Duration::from_millis(100)
            } else {
                EVERY
            };
            ctx.request_repaint_after(wait);
        }
    }

    fn together(&self, pair: &Pair<'_>) -> Option<&Together> {
        self.watched.get(&names(pair))?.look.result()?.as_ref().ok()
    }

    /// The shape of one of a pair's links, or why there is none, once known.
    pub(super) fn shape(&self, pair: &Pair<'_>, link: &str) -> Option<&Result<LinkShape, String>> {
        self.together(pair)?.shapes.get(place(pair, link)?)
    }

    /// The rows of the pair's two datasets that match by another of its links
    /// but not by this one.
    pub(super) fn left_out(&self, pair: &Pair<'_>, link: &str) -> Option<[usize; 2]> {
        *self.together(pair)?.left_out.get(place(pair, link)?)?
    }

    pub(super) fn main(&self, project: &Project, pair: &Pair<'_>) -> Main {
        if let [(only, _)] = pair.links[..] {
            return Main::Only(only.clone());
        }
        let mut links = pair.links.iter();
        if let Some((chosen, _)) = links.find(|(name, _)| project.main_links().contains(name)) {
            return Main::Chosen((*chosen).clone());
        }
        let all: BTreeSet<String> = names(pair).into_iter().collect();
        let mut told = self.told.iter().chain(&project.map().told);
        let was = told.find(|told| told.links == all).map(|told| &told.main);
        let Some(together) = self.together(pair) else {
            return was.map_or(Main::Unknown, |was| Main::Told(was.clone()));
        };
        if !together
            .shapes
            .iter()
            .flatten()
            .any(|shape| shape.matches > 0)
        {
            return Main::Nothing;
        }
        match together.precise.map(|at| pair.links[at].0) {
            None => Main::Ask,
            Some(now) => match was {
                Some(was) if was != now => Main::Changed {
                    was: was.clone(),
                    now: now.clone(),
                },
                _ => Main::Told(now.clone()),
            },
        }
    }

    /// A main link just told, to keep with the project.
    fn newly_told(&self, project: &Project, pairs: &[Pair<'_>]) -> Option<ToldMain> {
        pairs.iter().find_map(|pair| {
            // Told by the data, not remembered.
            self.together(pair)?;
            let Main::Told(main) = self.main(project, pair) else {
                return None;
            };
            let told = ToldMain {
                links: names(pair).into_iter().collect(),
                main,
            };
            let known = self.told.contains(&told) || project.map().told.contains(&told);
            (!known).then_some(told)
        })
    }

    /// Remember a main link here, as the project's file could not be written.
    pub(super) fn remember(&mut self, told: ToldMain) {
        self.told.retain(|old| old.links != told.links);
        self.told.push(told);
    }

    /// The map. Returns what was done on it.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        nodes: &[Node],
        pairs: &[Pair<'_>],
    ) -> Option<MapAct> {
        self.look(ui.ctx(), project, pairs);
        let exists = |name: &String| nodes.iter().any(|node| node.name == *name);
        self.picked = self.picked.take().filter(exists);
        self.line = self
            .line
            .take()
            .filter(|line| pairs.iter().any(|pair| same_two(&pair.between, line)));
        let mut act = self.newly_told(project, pairs).map(MapAct::Told);

        let height = 300.0 + 40.0 * (nodes.len().saturating_sub(6).min(8)) as f32;
        let size = egui::vec2(ui.available_width(), height);
        let (area, back) = ui.allocate_exact_size(size, egui::Sense::click());
        let painter = ui.painter_at(area);
        let visuals = ui.visuals().clone();
        painter.rect(
            area,
            4.0,
            visuals.panel_fill,
            visuals.widgets.noninteractive.bg_stroke,
            egui::StrokeKind::Inside,
        );
        // Room for a circle, a loop over it and its name under it.
        let inside = egui::Rect::from_min_max(
            area.min + egui::vec2(80.0, RADIUS + 2.0 * LOOP),
            area.max - egui::vec2(80.0, RADIUS + 38.0),
        );
        let mut places = places(nodes, &project.map().places);
        if let Some((name, to)) = &self.moving {
            places.insert(name.clone(), *to);
        }
        let at = |name: &str| {
            let place = places.get(name).copied().unwrap_or([0.5, 0.5]);
            inside.lerp_inside(egui::Vec2::from(place))
        };

        // The circles are asked first, as they are over the lines.
        let mut clicked = None;
        let mut hovered = None;
        for node in nodes {
            let circle =
                egui::Rect::from_center_size(at(&node.name), egui::Vec2::splat(2.0 * RADIUS));
            let id = ui.id().with(("map_dataset", &node.name));
            let response = ui
                .interact(circle, id, egui::Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &node.name)
            });
            if response.dragged() {
                if let Some(pointer) = response.interact_pointer_pos() {
                    let to = (pointer - inside.min) / inside.size();
                    let to = to.clamp(egui::Vec2::ZERO, egui::Vec2::splat(1.0));
                    self.moving = Some((node.name.clone(), [to.x, to.y]));
                }
            }
            if response.drag_stopped() {
                if let Some((name, to)) = self.moving.take() {
                    // All are kept, for the others to stay where they are.
                    let mut kept = places.clone();
                    kept.insert(name, to);
                    for place in kept.values_mut().flatten() {
                        *place = (*place * 1000.0).round() / 1000.0;
                    }
                    act = Some(MapAct::Places(kept));
                }
            }
            if response.double_clicked() {
                self.picked = None;
                clicked = None;
                if let Some(file) = &node.file {
                    act = Some(MapAct::Open(file.clone()));
                }
            } else if response.clicked() {
                clicked = Some(node.name.clone());
            }
            if response.hovered() || response.has_focus() {
                hovered = Some(node.name.clone());
            }
            response.on_hover_text(match (&node.file, &self.picked) {
                (None, _) => "Its file is missing".to_owned(),
                (_, Some(picked)) if *picked != node.name => {
                    format!("Click to link {picked} with {}", node.name)
                }
                _ => "Click it, then another, to link the two. Drag to move it; double-click \
                      to open it."
                    .to_owned(),
            });
        }
        if let Some(name) = clicked {
            match self.picked.take() {
                None => {
                    self.line = None;
                    self.picked = Some(name);
                }
                Some(picked) if picked == name => {}
                Some(picked) => {
                    self.line = Some([picked.clone(), name.clone()])
                        .filter(|two| pairs.iter().any(|pair| same_two(&pair.between, two)));
                    act = Some(MapAct::Link([picked, name]));
                }
            }
        } else if back.clicked() || ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.picked = None;
        }

        // The lines, and which of them the pointer is at.
        let pointer = back.hover_pos().filter(|_| hovered.is_none());
        let reached = pointer.and_then(|pointer| {
            let mut near: Vec<_> = pairs
                .iter()
                .enumerate()
                .map(|(which, pair)| {
                    let [a, b] = pair.between.each_ref().map(|name| at(name));
                    (line_distance(a, b, pointer), which)
                })
                .filter(|(distance, _)| *distance <= REACH)
                .collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0));
            near.first().map(|&(_, which)| which)
        });
        if back.clicked() && hovered.is_none() {
            self.line = reached.map(|which| pairs[which].between.clone());
        }
        for (which, pair) in pairs.iter().enumerate() {
            let ends = pair.between.each_ref().map(|name| at(name));
            let chosen = self
                .line
                .as_ref()
                .is_some_and(|line| same_two(&pair.between, line));
            let main = self.main(project, pair);
            let look = self.look_of(pair, &main);
            draw_line(&painter, ends, &look, chosen || reached == Some(which));
            let mut count = pair.links.len().to_string();
            if matches!(main, Main::Ask | Main::Changed { .. }) {
                count += "?";
            }
            draw_count(&painter, ends, count, &visuals);
        }
        if let Some(which) = reached {
            let pair = &pairs[which];
            let count = match pair.links.len() {
                1 => "1 link".to_owned(),
                count => format!("{count} links"),
            };
            let look = self.look_of(pair, &self.main(project, pair));
            let text = format!("{}: {count}, {}", pair.title(), look.label);
            back.clone()
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text_at_pointer(text);
        }

        if let Some(picked) = &self.picked {
            if let Some(pointer) = ui.input(|input| input.pointer.hover_pos()) {
                if area.contains(pointer) && hovered.as_ref() != Some(picked) {
                    let from = at(picked);
                    let stroke = egui::Stroke::new(1.5_f32, visuals.weak_text_color());
                    painter.extend(egui::Shape::dashed_line(&[from, pointer], stroke, 6.0, 4.0));
                }
            }
        }
        for node in nodes {
            let picked = self.picked.as_ref() == Some(&node.name);
            let hovered = hovered.as_ref() == Some(&node.name);
            // Its name goes on the side with fewer lines.
            let down: f32 = pairs
                .iter()
                .filter_map(|pair| {
                    let [a, b] = &pair.between;
                    let other = match &node.name {
                        name if name == a => b,
                        name if name == b => a,
                        _ => return None,
                    };
                    match (at(other) - at(&node.name)).normalized().y {
                        // A loop is over the circle.
                        _ if *other == node.name => Some(-9.0),
                        down => Some(down),
                    }
                })
                .sum();
            let over = down > 0.3;
            draw_node(
                &painter,
                at(&node.name),
                node,
                (picked, hovered, over),
                &visuals,
            );
        }
        if let Some(picked) = &self.picked {
            painter.text(
                area.left_top() + egui::vec2(10.0, 8.0),
                egui::Align2::LEFT_TOP,
                format!("Now click the dataset to link {picked} with"),
                egui::TextStyle::Body.resolve(ui.style()),
                visuals.text_color(),
            );
        }
        legend(ui);
        act
    }

    /// How the line of a pair looks.
    fn look_of(&self, pair: &Pair<'_>, main: &Main) -> LineLook {
        let plain = |label: &'static str, dashed| LineLook {
            color: UNKNOWN,
            many: [false; 2],
            label,
            dashed,
        };
        let Some(name) = main.name() else {
            return match main {
                Main::Nothing => plain("no matches", true),
                Main::Ask => plain("no main link chosen", false),
                _ => plain("being checked", true),
            };
        };
        match self.shape(pair, name) {
            None => plain("being checked", true),
            Some(Err(_)) => plain("can't be worked out", true),
            Some(Ok(shape)) if shape.matches == 0 => plain("no matches", true),
            Some(Ok(shape)) => {
                let mut many = shape.many;
                let turned = pair
                    .links
                    .iter()
                    .any(|(link, rule)| *link == name && rule.from != pair.between[0]);
                if turned {
                    many.reverse();
                }
                LineLook {
                    color: match many {
                        [false, false] => ONE_TO_ONE,
                        [true, true] => MANY_TO_MANY,
                        _ => MANY_TO_ONE,
                    },
                    many,
                    label: match many {
                        [false, false] => "one to one",
                        [true, false] => "many to one",
                        [false, true] => "one to many",
                        [true, true] => "many to many",
                    },
                    dashed: false,
                }
            }
        }
    }
}

/// How a line is drawn: which of its ends have many.
struct LineLook {
    color: egui::Color32,
    many: [bool; 2],
    label: &'static str,
    dashed: bool,
}

fn names(pair: &Pair<'_>) -> Vec<String> {
    pair.links.iter().map(|(name, _)| (*name).clone()).collect()
}

fn place(pair: &Pair<'_>, link: &str) -> Option<usize> {
    pair.links.iter().position(|(name, _)| *name == link)
}

pub(super) fn same_two(a: &[String; 2], b: &[String; 2]) -> bool {
    a == b || (a[0] == b[1] && a[1] == b[0])
}

/// Where each dataset is: as kept, or else as far from the others as can be,
/// on an ellipse.
fn places(nodes: &[Node], kept: &BTreeMap<String, [f32; 2]>) -> BTreeMap<String, [f32; 2]> {
    let mut places: BTreeMap<String, [f32; 2]> = nodes
        .iter()
        .filter_map(|node| {
            let place = kept.get(&node.name)?;
            let inside = place.map(|at| {
                if at.is_finite() {
                    at.clamp(0.0, 1.0)
                } else {
                    0.5
                }
            });
            Some((node.name.clone(), inside))
        })
        .collect();
    let slots = nodes.len().max(4);
    for node in nodes {
        if places.contains_key(&node.name) {
            continue;
        }
        let slot = (0..slots).map(|slot| {
            // From the left, clockwise.
            let angle = std::f32::consts::PI + std::f32::consts::TAU * slot as f32 / slots as f32;
            [0.5 + 0.5 * angle.cos(), 0.5 + 0.5 * angle.sin()]
        });
        let room = |at: &[f32; 2]| {
            places
                .values()
                .map(|other| (at[0] - other[0]).hypot(at[1] - other[1]))
                .fold(f32::INFINITY, f32::min)
        };
        // The first of those with most room.
        let best = slot.fold(None, |best: Option<([f32; 2], f32)>, at| {
            let room = room(&at);
            match best {
                Some((_, most)) if room <= most + 1e-4 => best,
                _ => Some((at, room)),
            }
        });
        if let Some((at, _)) = best {
            places.insert(node.name.clone(), at);
        }
    }
    places
}

/// The middle of the loop that links a dataset to itself.
fn loop_center(at: egui::Pos2) -> egui::Pos2 {
    at - egui::vec2(0.0, RADIUS + 0.6 * LOOP)
}

fn line_distance(a: egui::Pos2, b: egui::Pos2, pointer: egui::Pos2) -> f32 {
    if a == b {
        return (loop_center(a).distance(pointer) - LOOP).abs();
    }
    let along = b - a;
    let share = ((pointer - a).dot(along) / along.length_sq()).clamp(0.0, 1.0);
    (a + share * along).distance(pointer)
}

fn draw_line(painter: &egui::Painter, [a, b]: [egui::Pos2; 2], look: &LineLook, strong: bool) {
    let stroke = egui::Stroke::new(if strong { 4.0_f32 } else { 2.0 }, look.color);
    if a == b {
        painter.circle(loop_center(a), LOOP, egui::Color32::TRANSPARENT, stroke);
        return;
    }
    let along = (b - a).normalized();
    let (start, end) = (a + along * RADIUS, b - along * RADIUS);
    if (end - start).dot(along) <= 0.0 {
        return;
    }
    if look.dashed {
        painter.extend(egui::Shape::dashed_line(&[start, end], stroke, 7.0, 5.0));
        return;
    }
    painter.line_segment([start, end], stroke);
    // A fork where there are many, so that color is not all there is.
    let across = along.rot90();
    for (many, end, inward) in [(look.many[0], start, along), (look.many[1], end, -along)] {
        if many {
            for side in [-1.0, 1.0] {
                painter.line_segment([end + inward * 15.0, end + across * 8.0 * side], stroke);
            }
        }
    }
}

fn draw_count(
    painter: &egui::Painter,
    [a, b]: [egui::Pos2; 2],
    count: String,
    visuals: &egui::Visuals,
) {
    let at = if a == b {
        loop_center(a) + egui::vec2(LOOP + 12.0, -4.0)
    } else {
        // Beside the line, on its upper side.
        let mut across = (b - a).normalized().rot90();
        if across.y > 0.0 {
            across = -across;
        }
        a + (b - a) * 0.5 + across * 13.0
    };
    let font = egui::FontId::proportional(15.0);
    let text = painter.layout_no_wrap(count, font, visuals.strong_text_color());
    let place = egui::Rect::from_center_size(at, text.size());
    painter.rect_filled(place.expand2(egui::vec2(3.0, 0.0)), 3.0, visuals.panel_fill);
    painter.galley(place.min, text, visuals.strong_text_color());
}

fn draw_node(
    painter: &egui::Painter,
    at: egui::Pos2,
    node: &Node,
    (picked, hovered, name_over): (bool, bool, bool),
    visuals: &egui::Visuals,
) {
    let edge = if node.file.is_none() {
        visuals.error_fg_color
    } else if picked {
        visuals.strong_text_color()
    } else {
        visuals.weak_text_color()
    };
    let width = match (picked, hovered) {
        (true, _) => 4.0_f32,
        (_, true) => 2.5,
        _ => 1.5,
    };
    let fill = visuals.widgets.inactive.weak_bg_fill;
    painter.circle(at, RADIUS, fill, egui::Stroke::new(width, edge));
    let inside = match node.rows {
        Some(rows) => match node.shown.filter(|shown| *shown != rows) {
            Some(shown) => format!("{}\nof {}", short(shown), short(rows)),
            None => short(rows),
        },
        None if node.file.is_none() => "missing".into(),
        None => "closed".into(),
    };
    let mut inside = egui::text::LayoutJob::simple(
        inside,
        egui::FontId::proportional(12.0),
        visuals.text_color(),
        f32::INFINITY,
    );
    inside.halign = egui::Align::Center;
    let inside = painter.layout_job(inside);
    let top = at - egui::vec2(0.0, inside.size().y / 2.0);
    painter.galley(top, inside, visuals.text_color());
    let mut name = egui::text::LayoutJob::simple(
        node.name.clone(),
        egui::FontId::proportional(14.0),
        visuals.strong_text_color(),
        150.0,
    );
    name.wrap.max_rows = 2;
    name.wrap.break_anywhere = !node.name.contains(' ');
    name.halign = egui::Align::Center;
    let name = painter.layout_job(name);
    let place = if name_over {
        at - egui::vec2(0.0, RADIUS + 4.0 + name.size().y)
    } else {
        at + egui::vec2(0.0, RADIUS + 4.0)
    };
    let around = name.rect.translate(place.to_vec2());
    painter.rect_filled(around, 2.0, visuals.panel_fill.gamma_multiply(0.8));
    painter.galley(place, name, visuals.strong_text_color());
}

/// `1.2k rows`, to fit in a circle.
fn short(rows: usize) -> String {
    match rows {
        0..=9_999 => format!("{rows}"),
        10_000..=999_999 => format!("{}k", rows / 1_000),
        _ => format!("{:.1}M", rows as f64 / 1e6),
    }
}

fn legend(ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        for (color, label) in [
            (ONE_TO_ONE, "One to one"),
            (MANY_TO_ONE, "Many to one"),
            (MANY_TO_MANY, "Many to many"),
            (UNKNOWN, "Not known"),
        ] {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(20.0, 10.0), egui::Sense::hover());
            let line = [rect.left_center(), rect.right_center()];
            ui.painter()
                .line_segment(line, egui::Stroke::new(3.0_f32, color));
            ui.weak(label);
            ui.add_space(8.0);
        }
        ui.weak("Lines fork where there are many. In the circles: rows.");
    });
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{
        linked::{LinkPair, LinkRule},
        projects::ProjectStep,
    };

    const SIZE: egui::Vec2 = egui::vec2(800.0, 600.0);

    /// Four small datasets. Monitors and visits are linked by household and
    /// by visit; visits and staff twice, by different columns.
    pub(in crate::desktop) fn project(folder: &Path) -> Project {
        let mut project = Project::create(&folder.join("trial")).unwrap();
        for (name, csv) in [
            ("Monitors", "h,n,pm\nH1,1,40\nH1,2,50\nH2,1,210\n"),
            ("Visits", "h,n,seen,again\nH1,1,A,B\nH1,3,B,A\nH2,1,A,B\n"),
            ("Staff", "who,age\nA,30\nB,40\n"),
            ("Homes", "h,size\nH1,4\nH2,3\n"),
        ] {
            let path = folder.join(format!("{name}.swb"));
            table(&path, csv);
            let step = project.adding(&path).unwrap();
            project.push(step).unwrap();
        }
        for (name, from, to, pairs) in [
            ("household", "Monitors", "Visits", &[("h", "h")][..]),
            ("visit", "Visits", "Monitors", &[("h", "h"), ("n", "n")]),
            ("seen", "Visits", "Staff", &[("seen", "who")]),
            ("again", "Visits", "Staff", &[("again", "who")]),
        ] {
            project.push(set(name, from, to, pairs)).unwrap();
        }
        project
    }

    pub(in crate::desktop) fn set(
        name: &str,
        from: &str,
        to: &str,
        pairs: &[(&str, &str)],
    ) -> ProjectStep {
        ProjectStep::SetLink {
            name: name.into(),
            was: None,
            link: ProjectLink {
                from: from.into(),
                to: to.into(),
                view: None,
                pairs: pairs
                    .iter()
                    .map(|(column, other)| LinkPair {
                        column: (*column).into(),
                        other: (*other).into(),
                        rule: LinkRule::Equal,
                        within: None,
                    })
                    .collect(),
                condition: None,
                several: Default::default(),
                once: false,
            },
        }
    }

    pub(in crate::desktop) fn table(path: &Path, csv: &str) {
        use crate::ingest::{
            table_import::{self, ImportFile, Role},
            ScanCancellation,
        };
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("table.csv");
        std::fs::write(&file, csv).unwrap();
        let file = ImportFile {
            path: file,
            sheet: None,
        };
        let cancel = ScanCancellation::default();
        let (_, mut plan) = table_import::read(&file, None, &cancel).unwrap();
        for column in &mut plan.columns {
            column.role = Role::Measurement;
        }
        plan.unprefixed = true;
        let cache = temp.path().join("cache");
        let revision = table_import::import(&plan, &cache, &cancel).unwrap();
        let cache = cache.canonicalize().unwrap();
        let document = Document::new(cache, revision.id.clone());
        crate::project::save(path, &document, &revision).unwrap();
    }

    /// A map on a screen, with a mouse.
    struct Screen {
        ctx: egui::Context,
        map: ProjectMap,
        time: f64,
    }

    impl Screen {
        fn frame(&mut self, project: &Project, events: Vec<egui::Event>) -> Option<MapAct> {
            self.time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let nodes: Vec<_> = project
                .datasets()
                .iter()
                .map(|dataset| Node {
                    name: dataset.name.clone(),
                    file: Some(project.path(dataset)),
                    rows: Some(3),
                    shown: None,
                })
                .collect();
            let mut act = None;
            let _ = self.ctx.clone().run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let pairs = pairs_of(project);
                        act = self.map.show(ui, project, &nodes, &pairs);
                    });
            });
            act
        }

        /// Press at one place and let go at another, a while after the last
        /// click unless `again`.
        fn drag(
            &mut self,
            project: &Project,
            from: egui::Pos2,
            to: egui::Pos2,
            again: bool,
        ) -> Option<MapAct> {
            if !again {
                self.time += 1.0;
            }
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let mut acts = vec![
                self.frame(project, vec![egui::Event::PointerMoved(from)]),
                self.frame(project, vec![button(from, true)]),
            ];
            if from != to {
                acts.push(self.frame(project, vec![egui::Event::PointerMoved(to)]));
            }
            acts.push(self.frame(project, vec![button(to, false)]));
            acts.push(self.frame(project, Vec::new()));
            let mut acts = acts.into_iter().flatten();
            acts.find(|act| !matches!(act, MapAct::Told(_)))
        }

        fn click(&mut self, project: &Project, at: egui::Pos2) -> Option<MapAct> {
            self.drag(project, at, at, false)
        }

        /// Until every link is looked at. Returns the main links told.
        fn wait(&mut self, project: &mut Project) -> Vec<String> {
            let mut all = Vec::new();
            let start = Instant::now();
            loop {
                if let Some(MapAct::Told(told)) = self.frame(project, Vec::new()) {
                    all.push(told.main.clone());
                    project.told_main(told).unwrap();
                }
                let pairs = pairs_of(project);
                let known = |pair: &Pair<'_>| {
                    let watched = self.map.watched.get(&names(pair));
                    watched.is_some_and(|w| !w.stale && w.look.result().is_some())
                };
                if pairs.iter().all(known) && self.map.newly_told(project, &pairs).is_none() {
                    return all;
                }
                assert!(start.elapsed() < crate::desktop::TEST_LIMIT);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Where a place on the map is on this screen.
    fn at(place: [f32; 2]) -> egui::Pos2 {
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SIZE.x, 300.0));
        let inside = egui::Rect::from_min_max(
            area.min + egui::vec2(80.0, RADIUS + 2.0 * LOOP),
            area.max - egui::vec2(80.0, RADIUS + 38.0),
        );
        inside.lerp_inside(egui::Vec2::from(place))
    }

    #[test]
    fn everything_on_the_map_is_done_by_clicking() {
        let temp = tempfile::tempdir().unwrap();
        let mut project = project(temp.path());
        let mut screen = Screen {
            ctx: egui::Context::default(),
            map: ProjectMap::default(),
            time: 0.0,
        };
        // Four datasets, from the left, clockwise, each as far as can be.
        let (left, right) = (at([0.0, 0.5]), at([1.0, 0.5]));
        let (top, bottom) = (at([0.5, 0.0]), at([0.5, 1.0]));
        assert_eq!(screen.wait(&mut project), ["visit"]);

        // Two clicks ask for a link; the same one twice, or beside, do not.
        assert!(screen.click(&project, left).is_none());
        assert_eq!(screen.map.picked.as_deref(), Some("Monitors"));
        assert!(screen.click(&project, left).is_none());
        assert_eq!(screen.map.picked, None);
        screen.click(&project, left);
        screen.click(&project, egui::pos2(5.0, 5.0));
        assert_eq!(screen.map.picked, None);
        screen.click(&project, left);
        let Some(MapAct::Link(two)) = screen.click(&project, bottom) else {
            panic!("no link was asked for");
        };
        assert_eq!(two, ["Monitors", "Homes"]);
        assert_eq!(screen.map.line, None);

        // A line shows its links, one line for both of a pair.
        let between = left + (right - left) * 0.3;
        assert!(screen.click(&project, between).is_none());
        let line = screen.map.line.clone().unwrap();
        assert_eq!(line, ["Monitors", "Visits"]);
        assert_eq!(pairs_of(&project).len(), 2);

        // A double click opens a dataset, and links nothing.
        screen.click(&project, top);
        let Some(MapAct::Open(file)) = screen.drag(&project, top, top, true) else {
            panic!("no dataset was opened");
        };
        assert!(file.ends_with("Staff.swb"));
        assert_eq!(screen.map.picked, None);

        // One dragged stays there, and so do the others, renamed or not.
        let to = at([0.25, 0.25]);
        let Some(MapAct::Places(places)) = screen.drag(&project, left, to, false) else {
            panic!("no dataset was moved");
        };
        assert_eq!(places["Monitors"], [0.25, 0.25]);
        assert_eq!(places.len(), 4);
        project.place_on_map(places).unwrap();
        project
            .push(ProjectStep::RenameDataset {
                name: "Monitors".into(),
                to: "Sensors".into(),
            })
            .unwrap();
        let mut project = Project::open(project.folder()).unwrap();
        assert_eq!(project.map().places["Sensors"], [0.25, 0.25]);
        screen.click(&project, to);
        assert_eq!(screen.map.picked.as_deref(), Some("Sensors"));
        // It is no step of the project.
        assert_eq!(project.steps().0.len(), 9);
        project.undo().unwrap();
        assert_eq!(project.map().places["Monitors"], [0.25, 0.25]);
    }

    #[test]
    fn the_main_link_is_told_chosen_or_asked_for() {
        let temp = tempfile::tempdir().unwrap();
        let mut project = project(temp.path());
        let mut screen = Screen {
            ctx: egui::Context::default(),
            map: ProjectMap::default(),
            time: 0.0,
        };
        let main = |screen: &Screen, project: &Project, at: usize| {
            screen.map.main(project, &pairs_of(project)[at])
        };
        assert_eq!(main(&screen, &project, 0), Main::Unknown);
        screen.wait(&mut project);
        // By visit says the most. Who saw it and who came back do not say
        // the same, so neither is taken.
        assert_eq!(main(&screen, &project, 0), Main::Told("visit".into()));
        assert_eq!(main(&screen, &project, 1), Main::Ask);
        {
            let pairs = pairs_of(&project);
            let look = |pair: &Pair<'_>| {
                let main = screen.map.main(&project, pair);
                let look = screen.map.look_of(pair, &main);
                (look.label, look.many)
            };
            assert_eq!(look(&pairs[0]), ("one to one", [false, false]));
            assert_eq!(look(&pairs[1]).0, "no main link chosen");
            // One reading and one visit match by household alone.
            assert_eq!(screen.map.left_out(&pairs[0], "visit"), Some([1, 1]));
        }

        // The user's choice stands, and can be undone.
        let choose = |between: [&str; 2], link: Option<&str>| ProjectStep::SetMainLink {
            between: between.map(str::to_owned),
            link: link.map(str::to_owned),
        };
        project
            .push(choose(["Staff", "Visits"], Some("seen")))
            .unwrap();
        assert_eq!(main(&screen, &project, 1), Main::Chosen("seen".into()));
        project
            .push(choose(["Visits", "Staff"], Some("again")))
            .unwrap();
        assert_eq!(project.main_links(), ["again"]);
        assert!(project
            .push(choose(["Monitors", "Staff"], Some("seen")))
            .is_err());
        project.push(choose(["Visits", "Staff"], None)).unwrap();
        assert_eq!(main(&screen, &project, 1), Main::Ask);
        project.undo().unwrap();
        assert_eq!(main(&screen, &project, 1), Main::Chosen("again".into()));
        project
            .push(ProjectStep::RemoveLink {
                name: "again".into(),
            })
            .unwrap();
        assert!(project.main_links().is_empty());
        assert_eq!(main(&screen, &project, 1), Main::Only("seen".into()));

        // New visits that number homes otherwise: by visit now matches what
        // by household does not. The main link stays until the user says.
        project
            .push(set("number", "Monitors", "Visits", &[("n", "n")]))
            .unwrap();
        screen.wait(&mut project);
        assert_eq!(main(&screen, &project, 0), Main::Told("visit".into()));
        table(
            &temp.path().join("Visits.swb"),
            "h,n,seen,again\nH1,8,A,B\nH2,9,B,A\nH7,1,A,B\n",
        );
        screen.map.looked = None;
        assert_eq!(screen.wait(&mut project), Vec::<String>::new());
        assert_eq!(main(&screen, &project, 0), Main::Ask);

        // Without the household, the number tells; the file remembers which
        // it was, so that one opened later says so too.
        project
            .push(ProjectStep::RemoveLink {
                name: "household".into(),
            })
            .unwrap();
        assert_eq!(screen.wait(&mut project), ["number"]);
        table(
            &temp.path().join("Visits.swb"),
            "h,n,seen,again\nH1,1,A,B\nH1,2,B,A\nH2,1,A,B\n",
        );
        let mut project = Project::open(project.folder()).unwrap();
        let mut screen = Screen {
            ctx: egui::Context::default(),
            map: ProjectMap::default(),
            time: 0.0,
        };
        assert_eq!(screen.wait(&mut project), Vec::<String>::new());
        assert_eq!(
            main(&screen, &project, 0),
            Main::Changed {
                was: "number".into(),
                now: "visit".into()
            }
        );
    }

    #[test]
    fn datasets_without_a_place_get_the_most_room() {
        let node = |name: &str| Node {
            name: name.into(),
            file: None,
            rows: None,
            shown: None,
        };
        let nodes: Vec<_> = (0..9).map(|at| node(&at.to_string())).collect();
        let all = places(&nodes, &BTreeMap::new());
        assert_eq!(all.len(), 9);
        for (a, one) in &all {
            for (b, other) in &all {
                let apart = (one[0] - other[0]).hypot(one[1] - other[1]);
                assert!(a == b || apart > 0.3, "{a} and {b} are {apart} apart");
            }
        }
        // A file edited by hand puts none out of sight.
        let kept = BTreeMap::from([("0".to_owned(), [7.0, f32::NAN])]);
        assert_eq!(places(&nodes[..1], &kept)["0"], [1.0, 0.5]);
        assert_eq!(
            [short(480), short(8_760), short(48_999)],
            ["480", "8760", "48k"]
        );
        assert_eq!(short(2_460_000), "2.5M");
    }
}
