//! Formulas over a row of a view and a row of a linked dataset, whose
//! columns they name as `this.column` and `other.column`: a condition for
//! the two to match, or what decides between several matches.
//!
//! Every part that reads only one of the rows is worked out once for it, on
//! its own source's clock. A condition's parts that must be equal are found
//! by looking them up, so only the rest is tried on pairs of rows.
use super::{
    edited::Clock,
    expression::{Expr, Expression, FormulaNames},
};
use crate::dataset::{FieldKind, Value};
use anyhow::{bail, ensure, Result};
use std::collections::BTreeSet;

/// The columns a formula names in each dataset, in order, each once.
pub(crate) fn names(formula: &str) -> Result<FormulaNames> {
    FormulaNames::of(formula)
}

/// The formula as said from the other dataset's side.
pub(crate) fn swapped(formula: &str) -> String {
    super::expression::with_sides_swapped(formula)
}

pub(crate) struct LinkFormula {
    names: FormulaNames,
    /// The parts that read one row, over the values of `names`.
    this: Vec<Expr>,
    other: Vec<Expr>,
    /// Which parts must be equal, by place in `this` and `other`.
    pub(crate) equal: Vec<(usize, usize)>,
    /// What remains, over the parts of `this` and then of `other`: nothing
    /// if equal parts are all a condition asks.
    rest: Option<Expr>,
}

/// The kinds of values a link's formula is made of.
fn parse(
    formula: &str,
    names: &FormulaNames,
    this: impl Fn(&str) -> Result<FieldKind>,
    other: impl Fn(&str) -> Result<FieldKind>,
) -> Result<(Expr, FieldKind)> {
    let expression = Expression::parse_link(formula, |name| {
        let place = |names: &[String], name: &str| names.iter().position(|of| of == name);
        // Even places are the view's columns, odd ones the other dataset's.
        if let Some(name) = name.strip_prefix("this.") {
            if let Some(at) = place(&names.this, name) {
                return Ok((at * 2, this(name)?));
            }
        } else if let Some(name) = name.strip_prefix("other.") {
            if let Some(at) = place(&names.other, name) {
                return Ok((at * 2 + 1, other(name)?));
            }
        }
        bail!(
            "Say which dataset {name:?} is in: this.{name} for the row's, or other.{name} for \
             the linked one's"
        )
    })?;
    ensure!(
        expression.reductions.is_empty(),
        "A link's formula compares one row with another: it cannot use mean, sum, min, max or \
         count of a whole column"
    );
    let kind = expression.expr.kind()?;
    Ok((expression.expr, kind))
}

impl LinkFormula {
    pub(crate) fn condition(
        formula: &str,
        this: impl Fn(&str) -> Result<FieldKind>,
        other: impl Fn(&str) -> Result<FieldKind>,
    ) -> Result<Self> {
        let names = names(formula)?;
        let (expr, kind) = parse(formula, &names, this, other)?;
        ensure!(
            kind == FieldKind::Boolean,
            "The formula must be true or false for two rows, such as this.site == other.site"
        );
        ensure!(
            !names.this.is_empty() && !names.other.is_empty(),
            "The formula must compare a column of each dataset: name them this.column and \
             other.column"
        );
        let mut made = Self {
            names,
            this: Vec::new(),
            other: Vec::new(),
            equal: Vec::new(),
            rest: None,
        };
        let mut rest = None;
        for part in all_of(expr) {
            let part = match part {
                Expr::Binary("==", left, right) => match (sides(&left), sides(&right)) {
                    (Sides::This, Sides::Other) => {
                        made.look_up(*left, *right);
                        continue;
                    }
                    (Sides::Other, Sides::This) => {
                        made.look_up(*right, *left);
                        continue;
                    }
                    _ => Expr::Binary("==", left, right),
                },
                part => part,
            };
            let part = made.split(part)?;
            rest = Some(match rest {
                None => part,
                Some(rest) => Expr::Binary("&", Box::new(rest), Box::new(part)),
            });
        }
        made.rest = rest;
        made.number_parts();
        Ok(made)
    }

    pub(crate) fn measure(
        formula: &str,
        this: impl Fn(&str) -> Result<FieldKind>,
        other: impl Fn(&str) -> Result<FieldKind>,
    ) -> Result<Self> {
        let names = names(formula)?;
        let (expr, kind) = parse(formula, &names, this, other)?;
        ensure!(
            matches!(
                kind,
                FieldKind::Number | FieldKind::Record | FieldKind::Duration | FieldKind::Timestamp
            ),
            "What decides between matches must be a number, a duration or a datetime, such as \
             abs(this.time - other.time)"
        );
        ensure!(
            !names.other.is_empty(),
            "What decides between matches must read a column of the linked dataset, as \
             other.column"
        );
        let mut made = Self {
            names,
            this: Vec::new(),
            other: Vec::new(),
            equal: Vec::new(),
            rest: None,
        };
        made.rest = Some(made.split(expr)?);
        made.number_parts();
        Ok(made)
    }

    fn look_up(&mut self, this: Expr, other: Expr) {
        self.equal.push((self.this.len(), self.other.len()));
        self.this.push(own(this));
        self.other.push(own(other));
    }

    /// `expr` with each part that reads one row replaced by its place, even
    /// for the view's and odd for the other dataset's.
    fn split(&mut self, expr: Expr) -> Result<Expr> {
        let both = |made: &mut Self, expr: Box<Expr>| made.split(*expr).map(Box::new);
        Ok(match sides(&expr) {
            Sides::Neither => expr,
            Sides::This => {
                let kind = expr.kind()?;
                self.this.push(own(expr));
                Expr::Field((self.this.len() - 1) * 2, kind)
            }
            Sides::Other => {
                let kind = expr.kind()?;
                self.other.push(own(expr));
                Expr::Field((self.other.len() - 1) * 2 + 1, kind)
            }
            Sides::Both => match expr {
                Expr::Unary(op, input) => Expr::Unary(op, both(self, input)?),
                Expr::Math(name, math, input) => Expr::Math(name, math, both(self, input)?),
                Expr::ToDuration(unit, input) => Expr::ToDuration(unit, both(self, input)?),
                Expr::IsMissing(input) => Expr::IsMissing(both(self, input)?),
                Expr::Function(function, input) => {
                    ensure!(
                        !(function.reads_clock() && input.kind()? == FieldKind::Timestamp),
                        "{} of a datetime worked out from both datasets is on neither one's \
                         clock: give it a datetime of one of them",
                        function.name()
                    );
                    Expr::Function(function, both(self, input)?)
                }
                Expr::Binary(op, left, right) => {
                    Expr::Binary(op, both(self, left)?, both(self, right)?)
                }
                Expr::If(condition, yes, no) => {
                    Expr::If(both(self, condition)?, both(self, yes)?, both(self, no)?)
                }
                expr @ (Expr::Literal(_) | Expr::Field(..) | Expr::Reduction(..)) => expr,
            },
        })
    }

    /// Give the parts in what remains their places in a row of both.
    fn number_parts(&mut self) {
        let parts = self.this.len().max(self.other.len());
        let places: Vec<_> = (0..parts)
            .flat_map(|part| [part, self.this.len() + part])
            .collect();
        if let Some(rest) = &mut self.rest {
            rest.remap(&places);
        }
    }

    pub(crate) fn names(&self) -> &FormulaNames {
        &self.names
    }

    /// Whether anything is left to try on pairs of rows.
    pub(crate) fn has_rest(&self) -> bool {
        self.rest.is_some()
    }

    /// The parts that read the view's row, from the values of its columns
    /// named.
    pub(crate) fn this_parts(&self, values: &[Value], clock: Option<&Clock>) -> Vec<Value> {
        parts(&self.this, values, clock)
    }

    /// Likewise for a row of the other dataset.
    pub(crate) fn other_parts(&self, values: &[Value], clock: Option<&Clock>) -> Vec<Value> {
        parts(&self.other, values, clock)
    }

    /// The formula's value for two rows, by their parts, one after the
    /// other.
    pub(crate) fn value(&self, parts: &[Value]) -> Value {
        match &self.rest {
            Some(rest) => rest.eval(parts, &[], None),
            None => Value::Bool(true),
        }
    }
}

fn parts(exprs: &[Expr], values: &[Value], clock: Option<&Clock>) -> Vec<Value> {
    exprs
        .iter()
        .map(|expr| expr.eval(values, &[], clock))
        .collect()
}

/// The conditions that must all hold for `expr` to.
fn all_of(expr: Expr) -> Vec<Expr> {
    match expr {
        Expr::Binary("&", left, right) => {
            let mut all = all_of(*left);
            all.extend(all_of(*right));
            all
        }
        expr => vec![expr],
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Sides {
    Neither,
    This,
    Other,
    Both,
}

fn sides(expr: &Expr) -> Sides {
    let mut slots = BTreeSet::new();
    expr.slots(&mut slots);
    match (
        slots.iter().any(|slot| slot % 2 == 0),
        slots.iter().any(|slot| slot % 2 == 1),
    ) {
        (false, false) => Sides::Neither,
        (true, false) => Sides::This,
        (false, true) => Sides::Other,
        (true, true) => Sides::Both,
    }
}

/// An expression of one row over that row's values alone.
fn own(mut expr: Expr) -> Expr {
    let mut slots = BTreeSet::new();
    expr.slots(&mut slots);
    let last = slots.last().copied().unwrap_or(0);
    let places: Vec<_> = (0..=last).map(|slot| slot / 2).collect();
    expr.remap(&places);
    expr
}

/// A value to look up: none for a blank, which equals nothing.
pub(crate) fn key(value: &Value) -> Option<Value> {
    match value {
        Value::Missing => None,
        // Zero and minus zero are the same number.
        Value::Number(number) => Some(Value::Number(number + 0.0)),
        Value::Record(number) => Some(Value::Number(*number as f64)),
        value => Some(value.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FieldKind::*;

    fn kinds(name: &str) -> Result<FieldKind> {
        Ok(match name {
            "id" | "house id" => Text,
            "time" => Timestamp,
            "x" => Number,
            _ => bail!("no column {name:?}"),
        })
    }

    #[test]
    fn a_condition_looks_up_what_must_be_equal() -> Result<()> {
        let made = |formula: &str| LinkFormula::condition(formula, kinds, kinds);
        let formula = "lower(this.id) == lower(other.col('house id')) & this.x + 1 == other.x \
                       & (date(this.time) == date(other.time) \
                       | abs(this.time - other.time) < hours(3))";
        let condition = made(formula)?;
        assert_eq!(condition.equal, [(0, 0), (1, 1)]);
        assert!(condition.has_rest());
        assert_eq!(condition.names().other, ["house id", "x", "time"]);
        let hour = 3_600_000;
        let row = |id: &str, x: f64, time: i64| {
            [
                Value::Text(id.into()),
                Value::Number(x),
                Value::Timestamp(time * hour),
            ]
        };
        let this = condition.this_parts(&row("H1", 1.0, 23), None);
        assert_eq!(this[..2], [Value::Text("h1".into()), Value::Number(2.0)]);
        for (time, expected) in [(1, true), (25, true), (27, false)] {
            let other = condition.other_parts(&row("h1", 2.0, time), None);
            assert_eq!(
                condition.value(&[this.clone(), other].concat()),
                Value::Bool(expected),
                "{time}"
            );
        }
        // Only an equality that must hold is looked up.
        assert!(made("this.id == other.id | this.x == other.x")?
            .equal
            .is_empty());
        assert!(!made("other.id == this.id")?.has_rest());
        Ok(())
    }

    #[test]
    fn a_formula_says_what_is_wrong() {
        let error = |formula: &str| {
            let made = LinkFormula::condition(formula, kinds, kinds);
            format!("{:#}", made.err().unwrap())
        };
        for (formula, message) in [
            ("this.id == id", "Say which dataset \"id\" is in"),
            ("this.id == other.home", "no column \"home\""),
            ("this.id == 'H1'", "a column of each dataset"),
            ("this.x - other.x", "must be true or false"),
            ("this.x > mean(other.x)", "one row with another"),
            ("this. == other.x", "this. and other. need a column"),
            (
                "hour(this.time + (other.time - this.time)) == 3",
                "on neither one's clock",
            ),
        ] {
            let said = error(formula);
            assert!(said.contains(message), "{formula}: {said}");
        }
        let measure = |formula| LinkFormula::measure(formula, kinds, kinds);
        assert!(measure("abs(this.time - other.time)").is_ok());
        assert!(measure("other.x").is_ok());
        assert!(measure("this.x").is_err());
        assert!(measure("other.id").is_err());
    }

    #[test]
    fn sides_swap_but_not_in_quotes() {
        assert_eq!(
            swapped("this.id  == other.col('this.id') & contains(other.id, 'other.')"),
            "other.id  == this.col('this.id') & contains(this.id, 'other.')"
        );
    }
}
