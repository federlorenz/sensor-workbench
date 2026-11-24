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

impl<'de> Deserialize<'de> for Width {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_pixels(f64::deserialize(deserializer)?))
    }
}

macro_rules! choice {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// How a piece of text looks. Unset, the font and colour are those of all
/// text and the size is the component's own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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

/// An axis: its line, tick marks, tick labels and title.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
}

impl AxisStyle {
    pub const TICK_LENGTH: std::ops::RangeInclusive<u32> = 0..=30;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BaseText {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<PlotFont>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TitleStyle {
    /// The plot's title; empty for none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "is_default")]
    pub look: TextLook,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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

/// How every component of a plot looks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
}
