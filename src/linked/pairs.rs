//! What a rule makes of two datasets, whatever its columns are for: whether
//! it is one to one, and which of several rules between the same two is the
//! most precise.
use super::*;

/// How the rows of a link's two datasets match.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkShape {
    /// Whether a row of `to` matches several of `from`, and one of `from`
    /// several of `to`: which ends have many.
    pub many: [bool; 2],
    /// The rows of each, and how many of them have a match.
    pub rows: [usize; 2],
    pub matched: [usize; 2],
    /// How many matches there are.
    pub matches: usize,
    /// Whether there are so many that counting stopped.
    pub stopped: bool,
}

impl LinkShape {
    /// `many to one`, from `from` to `to`.
    pub fn label(&self) -> &'static str {
        match self.many {
            _ if self.matches == 0 => "no matches",
            [false, false] => "one to one",
            [true, false] => "many to one",
            [false, true] => "one to many",
            [true, true] => "many to many",
        }
    }
}

/// The links between two datasets, looked at together.
#[derive(Clone, Debug, Default)]
pub struct Together {
    /// Of each link, in order.
    pub shapes: Vec<Result<LinkShape, String>>,
    /// The link whose matches are all matches of each of the others too: it
    /// says all they do, more precisely. None if there is no such link, or
    /// it can't be told.
    pub precise: Option<usize>,
    /// For each link, how many rows of the first link's `from` and `to`
    /// match by another link but not by it; None if it can't be told.
    pub left_out: Vec<Option<[usize; 2]>>,
    /// The files read, to tell when to look again.
    read: Vec<Stamp>,
}

impl Together {
    /// Whether the files are still as they were.
    pub fn is_current(&self) -> bool {
        self.read.iter().all(Stamp::is_current)
    }
}

/// The most matches counted, and the most kept to compare links by.
const COUNTED: usize = 200_000_000;
const COMPARED: usize = 20_000_000;

/// A link with where its datasets are.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedLink {
    pub from: PathBuf,
    pub to: PathBuf,
    pub rule: ProjectLink,
}

impl PlacedLink {
    /// The views that its rows are of, those of the dataset `first` first.
    fn tables(&self, first: &str) -> [Option<&str>; 2] {
        let view = self.rule.view.as_deref();
        if self.is_turned(first) {
            [view, None]
        } else {
            [None, view]
        }
    }

    fn is_turned(&self, first: &str) -> bool {
        self.rule.from != first
    }

    /// Give each row of `from`, by its place, the places of all the rows of
    /// `to` that the rule matches it with, in order. Where the rule takes one
    /// of several, that is the only one, unless nothing decides. Stops once
    /// `visit` returns false. Returns how many rows each has.
    pub(super) fn for_each(
        &self,
        mut visit: impl FnMut(usize, &[u32]) -> Result<bool>,
    ) -> Result<[usize; 2]> {
        let mut link = whole_table(&self.to, &self.rule)?;
        if matches!(link.several, Several::Stop | Several::Summarise) {
            link.several = Several::Repeat;
        }
        link.once = false;
        note(&[Stamp::of(&self.from.canonicalize()?)?]);
        let (document, revision, _workspace) = project::open(&self.from)?;
        let mut settings = table_settings(&document, None)?;
        let basis = settings.time_basis;
        let inputs = link.inputs();
        let available = view_columns(&revision, &settings).available;
        for input in &inputs {
            ensure!(available.contains(input), "It has no column {input:?}");
        }
        let kinds = crate::query::table_field_kinds(&revision, &settings, &inputs)?;
        let mut matcher = Matcher::new(
            &document.workspace,
            &link,
            &kinds,
            Times::Instants,
            basis,
            &shared::Kept::default(),
        )?;
        if !matcher.shown() {
            settings.time_basis = TimeBasis::Utc;
        }
        // A column may be matched by twice, but is read once.
        let mut fields = Vec::new();
        let mut places = Vec::new();
        for input in inputs {
            let place = fields.iter().position(|field| *field == input);
            places.push(place.unwrap_or_else(|| {
                fields.push(input);
                fields.len() - 1
            }));
        }
        settings.fields = Some(fields);
        let index = ViewIndex::new(&document.workspace, &revision, &settings)?;
        let (mut row, mut going) = (0, true);
        let mut last = Vec::new();
        let mut values = Vec::new();
        let mut found = Vec::new();
        index.for_each_batch(&document.workspace, &revision, |source, rows| {
            let zone = source.map(crate::model::Source::time_zone);
            matcher.read_on(zone.filter(|zone| basis == TimeBasis::SourceLocal && !zone.is_utc()));
            last.clear();
            for read in rows {
                if !going {
                    return Ok(());
                }
                values.clear();
                values.extend(places.iter().map(|&place: &usize| read[place].clone()));
                if last.is_empty() || last != values {
                    matcher.find_every(&values, &mut found)?;
                    std::mem::swap(&mut last, &mut values);
                }
                if row % 1024 == 0 {
                    check_cancelled()?;
                }
                going = visit(row, &found)?;
                row += 1;
            }
            Ok(())
        })?;
        Ok([index.row_count(), matcher.other_rows()])
    }

    /// Its shape, and which rows of each have a match.
    fn shape(&self) -> Result<(LinkShape, [Vec<bool>; 2])> {
        let mut shape = LinkShape::default();
        let mut matched = [Vec::new(), Vec::new()];
        shape.rows = self.for_each(|_, found| {
            matched[0].push(!found.is_empty());
            shape.many[1] |= found.len() > 1;
            for &at in found {
                let at = at as usize;
                if matched[1].len() <= at {
                    matched[1].resize(at + 1, false);
                }
                shape.many[0] |= matched[1][at];
                matched[1][at] = true;
            }
            shape.matches += found.len();
            shape.stopped = shape.matches > COUNTED;
            Ok(!shape.stopped)
        })?;
        for (matched, (rows, count)) in matched
            .iter_mut()
            .zip(shape.rows.iter().zip(&mut shape.matched))
        {
            matched.resize(*rows, false);
            *count = matched.iter().filter(|matched| **matched).count();
        }
        Ok((shape, matched))
    }

    /// Its matches as rows of the dataset `first`, then of the other, in
    /// order.
    fn matches(&self, first: &str) -> Result<Vec<[u32; 2]>> {
        let turned = self.is_turned(first);
        let mut matches = Vec::new();
        self.for_each(|row, found| {
            let row = u32::try_from(row)?;
            matches.extend(found.iter().map(|&at| match turned {
                true => [at, row],
                false => [row, at],
            }));
            Ok(true)
        })?;
        matches.sort_unstable();
        Ok(matches)
    }

    /// Whether it makes all of `matches` too.
    fn makes(&self, matches: &[[u32; 2]], first: &str) -> Result<bool> {
        let turned = self.is_turned(first);
        let mut made = 0;
        self.for_each(|row, found| {
            let row = u32::try_from(row)?;
            made += found
                .iter()
                .filter(|&&at| {
                    let pair = match turned {
                        true => [at, row],
                        false => [row, at],
                    };
                    matches.binary_search(&pair).is_ok()
                })
                .count();
            Ok(made < matches.len())
        })?;
        Ok(made == matches.len())
    }
}

/// Look at the links between two datasets together.
pub fn together(links: &[PlacedLink]) -> Result<Together> {
    let Some(first) = links.first().map(|link| link.rule.from.as_str()) else {
        return Ok(Together::default());
    };
    let (mut together, read) = tracked(|| {
        let mut shapes = Vec::new();
        let mut matched = Vec::new();
        for link in links {
            match link.shape() {
                Ok((shape, mut rows)) => {
                    if link.is_turned(first) {
                        rows.reverse();
                    }
                    shapes.push(Ok(shape));
                    matched.push(Some(rows));
                }
                Err(error) => {
                    // A cancelled look is no finding.
                    check_cancelled()?;
                    shapes.push(Err(format!("{error:#}")));
                    matched.push(None);
                }
            }
        }
        // Rows are told apart by their place, which is of one table.
        let tables = links[0].tables(first);
        let comparable = links.iter().all(|link| link.tables(first) == tables);
        let counted = |at: usize| {
            let shape: Option<&LinkShape> = shapes[at].as_ref().ok();
            shape.filter(|shape| shape.matches > 0)
        };
        let with_matches: Vec<usize> = (0..links.len())
            .filter(|&at| counted(at).is_some())
            .collect();
        let precise = match with_matches[..] {
            [] => None,
            [only] => Some(only),
            _ if !comparable => None,
            _ => {
                let fewest = with_matches
                    .iter()
                    .copied()
                    .filter(|&at| counted(at).is_some_and(|shape| shape.matches <= COMPARED))
                    .min_by_key(|&at| counted(at).map(|shape| shape.matches));
                match fewest {
                    None => None,
                    Some(at) => {
                        let matches = links[at].matches(first)?;
                        let mut all = true;
                        for &other in with_matches.iter().filter(|&&other| other != at) {
                            all = all && links[other].makes(&matches, first)?;
                        }
                        all.then_some(at)
                    }
                }
            }
        };
        let left_out = (0..links.len())
            .map(|at| {
                let whole = shapes.iter().flatten().all(|shape| !shape.stopped);
                let own = matched[at].as_ref().filter(|_| comparable && whole)?;
                Some([0, 1].map(|side| {
                    let by_others = |row: usize| {
                        let mut others = matched.iter().flatten();
                        others.any(|rows| rows[side][row])
                    };
                    let rows = own[side].iter().enumerate();
                    rows.filter(|(row, matched)| !**matched && by_others(*row))
                        .count()
                }))
            })
            .collect();
        Ok(Together {
            shapes,
            precise,
            left_out,
            read: Vec::new(),
        })
    })?;
    together.read = read;
    Ok(together)
}
