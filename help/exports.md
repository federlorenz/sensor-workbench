# Exports and saving

## Saving your work

- **Dataset → Save dataset** writes one `.swb` file holding the imported readings, the metadata, your edits and your saved views and figures. It opens on any computer with **Dataset → Open dataset**, without the original logfiles or the cache.
- **Save view as…** keeps a view's steps in the dataset, under a name; **Save tab** keeps it under its tab name. Save the dataset to keep them on disk.
- **Dataset → Merge datasets…** joins saved datasets into one, such as two field campaigns. A metadata column's type applies to the whole result.
- **Dataset → Close dataset** closes it.

The app asks before closing a dataset, opening another or quitting with unsaved changes.

## Exporting tables

The **Export table as CSV or Parquet…** icon at the top of the left sidebar asks for the file's name and folder, suggesting the view's name, and writes the current view as CSV, or as Parquet when the name ends in `.parquet`. **Tools → Export table…** does the same with a path you type. Both write the view as filtered, calculated and aggregated:

- Datetimes are written in the view's **Table time**.
- In CSV, durations are written as hours past 24, such as `26:15:00`, which spreadsheets and pandas read.
- Large tables are written in the background, with **Activity** showing progress.

**Parquet** keeps each column's type, so Python and R read it without parsing: numbers, whole numbers, text, true/false, datetimes (milliseconds, on the table's clock, without a time zone) and durations (milliseconds). It is also much smaller and faster to read than CSV for large tables. Read it with `pandas.read_parquet("table.parquet")`, `polars.read_parquet(…)` or R's `arrow::read_parquet(…)`.

To analyse further in R or Python, export the aggregated view rather than every reading, or use Parquet when you need them all.

## Exporting plots and figures

- **Export** in a plot's right sidebar saves it as applied: **PNG…** at the DPI set under **Visual** (recorded in the file), or **SVG…** at the canvas size, for editing in a drawing program. Text in an SVG is set in the chosen font, which the viewer needs installed.
- A combined figure exports the same way from its own **Export** section, once it has finished drawing.
- A map's background image and credit go into both: in an SVG, the image is embedded once as a picture beneath the drawing.
- Saved views can also be drawn without opening the app: `sensor-workbench render dataset.swb "View name" figure.png` draws one, and `sensor-workbench render-all dataset.swb figures` draws every saved plot and figure into a folder. They come out exactly as **Export** draws them, with each group in the colours it had when the view was saved, so a script can redraw a paper's figures after the data changes.
- The canvas and text sizes are in pixels at 96 DPI, so a higher DPI gives a larger PNG with the same proportions. For a journal, set the canvas to the figure's width and the DPI to what the journal asks, up to 300. A PNG can be at most 4096 pixels a side, so at 300 DPI the canvas can be up to about 1300 pixels (13.6 inches) wide.

## Exporting metadata

**Dataset → Export metadata columns…** writes a CSV with a row per source: identifier, start, end and every metadata column. Edit it and read it back with **Dataset → Import metadata columns…**.

## Exporting and importing steps

**Export steps…** under a view's **History** writes its table and plot steps to a JSON file. **Import steps…** applies them to a new view of the open dataset, such as next month's data or another site's: each step is checked against the dataset's columns, and if one doesn't fit, the steps before it are kept and the status bar says which step and why. Combined figures have their own **Export steps…** and **Import steps…**.

> Exports use the settings as applied: press **Apply** first if you have changed a section.
