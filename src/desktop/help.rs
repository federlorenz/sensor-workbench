//! Help pages: short guides written in a small subset of Markdown, compiled
//! into the app with their figures, which are drawn from the built-in demo
//! dataset. A page can open the demo at one of its saved views.
//!
//! The subset: `#`, `##` and `###` headings; paragraphs; `- ` bullets and
//! `1. ` numbered items (indented lines continue them); `> ` tips; a figure
//! on a line of its own, `![Caption](name.png)`; a button that opens the
//! demo at a view, `[[demo: View name]]`; a button that opens **Import CSV
//! or Excel…** with one of the demo's files, `[[import: file.csv]]`; and,
//! within text, `**strong**` and `` `code` ``.

use eframe::egui;

/// A help page: its title, as listed, and its text.
pub(super) struct Page {
    pub title: &'static str,
    pub text: &'static str,
}

pub(super) const PAGES: &[Page] = &[
    Page {
        title: "Getting started",
        text: include_str!("../../help/getting-started.md"),
    },
    Page {
        title: "Scanning files",
        text: include_str!("../../help/scanning.md"),
    },
    Page {
        title: "Importing a CSV or Excel file",
        text: include_str!("../../help/importing.md"),
    },
    Page {
        title: "Sources and metadata",
        text: include_str!("../../help/sources.md"),
    },
    Page {
        title: "Tables",
        text: include_str!("../../help/tables.md"),
    },
    Page {
        title: "Calculated columns",
        text: include_str!("../../help/calculations.md"),
    },
    Page {
        title: "Values over time",
        text: include_str!("../../help/values-over-time.md"),
    },
    Page {
        title: "Joining and matching data",
        text: include_str!("../../help/combining.md"),
    },
    Page {
        title: "Aggregation",
        text: include_str!("../../help/aggregation.md"),
    },
    Page {
        title: "Time and time zones",
        text: include_str!("../../help/time.md"),
    },
    Page {
        title: "Plots",
        text: include_str!("../../help/plots.md"),
    },
    Page {
        title: "Plot types",
        text: include_str!("../../help/plot-types.md"),
    },
    Page {
        title: "Maps",
        text: include_str!("../../help/maps.md"),
    },
    Page {
        title: "Panels and combined figures",
        text: include_str!("../../help/panels-and-figures.md"),
    },
    Page {
        title: "Exports and saving",
        text: include_str!("../../help/exports.md"),
    },
];

/// The figures, by file name: the demo's saved views and combined figures
/// as the app draws them.
pub(super) const FIGURES: &[(&str, &str, &[u8])] = &[
    (
        "pm25-by-site.png",
        sensor_workbench::demo::LINE_VIEW,
        include_bytes!("../../help/figures/pm25-by-site.png"),
    ),
    (
        "hourly-means.png",
        sensor_workbench::demo::HOURLY_VIEW,
        include_bytes!("../../help/figures/hourly-means.png"),
    ),
    (
        "scatter.png",
        sensor_workbench::demo::SCATTER_VIEW,
        include_bytes!("../../help/figures/scatter.png"),
    ),
    (
        "pm25-distribution.png",
        sensor_workbench::demo::BOX_VIEW,
        include_bytes!("../../help/figures/pm25-distribution.png"),
    ),
    (
        "bar.png",
        sensor_workbench::demo::BAR_VIEW,
        include_bytes!("../../help/figures/bar.png"),
    ),
    (
        "histogram.png",
        sensor_workbench::demo::HISTOGRAM_VIEW,
        include_bytes!("../../help/figures/histogram.png"),
    ),
    (
        "heatmap.png",
        sensor_workbench::demo::HEATMAP_VIEW,
        include_bytes!("../../help/figures/heatmap.png"),
    ),
    (
        "paired.png",
        sensor_workbench::demo::PAIRED_VIEW,
        include_bytes!("../../help/figures/paired.png"),
    ),
    (
        "events.png",
        sensor_workbench::demo::EVENTS_VIEW,
        include_bytes!("../../help/figures/events.png"),
    ),
    (
        "panels.png",
        sensor_workbench::demo::PANEL_VIEW,
        include_bytes!("../../help/figures/panels.png"),
    ),
    (
        "figure-grid.png",
        sensor_workbench::demo::GRID_FIGURE,
        include_bytes!("../../help/figures/figure-grid.png"),
    ),
    (
        "figure-overlay.png",
        sensor_workbench::demo::OVERLAY_FIGURE,
        include_bytes!("../../help/figures/figure-overlay.png"),
    ),
];

#[derive(Debug, PartialEq)]
pub(super) enum Block {
    Heading(u8, String),
    Paragraph(String),
    Bullet(String),
    Numbered(String, String),
    Tip(String),
    Figure {
        caption: String,
        file: String,
    },
    Demo(String),
    /// A button opening **Import CSV or Excel…** with a demo file.
    Import(String),
}

/// The blocks of a page's text.
pub(super) fn parse(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Text on the lines that follow, up to a blank line or a new block.
        let mut continued = |mut text: String, indented: bool| {
            while let Some(next) = lines.peek() {
                let starts_block = next.trim().is_empty()
                    || is_block_start(next.trim())
                    || (indented && !next.starts_with("  "));
                if starts_block {
                    break;
                }
                text.push(' ');
                text.push_str(next.trim());
                lines.next();
            }
            text
        };
        let block = if let Some(rest) = trimmed.strip_prefix("### ") {
            Block::Heading(3, rest.into())
        } else if let Some(rest) = trimmed.strip_prefix("## ") {
            Block::Heading(2, rest.into())
        } else if let Some(rest) = trimmed.strip_prefix("# ") {
            Block::Heading(1, rest.into())
        } else if let Some(rest) = trimmed.strip_prefix("- ") {
            Block::Bullet(continued(rest.into(), true))
        } else if let Some((number, rest)) = numbered(trimmed) {
            Block::Numbered(number.into(), continued(rest.into(), true))
        } else if let Some(rest) = trimmed.strip_prefix("> ") {
            let mut text = rest.to_owned();
            while let Some(next) = lines.peek().and_then(|next| next.trim().strip_prefix('>')) {
                text.push(' ');
                text.push_str(next.trim());
                lines.next();
            }
            Block::Tip(text)
        } else if let Some((caption, file)) = figure(trimmed) {
            Block::Figure {
                caption: caption.into(),
                file: file.into(),
            }
        } else if let Some(view) = demo(trimmed) {
            Block::Demo(view.into())
        } else if let Some(file) = import(trimmed) {
            Block::Import(file.into())
        } else {
            Block::Paragraph(continued(trimmed.into(), false))
        };
        blocks.push(block);
    }
    blocks
}

fn is_block_start(line: &str) -> bool {
    line.starts_with('#')
        || line.starts_with("- ")
        || line.starts_with("> ")
        || numbered(line).is_some()
        || figure(line).is_some()
        || demo(line).is_some()
        || import(line).is_some()
}

fn numbered(line: &str) -> Option<(&str, &str)> {
    let (number, rest) = line.split_once(". ")?;
    (!number.is_empty() && number.chars().all(|c| c.is_ascii_digit())).then_some((number, rest))
}

fn figure(line: &str) -> Option<(&str, &str)> {
    let (caption, file) = line
        .strip_prefix("![")?
        .strip_suffix(')')?
        .split_once("](")?;
    Some((caption, file))
}

fn demo(line: &str) -> Option<&str> {
    Some(line.strip_prefix("[[demo:")?.strip_suffix("]]")?.trim())
}

fn import(line: &str) -> Option<&str> {
    Some(line.strip_prefix("[[import:")?.strip_suffix("]]")?.trim())
}

/// Text with `**strong**` and `` `code` `` runs, laid out to wrap. The
/// interface font has no arrows, so a menu path's → is drawn as ›.
fn rich(ui: &egui::Ui, text: &str, style: egui::TextStyle) -> egui::text::LayoutJob {
    let text = text.replace('→', "›");
    let text = text.as_str();
    let visuals = ui.visuals();
    let font = style.resolve(ui.style());
    let plain = egui::TextFormat {
        font_id: font.clone(),
        color: visuals.text_color(),
        ..Default::default()
    };
    let strong = egui::TextFormat {
        color: visuals.strong_text_color(),
        ..plain.clone()
    };
    let code = egui::TextFormat {
        font_id: egui::FontId::monospace(font.size * 0.95),
        background: visuals.code_bg_color,
        ..plain.clone()
    };
    let mut job = egui::text::LayoutJob::default();
    let mut rest = text;
    while !rest.is_empty() {
        let next_strong = rest.find("**");
        let next_code = rest.find('`');
        let (at, marker, format) = match (next_strong, next_code) {
            (Some(s), Some(c)) if c < s => (c, "`", &code),
            (Some(s), _) => (s, "**", &strong),
            (None, Some(c)) => (c, "`", &code),
            (None, None) => (rest.len(), "", &plain),
        };
        job.append(&rest[..at], 0.0, plain.clone());
        rest = &rest[at..];
        if marker.is_empty() {
            break;
        }
        let inner = &rest[marker.len()..];
        match inner.find(marker) {
            Some(end) => {
                job.append(&inner[..end], 0.0, format.clone());
                rest = &inner[end + marker.len()..];
            }
            // An unmatched marker is text.
            None => {
                job.append(rest, 0.0, plain.clone());
                break;
            }
        }
    }
    job
}

/// What a page asks the app to do.
pub(super) enum Action {
    OpenDemo(String),
    /// Open **Import CSV or Excel…** with one of the demo's files.
    ImportDemo(String),
}

/// Draw a page's blocks.
pub(super) fn show(ui: &mut egui::Ui, text: &str) -> Option<Action> {
    let mut action = None;
    let width = ui.available_width();
    for block in parse(text) {
        match block {
            Block::Heading(level, text) => {
                ui.add_space(if level == 1 { 0.0 } else { 10.0 });
                let size = match level {
                    1 => 22.0,
                    2 => 17.0,
                    _ => 15.0,
                };
                ui.label(egui::RichText::new(text).size(size).strong());
                ui.add_space(2.0);
            }
            Block::Paragraph(text) => {
                ui.label(rich(ui, &text, egui::TextStyle::Body));
                ui.add_space(6.0);
            }
            Block::Bullet(text) => item(ui, "•", &text),
            Block::Numbered(number, text) => item(ui, &format!("{number}."), &text),
            Block::Tip(text) => {
                egui::Frame::group(ui.style())
                    .fill(ui.visuals().faint_bg_color)
                    .show(ui, |ui| {
                        ui.set_width(width - 16.0);
                        ui.label(rich(ui, &text, egui::TextStyle::Body));
                    });
                ui.add_space(6.0);
            }
            Block::Figure { caption, file } => {
                match FIGURES
                    .iter()
                    .find(|(name, ..)| *name == file)
                    .and_then(|(name, _, bytes)| figure_texture(ui.ctx(), name, bytes))
                {
                    Some(texture) => {
                        // Large figures, such as combined ones, may take the
                        // page's width; plots are kept to their own.
                        let size = texture.size_vec2();
                        let shown = size * (width.min(size.x) / size.x);
                        ui.add(egui::Image::new((texture.id(), shown)).corner_radius(4.0));
                    }
                    None => {
                        ui.colored_label(ui.visuals().error_fg_color, format!("No figure {file}"));
                    }
                }
                ui.label(
                    egui::RichText::new(caption)
                        .italics()
                        .color(ui.visuals().weak_text_color()),
                );
                ui.add_space(8.0);
            }
            Block::Demo(view) => {
                if ui
                    .button(format!(
                        "▶ Open in the demo: {}",
                        view.trim_start_matches("Help: ")
                    ))
                    .on_hover_text(format!(
                        "Opens the built-in demo dataset at its saved view “{view}”."
                    ))
                    .clicked()
                {
                    action = Some(Action::OpenDemo(view));
                }
                ui.add_space(6.0);
            }
            Block::Import(file) => {
                if ui
                    .button(format!("▶ Import the demo's {file}"))
                    .on_hover_text(format!(
                        "Opens Import CSV or Excel… with the demo's file {file}, read and ready \
                         to check."
                    ))
                    .clicked()
                {
                    action = Some(Action::ImportDemo(file));
                }
                ui.add_space(6.0);
            }
        }
    }
    action
}

/// A figure's texture, decoded once and kept for the session.
fn figure_texture(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Option<egui::TextureHandle> {
    let id = egui::Id::new(("help_figure", name));
    if let Some(texture) = ctx.data(|data| data.get_temp::<egui::TextureHandle>(id)) {
        return Some(texture);
    }
    let image = decode_png(bytes)?;
    let texture = ctx.load_texture(format!("help/{name}"), image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
    Some(texture)
}

/// An 8-bit RGB or RGBA PNG, as the help figures are written.
fn decode_png(bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buffer).ok()?;
    let pixels = &buffer[..info.buffer_size()];
    let size = [info.width as usize, info.height as usize];
    match info.color_type {
        png::ColorType::Rgb => Some(egui::ColorImage::from_rgb(size, pixels)),
        png::ColorType::Rgba => Some(egui::ColorImage::from_rgba_unmultiplied(size, pixels)),
        _ => None,
    }
}

fn item(ui: &mut egui::Ui, marker: &str, text: &str) {
    ui.horizontal_top(|ui| {
        ui.add_sized([18.0, 0.0], egui::Label::new(marker));
        ui.vertical(|ui| {
            ui.label(rich(ui, text, egui::TextStyle::Body));
        });
    });
    ui.add_space(2.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_read_as_blocks() {
        let blocks = parse(
            "# Title\n\nFirst line\nsecond line.\n\n- One\n  continued\n- Two\n\
             1. Step one\n2. Step two\n> A tip\n> on two lines\n\
             ![A figure](pm25-by-site.png)\n[[demo: Help: PM2.5 by site]]\n## Next\n",
        );
        assert_eq!(
            blocks,
            [
                Block::Heading(1, "Title".into()),
                Block::Paragraph("First line second line.".into()),
                Block::Bullet("One continued".into()),
                Block::Bullet("Two".into()),
                Block::Numbered("1".into(), "Step one".into()),
                Block::Numbered("2".into(), "Step two".into()),
                Block::Tip("A tip on two lines".into()),
                Block::Figure {
                    caption: "A figure".into(),
                    file: "pm25-by-site.png".into(),
                },
                Block::Demo("Help: PM2.5 by site".into()),
                Block::Heading(2, "Next".into()),
            ]
        );
    }

    #[test]
    fn strong_and_code_runs_are_formatted_and_stray_markers_kept() {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let job = rich(
                    ui,
                    "Choose **Dataset → Scan folder** and `demo` or 2 ** 3",
                    egui::TextStyle::Body,
                );
                let texts: Vec<_> = job
                    .sections
                    .iter()
                    .map(|section| &job.text[section.byte_range.clone()])
                    .collect();
                assert_eq!(
                    texts,
                    [
                        "Choose ",
                        "Dataset › Scan folder",
                        " and ",
                        "demo",
                        " or 2 ",
                        "** 3"
                    ]
                );
            });
        });
    }

    #[test]
    fn the_maps_page_example_works_on_the_demo() -> anyhow::Result<()> {
        use sensor_workbench::table_view::{TableHistory, TableLayout};
        // The calculated stand-ins for positions that **Maps** suggests.
        let page = PAGES
            .iter()
            .find(|page| page.title == "Maps")
            .expect("a Maps page");
        let temp = tempfile::tempdir()?;
        let (document, revision) = sensor_workbench::demo::open(temp.path())?;
        let settings = TableHistory::new(TableLayout::Full).settings()?;
        for (target, expression) in [
            ("lon", "0.1 + elapsed / hours(100)"),
            ("lat", "51.5 + col('particle-monitor_Temperature') / 1000"),
        ] {
            assert!(
                page.text.contains(&format!("`{target} = {expression}`")),
                "the page shows {target}"
            );
            let preview = sensor_workbench::query::preview_calculation(
                &document.workspace,
                &revision,
                &settings,
                target,
                expression,
                5,
            )?;
            assert!(preview.missing < preview.total, "{target}: {preview:?}");
            for (_, value) in &preview.rows {
                let degrees: f64 = value.parse()?;
                assert!((-180.0..=180.0).contains(&degrees), "{target}: {value}");
            }
        }
        Ok(())
    }

    #[test]
    fn every_figure_decodes() {
        for (name, _, bytes) in FIGURES {
            let image = decode_png(bytes).unwrap_or_else(|| panic!("{name} decodes"));
            assert!(image.size[0] > 100 && image.size[1] > 100, "{name}");
        }
    }

    /// Every page's figures exist, every demo button names a demo view and
    /// every import button a demo file.
    #[test]
    fn pages_refer_only_to_figures_and_views_that_exist() -> anyhow::Result<()> {
        let views: Vec<_> = sensor_workbench::demo::views()?
            .into_iter()
            .map(|(name, _)| name)
            .chain(
                sensor_workbench::demo::figures()?
                    .into_iter()
                    .map(|(name, _)| name),
            )
            .collect();
        let mut used = std::collections::BTreeSet::new();
        for page in PAGES {
            let blocks = parse(page.text);
            assert!(
                matches!(blocks.first(), Some(Block::Heading(1, title)) if title == page.title),
                "{} starts with its title",
                page.title
            );
            for block in blocks {
                match block {
                    Block::Figure { file, .. } => {
                        assert!(
                            FIGURES.iter().any(|(name, ..)| *name == file),
                            "{}: {file}",
                            page.title
                        );
                        used.insert(file);
                    }
                    Block::Demo(view) => {
                        assert!(views.contains(&view.as_str()), "{}: {view}", page.title)
                    }
                    Block::Import(file) => assert!(
                        sensor_workbench::demo::IMPORTS
                            .iter()
                            .any(|(name, _)| *name == file),
                        "{}: {file}",
                        page.title
                    ),
                    _ => {}
                }
            }
        }
        assert_eq!(used.len(), FIGURES.len(), "every figure is used");
        Ok(())
    }

    /// The figures are the demo's views as the app draws them now. Run with
    /// `HELP_FIGURES_WRITE=1` to draw them again after changing the views
    /// or the plot drawing.
    #[test]
    fn help_figures_are_the_demo_views_as_drawn() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (mut document, revision) = sensor_workbench::demo::open(temp.path())?;
        let write = std::env::var_os("HELP_FIGURES_WRITE").is_some();
        for (file, view, bytes) in FIGURES {
            let id = document.load_view(view)?;
            let image = match document.figure_history(id) {
                Some(figure) => super::super::combined_view::draw_figure(
                    &document.workspace,
                    &revision,
                    &figure.settings(),
                    96.0,
                )?,
                None => super::super::plot_display::draw_view(
                    &document.workspace,
                    &revision,
                    document.table_history(id).expect("a table view"),
                    96.0,
                )?,
            };
            let [width, height] = image.size;
            let rgb: Vec<u8> = image
                .pixels
                .iter()
                .flat_map(|pixel| [pixel.r(), pixel.g(), pixel.b()])
                .collect();
            if write {
                let path = std::path::Path::new("help/figures").join(file);
                let mut encoder = png::Encoder::new(
                    std::io::BufWriter::new(std::fs::File::create(&path)?),
                    width as u32,
                    height as u32,
                );
                encoder.set_color(png::ColorType::Rgb);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.set_compression(png::Compression::High);
                encoder.write_header()?.write_image_data(&rgb)?;
                continue;
            }
            let mut reader = png::Decoder::new(std::io::Cursor::new(*bytes)).read_info()?;
            let mut stored = vec![0; reader.output_buffer_size().expect("a PNG's size")];
            let info = reader.next_frame(&mut stored)?;
            assert!(
                (info.width as usize, info.height as usize) == (width, height)
                    && stored[..info.buffer_size()] == rgb[..],
                "help/figures/{file} is out of date: run the tests with HELP_FIGURES_WRITE=1"
            );
        }
        Ok(())
    }
}
