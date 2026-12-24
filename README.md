# SWBench

A desktop app for turning field data into tables, plots and figures: sensor logfiles, CSV and Excel files, and forms from ODK Central.

Point it at a folder of logfiles from your loggers, or sign in to your ODK server. It imports the data into a fast local cache, and keeps your metadata, tables, plots and figures together in one dataset file that opens on any computer.

> SWBench takes the place of **Sensor Workbench** and **ODK Workbench**, which it combines. It opens their datasets as they are, starts with their settings, and uses the media and models they kept.

![SWBench showing hourly mean PM2.5 at two sites](docs/screenshot.png)

[![CI](https://github.com/federlorenz/sensor-workbench/actions/workflows/ci.yml/badge.svg)](https://github.com/federlorenz/sensor-workbench/actions/workflows/ci.yml)

## Features

**Bring in your data**

- **Scan folders of logfiles.** Each file is matched to a schema by its columns, and folder names become metadata tags, such as site and room. Built-in schemas cover UPAS, PurpleAir, LCM, Lascar and SUMs loggers.
- **Import a single CSV or Excel file** without a schema. Column types are worked out for you, and identifier and sensor columns split the rows into sources.
- **Open forms and entity lists from ODK Central**, or an export: submissions and repeats with their types, labels and choices, refreshed with only what changed. See photos and play recordings, read the form itself, follow fieldwork, and review or correct submissions on the server.
- **Check and edit sources**: a sortable, filterable table of sources and their metadata, editable in place or as CSV, and a **summary** of the dataset (time span, monitors, measurements and logging intervals, size on disk) ready to copy into a methods section.

**Shape tables**

- Choose, filter and sort columns, cast types, map values from conditions, and **highlight** columns or the cells that meet a rule.
- **Calculated columns** from expressions, checked and previewed as you type.
- **Values over time**: running means and other running statistics over a length of time, changes between readings, cumulative sums and time integrals, along each source's timeline.
- **Join a table** (such as households with their stove type, or sites with their coordinates) on a key column, **link another dataset** by any columns you choose, such as household and the nearest date, and **match readings** from other monitors at about the same time, such as an outdoor monitor beside each indoor one.
- **Aggregate** by group and time window, calendar part or **event** (each time a reading rises above a level), with means, quantiles, confidence intervals, completeness, and time-weighted means and time above a threshold.

**Plot and map**

- **Line, scatter, box, bar, histogram, heatmap, paired and event plots**, with grouping, panels, reference lines and fully styleable text, colours and markers. Scatter plots fit lines and report bias, MAE and RMSE, with a Bland–Altman view; box plots can be violins; histograms can be exceedance curves or cumulative distributions.
- **Maps** of readings at their positions, as points, tracks or a grid of cells, coloured by a measurement, at true proportions with a scale bar, with **GeoJSON overlays** and a **background image**: a georeferenced image of your own, or a street map fetched from OpenStreetMap or your own tile server.
- **Combined figures** that put several plots in a grid or on one set of axes, and **style presets** that give plots and figures the same look.

**Keep, share and reproduce**

- **One portable dataset file** (`.swb`) with the readings, metadata and every view, which opens on any computer without the original files.
- Every change is an **undoable step**; saved views apply again to new data, and steps can be exported and applied to another dataset.
- **Steps from an assistant:** ask a language model for a view's steps (the app downloads and runs suggested models on your computer, or asks a server you run or Anthropic's API), or copy a prompt into any chat assistant and paste its reply; the app checks the steps it proposes before applying them.
- **Export** tables as CSV or Parquet (with typed columns, for Python and R), and plots and figures as PNG or SVG. The command line redraws a paper's tables and figures from the dataset.
- **Handles time zones properly**: each source keeps its own clock, and tables show source-local time or UTC.
- **Works offline.** Your data stays in your files; the app goes online only when you ask it to, such as for a street map or an ODK server.
- **Built-in help and a demo dataset**, with an example of every plot type.

## Download

Installers for Windows, macOS and Linux are on the [Releases page](https://github.com/federlorenz/sensor-workbench/releases/latest).

| System | File | Notes |
|---|---|---|
| Windows | `…-setup.exe` | Installs for the current user, without administrator rights. SmartScreen may warn the first time: choose **More info → Run anyway**. |
| macOS | `….dmg` | One app for Apple silicon and Intel. macOS asks to allow it the first time: Control-click the app and choose **Open**, or use **System Settings → Privacy & Security → Open Anyway**. |
| Linux | `….AppImage` or `….deb` | Make the AppImage executable and run it, or install the `.deb` on Debian or Ubuntu (22.04 or newer). |

## Quick start

1. Open the app and choose **Help → Open demo dataset** to explore with sample data, or
2. choose what to make a dataset from, on the first screen or under **Dataset → New dataset**: a folder of logfiles, a CSV or Excel file, or an ODK form, entity list or export.
3. Check the sources and their metadata on the **Sources** tab.
4. Use the **+** icon in the left sidebar to open a **Full** or **Simplified** view of the readings, then shape the table.
5. Set up a plot in the right sidebar and press **Show plot**.
6. Save your work with **Dataset → Save dataset**.

**Help → Help…** opens the guides in the app.

## Documentation

- **In the app:** **Help → Help…** has guides with figures and buttons that open examples in the demo. The same guides are in [`help/`](help):
  - [Getting started](help/getting-started.md)
  - [Scanning files](help/scanning.md)
  - [Importing a CSV or Excel file](help/importing.md)
  - [ODK forms and entities](help/odk.md)
  - [Sources and metadata](help/sources.md)
  - [Tables](help/tables.md)
  - [Calculated columns](help/calculations.md)
  - [Values over time](help/values-over-time.md)
  - [Joining and matching data](help/combining.md)
  - [Linking examples](help/linking-examples.md)
  - [Aggregation](help/aggregation.md)
  - [Time and time zones](help/time.md)
  - [Plots](help/plots.md)
  - [Plot types](help/plot-types.md)
  - [Maps](help/maps.md)
  - [Panels and combined figures](help/panels-and-figures.md)
  - [Exports and saving](help/exports.md)
  - [Asking an assistant for steps](help/assistant.md)
- **Reference:** [`docs/reference.md`](docs/reference.md) describes every option, file format and setting in detail.

## Supported loggers

Schemas for these loggers are built in:

| Logger | Schema |
|---|---|
| UPAS (Access Sensor Technologies) | `upas` v1, and v2 for the layout with its header on row 115 |
| PurpleAir | `purpleair` v1 |
| LCM | `lcm` v1, and v2 for the OES1 CSV export |
| Lascar CO loggers | `lascar` v1 |
| Stove use monitors (SUMs) export zips | `sums` v1 |

For other loggers, write a schema: a short TOML file naming the timestamp column and the measurement columns. **Tools → Dataset tools… → Propose a schema from a sample** drafts one from an example file, and **Bundled schemas…** in the scan form shows the built-in ones and saves a copy to start from. The built-in schemas in [`schemas/`](schemas) and the demo's in [`demo/schemas/`](demo/schemas) are examples, and the [reference](docs/reference.md#import-options) lists every setting.

## Building from source

You need [Rust](https://rustup.rs) (stable, 1.88 or newer) and a C compiler. On Linux, you also need a desktop with X11 or Wayland and OpenGL, and ALSA's development files for sound: `libasound2-dev` on Debian and Ubuntu, `alsa-lib-devel` on Fedora.

```bash
git clone https://github.com/federlorenz/sensor-workbench
cd sensor-workbench
cargo run --release --locked
```

### Command line

The same binary can scan and export without the window:

```bash
swbench scan <logs-folder> <schemas> <cache-folder> <dataset.swb>
swbench export <dataset.swb> <records.csv>
swbench apply-steps <dataset.swb> <steps.json> <table.csv|table.parquet>
swbench export-views <dataset.swb> <views.json>
swbench import-views <dataset.swb> <views.json> <output.swb>
swbench render <dataset.swb> "<saved view>" <figure.png|svg> [--dpi N]
swbench render-all <dataset.swb> <folder> [--svg] [--dpi N]
swbench summary <dataset.swb>
swbench propose <sample.csv> <timestamp-column>
swbench eval-prompts <set.toml> <folder> [--prompt full|compact|bare]
swbench eval-score <set.toml> <folder>|--answers [report.md]
swbench models [download ID|all | serve ID | remove ID]
swbench eval-run <set.toml> <folder> (--local ID | --model NAME (--url URL | --anthropic))
swbench eval-plan-prompts <plans.toml> <folder>
swbench eval-plan-run <plans.toml> <folder> (--local ID | --model NAME (--url URL | --anthropic)) [--make]
swbench eval-plan-score <plans.toml> <folder> [report.md]
```

`render` draws a saved view's plot, or a saved combined figure, exactly as the app's **Export** does. `render-all` draws every one into a folder, each file named after its view. `export-views` writes the dataset's saved table views to a views file, and `import-views` adds a views file's views to a copy of the dataset as saved views, saying what became of each. Together with `apply-steps` and `import-views`, a script can rebuild a paper's tables and figures from the dataset. `summary` prints what the dataset holds: time span, monitors and schemas, measurements with units and logging intervals, and size on disk. `eval-prompts`, `eval-score` and `eval-run` try an assistant on a set of requests and score its replies, and the `eval-plan-` commands do the same for the Analysis assistant's plans; see [`docs/assistant-eval.md`](docs/assistant-eval.md).

See the [reference](docs/reference.md#command-line) for all commands.

## Development

- **Tests:** `cargo test --release --locked --workspace`. CI runs formatting, clippy (warnings count as errors) and the tests on Linux, macOS and Windows for every pull request.
- **Layout:** the repository is a Cargo workspace. [`swbench`](swbench/README.md) is the app, with everything for ODK. The package at the root is the library it is built on: datasets, tables, plots and windows. It is still named `sensor-workbench`, after the app it began as.
- **Reference renders:** the plot tests compare what they draw with the pictures in `tests/renders`. A plot that changes fails its test and is written to `target/render-diffs`. After a change meant to alter how plots look, redraw them with `RENDERS_WRITE=1 cargo test --release` and review the pictures.
- **Older datasets:** `tests/compatibility.rs` checks that datasets saved by earlier releases (`tests/fixtures`) still open with their saved views.
- **Help figures:** the pictures in `help/figures/` are the demo's views as the app draws them, and a test checks they still match. After changing the demo or how plots are drawn, redraw them with `HELP_FIGURES_WRITE=1 cargo test --release help_figures`.
- **Changes:** work on a branch and open a pull request into `main`.

### Releasing

1. Change `version` in `swbench/Cargo.toml`, run `cargo build` so `Cargo.lock` follows, and commit both files.
2. Wait for CI on `main` to pass.
3. Create a release with a new tag such as `v0.2.0` on `main`. The [release workflow](.github/workflows/release.yml) builds the installers and attaches them.

### Packaging

Installers are made with [cargo-packager](https://github.com/crabnebula-dev/cargo-packager), configured in `swbench/Cargo.toml`. To build one locally, on the system it is for:

```bash
cargo install cargo-packager --locked
cargo build --locked --profile dist
cargo packager -p swbench --profile dist --formats deb,appimage   # or app,dmg / nsis
```

The installers are written to `target/packages`. macOS builds are signed ad hoc; the [reference](docs/reference.md#packaging) explains how to sign and notarize them with an Apple Developer ID.

## License

SWBench is released under the [MIT License](LICENSE).

It bundles the DejaVu Sans fonts ([licence](assets/fonts/DejaVuSans-LICENSE.txt)) and icons from [Phosphor Icons](https://github.com/phosphor-icons/core) (MIT, [licence](assets/phosphor/LICENSE)).
