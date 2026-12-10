//! How a plot's components look: colours, text, line widths and dashes. A
//! setting left unset keeps the automatic look, or one inherited from all
//! text, so a plot without a style draws as it always has. Whether a
//! component is shown, and where, is set elsewhere.
use crate::plot_view::PlotFont;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A colour and its opacity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub rgb: [u8; 3],
    pub alpha: u8,
}

impl Color {
    pub const fn opaque(rgb: [u8; 3]) -> Self {
        Self { rgb, alpha: 255 }
    }

    /// The opacity, from 0 to 1.
    pub fn opacity(self) -> f64 {
        f64::from(self.alpha) / 255.0
    }

    /// `#rrggbb`, or `#rrggbbaa` when not opaque.
    pub fn hex(self) -> String {
        let [r, g, b] = self.rgb;
        if self.alpha == 255 {
            format!("#{r:02x}{g:02x}{b:02x}")
        } else {
            format!("#{r:02x}{g:02x}{b:02x}{:02x}", self.alpha)
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let digits = text.trim().strip_prefix('#')?;
        if !digits.is_ascii() || !matches!(digits.len(), 6 | 8) {
            return None;
        }
        let byte = |index: usize| u8::from_str_radix(&digits[index..index + 2], 16).ok();
        Some(Self {
            rgb: [byte(0)?, byte(2)?, byte(4)?],
            alpha: if digits.len() == 8 { byte(6)? } else { 255 },
        })
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.hex())
    }
}

impl schemars::JsonSchema for Color {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Color".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "pattern": "^#([0-9a-fA-F]{6}|[0-9a-fA-F]{8})$",
            "description": "A colour such as #1f77b4, with optional alpha digits."
        })
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| {
            serde::de::Error::custom(format!("{text:?} is not a colour such as #1f77b4"))
        })
    }
}

/// A line width in pixels, kept to tenths so settings compare exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Width(u32);

impl Width {
    pub const RANGE: std::ops::RangeInclusive<f64> = 0.1..=20.0;

    pub fn from_pixels(pixels: f64) -> Self {
        Self((pixels.clamp(*Self::RANGE.start(), *Self::RANGE.end()) * 10.0).round() as u32)
    }

    pub fn pixels(self) -> f64 {
        f64::from(self.0) / 10.0
    }
}

impl Serialize for Width {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.pixels())
    }
}

impl schemars::JsonSchema for Width {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Width".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "number",
            "minimum": 0.1,
            "maximum": 20.0,
            "description": "A line width in pixels."
        })
    }
}

impl<'de> Deserialize<'de> for Width {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_pixels(f64::deserialize(deserializer)?))
    }
}

macro_rules! choice {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            #[default]
            $($variant),+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn label(self) -> &'static str {
                match self {
                    $(Self::$variant => $label),+
                }
            }
        }
    };
}

choice! {
    /// A line's dash pattern.
    Dash {
        Solid => "Solid",
        Dashed => "Dashed",
        Dotted => "Dotted",
        DashDot => "Dash-dot",
        LongDash => "Long dash",
    }
}

impl Dash {
    /// On and off lengths, in line widths, repeated along the line, as
    /// Matplotlib's dash patterns; empty for a solid line.
    pub fn pattern(self) -> &'static [f64] {
        match self {
            Self::Solid => &[],
            Self::Dashed => &[3.7, 1.6],
            Self::Dotted => &[1.0, 1.65],
            Self::DashDot => &[6.4, 1.6, 1.0, 1.6],
            Self::LongDash => &[8.0, 3.0],
        }
    }
}

choice! {
    /// How tick labels run.
    Rotation { Horizontal => "Horizontal", Vertical => "Vertical" }
}

choice! {
    /// The colours series take in turn.
    Palette {
        Default => "Default (Tableau 10)",
        OkabeIto => "Okabe–Ito (colour-blind safe)",
        Greyscale => "Greyscale",
        Viridis => "Viridis",
    }
}

/// The default palette: Matplotlib's Tableau 10 colour cycle.
pub const TABLEAU: [[u8; 3]; 10] = [
    [31, 119, 180],
    [255, 127, 14],
    [44, 160, 44],
    [214, 39, 40],
    [148, 103, 189],
    [140, 86, 75],
    [227, 119, 194],
    [127, 127, 127],
    [188, 189, 34],
    [23, 190, 207],
];

/// Okabe and Ito's palette, told apart with any common colour vision
/// deficiency; black comes last as it reads like the axes.
pub const OKABE_ITO: [[u8; 3]; 8] = [
    [230, 159, 0],
    [86, 180, 233],
    [0, 158, 115],
    [240, 228, 66],
    [0, 114, 178],
    [213, 94, 0],
    [204, 121, 167],
    [0, 0, 0],
];

impl Palette {
    /// Whether colours run in order along a scale, spread over however many
    /// series there are, rather than taking turns.
    pub fn sequential(self) -> bool {
        matches!(self, Self::Greyscale | Self::Viridis)
    }

    /// The colours taken in turn, for a palette that takes turns.
    pub fn cycle(self) -> &'static [[u8; 3]] {
        match self {
            Self::OkabeIto => &OKABE_ITO,
            _ => &TABLEAU,
        }
    }

    /// The colour of series `rank` of `count` along a sequential palette:
    /// from near-black, which keeps black medians and error bars visible on
    /// it, to a light grey; or along Viridis short of its palest yellow,
    /// which is hard to see on white.
    pub fn along(self, rank: usize, count: usize) -> [u8; 3] {
        let t = if count < 2 {
            0.0
        } else {
            rank as f64 / (count - 1) as f64
        };
        match self {
            Self::Greyscale => {
                let level = (40.0 + t * 145.0).round() as u8;
                [level; 3]
            }
            _ => crate::colormap::Colormap::Viridis.color(t * 0.85),
        }
    }
}

choice! {
    /// A scatter marker's shape.
    Marker {
        Circle => "Circle",
        Square => "Square",
        Triangle => "Triangle",
        Diamond => "Diamond",
        Cross => "Cross (×)",
        Plus => "Plus (+)",
    }
}

/// How a series' marks look: its line, markers or filled shapes, and its
/// legend entry. Unset, each takes the setting for all series, then the
/// plot type's own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct SeriesLook {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<Width>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dash: Option<Dash>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker: Option<Marker>,
    /// Marker radius, in pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker_size: Option<u32>,
    /// Opacity in percent: of markers, filled bars, boxes and bins, or
    /// lines.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opacity: Option<u32>,
    /// The legend's wording for the series; empty for the automatic name.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
}

impl SeriesLook {
    pub const MARKER_SIZE: std::ops::RangeInclusive<u32> = 1..=30;
    pub const OPACITY: std::ops::RangeInclusive<u32> = 0..=100;

    /// Each setting from this look, or else from `fallback`.
    pub fn or(&self, fallback: &Self) -> Self {
        Self {
            color: self.color.or(fallback.color),
            width: self.width.or(fallback.width),
            dash: self.dash.or(fallback.dash),
            marker: self.marker.or(fallback.marker),
            marker_size: self.marker_size.or(fallback.marker_size),
            opacity: self.opacity.or(fallback.opacity),
            label: if self.label.trim().is_empty() {
                fallback.label.clone()
            } else {
                self.label.clone()
            },
        }
    }
}

/// How the series look: a palette and settings for all of them, and each
/// series' own, by its automatic legend name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct SeriesStyle {
    #[serde(skip_serializing_if = "is_default")]
    pub palette: Palette,
    /// Settings for every series; its label is not used.
    #[serde(skip_serializing_if = "is_default")]
    pub all: SeriesLook,
    /// Each series' own settings, by its automatic legend name. A series
    /// the plot no longer draws keeps its settings until removed.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub each: std::collections::BTreeMap<String, SeriesLook>,
    /// Legend entries in this order, by automatic name; others follow in
    /// their automatic order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    /// The opacity of bands around lines, in percent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub band_opacity: Option<u32>,
    /// The edges of bars, histogram bins and boxes.
    #[serde(skip_serializing_if = "is_default")]
    pub outline: LineLook,
}

impl SeriesStyle {
    /// The settings of the series named `key`, filled in from those for all
    /// series.
    pub fn look(&self, key: &str) -> SeriesLook {
        let all = SeriesLook {
            label: String::new(),
            ..self.all.clone()
        };
        self.each.get(key).map_or(all.clone(), |own| own.or(&all))
    }

    /// `keys` in legend order: those placed first in the order they were
    /// placed, then the rest as they come.
    pub fn ordered<'a>(&self, keys: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
        let mut keys: Vec<&str> = keys.into_iter().collect();
        keys.sort_by_key(|key| {
            self.order
                .iter()
                .position(|placed| placed == key)
                .unwrap_or(usize::MAX)
        });
        keys
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// How a piece of text looks. Unset, the font and colour are those of all
/// text and the size is the component's own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct TextLook {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<PlotFont>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    #[serde(skip_serializing_if = "is_default")]
    pub bold: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub italic: bool,
}

impl TextLook {
    pub const SIZE: std::ops::RangeInclusive<u32> = 6..=72;
}

/// How a line looks. Unset, it keeps the component's own colour, width and
/// dash.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct LineLook {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<Width>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dash: Option<Dash>,
}

/// How numbers on an axis are written. Unset, they are rounded to what
/// tells the ticks apart, with large and small numbers in scientific
/// notation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct NumberFormat {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u8>,
    /// Group thousands with commas, as in 12,500.
    #[serde(skip_serializing_if = "is_default")]
    pub thousands: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub scientific: bool,
}

impl NumberFormat {
    pub const DECIMALS: std::ops::RangeInclusive<u8> = 0..=10;

    pub fn is_automatic(&self) -> bool {
        *self == Self::default()
    }

    /// The number written this way, or by `automatic` when nothing is set.
    pub fn format(&self, value: f64, automatic: impl Fn(f64) -> String) -> String {
        if self.scientific {
            let decimals = usize::from(self.decimals.unwrap_or(2));
            return format!("{value:.decimals$e}");
        }
        let text = match self.decimals {
            Some(decimals) => {
                let decimals = usize::from(decimals);
                // No "-0" for a value that rounds to zero.
                let text = format!("{value:.decimals$}");
                if text
                    .trim_start_matches('-')
                    .chars()
                    .all(|c| c == '0' || c == '.')
                {
                    text.trim_start_matches('-').to_owned()
                } else {
                    text
                }
            }
            None => automatic(value),
        };
        if self.thousands {
            group_thousands(&text)
        } else {
            text
        }
    }
}

/// Commas between the thousands of a number's whole part, leaving scientific
/// notation as it is.
fn group_thousands(text: &str) -> String {
    if text.contains(['e', 'E']) {
        return text.to_owned();
    }
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let (whole, fraction) = match rest.find('.') {
        Some(index) => rest.split_at(index),
        None => (rest, ""),
    };
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{sign}{grouped}{fraction}")
}

/// Typed text with its escapes turned into what they stand for: `\n` a new
/// line, `\t` a tab (four spaces), `\\` a backslash, and `\u00B2` or
/// `\u{B2}` the character with that Unicode code, such as ². Any other
/// backslash, or an escape that names no character, stays as typed.
pub fn unescape(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let (replacement, used) = match after.chars().next() {
            Some('n') => (Some("\n".to_owned()), 1),
            Some('t') => (Some("    ".to_owned()), 1),
            Some('\\') => (Some("\\".to_owned()), 1),
            Some('u') => {
                let code = &after[1..];
                let (digits, used) = if let Some(braced) = code.strip_prefix('{') {
                    match braced.find('}') {
                        Some(end) => (&braced[..end], end + 3),
                        None => ("", 0),
                    }
                } else {
                    let end = code
                        .char_indices()
                        .take(4)
                        .take_while(|(_, c)| c.is_ascii_hexdigit())
                        .count();
                    (if end == 4 { &code[..4] } else { "" }, 5)
                };
                match u32::from_str_radix(digits, 16)
                    .ok()
                    .and_then(char::from_u32)
                {
                    Some(character) if !digits.is_empty() => (Some(character.to_string()), used),
                    _ => (None, 0),
                }
            }
            _ => (None, 0),
        };
        match replacement {
            Some(replacement) => {
                out.push_str(&replacement);
                rest = &after[used..];
            }
            None => {
                out.push('\\');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// An axis: its line, tick marks, tick labels and title.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct AxisStyle {
    #[serde(skip_serializing_if = "is_default")]
    pub line: LineLook,
    #[serde(skip_serializing_if = "is_default")]
    pub ticks: LineLook,
    /// Tick mark length in pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tick_length: Option<u32>,
    #[serde(skip_serializing_if = "is_default")]
    pub labels: TextLook,
    #[serde(skip_serializing_if = "is_default")]
    pub numbers: NumberFormat,
    /// A date and time format for datetime tick labels, such as `%d %b
    /// %H:%M`; empty for the automatic labels.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub date_format: String,
    #[serde(skip_serializing_if = "is_default")]
    pub rotation: Rotation,
    /// The axis title's text; empty for the automatic title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_text: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub title: TextLook,
    /// Tick labels' own wording, by the label as drawn, such as "Kitchen" or
    /// "10"; a label without one keeps the automatic text.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub tick_labels: std::collections::BTreeMap<String, String>,
}

impl AxisStyle {
    /// The wording drawn for a tick labelled `label`: its own, with escapes
    /// such as `\n` turned into what they stand for, or the label itself.
    pub fn tick_label(&self, label: &str) -> String {
        match self.tick_labels.get(label).map(|text| text.trim()) {
            Some(text) if !label.is_empty() && !text.is_empty() => unescape(text),
            _ => label.to_owned(),
        }
    }
}

impl AxisStyle {
    pub const TICK_LENGTH: std::ops::RangeInclusive<u32> = 0..=30;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct CanvasStyle {
    /// The whole figure's background.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub figure: Option<Color>,
    /// The background inside the axes; unset, the figure's shows through.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plot_area: Option<Color>,
    #[serde(skip_serializing_if = "is_default")]
    pub frame: LineLook,
    #[serde(skip_serializing_if = "is_default")]
    pub major_grid: LineLook,
    #[serde(skip_serializing_if = "is_default")]
    pub minor_grid: LineLook,
}

/// The font and colour of all text, unless a piece of text sets its own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct BaseText {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<PlotFont>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct TitleStyle {
    /// The plot's title; empty for none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "is_default")]
    pub look: TextLook,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct LegendStyle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<Color>,
    #[serde(skip_serializing_if = "is_default")]
    pub border: LineLook,
    #[serde(skip_serializing_if = "is_default")]
    pub entries: TextLook,
    /// The length of each entry's key, in pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_length: Option<u32>,
}

impl LegendStyle {
    pub const KEY_LENGTH: std::ops::RangeInclusive<u32> = 4..=120;
}

/// A marker that is not a series' own, such as a box's outliers: its edge,
/// fill, shape and size.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct PointLook {
    /// The edge's colour.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    /// The inside's colour; a transparent fill leaves the marker hollow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker: Option<Marker>,
    /// Radius in pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u32>,
}

/// A box plot's parts besides the box itself, which takes its series' style.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct BoxStyle {
    /// The whiskers and their caps.
    #[serde(skip_serializing_if = "is_default")]
    pub whiskers: LineLook,
    #[serde(skip_serializing_if = "is_default")]
    pub median: LineLook,
    #[serde(skip_serializing_if = "is_default")]
    pub outliers: PointLook,
    #[serde(skip_serializing_if = "is_default")]
    pub means: PointLook,
}

/// A scatter plot's lines besides its points, and the summary of its fits.
/// A fit or agreement line left without a colour takes its series'.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ScatterStyle {
    #[serde(skip_serializing_if = "is_default")]
    pub fit: LineLook,
    /// Y = X, or no difference in an agreement plot.
    #[serde(skip_serializing_if = "is_default")]
    pub identity: LineLook,
    /// The mean difference in an agreement plot.
    #[serde(skip_serializing_if = "is_default")]
    pub bias: LineLook,
    /// The limits of agreement.
    #[serde(skip_serializing_if = "is_default")]
    pub limits: LineLook,
    #[serde(skip_serializing_if = "is_default")]
    pub summary: TextLook,
}

/// A heatmap's colour bar: its frame and ticks, labels and title.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ColorBarStyle {
    #[serde(skip_serializing_if = "is_default")]
    pub frame: LineLook,
    #[serde(skip_serializing_if = "is_default")]
    pub labels: TextLook,
    #[serde(skip_serializing_if = "is_default")]
    pub numbers: NumberFormat,
    #[serde(skip_serializing_if = "is_default")]
    pub title: TextLook,
}

/// A heatmap's cells and colour bar.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct HeatmapStyle {
    /// Unset, the colour map set under Components in older views.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colormap: Option<crate::colormap::Colormap>,
    /// Lines between the cells; none unless set.
    #[serde(skip_serializing_if = "is_default")]
    pub edges: LineLook,
    /// The values written in the cells; unset, dark on light cells and light
    /// on dark.
    #[serde(skip_serializing_if = "is_default")]
    pub values: TextLook,
    #[serde(skip_serializing_if = "is_default")]
    pub color_bar: ColorBarStyle,
}

/// Every reference line and range: each keeps its own colour and dash,
/// set with its value under References.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ReferenceStyle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<Width>,
    /// The labels; unset, in each line's colour.
    #[serde(skip_serializing_if = "is_default")]
    pub labels: TextLook,
    /// A range's shading, in percent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range_opacity: Option<u32>,
}

/// How every component of a plot looks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct PlotStyle {
    #[serde(skip_serializing_if = "is_default")]
    pub text: BaseText,
    #[serde(skip_serializing_if = "is_default")]
    pub canvas: CanvasStyle,
    #[serde(skip_serializing_if = "is_default")]
    pub title: TitleStyle,
    #[serde(skip_serializing_if = "is_default")]
    pub x_axis: AxisStyle,
    #[serde(skip_serializing_if = "is_default")]
    pub y_axis: AxisStyle,
    /// The date the ticks share, under the right end of a datetime axis.
    #[serde(skip_serializing_if = "is_default")]
    pub date_offset: TextLook,
    #[serde(skip_serializing_if = "is_default")]
    pub legend: LegendStyle,
    #[serde(skip_serializing_if = "is_default")]
    pub panel_titles: TextLook,
    #[serde(skip_serializing_if = "is_default")]
    pub series: SeriesStyle,
    #[serde(skip_serializing_if = "is_default")]
    pub boxes: BoxStyle,
    #[serde(skip_serializing_if = "is_default")]
    pub scatter: ScatterStyle,
    #[serde(skip_serializing_if = "is_default")]
    pub heatmap: HeatmapStyle,
    #[serde(skip_serializing_if = "is_default")]
    pub references: ReferenceStyle,
    /// A combined figure's (a), (b) labels; not used by a plot alone.
    #[serde(skip_serializing_if = "is_default")]
    pub part_labels: TextLook,
}

impl PlotStyle {
    /// The style's look alone, without the words that belong to one plot:
    /// its title, axis titles, tick label wording, and each series' own
    /// settings and order, which name its series.
    pub fn without_words(&self) -> Self {
        Self::default().with_words_of_into(self.clone())
    }

    /// This style's look with `words`'s words: title, axis titles, tick
    /// label wording, and each series' own settings and order.
    pub fn with_words_of(&self, words: &Self) -> Self {
        words.clone().with_words_of_into(self.clone())
    }

    /// `look` with this style's words.
    fn with_words_of_into(self, mut look: Self) -> Self {
        look.title.text = self.title.text;
        look.x_axis.title_text = self.x_axis.title_text;
        look.x_axis.tick_labels = self.x_axis.tick_labels;
        look.y_axis.title_text = self.y_axis.title_text;
        look.y_axis.tick_labels = self.y_axis.tick_labels;
        look.series.each = self.series.each;
        look.series.order = self.series.order;
        look
    }
}

/// Settings laid over others, as a figure's style over each of its plots':
/// each setting made here wins, and each left unset takes the other's.
pub trait Over {
    fn over(&self, under: &Self) -> Self;
}

impl<T: Clone> Over for Option<T> {
    fn over(&self, under: &Self) -> Self {
        self.clone().or_else(|| under.clone())
    }
}

impl Over for bool {
    fn over(&self, under: &Self) -> Self {
        *self || *under
    }
}

impl Over for String {
    fn over(&self, under: &Self) -> Self {
        if self.trim().is_empty() {
            under.clone()
        } else {
            self.clone()
        }
    }
}

impl<T: Clone + PartialEq> Over for Vec<T> {
    fn over(&self, under: &Self) -> Self {
        if self.is_empty() {
            under.clone()
        } else {
            self.clone()
        }
    }
}

/// Tick labels' wordings: a figure's, laid over a plot's, win for the labels
/// they name; the plot's own name the rest.
impl Over for std::collections::BTreeMap<String, String> {
    fn over(&self, under: &Self) -> Self {
        let mut merged = under.clone();
        for (label, text) in self {
            if !text.trim().is_empty() {
                merged.insert(label.clone(), text.clone());
            }
        }
        merged
    }
}

impl Over for std::collections::BTreeMap<String, SeriesLook> {
    fn over(&self, under: &Self) -> Self {
        let mut merged = under.clone();
        for (key, look) in self {
            let laid = look.over(under.get(key).unwrap_or(&SeriesLook::default()));
            merged.insert(key.clone(), laid);
        }
        merged
    }
}

/// Choices whose default means "not set".
macro_rules! over_by_default {
    ($($name:ty),* $(,)?) => {$(
        impl Over for $name {
            fn over(&self, under: &Self) -> Self {
                if *self == Self::default() { *under } else { *self }
            }
        }
    )*};
}
over_by_default!(Rotation, Palette);

macro_rules! over_fields {
    ($($name:ident { $($field:ident),* $(,)? })*) => {$(
        impl Over for $name {
            fn over(&self, under: &Self) -> Self {
                Self { $($field: self.$field.over(&under.$field)),* }
            }
        }
    )*};
}
over_fields! {
    LineLook { color, width, dash }
    TextLook { font, size, color, bold, italic }
    NumberFormat { decimals, thousands, scientific }
    AxisStyle {
        line, ticks, tick_length, labels, numbers, date_format, rotation, title_text, title,
        tick_labels
    }
    CanvasStyle { figure, plot_area, frame, major_grid, minor_grid }
    BaseText { font, color }
    TitleStyle { text, look }
    LegendStyle { fill, border, entries, key_length }
    SeriesLook { color, width, dash, marker, marker_size, opacity, label }
    SeriesStyle { palette, all, each, order, band_opacity, outline }
    PointLook { color, fill, marker, size }
    BoxStyle { whiskers, median, outliers, means }
    ScatterStyle { fit, identity, bias, limits, summary }
    ColorBarStyle { frame, labels, numbers, title }
    HeatmapStyle { colormap, edges, values, color_bar }
    ReferenceStyle { width, labels, range_opacity }
    PlotStyle {
        text, canvas, title, x_axis, y_axis, date_offset, legend, panel_titles, series, boxes,
        scatter, heatmap, references, part_labels
    }
}

impl PlotStyle {
    pub fn validate(&self) -> anyhow::Result<()> {
        let looks = [
            ("Plot title", &self.title.look),
            ("X tick labels", &self.x_axis.labels),
            ("X axis title", &self.x_axis.title),
            ("Y tick labels", &self.y_axis.labels),
            ("Y axis title", &self.y_axis.title),
            ("Date offset label", &self.date_offset),
            ("Legend entries", &self.legend.entries),
            ("Panel titles", &self.panel_titles),
            ("Fit summary", &self.scatter.summary),
            ("Cell values", &self.heatmap.values),
            ("Colour bar labels", &self.heatmap.color_bar.labels),
            ("Colour bar title", &self.heatmap.color_bar.title),
            ("Reference labels", &self.references.labels),
            ("Part labels", &self.part_labels),
        ];
        for (name, look) in looks {
            if let Some(size) = look.size {
                anyhow::ensure!(
                    TextLook::SIZE.contains(&size),
                    "{name}: enter a text size from {} to {}",
                    TextLook::SIZE.start(),
                    TextLook::SIZE.end()
                );
            }
        }
        for (name, axis) in [("X axis", &self.x_axis), ("Y axis", &self.y_axis)] {
            if let Some(length) = axis.tick_length {
                anyhow::ensure!(
                    AxisStyle::TICK_LENGTH.contains(&length),
                    "{name}: enter a tick length from {} to {}",
                    AxisStyle::TICK_LENGTH.start(),
                    AxisStyle::TICK_LENGTH.end()
                );
            }
            if let Some(decimals) = axis.numbers.decimals {
                anyhow::ensure!(
                    NumberFormat::DECIMALS.contains(&decimals),
                    "{name}: enter from 0 to {} decimals",
                    NumberFormat::DECIMALS.end()
                );
            }
            check_date_format(&axis.date_format)
                .map_err(|error| anyhow::anyhow!("{name}: {error}"))?;
        }
        for (name, point) in [
            ("Outliers", &self.boxes.outliers),
            ("Means", &self.boxes.means),
        ] {
            if let Some(size) = point.size {
                anyhow::ensure!(
                    SeriesLook::MARKER_SIZE.contains(&size),
                    "{name}: enter a marker size from {} to {}",
                    SeriesLook::MARKER_SIZE.start(),
                    SeriesLook::MARKER_SIZE.end()
                );
            }
        }
        if let Some(opacity) = self.references.range_opacity {
            anyhow::ensure!(
                SeriesLook::OPACITY.contains(&opacity),
                "Reference ranges: enter an opacity from 0 to 100"
            );
        }
        let series = &self.series;
        for (name, look) in std::iter::once(("All series", &series.all))
            .chain(series.each.iter().map(|(key, look)| (key.as_str(), look)))
        {
            if let Some(size) = look.marker_size {
                anyhow::ensure!(
                    SeriesLook::MARKER_SIZE.contains(&size),
                    "{name}: enter a marker size from {} to {}",
                    SeriesLook::MARKER_SIZE.start(),
                    SeriesLook::MARKER_SIZE.end()
                );
            }
            for opacity in [
                look.opacity,
                (name == "All series")
                    .then_some(series.band_opacity)
                    .flatten(),
            ]
            .into_iter()
            .flatten()
            {
                anyhow::ensure!(
                    SeriesLook::OPACITY.contains(&opacity),
                    "{name}: enter an opacity from 0 to 100"
                );
            }
        }
        if let Some(length) = self.legend.key_length {
            anyhow::ensure!(
                LegendStyle::KEY_LENGTH.contains(&length),
                "Legend entries: enter a key length from {} to {}",
                LegendStyle::KEY_LENGTH.start(),
                LegendStyle::KEY_LENGTH.end()
            );
        }
        Ok(())
    }
}

/// Whether a date format can write dates: `%` codes chrono knows.
pub fn check_date_format(format: &str) -> anyhow::Result<()> {
    use chrono::format::{Item, StrftimeItems};
    anyhow::ensure!(
        !StrftimeItems::new(format).any(|item| matches!(item, Item::Error)),
        "{format:?} is not a date format: use codes such as %Y-%m-%d %H:%M"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_stand_for_what_they_name() {
        assert_eq!(unescape("Kitchen"), "Kitchen");
        assert_eq!(unescape(r"PM\n(µg/m\u00B3)"), "PM\n(µg/m³)");
        assert_eq!(unescape(r"CO\u{2082} \tppm"), "CO₂     ppm");
        assert_eq!(unescape(r"C:\\logs"), r"C:\logs");
        // Not an escape: kept as typed.
        assert_eq!(
            unescape(r"a\b \u12 \u{zz} \u{110000} end\"),
            r"a\b \u12 \u{zz} \u{110000} end\"
        );
        assert_eq!(unescape(r"\\n"), r"\n");
    }

    #[test]
    fn styles_round_trip_and_leave_unset_settings_out() -> anyhow::Result<()> {
        assert_eq!(serde_json::to_string(&PlotStyle::default())?, "{}");
        let style = PlotStyle {
            canvas: CanvasStyle {
                plot_area: Some(Color {
                    rgb: [250, 250, 245],
                    alpha: 255,
                }),
                frame: LineLook {
                    width: Some(Width::from_pixels(1.5)),
                    dash: Some(Dash::Dotted),
                    ..LineLook::default()
                },
                ..CanvasStyle::default()
            },
            x_axis: AxisStyle {
                labels: TextLook {
                    color: Some(Color {
                        rgb: [31, 119, 180],
                        alpha: 128,
                    }),
                    bold: true,
                    ..TextLook::default()
                },
                ..AxisStyle::default()
            },
            ..PlotStyle::default()
        };
        let json = serde_json::to_string(&style)?;
        assert_eq!(
            json,
            r##"{"canvas":{"plot_area":"#fafaf5","frame":{"width":1.5,"dash":"dotted"}},"x_axis":{"labels":{"color":"#1f77b480","bold":true}}}"##
        );
        assert_eq!(serde_json::from_str::<PlotStyle>(&json)?, style);
        assert!(serde_json::from_str::<Color>("\"blue\"").is_err());
        Ok(())
    }

    #[test]
    fn numbers_follow_their_format() {
        let automatic = |value: f64| format!("{value}");
        let format = |decimals, thousands, scientific| NumberFormat {
            decimals,
            thousands,
            scientific,
        };
        assert_eq!(
            format(None, false, false).format(1234.5, automatic),
            "1234.5"
        );
        assert_eq!(
            format(None, true, false).format(1234567.5, automatic),
            "1,234,567.5"
        );
        assert_eq!(
            format(Some(1), true, false).format(-12345.67, automatic),
            "-12,345.7"
        );
        assert_eq!(format(Some(0), false, false).format(-0.2, automatic), "0");
        assert_eq!(
            format(Some(2), false, true).format(12345.0, automatic),
            "1.23e4"
        );
        assert_eq!(
            format(None, true, true).format(0.000123, automatic),
            "1.23e-4"
        );
    }

    #[test]
    fn date_formats_are_checked() {
        assert!(check_date_format("%d %b %H:%M").is_ok());
        assert!(check_date_format("").is_ok());
        assert!(check_date_format("%Q").is_err());
    }

    #[test]
    fn a_series_takes_its_own_settings_then_those_for_all() -> anyhow::Result<()> {
        let mut series = SeriesStyle::default();
        series.all.width = Some(Width::from_pixels(3.0));
        series.all.marker = Some(Marker::Square);
        series.all.label = "not a legend name".into();
        series.each.insert(
            "Kitchen".into(),
            SeriesLook {
                width: Some(Width::from_pixels(1.0)),
                label: "Kitchen (north)".into(),
                ..SeriesLook::default()
            },
        );
        let kitchen = series.look("Kitchen");
        assert_eq!(kitchen.width, Some(Width::from_pixels(1.0)));
        assert_eq!(kitchen.marker, Some(Marker::Square));
        assert_eq!(kitchen.label, "Kitchen (north)");
        let bedroom = series.look("Bedroom");
        assert_eq!(bedroom.width, Some(Width::from_pixels(3.0)));
        assert_eq!(bedroom.label, "", "the label for all series names none");
        series.order = vec!["Kitchen".into(), "Gone".into()];
        assert_eq!(
            series.ordered(["Bedroom", "Hall", "Kitchen"]),
            ["Kitchen", "Bedroom", "Hall"]
        );
        let style = PlotStyle {
            series,
            ..PlotStyle::default()
        };
        let text = serde_json::to_string(&style)?;
        assert_eq!(serde_json::from_str::<PlotStyle>(&text)?, style);
        let mut wrong = style.clone();
        wrong.series.each.get_mut("Kitchen").unwrap().opacity = Some(150);
        assert!(wrong.validate().is_err());
        Ok(())
    }

    #[test]
    fn sequential_palettes_spread_over_the_series() {
        assert_eq!(Palette::Greyscale.along(0, 3), [40; 3]);
        assert_eq!(Palette::Greyscale.along(2, 3), [185; 3]);
        assert_eq!(Palette::Greyscale.along(0, 1), [40; 3]);
        let viridis_start = crate::colormap::Colormap::Viridis.color(0.0);
        assert_eq!(Palette::Viridis.along(0, 4), viridis_start);
        assert!(Palette::Viridis.sequential() && !Palette::OkabeIto.sequential());
        assert_eq!(Palette::OkabeIto.cycle().len(), 8);
    }

    #[test]
    fn a_figure_style_wins_where_set_and_keeps_the_plots_elsewhere() {
        let mut part = PlotStyle::default();
        part.canvas.plot_area = Some(Color::opaque([1, 2, 3]));
        part.x_axis.labels.size = Some(9);
        part.x_axis.rotation = Rotation::Vertical;
        part.series.palette = Palette::Viridis;
        part.series.each.insert(
            "Kitchen".into(),
            SeriesLook {
                width: Some(Width::from_pixels(1.0)),
                label: "North".into(),
                ..SeriesLook::default()
            },
        );
        let mut figure = PlotStyle::default();
        figure.canvas.plot_area = Some(Color::opaque([9, 9, 9]));
        figure.x_axis.labels.bold = true;
        figure.series.each.insert(
            "Kitchen".into(),
            SeriesLook {
                color: Some(Color::opaque([200, 0, 0])),
                label: "Kitchen sensor".into(),
                ..SeriesLook::default()
            },
        );
        let laid = figure.over(&part);
        assert_eq!(laid.canvas.plot_area, Some(Color::opaque([9, 9, 9])));
        assert_eq!(laid.x_axis.labels.size, Some(9));
        assert!(laid.x_axis.labels.bold);
        assert_eq!(laid.x_axis.rotation, Rotation::Vertical);
        assert_eq!(laid.series.palette, Palette::Viridis);
        let kitchen = &laid.series.each["Kitchen"];
        assert_eq!(kitchen.width, Some(Width::from_pixels(1.0)));
        assert_eq!(kitchen.color, Some(Color::opaque([200, 0, 0])));
        assert_eq!(kitchen.label, "Kitchen sensor");
        // An unset figure style changes nothing.
        assert_eq!(PlotStyle::default().over(&part), part);
    }
}
