//! Text that may run over several lines, measured and drawn as Plotters
//! draws one line: typed text such as a title or a tick label can hold "\n".
//! Text of one line goes to Plotters as it is, so it looks as before.
use anyhow::{anyhow, Result};
use plotters::{
    coord::Shift,
    prelude::{DrawingArea, DrawingAreaErrorKind, DrawingBackend},
    style::{text_anchor::VPos, FontDesc, FontTransform, TextStyle},
};

/// The distance from one line to the next: 1.2 times the font size, as
/// Matplotlib spaces lines by default.
pub(super) fn line_step(font: &FontDesc) -> i32 {
    (font.get_size() * 1.2).round() as i32
}

/// The text's width and height, as Plotters measures one line: the widest
/// line by the lines stacked. A rotated font gives its size on the page, as
/// Plotters' own measure does.
pub(super) fn measure(font: &FontDesc, text: &str) -> Result<(i32, i32)> {
    let size = |font: &FontDesc, text: &str| {
        font.box_size(text)
            .map(|(width, height)| (width as i32, height as i32))
            .map_err(|error| anyhow!("Could not measure text. {error:?}"))
    };
    if !text.contains('\n') {
        return size(font, text);
    }
    let upright = font.clone().transform(FontTransform::None);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut width = 0;
    let mut tallest = 0;
    for line in &lines {
        // An empty line is as tall as any other.
        let (line_width, height) = size(&upright, if line.is_empty() { " " } else { line })?;
        width = width.max(line_width);
        tallest = tallest.max(height);
    }
    let height = tallest + (lines.len() as i32 - 1) * line_step(font);
    Ok(match font.get_transform() {
        FontTransform::Rotate90 | FontTransform::Rotate270 => (height, width),
        FontTransform::None | FontTransform::Rotate180 => (width, height),
    })
}

/// Draw the text at `position`, anchored by the style as one line would be:
/// the block of lines stands below, around or above the anchor for a top,
/// centre or bottom anchor, each line aligned on its own. Rotated text
/// stacks its lines as the rotation turns them.
pub(super) fn draw<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    text: &str,
    style: &TextStyle,
    (x, y): (i32, i32),
) -> Result<(), DrawingAreaErrorKind<DB::ErrorType>> {
    if !text.contains('\n') {
        return area.draw_text(text, style, (x, y));
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let step = line_step(&style.font);
    let last = lines.len() as i32 - 1;
    // How far the first line stands from the anchor, in lines' steps.
    let first = match style.pos.v_pos {
        VPos::Top => 0,
        VPos::Center => -last * step / 2,
        VPos::Bottom => -last * step,
    };
    // Where the next line goes: below, turned with the text.
    let (dx, dy) = match style.font.get_transform() {
        FontTransform::None => (0, 1),
        FontTransform::Rotate90 => (-1, 0),
        FontTransform::Rotate180 => (0, -1),
        FontTransform::Rotate270 => (1, 0),
    };
    for (index, line) in lines.iter().enumerate() {
        let offset = first + index as i32 * step;
        area.draw_text(line, style, (x + dx * offset, y + dy * offset))?;
    }
    Ok(())
}

/// The text on one line, for places a line break does not fit, such as a
/// row of a summary box.
pub(super) fn one_line(text: &str) -> String {
    text.split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use plotters::style::IntoFont;

    #[test]
    fn lines_stack_by_their_step() -> Result<()> {
        let family = super::super::plot_fonts::render_family(
            sensor_workbench::plot_view::PlotFont::DejaVuSans,
        )?;
        let font = (family, 20).into_font();
        let one = measure(&font, "Kitchen")?;
        assert_eq!(one, {
            let (w, h) = font.box_size("Kitchen")?;
            (w as i32, h as i32)
        });
        let two = measure(&font, "Kitchen\nPM₂.₅ (µg/m³)")?;
        assert_eq!(line_step(&font), 24);
        assert_eq!(two.0, measure(&font, "PM₂.₅ (µg/m³)")?.0);
        assert!(
            two.1 >= one.1 + 24 && two.1 <= one.1 + 24 + 4,
            "{one:?} {two:?}"
        );
        // Turned upright, the lines stack across.
        let turned = font.clone().transform(FontTransform::Rotate270);
        assert_eq!(measure(&turned, "Kitchen\nPM₂.₅ (µg/m³)")?, (two.1, two.0));
        assert_eq!(one_line(" Kitchen\n\nwest \n"), "Kitchen west");
        Ok(())
    }
}
