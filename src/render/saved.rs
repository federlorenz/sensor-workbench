//! Drawing a dataset's saved views to PNG or SVG files, as the app's Export
//! draws them: the command line's `render` and `render-all`.
use super::{
    combined::{prepare_part, CombinedFigure, PartCell},
    export, ExportFormat, ViewPlot,
};
use crate::model::{Document, Revision};
use anyhow::{anyhow, bail, Context, Result};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// The format a file's extension asks for: `.png` or `.svg`.
pub fn format_for(path: &Path) -> Result<ExportFormat> {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => Ok(ExportFormat::Png),
        Some("svg") => Ok(ExportFormat::Svg),
        _ => bail!("Choose a .png or .svg filename for {}", path.display()),
    }
}

/// What a saved view draws, if anything.
enum Drawing {
    Plot,
    Figure,
    /// Why the view has nothing to draw.
    Nothing(&'static str),
}

fn drawing(document: &Document, name: &str) -> Result<Drawing> {
    if document.is_saved_figure(name) {
        return Ok(Drawing::Figure);
    }
    match document.saved_table(name) {
        Some(history) if history.plot_settings().general.y.is_empty() => {
            Ok(Drawing::Nothing("it has no plot"))
        }
        Some(_) => Ok(Drawing::Plot),
        None if document.saved_view_names().any(|saved| saved == name) => {
            Ok(Drawing::Nothing("coverage views are not drawn"))
        }
        None => {
            let names: Vec<_> = document.saved_view_names().collect();
            bail!(
                "No saved view is called “{name}”. The saved views are: {}",
                if names.is_empty() {
                    "none".to_owned()
                } else {
                    names.join(", ")
                }
            )
        }
    }
}

/// Draw the saved view `name` (a table view's plot or a combined figure) to
/// `output`, as PNG or SVG by its extension. `dpi` replaces the view's own
/// PNG resolution.
pub fn render_saved_view(
    document: &Document,
    revision: &Revision,
    name: &str,
    output: &Path,
    dpi: Option<u32>,
) -> Result<()> {
    let format = format_for(output)?;
    match drawing(document, name)? {
        Drawing::Plot => {
            let history = document.saved_table(name).context("No such table view")?;
            let mut plot = ViewPlot::prepare(&document.workspace, revision, history)?;
            if let Some(dpi) = dpi {
                plot.set_dpi(dpi);
            }
            export(&plot.figure(), format, output)
        }
        Drawing::Figure => {
            let mut settings = document
                .saved_figure(name)
                .context("No such figure")?
                .settings();
            if let Some(dpi) = dpi {
                settings.visual.dpi = dpi;
            }
            // Every part must draw: a figure with a part missing is not the
            // figure.
            let cells = settings
                .parts
                .cells
                .iter()
                .map(|cell| match cell {
                    None => Ok(PartCell::Blank),
                    Some(part) => prepare_part(&document.workspace, revision, part)
                        .map(PartCell::Ready)
                        .map_err(|message| anyhow!(message)),
                })
                .collect::<Result<Vec<_>>>()?;
            let problems = std::cell::RefCell::new(Vec::new());
            export(
                &CombinedFigure {
                    settings: &settings,
                    cells: &cells,
                    space: None,
                    problems: Some(&problems),
                },
                format,
                output,
            )
        }
        Drawing::Nothing(reason) => bail!("“{name}” cannot be drawn: {reason}"),
    }
}

/// What `render_saved_views` wrote, and what it did not.
#[derive(Debug, Default)]
pub struct RenderedViews {
    pub written: Vec<PathBuf>,
    /// Views with nothing to draw, and why.
    pub skipped: Vec<(String, String)>,
    /// Views that could not be drawn, and the error.
    pub failed: Vec<(String, String)>,
}

/// Draw every saved table view's plot and every combined figure into
/// `folder`, each in a file named after its view. Views without a plot are
/// skipped; a view that cannot be drawn is reported and the rest are still
/// drawn.
pub fn render_saved_views(
    document: &Document,
    revision: &Revision,
    folder: &Path,
    format: ExportFormat,
    dpi: Option<u32>,
) -> Result<RenderedViews> {
    std::fs::create_dir_all(folder)
        .with_context(|| format!("Could not create {}", folder.display()))?;
    let mut rendered = RenderedViews::default();
    let mut taken = BTreeSet::new();
    let names: Vec<String> = document.saved_view_names().map(str::to_owned).collect();
    for name in names {
        if let Drawing::Nothing(reason) = drawing(document, &name)? {
            rendered.skipped.push((name, reason.to_owned()));
            continue;
        }
        let path = folder.join(file_name(&name, format, &mut taken));
        match render_saved_view(document, revision, &name, &path, dpi) {
            Ok(()) => rendered.written.push(path),
            Err(error) => rendered.failed.push((name, format!("{error:#}"))),
        }
    }
    Ok(rendered)
}

/// A file name for the view `name`: its name with characters that file
/// systems refuse replaced, numbered if another view's took it.
fn file_name(name: &str, format: ExportFormat, taken: &mut BTreeSet<String>) -> String {
    let stem: String = name
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let stem = stem.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let stem = if stem.is_empty() { "view" } else { stem };
    let extension = format.extension();
    let mut candidate = format!("{stem}.{extension}");
    let mut number = 2;
    while !taken.insert(candidate.to_lowercase()) {
        candidate = format!("{stem} ({number}).{extension}");
        number += 1;
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_names_make_safe_distinct_file_names() {
        let mut taken = BTreeSet::new();
        let mut name = |view: &str| file_name(view, ExportFormat::Svg, &mut taken);
        assert_eq!(name("PM2.5 by site"), "PM2.5 by site.svg");
        assert_eq!(name("Site A/B: ratio?"), "Site A_B_ ratio_.svg");
        assert_eq!(name("pm2.5 BY SITE"), "pm2.5 BY SITE (2).svg");
        assert_eq!(name("  ..  "), "view.svg");
    }
}
