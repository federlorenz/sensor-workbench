//! Links through other datasets: a village's monitors, say, are those of its
//! households. The rows reached at the end each count once, however many
//! ways lead to them.
use super::shared::Hop;
use super::*;
use std::collections::HashMap;

impl LinkHop {
    /// The hop as a link of its own, to follow, reading `columns` too.
    pub(super) fn link(&self, columns: Vec<String>) -> DatasetLink {
        DatasetLink {
            dataset: self.dataset.clone(),
            view: None,
            pairs: self.pairs.clone(),
            condition: self.condition.clone(),
            columns: columns
                .into_iter()
                .map(|column| LinkColumn {
                    name: column.clone(),
                    column,
                    kind: ColumnKind::Text,
                    summary: None,
                })
                .collect(),
            several: match &self.several {
                Several::Stop | Several::Summarise => Several::Repeat,
                several => several.clone(),
            },
            once: false,
            through: Vec::new(),
            joined: false,
        }
    }
}

impl DatasetLink {
    /// Every dataset the link reads, as it names them.
    pub fn datasets(&self) -> impl Iterator<Item = &str> {
        let through = self.through.iter().map(|hop| hop.dataset.as_str());
        std::iter::once(self.dataset.as_str()).chain(through)
    }

    pub(crate) fn datasets_mut(&mut self) -> impl Iterator<Item = &mut String> {
        let through = self.through.iter_mut().map(|hop| &mut hop.dataset);
        std::iter::once(&mut self.dataset).chain(through)
    }

    /// Whether its columns are to join those of `other`, which matches rows
    /// as it does and repeats them for each match.
    pub(crate) fn joins(&self, other: &Self) -> bool {
        self.joined
            && self.several == Several::Repeat
            && *other
                == Self {
                    columns: other.columns.clone(),
                    joined: other.joined,
                    ..self.clone()
                }
    }

    /// Check the way to a dataset matched through others.
    pub(super) fn check_way(&self) -> Result<()> {
        ensure!(
            self.pairs.is_empty() && self.condition.is_none() && self.view.is_none(),
            "A link through other datasets matches by its hops alone"
        );
        ensure!(
            !matches!(self.several, Several::Smallest { .. }),
            "A formula can't decide between matches through other datasets"
        );
        ensure!(
            self.through
                .last()
                .is_some_and(|last| last.dataset == self.dataset),
            "The way to a linked dataset must end at it"
        );
        for hop in &self.through {
            check_rule(&hop.pairs, hop.condition.as_deref(), &hop.several)?;
        }
        Ok(())
    }
}

impl ProjectLink {
    /// Whether it takes one of a row's matches, by a rule said of the rows of
    /// `from`: turned around, it would take others.
    pub fn takes_one(&self) -> bool {
        let one = |several: &Several| {
            matches!(
                several,
                Several::First { .. } | Several::Last { .. } | Several::Smallest { .. }
            )
        };
        one(&self.several) || self.pairs.iter().any(|pair| pair.rule == LinkRule::Nearest)
    }
}

/// The link that brings `columns` into a view from the dataset at the end of
/// `way`, which starts at the view's. `several` says what to do with a row
/// that matches several there, unless a single link on the way says so
/// itself; `name` is how the view's links name a file.
pub fn along(
    way: &[Hop],
    columns: Vec<LinkColumn>,
    several: Several,
    name: impl Fn(&Path) -> Result<String>,
) -> Result<DatasetLink> {
    let mut hops = Vec::new();
    for Hop { link, forward } in way {
        let rule = &link.rule;
        ensure!(
            rule.view.is_none(),
            "The main link goes to a saved view of {}. Use Link dataset to bring in its columns",
            rule.to
        );
        ensure!(
            *forward || !rule.takes_one(),
            "The main link takes one row of {to} for each of {from}, which says nothing of the \
             other way round. Use Link dataset to say how rows of {to} match {from}",
            from = rule.from,
            to = rule.to
        );
        let (rule, file) = if *forward {
            (rule.clone(), &link.to)
        } else {
            (rule.reversed(), &link.from)
        };
        hops.push((name(file)?, rule));
    }
    if hops.len() == 1 {
        let (dataset, rule) = hops.remove(0);
        let own = rule.takes_one() && several == Several::Stop;
        let asked = several != Several::Stop;
        let mut link = rule.with_columns(dataset, columns);
        if !own {
            link.several = several;
        }
        link.once &= !asked;
        link.joined = link.several == Several::Repeat;
        return Ok(link);
    }
    let (dataset, _) = hops.last().context("The datasets are not linked")?;
    Ok(DatasetLink {
        joined: several == Several::Repeat,
        dataset: dataset.clone(),
        view: None,
        pairs: Vec::new(),
        condition: None,
        columns,
        several,
        once: false,
        through: hops
            .into_iter()
            .map(|(dataset, rule)| LinkHop {
                dataset,
                pairs: rule.pairs,
                condition: rule.condition,
                several: rule.several,
            })
            .collect(),
    })
}

/// Whether `link` finds the matches that `rule` does, whatever it makes of
/// several of them.
pub fn same_matches(link: &DatasetLink, rule: &DatasetLink) -> bool {
    let several = [&rule.several, &Several::Summarise, &Several::Repeat];
    several.contains(&&link.several)
        && *rule
            == DatasetLink {
                columns: rule.columns.clone(),
                several: rule.several.clone(),
                once: rule.once,
                joined: rule.joined,
                ..link.clone()
            }
}

/// Finds the rows of a dataset matched through others.
pub(super) struct Way {
    hops: Vec<Followed>,
    /// The time the view's rows are shown in.
    basis: TimeBasis,
    /// With matches summarised, where the summary of each set of rows is.
    pub(super) known: BTreeMap<Vec<u32>, u32>,
}

struct Followed {
    matcher: Matcher,
    /// The columns of its dataset that the next hop matches by, in order.
    onward: Vec<usize>,
    /// The rows of the dataset before that were followed, and to where.
    followed: HashMap<u32, Vec<u32>>,
}

/// The most rows whose matches are remembered.
const FOLLOWED: usize = 1_000_000;

impl Way {
    pub(super) fn new(
        workspace: &Path,
        link: &DatasetLink,
        inputs: &[FieldKind],
        times: Times,
        basis: TimeBasis,
        limits: &Kept,
    ) -> Result<Self> {
        let mut hops = Vec::<Followed>::new();
        let mut kinds = inputs.to_vec();
        for (at, hop) in link.through.iter().enumerate() {
            let next = link.through.get(at + 1);
            let next = next.map(|next| next.link(Vec::new()).inputs());
            let next = next.unwrap_or_default();
            let hop = hop.link(next.clone());
            let matcher = Matcher::build(workspace, &hop, &kinds, times, basis, limits, false)?;
            let read = next.iter().map(|name| matcher.rows.kinds[name]);
            let (onward, next): (Vec<_>, Vec<_>) = read.unzip();
            kinds = next;
            hops.push(Followed {
                matcher,
                onward,
                followed: HashMap::new(),
            });
        }
        Ok(Self {
            hops,
            basis,
            known: BTreeMap::new(),
        })
    }

    /// The rows of the last dataset that a row of the view leads to, in
    /// order.
    pub(super) fn reach(
        &mut self,
        inputs: &[Value],
        zone: Option<SourceTimeZone>,
    ) -> Result<Vec<u32>> {
        let Some((first, rest)) = self.hops.split_first_mut() else {
            return Ok(Vec::new());
        };
        let mut reached = Vec::new();
        first.matcher.read_on(zone);
        first.matcher.find_every(inputs, &mut reached)?;
        let mut before = first;
        for hop in rest {
            let mut next = Vec::new();
            let mut found = Vec::new();
            for &row in &reached {
                if let Some(known) = hop.followed.get(&row) {
                    next.extend_from_slice(known);
                    continue;
                }
                check_cancelled()?;
                let rows = &before.matcher.rows;
                let values: Vec<_> = before
                    .onward
                    .iter()
                    .map(|&column| rows.values[column][row as usize].clone())
                    .collect();
                hop.matcher.read_on(rows.clock_of(row, self.basis));
                hop.matcher.find_every(&values, &mut found)?;
                next.extend_from_slice(&found);
                if hop.followed.len() < FOLLOWED {
                    hop.followed.insert(row, found.clone());
                }
            }
            next.sort_unstable();
            next.dedup();
            reached = next;
            before = hop;
        }
        Ok(reached)
    }
}

impl LinkedRows {
    /// The clock a row's datetimes are shown on, if they are instants shown
    /// on their source's.
    fn clock_of(&self, row: u32, basis: TimeBasis) -> Option<SourceTimeZone> {
        let zone = self.zones[*self.zone_of.get(row as usize)? as usize];
        let on_clock = !self.shown && self.basis.unwrap_or(basis) == TimeBasis::SourceLocal;
        (on_clock && !zone.is_utc()).then_some(zone)
    }
}
