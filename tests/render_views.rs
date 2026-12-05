//! The command line's `render` and `render-all`: saved views drawn to files
//! as the app exports them, with the colours each view keeps for its groups.
use anyhow::Result;
use sensor_workbench::{
    demo, project,
    render::{
        saved::{render_saved_view, render_saved_views},
        ExportFormat, SeriesColors, ViewPlot,
    },
};

fn png_size(path: &std::path::Path) -> Result<(u32, u32)> {
    let reader =
        png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path)?)).read_info()?;
    Ok((reader.info().width, reader.info().height))
}

#[test]
fn every_saved_plot_and_figure_is_drawn() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut document, revision) = demo::open(temp.path())?;
    let folder = temp.path().join("figures");
    let rendered = render_saved_views(&document, &revision, &folder, ExportFormat::Png, None)?;
    assert!(rendered.failed.is_empty(), "{:?}", rendered.failed);
    assert_eq!(
        rendered.skipped,
        [("Help: Edited table".to_owned(), "it has no plot".to_owned())]
    );
    assert_eq!(rendered.written.len(), 13);
    assert!(rendered
        .written
        .contains(&folder.join("Help_ Figure grid.png")));

    // A PNG is the canvas at the view's resolution, or at the one asked for.
    let id = document.load_view("Help: PM2.5 by site")?;
    let visual = document.table_history(id).unwrap().plot_settings().visual;
    let at = |dpi: u32| {
        let side = |pixels: u32| (f64::from(pixels) * f64::from(dpi) / 96.0).round() as u32;
        (side(visual.width), side(visual.height))
    };
    assert_eq!(
        png_size(&folder.join("Help_ PM2.5 by site.png"))?,
        at(visual.dpi)
    );
    let sharp = temp.path().join("sharp.png");
    render_saved_view(
        &document,
        &revision,
        "Help: PM2.5 by site",
        &sharp,
        Some(300),
    )?;
    assert_eq!(png_size(&sharp)?, at(300));

    // SVG by the file's extension, for figures too.
    let grid = temp.path().join("grid.SVG");
    render_saved_view(&document, &revision, "Help: Figure grid", &grid, None)?;
    assert!(std::fs::read_to_string(&grid)?.starts_with("<svg"));
    let svgs = render_saved_views(
        &document,
        &revision,
        &temp.path().join("svgs"),
        ExportFormat::Svg,
        None,
    )?;
    assert_eq!(svgs.written.len(), 13);

    // What cannot be drawn says why, and names the views there are.
    let error = |name: &str, file: &str| {
        render_saved_view(&document, &revision, name, &temp.path().join(file), None)
            .unwrap_err()
            .to_string()
    };
    let unknown = error("Nowhere", "x.png");
    assert!(
        unknown.contains("No saved view is called “Nowhere”"),
        "{unknown}"
    );
    assert!(unknown.contains("Help: Figure grid"), "{unknown}");
    assert!(error("Help: Edited table", "x.png").contains("it has no plot"));
    assert!(error("Help: PM2.5 by site", "x.jpg").contains("Choose a .png or .svg"));
    Ok(())
}

/// A view keeps the colours its groups were given, through saving the
/// dataset, so the command line colours them as the app did.
#[test]
fn views_keep_their_groups_colours() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut document, revision) = demo::open(temp.path())?;
    let id = document.load_view("Help: PM2.5 by site")?;
    let first = ViewPlot::prepare(
        &document.workspace,
        &revision,
        document.table_history(id).unwrap(),
    )?;
    let [a, b] = first.colors() else {
        panic!("one series per site")
    };
    assert_ne!(a, b);

    // As if the view had given site-b the first colour, and site-a the next.
    let mut saved = serde_json::to_value(first.series_colors())?;
    let colors = saved[0]["colors"].as_array_mut().unwrap();
    let (first_color, second_color) = (colors[0][1].clone(), colors[1][1].clone());
    colors[0][1] = second_color;
    colors[1][1] = first_color;
    let swapped: SeriesColors = serde_json::from_value(saved)?;
    document
        .table_history_mut(id)?
        .set_series_colors(swapped.clone());
    document.save_view(id, "Swapped", false)?;
    let dataset = temp.path().join("kept.swb");
    project::save(&dataset, &document, &revision)?;

    let (document, revision, _workspace) = project::open(&dataset)?;
    let history = document.saved_table("Swapped").unwrap();
    assert_eq!(history.series_colors(), &swapped);
    let drawn = ViewPlot::prepare(&document.workspace, &revision, history)?;
    assert_eq!(drawn.colors(), [*b, *a]);
    // Drawing gives no group a new colour.
    assert_eq!(drawn.series_colors(), &swapped);
    Ok(())
}

/// Bias, MAE and RMSE of Y − X are written for each group of a scatter
/// plot when asked for.
#[test]
fn scatter_plots_write_error_metrics() -> Result<()> {
    use sensor_workbench::{plot_view::PlotEdit, table_view::TableEdit};
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let mut history = document
        .saved_table(demo::SCATTER_VIEW)
        .expect("the demo's scatter view")
        .clone();
    let mut components = history.plot_settings().components;
    let drawn = |history: &sensor_workbench::table_view::TableHistory| -> Result<String> {
        let path = temp.path().join("scatter.svg");
        let plot = ViewPlot::prepare(&document.workspace, &revision, history)?;
        sensor_workbench::render::export(&plot.figure(), ExportFormat::Svg, &path)?;
        Ok(std::fs::read_to_string(path)?)
    };
    assert!(!drawn(&history)?.contains("RMSE"));
    components.error_metrics = true;
    components.fit_summary = false;
    history.push(TableEdit::Plot {
        edit: PlotEdit::Components {
            settings: Box::new(components),
        },
    })?;
    let svg = drawn(&history)?;
    // One line for each site, without the fit's.
    assert_eq!(svg.matches("Y − X: bias = ").count(), 2, "{svg}");
    assert!(svg.contains("n = 440"));
    assert!(!svg.contains("R² ="));
    Ok(())
}

/// Box plots drawn as violins: an outline for each box, also on a log axis.
#[test]
fn box_plots_draw_violins() -> Result<()> {
    use sensor_workbench::{plot_view::PlotEdit, table_view::TableEdit};
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let history = document
        .saved_table(demo::BOX_VIEW)
        .expect("the demo's box view")
        .clone();
    let drawn = |history: &sensor_workbench::table_view::TableHistory| -> Result<String> {
        let path = temp.path().join("boxes.svg");
        let plot = ViewPlot::prepare(&document.workspace, &revision, history)?;
        sensor_workbench::render::export(&plot.figure(), ExportFormat::Svg, &path)?;
        Ok(std::fs::read_to_string(path)?)
    };
    let boxes = drawn(&history)?;
    let mut violins = history.clone();
    let mut settings = violins.plot_settings();
    settings.components.violin = true;
    violins.push(TableEdit::Plot {
        edit: PlotEdit::Components {
            settings: Box::new(settings.components.clone()),
        },
    })?;
    let drawn_violins = drawn(&violins)?;
    // Each site's violin is a filled outline of many points.
    let outlines = |svg: &str| {
        svg.split("<polygon")
            .skip(1)
            .filter(|polygon| {
                polygon.split(" points=\"").nth(1).is_some_and(|points| {
                    points.split('"').next().unwrap_or("").split(' ').count() > 100
                })
            })
            .count()
    };
    assert_eq!(outlines(&boxes), 0);
    assert_eq!(outlines(&drawn_violins), 2, "one violin for each site");
    settings.axes.y_log = true;
    violins.push(TableEdit::Plot {
        edit: PlotEdit::Axes {
            settings: settings.axes,
        },
    })?;
    assert_eq!(outlines(&drawn(&violins)?), 2);
    Ok(())
}
