//! Restricted table expressions. Only the tokens and functions below are executable.
use super::edited::Clock;
use crate::dataset::{FieldKind, Value};
use anyhow::{bail, ensure, Context, Result};
use regex::Regex;
use std::sync::LazyLock;

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"^(?:(?:this|other)\.|[a-zA-Z_][a-zA-Z_0-9]*|(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?|'(?:[^'\\]|\\['\\])*'|"(?:[^"\\]|\\["\\])*"|\*\*|==|!=|<=|>=|[+*/%<>&|~(),-])"#,
).unwrap()
});

pub(super) enum Expr {
    Literal(Value),
    Field(usize, FieldKind),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    /// A function of one number, by name.
    Math(&'static str, fn(f64) -> f64, Box<Expr>),
    /// A whole-column statistic, with the kind it gives (a number, or a
    /// duration for durations other than counts).
    Reduction(usize, FieldKind),
    /// `days(n)`, `hours(n)`, `minutes(n)` or `seconds(n)`: a duration of
    /// so many of that unit, in milliseconds.
    ToDuration(i64, Box<Expr>),
    /// `if(condition, value_if_true, value_if_false)`.
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `is_missing(value)`.
    IsMissing(Box<Expr>),
    /// A function of a datetime or of text, or between text and numbers.
    Function(Function, Box<Expr>),
}

/// The functions of one value whose other inputs, if any, are written in
/// the expression.
pub(super) enum Function {
    /// `date(datetime)`, as text such as `2026-01-05`.
    Date,
    /// `year`, `month`, `day`, `hour`, `minute` and `weekday`.
    Part(Part),
    Lower,
    Upper,
    Trim,
    /// `replace(text, 'from', 'to')`.
    Replace(String, String),
    /// `extract(text, 'pattern')`.
    Extract(Regex),
    /// `contains(text, 'part')`.
    Contains(String),
    /// `number(value)`.
    Number,
    /// `text(value)`.
    Text,
}

/// A part of a datetime, as the table's clock shows it.
#[derive(Clone, Copy)]
pub(super) enum Part {
    Year,
    Month,
    Day,
    Hour,
    Minute,
    /// 1 for Monday to 7 for Sunday.
    Weekday,
}

impl Function {
    /// The functions that take only a value.
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "date" => Self::Date,
            "year" => Self::Part(Part::Year),
            "month" => Self::Part(Part::Month),
            "day" => Self::Part(Part::Day),
            "hour" => Self::Part(Part::Hour),
            "minute" => Self::Part(Part::Minute),
            "weekday" => Self::Part(Part::Weekday),
            "lower" => Self::Lower,
            "upper" => Self::Upper,
            "trim" => Self::Trim,
            "number" => Self::Number,
            "text" => Self::Text,
            _ => return None,
        })
    }

    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Part(Part::Year) => "year",
            Self::Part(Part::Month) => "month",
            Self::Part(Part::Day) => "day",
            Self::Part(Part::Hour) => "hour",
            Self::Part(Part::Minute) => "minute",
            Self::Part(Part::Weekday) => "weekday",
            Self::Lower => "lower",
            Self::Upper => "upper",
            Self::Trim => "trim",
            Self::Replace(..) => "replace",
            Self::Extract(_) => "extract",
            Self::Contains(_) => "contains",
            Self::Number => "number",
            Self::Text => "text",
        }
    }

    /// Whether it reads a clock, so its result depends on the time zone.
    pub(super) fn reads_clock(&self) -> bool {
        matches!(self, Self::Date | Self::Part(_) | Self::Text)
    }

    /// What it gives from a value of `input`, if it takes one.
    fn kind(&self, input: FieldKind) -> Result<FieldKind> {
        let name = self.name();
        match self {
            Self::Date | Self::Part(_) => ensure!(
                input == FieldKind::Timestamp,
                "{name} takes a datetime, not {}. For a duration of so many days, hours or \
                 minutes, write days(1), hours(1) or minutes(1)",
                kind_name(input)
            ),
            Self::Lower
            | Self::Upper
            | Self::Trim
            | Self::Replace(..)
            | Self::Extract(_)
            | Self::Contains(_) => ensure!(
                input == FieldKind::Text,
                "{name} takes text, not {}; text() makes text of other values",
                kind_name(input)
            ),
            Self::Number => ensure!(
                !temporal_kind(input),
                "number takes text, a number or a true/false value. For a number of hours from \
                 a duration, divide by one hour: elapsed / hours(1)"
            ),
            Self::Text => {}
        }
        Ok(match self {
            Self::Part(_) | Self::Number => FieldKind::Number,
            Self::Contains(_) => FieldKind::Boolean,
            _ => FieldKind::Text,
        })
    }

    /// Its value for `value`, with a datetime as the table shows it. Text
    /// with nothing in it is a blank.
    fn apply(&self, value: Value) -> Value {
        let filled = |text: String| {
            if text.is_empty() {
                Value::Missing
            } else {
                Value::Text(text)
            }
        };
        match (self, value) {
            (_, Value::Missing) => Value::Missing,
            (Self::Date, Value::Timestamp(time)) => chrono::DateTime::from_timestamp_millis(time)
                .map_or(Value::Missing, |time| {
                    Value::Text(time.format("%Y-%m-%d").to_string())
                }),
            (Self::Part(part), Value::Timestamp(time)) => {
                use chrono::{Datelike, Timelike};
                chrono::DateTime::from_timestamp_millis(time).map_or(Value::Missing, |time| {
                    Value::Number(match part {
                        Part::Year => f64::from(time.year()),
                        Part::Month => f64::from(time.month()),
                        Part::Day => f64::from(time.day()),
                        Part::Hour => f64::from(time.hour()),
                        Part::Minute => f64::from(time.minute()),
                        Part::Weekday => f64::from(time.weekday().number_from_monday()),
                    })
                })
            }
            (Self::Lower, Value::Text(text)) => filled(text.to_lowercase()),
            (Self::Upper, Value::Text(text)) => filled(text.to_uppercase()),
            (Self::Trim, Value::Text(text)) => filled(text.trim().to_owned()),
            (Self::Replace(from, to), Value::Text(text)) => filled(text.replace(from, to)),
            (Self::Extract(pattern), Value::Text(text)) => pattern
                .captures(&text)
                .and_then(|found| found.get(1).or_else(|| found.get(0)))
                .map_or(Value::Missing, |found| filled(found.as_str().to_owned())),
            (Self::Contains(part), Value::Text(text)) => Value::Bool(text.contains(part)),
            (Self::Number, Value::Text(text)) => text.trim().parse().map_or(Value::Missing, finite),
            (Self::Number, Value::Bool(value)) => Value::Number(f64::from(u8::from(value))),
            (Self::Number, value) => number(&value).map_or(Value::Missing, finite),
            (Self::Text, value) => filled(match value {
                Value::Number(number) => number.to_string(),
                Value::Bool(value) => value.to_string(),
                Value::Duration(time) => crate::duration::display(time),
                value => super::display_view_value(value),
            }),
            _ => Value::Missing,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Reduce {
    Mean,
    Sum,
    Min,
    Max,
    Count,
}

pub(super) struct Expression {
    pub expr: Expr,
    pub reductions: Vec<(Reduce, Expr)>,
}

impl Expression {
    /// A function it uses whose result depends on the time zone, if any.
    pub fn reads_clock(&self) -> Option<&'static str> {
        fn find(expr: &Expr) -> Option<&'static str> {
            match expr {
                Expr::Function(function, input) => {
                    let time = input.kind().is_ok_and(|kind| kind == FieldKind::Timestamp);
                    (function.reads_clock() && time)
                        .then(|| function.name())
                        .or_else(|| find(input))
                }
                Expr::Unary(_, input)
                | Expr::Math(_, _, input)
                | Expr::ToDuration(_, input)
                | Expr::IsMissing(input) => find(input),
                Expr::Binary(_, left, right) => find(left).or_else(|| find(right)),
                Expr::If(condition, yes, no) => {
                    find(condition).or_else(|| find(yes)).or_else(|| find(no))
                }
                Expr::Literal(_) | Expr::Field(..) | Expr::Reduction(..) => None,
            }
        }
        let reductions = self.reductions.iter().map(|(_, expr)| expr);
        std::iter::once(&self.expr).chain(reductions).find_map(find)
    }

    pub fn parse(
        input: &str,
        resolve: impl Fn(&str) -> Result<(usize, FieldKind)>,
    ) -> Result<Self> {
        let tokens = tokens(input)?;
        ensure!(
            !tokens.iter().any(|token| is_side(token)),
            "this. and other. name a column's dataset only in a link's formula; write the \
             column's name alone"
        );
        Self::parse_link(input, resolve)
    }

    /// An expression whose columns are named `this.column` and
    /// `other.column`, with either as `this.col('column')`. `resolve` gets
    /// the name after `this.` or `other.`.
    pub fn parse_link(
        input: &str,
        resolve: impl Fn(&str) -> Result<(usize, FieldKind)>,
    ) -> Result<Self> {
        let tokens = tokens(input)?;
        let mut parser = Parser {
            tokens: tokens.into_iter().peekable(),
            resolve,
            reductions: Vec::new(),
        };
        let expr = parser.parse(0)?;
        ensure!(
            parser.tokens.peek().is_none(),
            "Unexpected token at the end of the expression"
        );
        Ok(Self {
            expr,
            reductions: parser.reductions,
        })
    }
}

fn tokens(input: &str) -> Result<Vec<&str>> {
    let mut tokens = Vec::new();
    let mut tail = input.trim_start();
    while !tail.is_empty() {
        let token = TOKEN
            .find(tail)
            .context("Unsupported token in column expression")?
            .as_str();
        tokens.push(token);
        ensure!(
            tokens.len() <= 256,
            "Column expressions support at most 256 tokens"
        );
        tail = tail[token.len()..].trim_start();
    }
    Ok(tokens)
}

fn is_side(token: &str) -> bool {
    matches!(token, "this." | "other.")
}

/// The column named by the tokens after `this.` or `other.`.
fn sided_name<'a>(tokens: &mut impl Iterator<Item = &'a str>) -> Result<String> {
    const USAGE: &str = "this. and other. need a column's name after them: this.site, or \
                         this.col('PM2.5') for a name with spaces or signs";
    let name = tokens.next().context(USAGE)?;
    ensure!(
        !is_side(name) && name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_'),
        USAGE
    );
    if name != "col" {
        return Ok(name.to_owned());
    }
    ensure!(tokens.next() == Some("("), USAGE);
    let quoted = tokens.next().context(USAGE)?;
    ensure!(
        quoted.starts_with(['\'', '"']) && tokens.next() == Some(")"),
        USAGE
    );
    unquote(quoted)
}

/// The columns a link's formula names, in order, each once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FormulaNames {
    pub(crate) this: Vec<String>,
    pub(crate) other: Vec<String>,
}

impl FormulaNames {
    pub(super) fn of(formula: &str) -> Result<Self> {
        ensure!(!formula.trim().is_empty(), "Enter the formula");
        let mut names = Self::default();
        let mut tokens = tokens(formula)?.into_iter();
        while let Some(token) = tokens.next() {
            let of = match token {
                "this." => &mut names.this,
                "other." => &mut names.other,
                _ => continue,
            };
            let name = sided_name(&mut tokens)?;
            if !of.contains(&name) {
                of.push(name);
            }
        }
        Ok(names)
    }
}

/// `formula` with `this.` for `other.` and the other way round. What cannot
/// be read stays as it is.
pub(super) fn with_sides_swapped(formula: &str) -> String {
    let mut swapped = String::new();
    let mut tail = formula;
    loop {
        let start = tail.len() - tail.trim_start().len();
        swapped.push_str(&tail[..start]);
        tail = &tail[start..];
        let Some(token) = TOKEN.find(tail) else {
            return swapped + tail;
        };
        swapped.push_str(match token.as_str() {
            "this." => "other.",
            "other." => "this.",
            token => token,
        });
        tail = &tail[token.end()..];
    }
}

struct Parser<'a, F> {
    tokens: std::iter::Peekable<std::vec::IntoIter<&'a str>>,
    resolve: F,
    reductions: Vec<(Reduce, Expr)>,
}

impl<F: Fn(&str) -> Result<(usize, FieldKind)>> Parser<'_, F> {
    fn expect(&mut self, expected: &str) -> Result<()> {
        ensure!(
            self.tokens.next() == Some(expected),
            "Expected {expected:?}"
        );
        Ok(())
    }

    fn parse(&mut self, min: u8) -> Result<Expr> {
        let token = self.tokens.next().context("Incomplete column expression")?;
        let mut left = match token {
            "(" => {
                let expr = self.parse(0)?;
                self.expect(")")?;
                expr
            }
            "+" => Expr::Unary("+", Box::new(self.parse(6)?)),
            "-" => Expr::Unary("-", Box::new(self.parse(6)?)),
            "~" => Expr::Unary("~", Box::new(self.parse(6)?)),
            "true" | "True" => Expr::Literal(Value::Bool(true)),
            "false" | "False" => Expr::Literal(Value::Bool(false)),
            text if text.starts_with(['\'', '"']) => Expr::Literal(Value::Text(unquote(text)?)),
            side if is_side(side) => {
                let name = sided_name(&mut self.tokens)?;
                let (index, kind) = (self.resolve)(&format!("{side}{name}"))?;
                Expr::Field(index, kind)
            }
            name if self.tokens.peek() == Some(&"(") => self.call(name)?,
            number if number.starts_with(|ch: char| ch.is_ascii_digit() || ch == '.') => {
                let number = number.parse::<f64>()?;
                ensure!(number.is_finite(), "Expected a finite number");
                Expr::Literal(Value::Number(number))
            }
            name if name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_') => {
                let (index, kind) = (self.resolve)(name)?;
                Expr::Field(index, kind)
            }
            _ => bail!("Expected a constant, column, or approved function"),
        };
        while let Some(op) = self.tokens.peek().and_then(|token| binary(token)) {
            let (op, precedence, next) = op;
            if precedence < min {
                break;
            }
            self.tokens.next();
            left = Expr::Binary(op, Box::new(left), Box::new(self.parse(next)?));
        }
        Ok(left)
    }

    fn call(&mut self, name: &str) -> Result<Expr> {
        self.expect("(")?;
        if name == "col" {
            let token = self
                .tokens
                .next()
                .context("col expects a quoted column name")?;
            ensure!(
                token.starts_with(['\'', '"']),
                "col expects a quoted column name"
            );
            let column = unquote(token)?;
            self.expect(")")?;
            let (index, kind) = (self.resolve)(&column)?;
            return Ok(Expr::Field(index, kind));
        }
        if name == "if" {
            const USAGE: &str =
                "if expects three values: if(condition, value_if_true, value_if_false)";
            let mut values = Vec::new();
            for separator in [",", ",", ")"] {
                ensure!(
                    !matches!(self.tokens.peek(), Some(&",") | Some(&")")),
                    USAGE
                );
                values.push(self.parse(0)?);
                ensure!(self.tokens.next() == Some(separator), USAGE);
            }
            let [condition, yes, no] = values.try_into().ok().context(USAGE)?;
            let expr = Expr::If(Box::new(condition), Box::new(yes), Box::new(no));
            expr.kind()?;
            return Ok(expr);
        }
        let usage = match name {
            "replace" => Some("replace expects a text and two quoted texts: replace(id, '-', '')"),
            "extract" => Some("extract expects a text and a quoted pattern: extract(id, '[0-9]+')"),
            "contains" => Some("contains expects a text and a quoted text: contains(id, 'H')"),
            _ => None,
        };
        if let Some(usage) = usage {
            ensure!(!matches!(self.tokens.peek(), Some(&")" | &",")), usage);
            let expr = self.parse(0)?;
            let mut quoted = || -> Result<String> {
                ensure!(self.tokens.next() == Some(","), usage);
                let token = self.tokens.next().context(usage)?;
                ensure!(token.starts_with(['\'', '"']), usage);
                unquote(token)
            };
            let first = quoted()?;
            let function = match name {
                "replace" => {
                    ensure!(!first.is_empty(), "replace needs a text to look for");
                    Function::Replace(first, quoted()?)
                }
                "extract" => Function::Extract(
                    Regex::new(&first).with_context(|| format!("{first:?} is not a pattern"))?,
                ),
                _ => Function::Contains(first),
            };
            ensure!(self.tokens.next() == Some(")"), usage);
            function.kind(expr.kind()?)?;
            return Ok(Expr::Function(function, Box::new(expr)));
        }
        let before = self.reductions.len();
        let expr = self.parse(0)?;
        ensure!(
            self.tokens.next() == Some(")"),
            "{name} expects one value inside its parentheses"
        );
        if name == "is_missing" {
            expr.kind()?;
            return Ok(Expr::IsMissing(Box::new(expr)));
        }
        if let Some(function) = Function::named(name) {
            function.kind(expr.kind()?)?;
            return Ok(Expr::Function(function, Box::new(expr)));
        }
        if let Some(reduce) = match name {
            "mean" => Some(Reduce::Mean),
            "sum" => Some(Reduce::Sum),
            "min" => Some(Reduce::Min),
            "max" => Some(Reduce::Max),
            "count" => Some(Reduce::Count),
            _ => None,
        } {
            ensure!(
                before == self.reductions.len(),
                "Aggregate functions cannot be nested"
            );
            let input = expr.kind()?;
            let kind = match reduce {
                Reduce::Count => FieldKind::Number,
                _ if input == FieldKind::Duration => FieldKind::Duration,
                _ => {
                    ensure!(
                        numeric(input),
                        "{name} requires numeric values or durations"
                    );
                    FieldKind::Number
                }
            };
            self.reductions.push((reduce, expr));
            return Ok(Expr::Reduction(before, kind));
        }
        let unit = match name {
            "days" => Some(crate::duration::DAY_MS),
            "hours" => Some(crate::duration::HOUR_MS),
            "minutes" => Some(crate::duration::MINUTE_MS),
            "seconds" => Some(crate::duration::SECOND_MS),
            _ => None,
        };
        if let Some(unit) = unit {
            let expr = Expr::ToDuration(unit, Box::new(expr));
            expr.kind()?;
            return Ok(expr);
        }
        let math: fn(f64) -> f64 = match name {
            "abs" => f64::abs,
            "sqrt" => f64::sqrt,
            "exp" => f64::exp,
            "ln" => f64::ln,
            "log10" => f64::log10,
            "round" => f64::round,
            "floor" => f64::floor,
            "ceil" => f64::ceil,
            "sin" => f64::sin,
            "cos" => f64::cos,
            "tan" => f64::tan,
            _ => bail!("Unknown column function {name:?}"),
        };
        let name = match name {
            "abs" => "abs",
            _ => "math",
        };
        Ok(Expr::Math(name, math, Box::new(expr)))
    }
}

fn binary(token: &str) -> Option<(&'static str, u8, u8)> {
    let (name, precedence) = match token {
        "|" => ("|", 1),
        "&" => ("&", 2),
        "==" => ("==", 3),
        "!=" => ("!=", 3),
        "<" => ("<", 3),
        "<=" => ("<=", 3),
        ">" => (">", 3),
        ">=" => (">=", 3),
        "+" => ("+", 4),
        "-" => ("-", 4),
        "*" => ("*", 5),
        "/" => ("/", 5),
        "%" => ("%", 5),
        "**" => return Some(("**", 7, 7)),
        _ => return None,
    };
    Some((name, precedence, precedence + 1))
}

/// The text inside a quoted token, with `\'`, `\"` and `\\` escapes resolved.
fn unquote(token: &str) -> Result<String> {
    let mut chars = token[1..token.len() - 1].chars();
    let mut text = String::new();
    while let Some(ch) = chars.next() {
        text.push(if ch == '\\' {
            chars.next().context("Invalid escaped text")?
        } else {
            ch
        });
    }
    Ok(text)
}

fn numeric(kind: FieldKind) -> bool {
    matches!(kind, FieldKind::Number | FieldKind::Record)
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => Some(*n),
        Value::Record(n) => Some(*n as f64),
        _ => None,
    }
}

fn finite(value: f64) -> Value {
    if value.is_finite() {
        Value::Number(value)
    } else {
        Value::Missing
    }
}

fn temporal_kind(kind: FieldKind) -> bool {
    matches!(kind, FieldKind::Duration | FieldKind::Timestamp)
}

fn is_temporal(value: &Value) -> bool {
    matches!(value, Value::Duration(_) | Value::Timestamp(_))
}

fn kind_name(kind: FieldKind) -> &'static str {
    match kind {
        FieldKind::Duration => "a duration",
        FieldKind::Timestamp => "a datetime",
        FieldKind::Number | FieldKind::Record => "a number",
        FieldKind::Boolean => "a true/false value",
        FieldKind::Text => "text",
    }
}

/// What arithmetic gives: numbers from numbers; with durations and datetimes,
/// datetime ± duration = datetime, datetime − datetime = duration,
/// duration ± duration = duration, duration × or ÷ number = duration, and
/// duration ÷ duration = number.
fn arithmetic_kind(op: &str, left: FieldKind, right: FieldKind) -> Result<FieldKind> {
    use FieldKind::{Duration as D, Timestamp as T};
    Ok(match (op, left, right) {
        (_, a, b) if numeric(a) && numeric(b) => FieldKind::Number,
        ("+", FieldKind::Text, FieldKind::Text) => FieldKind::Text,
        ("+", T, D) | ("+", D, T) | ("-", T, D) => T,
        ("-", T, T) | ("+" | "-", D, D) => D,
        ("*", D, n) | ("*", n, D) | ("/", D, n) if numeric(n) => D,
        ("/", D, D) => FieldKind::Number,
        _ if temporal_kind(left) || temporal_kind(right) => bail!(
            "{op} cannot combine {} and {}. Durations add to and subtract from datetimes and \
             durations, multiply and divide by numbers, and divide by durations to give numbers, \
             such as elapsed / hours(1)",
            kind_name(left),
            kind_name(right)
        ),
        ("+", FieldKind::Text, _) | ("+", _, FieldKind::Text) => bail!(
            "+ joins text to text, or adds numeric values; text() makes text of a number, and \
             number() a number of text"
        ),
        _ => bail!("Arithmetic requires numeric operands"),
    })
}

/// A duration of `millis` scaled by `factor`, to the nearest millisecond.
fn scaled(millis: i64, factor: f64) -> Value {
    crate::duration::from_units(factor, millis).map_or(Value::Missing, Value::Duration)
}

/// Arithmetic with a duration or datetime on either side, as `arithmetic_kind`
/// allows it; results out of range or not finite are missing.
fn temporal(op: &str, left: &Value, right: &Value) -> Value {
    use Value::{Duration as D, Timestamp as T};
    let missing = Value::Missing;
    match (op, left, right) {
        ("+", T(time), D(span)) | ("+", D(span), T(time)) => {
            time.checked_add(*span).map_or(missing, T)
        }
        ("-", T(time), D(span)) => time.checked_sub(*span).map_or(missing, T),
        ("-", T(a), T(b)) => a.checked_sub(*b).map_or(missing, D),
        ("+", D(a), D(b)) => a.checked_add(*b).map_or(missing, D),
        ("-", D(a), D(b)) => a.checked_sub(*b).map_or(missing, D),
        ("/", D(a), D(b)) => finite(*a as f64 / *b as f64),
        ("*", D(span), n) | ("*", n, D(span)) => {
            number(n).map_or(missing, |factor| scaled(*span, factor))
        }
        ("/", D(span), n) => number(n)
            .filter(|divisor| *divisor != 0.0)
            .map_or(missing, |divisor| scaled(*span, 1.0 / divisor)),
        _ => missing,
    }
}

/// Two texts, one after the other.
fn joined(op: &str, left: &Value, right: &Value) -> Value {
    match (op, left, right) {
        ("+", Value::Text(left), Value::Text(right)) => Value::Text(format!("{left}{right}")),
        _ => Value::Missing,
    }
}

/// The value of `input` as the table shows it: datetimes are instants while
/// one source's rows are worked out, with the `clock` they are shown on.
fn shown(input: &Expr, value: Value, clock: Option<&Clock>) -> Value {
    match (clock, input) {
        (None, _) => value,
        (Some(clock), Expr::Field(slot, _)) => clock.shown_at(*slot, value),
        (Some(clock), _) => clock.shown(value),
    }
}

/// A statistic's value as the kind it gives: durations are summarised in
/// milliseconds.
fn reduced(value: &Value, kind: FieldKind) -> Value {
    match (kind, value) {
        (FieldKind::Duration, Value::Number(millis)) => {
            crate::duration::from_units(*millis, 1).map_or(Value::Missing, Value::Duration)
        }
        (_, value) => value.clone(),
    }
}

impl Expr {
    pub fn kind(&self) -> Result<FieldKind> {
        Ok(match self {
            Self::Literal(Value::Bool(_)) => FieldKind::Boolean,
            Self::Literal(Value::Text(_)) => FieldKind::Text,
            Self::IsMissing(expr) => {
                expr.kind()?;
                FieldKind::Boolean
            }
            Self::If(condition, yes, no) => {
                ensure!(
                    condition.kind()? == FieldKind::Boolean,
                    "The first value of if must be a true/false condition, such as x > 0"
                );
                match (yes.kind()?, no.kind()?) {
                    (a, b) if numeric(a) && numeric(b) => FieldKind::Number,
                    (a, b)
                        if a == b
                            && matches!(
                                a,
                                FieldKind::Boolean
                                    | FieldKind::Duration
                                    | FieldKind::Timestamp
                                    | FieldKind::Text
                            ) =>
                    {
                        a
                    }
                    _ => bail!(
                        "The two results of if must be alike: both numbers, both true/false \
                         values, both text, both durations or both datetimes"
                    ),
                }
            }
            Self::Literal(Value::Duration(_)) => FieldKind::Duration,
            Self::Literal(Value::Timestamp(_)) => FieldKind::Timestamp,
            Self::Literal(_) => FieldKind::Number,
            Self::Reduction(_, kind) => *kind,
            Self::ToDuration(_, expr) => {
                ensure!(
                    numeric(expr.kind()?),
                    "days, hours, minutes and seconds take a number, such as hours(2). For a \
                     number of hours from a duration, divide by one hour: elapsed / hours(1)"
                );
                FieldKind::Duration
            }
            Self::Field(_, kind) => *kind,
            Self::Function(function, input) => function.kind(input.kind()?)?,
            Self::Unary("~", expr) => {
                ensure!(
                    expr.kind()? == FieldKind::Boolean,
                    "~ requires a boolean operand"
                );
                FieldKind::Boolean
            }
            Self::Unary(_, expr) | Self::Math("abs", _, expr)
                if expr.kind()? == FieldKind::Duration =>
            {
                FieldKind::Duration
            }
            Self::Unary(_, expr) | Self::Math(_, _, expr) => {
                ensure!(numeric(expr.kind()?), "Expected a numeric operand");
                FieldKind::Number
            }
            Self::Binary(op, left, right) => {
                let (left, right) = (left.kind()?, right.kind()?);
                match *op {
                    "&" | "|" => {
                        ensure!(
                            left == FieldKind::Boolean && right == FieldKind::Boolean,
                            "& and | require boolean operands"
                        );
                        FieldKind::Boolean
                    }
                    "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                        ensure!(
                            left == right || (numeric(left) && numeric(right)),
                            "Compare values of compatible types"
                        );
                        FieldKind::Boolean
                    }
                    op => arithmetic_kind(op, left, right)?,
                }
            }
        })
    }

    pub fn eval(&self, row: &[Value], scalars: &[Value], clock: Option<&Clock>) -> Value {
        match self {
            Self::Literal(value) => value.clone(),
            Self::Field(index, _) => row[*index].clone(),
            Self::Reduction(index, kind) => reduced(&scalars[*index], *kind),
            Self::Function(function, input) => {
                function.apply(shown(input, input.eval(row, scalars, clock), clock))
            }
            Self::ToDuration(unit, expr) => number(&expr.eval(row, scalars, clock))
                .and_then(|amount| crate::duration::from_units(amount, *unit))
                .map_or(Value::Missing, Value::Duration),
            Self::IsMissing(expr) => Value::Bool(expr.eval(row, scalars, clock) == Value::Missing),
            Self::If(condition, yes, no) => {
                // Only the chosen branch is evaluated, so the other cannot spoil the result.
                let chosen = match condition.eval(row, scalars, clock) {
                    Value::Bool(true) => yes,
                    Value::Bool(false) => no,
                    _ => return Value::Missing,
                };
                match chosen.eval(row, scalars, clock) {
                    Value::Record(n) => Value::Number(n as f64),
                    value => value,
                }
            }
            Self::Unary(op, expr) => {
                let value = expr.eval(row, scalars, clock);
                match (*op, value) {
                    ("~", Value::Bool(value)) => Value::Bool(!value),
                    ("-", Value::Duration(millis)) => {
                        millis.checked_neg().map_or(Value::Missing, Value::Duration)
                    }
                    ("+", Value::Duration(millis)) => Value::Duration(millis),
                    ("-", value) => number(&value).map_or(Value::Missing, |n| finite(-n)),
                    ("+", value) => number(&value).map_or(Value::Missing, finite),
                    _ => Value::Missing,
                }
            }
            Self::Math(_, fun, expr) => match expr.eval(row, scalars, clock) {
                // abs is the one function of a duration.
                Value::Duration(millis) => {
                    millis.checked_abs().map_or(Value::Missing, Value::Duration)
                }
                value => number(&value).map_or(Value::Missing, |n| finite(fun(n))),
            },
            Self::Binary(op, left, right) => {
                let (left, right) = (
                    left.eval(row, scalars, clock),
                    right.eval(row, scalars, clock),
                );
                if left == Value::Missing || right == Value::Missing {
                    return Value::Missing;
                }
                let numbers = number(&left).zip(number(&right));
                let order = || {
                    numbers.map_or_else(|| left.cmp(&right), |(a, b)| a.partial_cmp(&b).unwrap())
                };
                match *op {
                    "==" => Value::Bool(order().is_eq()),
                    "!=" => Value::Bool(!order().is_eq()),
                    "<" => Value::Bool(order().is_lt()),
                    "<=" => Value::Bool(!order().is_gt()),
                    ">" => Value::Bool(order().is_gt()),
                    ">=" => Value::Bool(!order().is_lt()),
                    "&" | "|" => match (left, right) {
                        (Value::Bool(a), Value::Bool(b)) => {
                            Value::Bool(if *op == "&" { a & b } else { a | b })
                        }
                        _ => Value::Missing,
                    },
                    op if matches!((&left, &right), (Value::Text(_), Value::Text(_))) => {
                        joined(op, &left, &right)
                    }
                    op if is_temporal(&left) || is_temporal(&right) => temporal(op, &left, &right),
                    op => numbers.map_or(Value::Missing, |(a, b)| {
                        finite(match op {
                            "+" => a + b,
                            "-" => a - b,
                            "*" => a * b,
                            "/" => a / b,
                            "%" => a % b,
                            "**" => a.powf(b),
                            _ => unreachable!(),
                        })
                    }),
                }
            }
        }
    }
}

pub(super) struct Summary {
    operation: Reduce,
    count: u64,
    value: f64,
}

impl Expression {
    /// The input slots used outside whole-column statistics.
    pub fn outer_slots(&self) -> std::collections::BTreeSet<usize> {
        fn collect(expr: &Expr, slots: &mut std::collections::BTreeSet<usize>) {
            match expr {
                Expr::Field(slot, _) => {
                    slots.insert(*slot);
                }
                Expr::Unary(_, input)
                | Expr::Math(_, _, input)
                | Expr::ToDuration(_, input)
                | Expr::Function(_, input)
                | Expr::IsMissing(input) => collect(input, slots),
                Expr::Binary(_, lhs, rhs) => {
                    collect(lhs, slots);
                    collect(rhs, slots);
                }
                Expr::If(condition, yes, no) => {
                    collect(condition, slots);
                    collect(yes, slots);
                    collect(no, slots);
                }
                Expr::Literal(_) | Expr::Reduction(..) => {}
            }
        }
        let mut slots = std::collections::BTreeSet::new();
        collect(&self.expr, &mut slots);
        slots
    }
}

impl Summary {
    pub fn new(operation: Reduce) -> Self {
        Self {
            operation,
            count: 0,
            value: 0.0,
        }
    }

    pub fn update(&mut self, value: Value) {
        if matches!(value, Value::Missing) {
            return;
        }
        self.count += 1;
        let value = match value {
            Value::Duration(millis) => Some(millis as f64),
            value => number(&value),
        };
        if let Some(value) = value {
            self.value = match self.operation {
                Reduce::Min if self.count > 1 => self.value.min(value),
                Reduce::Max if self.count > 1 => self.value.max(value),
                Reduce::Min | Reduce::Max => value,
                _ => self.value + value,
            };
        }
    }

    pub fn finish(self) -> Value {
        match self.operation {
            Reduce::Count => Value::Number(self.count as f64),
            _ if self.count == 0 => Value::Missing,
            Reduce::Mean => finite(self.value / self.count as f64),
            _ => finite(self.value),
        }
    }
}

impl Expr {
    pub(super) fn remap(&mut self, slots: &[usize]) {
        match self {
            Self::Field(index, _) => *index = slots[*index],
            Self::Unary(_, expr)
            | Self::Math(_, _, expr)
            | Self::ToDuration(_, expr)
            | Self::Function(_, expr)
            | Self::IsMissing(expr) => expr.remap(slots),
            Self::Binary(_, a, b) => {
                a.remap(slots);
                b.remap(slots);
            }
            Self::If(condition, yes, no) => {
                condition.remap(slots);
                yes.remap(slots);
                no.remap(slots);
            }
            Self::Literal(_) | Self::Reduction(..) => {}
        }
    }
}

impl Expr {
    pub(super) fn slots(&self, needed: &mut std::collections::BTreeSet<usize>) {
        match self {
            Self::Field(index, _) => {
                needed.insert(*index);
            }
            Self::Unary(_, expr)
            | Self::Math(_, _, expr)
            | Self::ToDuration(_, expr)
            | Self::Function(_, expr)
            | Self::IsMissing(expr) => expr.slots(needed),
            Self::Binary(_, left, right) => {
                left.slots(needed);
                right.slots(needed);
            }
            Self::If(condition, yes, no) => {
                condition.slots(needed);
                yes.slots(needed);
                no.slots(needed);
            }
            Self::Literal(_) | Self::Reduction(..) => {}
        }
    }
}

impl Expr {
    pub(super) fn eval_columns(
        &self,
        columns: &[polars::prelude::Column],
        scalars: &[Value],
        len: usize,
        clock: Option<&Clock>,
    ) -> Result<polars::prelude::Column> {
        use super::columnar::{constant, dtype, finite};
        use polars::prelude::{
            BooleanChunked, ChunkApply, ChunkCompareEq, ChunkCompareIneq, Column, DataType,
            Float64Chunked, Int64Chunked, IntoColumn,
        };
        let evaluate = |expr: &Expr| expr.eval_columns(columns, scalars, len, clock);
        let number = |column: Column| column.cast(&DataType::Float64);
        // Durations and datetimes, row by row with the row evaluator's rules.
        let rowwise = |inputs: &[(&Expr, Column)],
                       out: FieldKind,
                       apply: &dyn Fn(&[Value]) -> Value|
         -> Result<Column> {
            let kinds = inputs
                .iter()
                .map(|(expr, _)| expr.kind())
                .collect::<Result<Vec<_>>>()?;
            let mut values = Vec::with_capacity(len);
            let mut row = vec![Value::Missing; inputs.len()];
            for index in 0..len {
                for ((slot, (_, column)), kind) in row.iter_mut().zip(inputs).zip(&kinds) {
                    *slot = super::columnar::value(column, index, *kind)?;
                }
                values.push(apply(&row));
            }
            Ok(super::columnar::from_values(values.into_iter(), out))
        };
        match self {
            Self::Literal(value) => Ok(constant(value, len)),
            Self::Field(index, kind) => Ok(columns[*index].cast(&dtype(*kind))?),
            Self::Reduction(index, FieldKind::Duration) => Ok(constant(
                &reduced(&scalars[*index], FieldKind::Duration),
                len,
            )
            .cast(&DataType::Int64)?),
            Self::Reduction(index, _) => Ok(number(constant(&scalars[*index], len))?),
            Self::ToDuration(unit, expr) => Ok(number(evaluate(expr)?)?
                .f64()?
                .into_iter()
                .map(|amount| crate::duration::from_units(amount?, *unit))
                .collect::<Int64Chunked>()
                .into_column()),
            Self::IsMissing(expr) => Ok(evaluate(expr)?.is_null().into_column()),
            Self::Function(function, input) => {
                let inputs = [(&**input, evaluate(input)?)];
                rowwise(&inputs, self.kind()?, &|row| {
                    function.apply(shown(input, row[0].clone(), clock))
                })
            }
            Self::If(condition, yes, no) if yes.kind()? == FieldKind::Text => {
                let inputs = [
                    (&**condition, evaluate(condition)?),
                    (&**yes, evaluate(yes)?),
                    (&**no, evaluate(no)?),
                ];
                rowwise(&inputs, FieldKind::Text, &|row| match row[0] {
                    Value::Bool(true) => row[1].clone(),
                    Value::Bool(false) => row[2].clone(),
                    _ => Value::Missing,
                })
            }
            Self::If(condition, yes, no) => {
                let condition = evaluate(condition)?;
                let condition = condition.bool()?;
                let (a, b) = (evaluate(yes)?, evaluate(no)?);
                // A missing condition gives a missing result; otherwise take the chosen row.
                let pick = |c: Option<bool>| c.map(|c| if c { 0 } else { 1 });
                if temporal_kind(yes.kind()?) {
                    let (a, b) = (a.cast(&DataType::Int64)?, b.cast(&DataType::Int64)?);
                    let values: Int64Chunked = condition
                        .into_iter()
                        .zip(a.i64()?.into_iter().zip(b.i64()?))
                        .map(|(c, (a, b))| pick(c).and_then(|i| [a, b][i]))
                        .collect();
                    Ok(values.into_column())
                } else if numeric(yes.kind()?) {
                    let (a, b) = (number(a)?, number(b)?);
                    let values: Float64Chunked = condition
                        .into_iter()
                        .zip(a.f64()?.into_iter().zip(b.f64()?))
                        .map(|(c, (a, b))| pick(c).and_then(|i| [a, b][i]))
                        .collect();
                    finite(values)
                } else {
                    let values: BooleanChunked = condition
                        .into_iter()
                        .zip(a.bool()?.into_iter().zip(b.bool()?))
                        .map(|(c, (a, b))| pick(c).and_then(|i| [a, b][i]))
                        .collect();
                    Ok(values.into_column())
                }
            }
            Self::Unary("~", expr) => Ok((!evaluate(expr)?.bool()?).into_column()),
            Self::Unary(op, expr) | Self::Math(op, _, expr)
                if expr.kind()? == FieldKind::Duration =>
            {
                let values = evaluate(expr)?.cast(&DataType::Int64)?;
                Ok(values
                    .i64()?
                    .into_iter()
                    .map(|millis| match *op {
                        "-" => millis?.checked_neg(),
                        "abs" => millis?.checked_abs(),
                        _ => millis,
                    })
                    .collect::<Int64Chunked>()
                    .into_column())
            }
            Self::Unary(op, expr) => {
                let values = number(evaluate(expr)?)?;
                let values = values.f64()?;
                finite(if *op == "-" {
                    values.apply_values(|n| -n)
                } else {
                    values.clone()
                })
            }
            Self::Math(_, function, expr) => {
                finite(number(evaluate(expr)?)?.f64()?.apply_values(*function))
            }
            Self::Binary(op, left, right)
                if !matches!(*op, "&" | "|" | "==" | "!=" | "<" | "<=" | ">" | ">=")
                    && (temporal_kind(left.kind()?) || temporal_kind(right.kind()?)) =>
            {
                let inputs = [(&**left, evaluate(left)?), (&**right, evaluate(right)?)];
                rowwise(&inputs, self.kind()?, &|row| match row {
                    [Value::Missing, _] | [_, Value::Missing] => Value::Missing,
                    [a, b] => temporal(op, a, b),
                    _ => unreachable!("two operands"),
                })
            }
            Self::Binary("+", left, right) if left.kind()? == FieldKind::Text => {
                let inputs = [(&**left, evaluate(left)?), (&**right, evaluate(right)?)];
                rowwise(&inputs, FieldKind::Text, &|row| {
                    joined("+", &row[0], &row[1])
                })
            }
            Self::Binary(op, left, right) => {
                let mut a = evaluate(left)?;
                let mut b = evaluate(right)?;
                if numeric(left.kind()?) {
                    a = number(a)?;
                    b = number(b)?;
                }
                let compared = match *op {
                    "&" | "|" => {
                        let result = if *op == "&" { (&a & &b)? } else { (&a | &b)? };
                        // The expression language propagates either missing operand.
                        if a.null_count() == 0 && b.null_count() == 0 {
                            return Ok(result);
                        }
                        let valid = &a.is_not_null() & &b.is_not_null();
                        return Ok(result
                            .bool()?
                            .into_iter()
                            .zip(&valid)
                            .map(|(value, valid)| value.filter(|_| valid == Some(true)))
                            .collect::<BooleanChunked>()
                            .into_column());
                    }
                    "==" => a
                        .as_materialized_series()
                        .equal(b.as_materialized_series())?,
                    "!=" => a
                        .as_materialized_series()
                        .not_equal(b.as_materialized_series())?,
                    "<" => a.as_materialized_series().lt(b.as_materialized_series())?,
                    "<=" => a
                        .as_materialized_series()
                        .lt_eq(b.as_materialized_series())?,
                    ">" => a.as_materialized_series().gt(b.as_materialized_series())?,
                    ">=" => a
                        .as_materialized_series()
                        .gt_eq(b.as_materialized_series())?,
                    op => {
                        let result =
                            match op {
                                "+" => (&a + &b)?,
                                "-" => (&a - &b)?,
                                "*" => (&a * &b)?,
                                "/" => (&a / &b)?,
                                "%" | "**" => {
                                    // Use Rust's remainder and power semantics for saved expressions.
                                    let values: Float64Chunked =
                                        a.f64()?
                                            .into_iter()
                                            .zip(b.f64()?)
                                            .map(|(a, b)| {
                                                a.zip(b).map(|(a, b)| {
                                                    if op == "%" {
                                                        a % b
                                                    } else {
                                                        a.powf(b)
                                                    }
                                                })
                                            })
                                            .collect();
                                    return finite(values);
                                }
                                _ => unreachable!("validated expression operator"),
                            };
                        return finite(result.f64()?.clone());
                    }
                };
                Ok(compared.into_column())
            }
        }
    }
}

impl Expression {
    pub(super) fn slot_kinds(&self) -> std::collections::BTreeMap<usize, FieldKind> {
        let mut kinds = std::collections::BTreeMap::new();
        Self::collect(&self.expr, &mut kinds);
        for (_, reduction) in &self.reductions {
            Self::collect(reduction, &mut kinds);
        }
        kinds
    }

    /// Record the slots `expr` reads, with their kinds, into `kinds`.
    fn collect(expr: &Expr, kinds: &mut std::collections::BTreeMap<usize, FieldKind>) {
        match expr {
            Expr::Field(slot, kind) => {
                kinds.insert(*slot, *kind);
            }
            Expr::Unary(_, input)
            | Expr::Math(_, _, input)
            | Expr::ToDuration(_, input)
            | Expr::Function(_, input)
            | Expr::IsMissing(input) => Self::collect(input, kinds),
            Expr::Binary(_, lhs, rhs) => {
                Self::collect(lhs, kinds);
                Self::collect(rhs, kinds);
            }
            Expr::If(condition, yes, no) => {
                Self::collect(condition, kinds);
                Self::collect(yes, kinds);
                Self::collect(no, kinds);
            }
            Expr::Literal(_) | Expr::Reduction(..) => {}
        }
    }
}

impl Summary {
    pub(super) fn update_column(&mut self, column: &polars::prelude::Column) -> Result<()> {
        if matches!(self.operation, Reduce::Count) {
            self.count += (column.len() - column.null_count()) as u64;
        } else {
            use polars::prelude::DataType;
            for value in column
                .cast(&DataType::Float64)?
                .f64()?
                .into_iter()
                .flatten()
            {
                self.update(Value::Number(value));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::columnar;
    use FieldKind as K;
    use Value::{Bool, Duration, Missing, Number, Record, Text, Timestamp};

    #[test]
    fn columnar_operators_match_saved_row_expression_semantics() -> Result<()> {
        let names = [
            ("x", K::Number),
            ("y", K::Number),
            ("flag", K::Boolean),
            ("label", K::Text),
            ("other", K::Text),
            ("date", K::Timestamp),
            ("later", K::Timestamp),
            ("record", K::Record),
            ("span", K::Duration),
        ];
        let rows = [
            vec![
                Number(-5.0),
                Number(3.0),
                Bool(false),
                Text("a".into()),
                Text("b".into()),
                Timestamp(1),
                Timestamp(2),
                Record(7),
                Duration(3_600_000),
            ],
            vec![
                Number(0.0),
                Number(0.0),
                Bool(true),
                Missing,
                Text("b".into()),
                Missing,
                Timestamp(0),
                Record(1),
                Duration(-90_000),
            ],
            vec![
                Missing,
                Number(2.0),
                Bool(true),
                Text("b".into()),
                Text("b".into()),
                Timestamp(2),
                Timestamp(1),
                Missing,
                Missing,
            ],
            vec![
                Number(2.0),
                Number(-2.0),
                Missing,
                Text("é".into()),
                Text("z".into()),
                Timestamp(3),
                Timestamp(3),
                Record(2),
                Duration(0),
            ],
        ];
        let columns: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(slot, &(_, kind))| {
                columnar::from_values(rows.iter().map(|row| row[slot].clone()), kind)
            })
            .collect();
        for source in [
            "x + 4 - y / 3 * 2",
            "x / y",
            "x % y",
            "x ** y",
            "sqrt(x)",
            "-y",
            "x < y",
            "x != y",
            "record == y",
            "label >= other",
            "label == other",
            "date < later",
            "~flag",
            "flag <= (x < y)",
            "flag & (x > 0)",
            "flag | (x > 0)",
            "~flag & true",
            "x - mean(x)",
            "count(flag)",
            "label == 'b'",
            "'b' == label",
            "other != 'b'",
            "label < \"c\"",
            "label == 'it\\'s'",
            "if(flag, x, y)",
            "if(x > 0, x, 0)",
            "if(y == 0, 0, x / y)",
            "if(y != 0, x / y, -1)",
            "if(flag, record, x)",
            "if(flag, x > 0, false)",
            "if(x > 0, 1, if(x < 0, -1, 0))",
            "if(if(flag, true, false), 1, 2) * 3",
            "is_missing(x)",
            "is_missing(label)",
            "is_missing(x / y)",
            "~is_missing(flag) & flag",
            "if(is_missing(x), y, x)",
            "if(label == 'b', x, y)",
            "if(x > mean(x), 1, 0)",
            "mean(if(flag, x, 0))",
            "sum(if(is_missing(x), 1, 0))",
            "count(if(flag, y, x))",
            "later - date",
            "date + span",
            "span + date",
            "date - span",
            "span + span",
            "span - hours(1)",
            "span * 2",
            "2.5 * span",
            "span / 4",
            "span / 0",
            "span / hours(1)",
            "span / span",
            "-span",
            "abs(span)",
            "span > minutes(30)",
            "span == seconds(0)",
            "if(flag, span, days(1))",
            "if(flag, date, later)",
            "mean(span)",
            "span - mean(span)",
            "max(span) - min(span)",
            "sum(span) / count(span)",
            "hours(x)",
            "date - hours(y)",
            "is_missing(span)",
            "date(date)",
            "hour(date) + minute(later) / 60",
            "weekday(date) >= 6",
            "date(date) == date(later)",
            "upper(label)",
            "trim(label + ' ') + '-' + text(x)",
            "replace(label, 'a', '')",
            "extract(other, '[a-c]')",
            "contains(other, 'b') & flag",
            "number(text(x)) + number(flag)",
            "number(label)",
            "text(date) + text(span)",
            "if(flag, label, 'none')",
            "if(is_missing(label), other, label)",
            "count(lower(label))",
            "mean(hour(later))",
        ] {
            let expression = Expression::parse(source, |field| {
                let index = names
                    .iter()
                    .position(|&(name, _)| name == field)
                    .context("unknown test field")?;
                Ok((index, names[index].1))
            })?;
            let mut scalars = Vec::new();
            for (op, expr) in &expression.reductions {
                let mut rowwise = Summary::new(*op);
                for row in &rows {
                    rowwise.update(expr.eval(row, &[], None));
                }
                let mut columnwise = Summary::new(*op);
                columnwise.update_column(&expr.eval_columns(&columns, &[], rows.len(), None)?)?;
                let scalar = columnwise.finish();
                assert_eq!(scalar, rowwise.finish(), "{source}");
                scalars.push(scalar);
            }
            let result = expression
                .expr
                .eval_columns(&columns, &scalars, rows.len(), None)?;
            for (index, row) in rows.iter().enumerate() {
                assert_eq!(
                    columnar::value(&result, index, expression.expr.kind()?)?,
                    expression.expr.eval(row, &scalars, None),
                    "{source}, row {index}"
                );
            }
        }
        Ok(())
    }

    fn parse(source: &str) -> Result<Expression> {
        let names = [
            ("x", K::Number),
            ("flag", K::Boolean),
            ("label", K::Text),
            ("if", K::Number),
            ("is_missing", K::Boolean),
        ];
        Expression::parse(source, |field| {
            let index = names
                .iter()
                .position(|&(name, _)| name == field)
                .with_context(|| format!("Unknown column {field:?}"))?;
            Ok((index, names[index].1))
        })
    }

    fn refused(source: &str) -> String {
        match parse(source).and_then(|expression| expression.expr.kind()) {
            Ok(_) => panic!("{source} was accepted"),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn if_and_is_missing_check_their_values() {
        assert!(refused("if(x, 1, 2)").contains("true/false condition"));
        assert!(refused("if(label, 1, 2)").contains("true/false condition"));
        for mixed in [
            "if(flag, 1, true)",
            "if(flag, label, 1)",
            "if(flag, x > 0, 'b')",
        ] {
            assert!(
                refused(mixed).contains("The two results of if must be alike"),
                "{mixed}"
            );
        }
        for wrong in ["if(flag, 1)", "if(flag, 1, 2, 3)", "if(flag)", "if()"] {
            assert!(
                refused(wrong).contains("if expects three values"),
                "{wrong}"
            );
        }
        assert!(refused("is_missing(x, 1)").contains("is_missing expects one value"));
        assert!(refused("abs(x, 1)").contains("abs expects one value"));
        assert!(refused("label == 1").contains("compatible types"));
        assert!(refused("x + 'a'").contains("numeric"));
        assert!(refused("mean(if(flag, mean(x), 0))").contains("cannot be nested"));
        assert!(refused("'PTFE'(x)").contains("Unexpected token"));
    }

    #[test]
    fn durations_combine_with_datetimes_and_numbers_only_as_time_does() -> Result<()> {
        let names = [
            ("x", K::Number),
            ("date", K::Timestamp),
            ("later", K::Timestamp),
            ("span", K::Duration),
        ];
        let parse = |source: &str| {
            Expression::parse(source, |field| {
                let index = names
                    .iter()
                    .position(|&(name, _)| name == field)
                    .context("unknown")?;
                Ok((index, names[index].1))
            })
            .and_then(|expression| expression.expr.kind().map(|kind| (expression, kind)))
        };
        for (source, kind) in [
            ("later - date", K::Duration),
            ("date + span", K::Timestamp),
            ("span / hours(1)", K::Number),
            ("span * x", K::Duration),
            ("mean(span)", K::Duration),
            ("count(span)", K::Number),
            ("abs(-span)", K::Duration),
        ] {
            assert!(parse(source)?.1 == kind, "{source}");
        }
        for (source, message) in [
            ("date + later", "+ cannot combine a datetime and a datetime"),
            ("span * span", "* cannot combine a duration and a duration"),
            ("span + 1", "+ cannot combine a duration and a number"),
            ("x - date", "- cannot combine a number and a datetime"),
            ("1 / span", "/ cannot combine a number and a duration"),
            ("hours(span)", "divide by one hour: elapsed / hours(1)"),
            ("sqrt(span)", "Expected a numeric operand"),
            ("if(x > 0, span, 1)", "must be alike"),
        ] {
            let error = parse(source).err().map(|error| error.to_string());
            assert!(
                error
                    .as_deref()
                    .is_some_and(|error| error.contains(message)),
                "{source}: {error:?}"
            );
        }
        // An hour and a half, and a day after a datetime, to the millisecond.
        let row = [
            Number(1.5),
            Timestamp(0),
            Timestamp(86_400_000),
            Duration(0),
        ];
        let value = |source: &str| parse(source).unwrap().0.expr.eval(&row, &[], None);
        assert_eq!(value("hours(x)"), Duration(5_400_000));
        assert_eq!(value("(later - date) / hours(1)"), Number(24.0));
        assert_eq!(value("date + days(1) == later"), Bool(true));
        assert_eq!(value("hours(x) / 4"), Duration(1_350_000));
        Ok(())
    }

    #[test]
    fn if_uses_only_the_chosen_value() -> Result<()> {
        let row = |x: Value, flag: Value| [x, flag, Missing, Missing, Missing];
        let safe = parse("if(x == 0, 0, 1 / x)")?;
        assert_eq!(
            safe.expr.eval(&row(Number(0.0), Missing), &[], None),
            Number(0.0)
        );
        assert_eq!(
            safe.expr.eval(&row(Number(4.0), Missing), &[], None),
            Number(0.25)
        );
        assert_eq!(safe.expr.eval(&row(Missing, Missing), &[], None), Missing);
        let fill = parse("if(flag, x, 5)")?;
        assert_eq!(
            fill.expr.eval(&row(Missing, Bool(false)), &[], None),
            Number(5.0)
        );
        assert_eq!(
            fill.expr.eval(&row(Missing, Bool(true)), &[], None),
            Missing
        );
        assert_eq!(
            fill.expr.eval(&row(Number(1.0), Missing), &[], None),
            Missing
        );
        Ok(())
    }

    #[test]
    fn new_function_names_leave_columns_reachable() -> Result<()> {
        // Columns named like the new functions still resolve when not called.
        let expression = parse("col('if') + if")?;
        assert!(expression.expr.kind()? == K::Number);
        assert_eq!(
            expression.outer_slots().into_iter().collect::<Vec<_>>(),
            [3]
        );
        let expression = parse("is_missing & col('is_missing')")?;
        assert!(expression.expr.kind()? == K::Boolean);
        let expression = parse("if(is_missing(label), if, x)")?;
        assert!(expression.expr.kind()? == K::Number);
        assert_eq!(
            expression.outer_slots().into_iter().collect::<Vec<_>>(),
            [0, 2, 3]
        );
        let row = [Number(1.0), Bool(true), Missing, Number(9.0), Bool(false)];
        assert_eq!(expression.expr.eval(&row, &[], None), Number(9.0));
        Ok(())
    }

    #[test]
    fn text_literals_compare_exactly() -> Result<()> {
        let row = |label: &str| {
            [
                Number(0.0),
                Bool(true),
                Text(label.into()),
                Missing,
                Missing,
            ]
        };
        let expression = parse("label == 'PTFE'")?;
        assert_eq!(expression.expr.eval(&row("PTFE"), &[], None), Bool(true));
        assert_eq!(expression.expr.eval(&row("ptfe"), &[], None), Bool(false));
        assert_eq!(expression.expr.eval(&row("PTFE "), &[], None), Bool(false));
        let expression = parse(r#"label == "it's \"quoted\"""#)?;
        assert_eq!(
            expression.expr.eval(&row(r#"it's "quoted""#), &[], None),
            Bool(true)
        );
        let missing = [Number(0.0), Bool(true), Missing, Missing, Missing];
        assert_eq!(
            parse("label != 'off'")?.expr.eval(&missing, &[], None),
            Missing
        );
        assert_eq!(
            parse("is_missing(label)")?.expr.eval(&missing, &[], None),
            Bool(true)
        );
        Ok(())
    }

    #[test]
    fn functions_read_dates_and_tidy_text() -> Result<()> {
        let names = [
            ("time", K::Timestamp),
            ("id", K::Text),
            ("x", K::Number),
            ("span", K::Duration),
        ];
        let parse = |source: &str| {
            Expression::parse(source, |field| {
                let index = names
                    .iter()
                    .position(|&(name, _)| name == field)
                    .context("unknown")?;
                Ok((index, names[index].1))
            })
            .and_then(|expression| expression.expr.kind().map(|_| expression))
        };
        // Sunday 11 January 2026, 23:58.
        let row = [
            Timestamp(1_768_175_880_000),
            Text(" hh-007 ".into()),
            Number(7.0),
            Duration(0),
        ];
        for (source, expected) in [
            ("date(time)", Text("2026-01-11".into())),
            ("date(time + minutes(2))", Text("2026-01-12".into())),
            ("year(time) * 100 + month(time)", Number(202_601.0)),
            ("day(time)", Number(11.0)),
            ("hour(time)", Number(23.0)),
            ("minute(time)", Number(58.0)),
            ("weekday(time)", Number(7.0)),
            ("upper(trim(id))", Text("HH-007".into())),
            ("replace(lower(trim(id)), '-', '')", Text("hh007".into())),
            ("extract(id, '[0-9]+')", Text("007".into())),
            ("extract(id, '([a-z]+)-')", Text("hh".into())),
            ("extract(id, '[A-Z]')", Missing),
            ("number(extract(id, '[0-9]+')) == x", Bool(true)),
            ("contains(id, '-0')", Bool(true)),
            ("'HH' + text(x)", Text("HH7".into())),
            ("trim('  ')", Missing),
            ("number(id)", Missing),
        ] {
            assert_eq!(
                parse(source)?.expr.eval(&row, &[], None),
                expected,
                "{source}"
            );
        }
        for (source, message) in [
            ("hour(span)", "hour takes a datetime, not a duration"),
            ("day(1)", "write days(1)"),
            ("lower(x)", "lower takes text, not a number"),
            ("number(span)", "divide by one hour"),
            ("replace(id, '-')", "replace expects"),
            ("replace(id, id, 'a')", "replace expects"),
            ("extract(id, '[')", "is not a pattern"),
            ("contains()", "contains expects"),
            ("id + 1", "text() makes text of a number"),
            ("id * id", "Arithmetic requires numeric operands"),
        ] {
            let error = parse(source).err().map(|error| format!("{error:#}"));
            assert!(
                error
                    .as_deref()
                    .is_some_and(|error| error.contains(message)),
                "{source}: {error:?}"
            );
        }
        assert_eq!(parse("text(x) + date(time)")?.reads_clock(), Some("date"));
        assert_eq!(parse("text(x)")?.reads_clock(), None);
        Ok(())
    }
}
