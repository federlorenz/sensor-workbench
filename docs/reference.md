# SWBench reference

The full description of every feature, file format and option, for looking things up.
For an overview, see the [README](../README.md); for guides, the app's **Help** (also in [`help/`](../help)).

A native Rust desktop app for scanning, tagging, and inspecting sensor logs.
The app uses egui for the interface, Polars for Parquet storage and
columnar table operations, and SQLite for the local catalog and portable datasets.

## Get started

Install stable Rust and a C compiler. On Linux, use a desktop with X11
or Wayland and OpenGL support. From the project directory run:

```bash
cargo run --locked
```

To install it instead, download an installer from the project's releases,
or make one (see [Packaging](#packaging)).

The app suggests the user's own folders, whatever folder it was started
from: scans and imports cache their readings in `cache` in the app's data
folder (`%LOCALAPPDATA%\SWBench` on Windows,
`~/Library/Application Support/SWBench` on macOS,
`$XDG_DATA_HOME/swbench` or `~/.local/share/swbench` on
Linux; `SWBENCH_DATA` overrides it), datasets, views, tables and
schema drafts are saved in `Documents` (the home folder without one), and
**Scan folder** starts at the demo's logfiles and schemas, unpacked into
the demo's folder when first scanned.

**Help → Help…** opens guides as a tab beside your views, which stays
open until closed with its ×: getting started,
scanning files, sources and metadata, tables, calculated columns, time
and time zones, plots, plot types, panels and combined figures,
aggregation, and exports and saving.
**Help → Open demo dataset** opens a small dataset built into the app:
particle monitors logging PM2.5 every 3 minutes at two sites for a day,
a climate logger in an Excel workbook and a walk with a monitor that logs
its GPS position, with saved views (named
"Help: …"), one for each plot type, a panel plot and an edited table, and
two combined figures (a grid and an overlay with a second Y axis), which
the guides open from their **Open in the demo** buttons and draw their
figures from. The demo is unpacked into a folder of its
own under the system's temporary folder and scanned there, so it opens
the same wherever the app runs; it never needs saving, and **Save
dataset** keeps a copy. It opens beside the datasets open; while it is
open, a guide's button shows its view at once. The guides are Markdown files in `help/`, compiled into the
app; their figures in `help/figures/` are the demo's views as the app
draws them, and a test checks that they still are. After changing the
demo's views or how plots are drawn, draw them again with
`HELP_FIGURES_WRITE=1 cargo test --release help_figures`.

1. Choose **Dataset → New dataset → Scan folder**. The defaults use the bundled CSV and
   Excel demo and its schema folder. The scan opens **Sources**, showing each
   imported source’s identifier, sensor filter value, row count, tags, UTC
   start and end times, and length. Columns run: identifier, monitor/sensor name, rows, start, end,
   length, then metadata tags: scanned folder tags and scan tags, header tags
   (in file order), schema metadata columns, and any other columns
   (alphabetically). **Export metadata columns** uses the same order. Hover over an identifier to
   see the source path. Click a header to sort or filter using categories,
   inclusive numeric bounds, or UTC date/time bounds. Number metadata
   columns sort numerically (9 before 10) and datetime ones in time order,
   each value read in its source's time zone; both filter by a range
   (numbers, or UTC dates and times) instead of categories. Values are
   shown as written. A value that can't be read as its column's type is
   shown in red, with the reason on hover; it sorts after the readable
   values (missing ones come last), and range filters count it as missing.
   Filters combine across columns and affect only the Sources table.
   Click a metadata cell to edit its text, then press Enter to commit or
   Escape to cancel. Metadata headers offer **Edit visible cells…**, which
   sets one value for all sources matching the current filters, including
   rows outside the scroll viewport. Use **Select None** to deselect all
   categories. Metadata headers also offer rename and remove actions.
   Use **Delete sources** in the sidebar to select multiple sources with
   checkboxes or Ctrl-click (Command-click on Mac) and delete them together.
   A row's context menu also offers deletion. Save the dataset to keep
   these changes.
   Scan issues are available under **Needs attention**.
   **Length** excludes logging gaps and is calculated at scan time and saved
   with each source. By default it sums the intervals between distinct
   timestamps that are not gaps, where a gap is an interval longer than 1.5
   times the monitor's TOML `sampling_seconds` (or, if the schema omits it, the
   median positive interval). Check **Use median gap to calculate length** in
   **Scan folder** to use the number of distinct timestamps multiplied by the
   median positive interval instead; a single distinct timestamp then counts one
   `sampling_seconds` interval if the schema sets it. Datasets saved before this
   change show first-to-last span until rescanned.
   Each new scan stores the median positive interval between distinct timestamps for
   each source, regardless of the length mode. A source with fewer than two distinct
   timestamps has no observed median gap.
   With a dataset open, **Scan folder** asks whether the sources go into a
   new dataset, beside it, or into it, and returns to **Sources**. Each scan can use different folder levels and metadata tags.
   A file already in the dataset is skipped and listed under **Needs
   attention**, wherever it is now and whatever it is called: each source
   keeps a hash of its file's contents, and a file with the same contents
   (and the same worksheet, or SUMs mission) is the same source. A
   concatenated folder is the same source when its files' contents are the
   same. Check **Import files already in the dataset again** in the scan
   dialog to import them anyway, as new sources. A file scanned from the
   same place as before whose contents changed is imported and listed:
   "changed since it was imported; the earlier version is still in the
   dataset". Datasets saved before content hashes were kept recognise a
   file only by its source key (the same file at the same relative path).
   Enter an IANA zone such as `Africa/Dar_es_Salaam` in **Sources time zone**
   to save the analysis zone for the new sources. A blank entry uses the source
   schema's time zone or UTC offset. This field does not change how the schema
   parses logfile timestamps. **Settings → Localize time** displays **Sources**
   start and end in each source's zone and shows the applicable UTC offset.
   A folder named `_` leaves its level's tag empty while preserving deeper
   folder levels.
   Rescans reuse the content fingerprint of unchanged files and the
   timing summary of unchanged imported shards. Enable **Verify source
   contents** to hash every candidate source file. A verification scan still
   reuses valid Parquet imports. Up to four files are processed concurrently,
   and sources and issues are published in discovery order.
   To import a single CSV or Excel file without a schema, choose
   **Dataset → New dataset → Import CSV or Excel…** instead (see
   [Import CSV or Excel](#import-csv-or-excel)).
2. Select **Main view** to browse the imported records. Choose **New → Full View**
   to start with all measurements and metadata, or **New → Simplified View**
   to start with identifier, timestamp, elapsed, start, end, length, scan tags, user-added
   metadata, and schema fields marked `simplified_view`. Metadata from
   `[csv.header_metadata]` and `metadata_columns` is available in Full Table.
   Both start with identifier and omit the source path. **Table time** defaults
   to **Source local time**, using each source's own time zone or UTC if none
   was supplied. It applies to datetime values, filters, sorting, time bins,
   calendar parts, completeness screening, and exports from the table. Choose
   **UTC** before applying an aggregation to use UTC throughout. The explicit
   **Datetime (UTC)** column is also available in **Columns** when the dataset has a local zone. Saved
   aggregations retain their original time basis, including UTC for older
   saved aggregations. The line plot uses the same time basis for `timestamp`.
   Where a source's clock changes, a line over source-local `timestamp`
   follows the readings in real time: the hour the clock goes back is drawn
   again over itself, rather than back and forth between the two hours, and
   the hour it goes forward is no gap. Time bins of source-local time keep
   the two passes of a repeated bin apart, as two rows of the same
   **Window start**, the first pass first; a bin longer than the repeat,
   such as a day, holds both.
   **Length** and **Elapsed** are durations, a column type of their own,
   kept to the millisecond. The table shows a duration as days and a clock,
   `1d 02:15:00`, with milliseconds only when there are some
   (`0d 00:00:10.500`) and a minus sign before the whole duration when it
   is negative. CSV exports write hours past 24 instead, `26:15:00` and
   `-02:15:00`, which pandas `pd.to_timedelta` and spreadsheets read back
   with the sign intact. Filters take a duration as a clock (`2:30:00`,
   `1d 02:00:00`, `26:15:00`) or an amount with a unit (`2.5h`, `90m`,
   `45s`, `3d`, `500ms`). **Length** is a source's logging time without
   gaps. **Elapsed** (`elapsed`) is each reading's time since its source's
   first reading: zero for the earliest reading of each source, across all
   its files or sheets, even when rows come out of order. It is shown by
   default after the datetime. Filters, sorting and the table time setting
   do not move its zero, and it counts real time, so a clock change makes
   no jump. Filter it by a range of durations, sort it, calculate with it
   (`elapsed / hours(1)` for hours as a number), aggregate it, bin by it,
   or plot over it: plots draw durations in hours, so a line plot's X axis
   over it is titled "Elapsed (h)". It is worked out from each reading's
   time and the first reading recorded at scan time, so datasets scanned
   before it existed have it too. A filter saved when `elapsed` was a
   number of hours still applies, read as hours; a saved calculation that
   used it as a number, such as `elapsed * 60`, stops with a message
   saying to divide by a unit instead (`elapsed / minutes(1)`). `elapsed`
   is a reserved name: folder tags, scan tags and added columns cannot use
   it.
   The display icon beside **Undo** and **Redo** switches a Full or
   Simplified view between **Table**, which a view shows first, and
   **Plot**. Each tab keeps its own choice. Table preparation and viewport
   reads run only while **Table** is shown. A prepared table and a
   prepared plot are kept while hidden, so switching between **Table** and
   **Plot** shows them again at once unless the view's settings changed
   meanwhile. Recent aggregation results are also kept and shared: the table
   and its plot aggregate once, and edits after an aggregation (filters,
   sorting, calculated columns) reuse its result rather than aggregating
   the source data again. Tabs you move away from keep their prepared
   table (with its scroll position) and plot in the background, so going
   back to a tab shows it at once while its steps and plot settings are
   unchanged; a tab whose steps changed meanwhile is prepared again. They
   share a memory cap set under **Settings → Background memory**:
   **Automatic** is a tenth of the computer's memory, between 512 MB and
   4 GB; **Custom** takes a size in megabytes; **Off** keeps only the tab on
   screen. When the cap is reached the least recently viewed tab's table or
   plot is dropped first, and anything larger than half the cap is not kept,
   so one very large plot cannot push out every other tab. Sizes are
   estimated from rows, points and cached pages, so the cap is approximate.
   The window shows what is kept now. The choice is saved in `settings.toml`
   in the user's configuration folder (`~/.config/swbench` on
   Linux, `~/Library/Application Support/SWBench` on macOS,
   `%APPDATA%\SWBench` on Windows, or the file named by
   `SWBENCH_SETTINGS`). The right sidebar shows the
   **General** and **Grouping** (What is plotted), **Axes**, **Reference
   lines** and **Legend** (Axes and legend), and **Visual**, **Canvas**,
   **Components**, **Panel** and **Style** (Look) sections, in **Table** mode
   as well as **Plot** mode; with the table shown,
   **Show plot** at its top switches to the plot. Use **General** to choose a plot type and
   axes from the active view's columns. Use **Grouping** to select any of
   those columns. Use **Apply** in each plot section to commit its settings.
   **History**, **Undo** and **Redo** are the view's, table and plot steps
   alike, in the left sidebar. A plot section whose inputs differ from what
   is applied has a dot on its header; the bar at the bottom of the sidebar
   lists them, each button opening its section to apply it there with its
   own checks, and **Discard** puts them back as applied.
   **Export steps…** under **History** saves the view's applied table and
   plot steps, in order, as a JSON steps file, with each step's sidebar
   section and view (`contexts`); undone steps and sidebar inputs are left
   out. **Import steps…** applies a steps file to a new view
   of the open dataset, such as another dataset with the same columns. Each
   step is checked against the dataset's columns and the steps before it;
   if one does not fit, the steps before it are kept as a new view and the
   status bar names the step and the reason. A calculated column's type is
   worked out again from this dataset.
   **Save view** keeps applied table and plot edits.
   Choose **Line**, select one or more datetime X columns and numeric Y columns,
   and apply the settings to draw the plot. A line's X columns can instead be
   numbers, such as the calendar parts of an aggregation (`hour_of_day`,
   `weekday`, `month_of_year`), for diurnal, weekly or seasonal profiles: the
   points are joined in order of X, the axis is numeric and titled by the
   part's name ("Hour of day"), and weekdays (Monday = 0) and months are
   labelled Mon–Sun and Jan–Dec. X limits under **Axes** are then numbers.
   All X columns of a line plot are datetimes, or all numbers. A line over
   datetimes breaks where the next reading (or window) is more than its
   expected interval, plus a quarter, away, as a missing value breaks a
   Matplotlib line. A value with no neighbour on either side has no line
   to draw, so it is marked with a dot; tick **Hide isolated values** under
   **Components** to leave such values out, as Matplotlib's plain line
   style does. The axis range still includes them. Each grouping combination and
   axis pairing uses one colour and legend entry. A group keeps its colour
   within the view when filters remove other groups, and each plot type and
   set of grouping columns starts from the first palette colour. The Y-axis title includes
   the column's unit from the schema; aggregated statistics keep their value
   column's unit, except counts. Each source has its own
   path, and missing readings break paths. Datetime axes place ticks as
   Matplotlib's `AutoDateLocator` does, with its default limits and intervals
   (for example every 6 hours over two days, or the 1st, 8th, 15th and 22nd of
   each month over two months), and label them as its `ConciseDateFormatter`
   does: only what changes, naming the next larger unit where it rolls over
   (`Mar-02` at midnight, `Apr` on the 1st), with the shared date under the
   right end of the axis. Clear **Show shared date** under **Visual** to
   leave that out; the ticks and labels stay the same. Where Matplotlib's
   labels would overlap, the plot
   uses fewer ticks, as lowering the locator's `maxticks` and then `minticks`
   would. Clear **Concise date labels** under **Visual** to label each tick
   with the full date, and the time when ticks are finer than days, with no
   shared date; longer labels mean fewer ticks fit. Minor gridlines divide
   each step.
   Before drawing, each series keeps only the first, lowest, highest and last
   reading in every pixel column, so long logs draw quickly with the same
   result. Filters and aggregation recalculate
   the plot using the applied settings. Sections with unavailable columns
   highlight the affected settings.
   **Components → Band** shades ± standard deviation, ± standard error, or the
   confidence interval around each line of an aggregated `_mean` column, from
   the `_std`, `_se`, or `_ci95_low` and `_ci95_high` columns the aggregation
   adds next to it, or the **Interquartile range** (first to third quartile)
   around each line of an aggregated `_median` column, from its `_q1` and
   `_q3` columns, at the band opacity set under **Style → All series** (20%
   by default). The spread and
   interval describe the mean, so a median line never takes them. Bands widen the Y range, stop where the line breaks, and are cut
   at typed axis limits. A line without the band's columns has none, and
   **Components** says which statistic to add to the aggregation. Choosing a
   band redraws without reading the table again.
   The other plot types follow Matplotlib's defaults, with settings under
   **Components**, which redraw without reading the table again:
   - **Scatter** pairs numeric X and Y columns, one marker per reading.
     **Style → All series** or **Each series** sets the markers' shape, size
     and opacity. Translucent markers darken
     where readings coincide, as overlapping Matplotlib markers do: readings
     that land on one screen position are drawn as one marker as opaque as
     all of them together, so 100 coincident readings look darker than one.
     For comparing a sensor with a reference (reference on X, sensor on Y),
     **1:1 line** draws a dashed line where Y equals X, and **Fitted line**
     draws a least-squares line through each group's points, either
     `y = ax + b` or through zero (`y = ax`). **Write equation and R² in the
     plot** lists each group's equation, R² and point count in its colour in
     the top-left corner (bottom right when an inside legend takes the top
     left). R² is the squared correlation for an ordinary fit; for a fit
     through zero it is measured against zero, as Excel and R's
     `lm(y ~ 0 + x)` report it. **Show → Bland–Altman** plots each point's
     mean of X and Y against Y − X instead, with each group's mean difference
     (bias) as a solid line and its limits of agreement, bias ± 1.96 sample
     standard deviations of the differences, as dashed lines kept in view;
     the zero-difference line and fitted line (which shows proportional
     bias) are optional. The axis titles name the pair, such as "Mean of
     Sensor and Reference" and "Sensor − Reference". **Write bias, MAE and
     RMSE of Y − X** adds a line for each group with the mean of Y − X, the
     mean of |Y − X| and the square root of the mean of (Y − X)², over the
     points with both coordinates, as measured (also in the Bland–Altman
     view, and on log axes), and the point count.
   - **Box** draws a box for each category of the text X columns (or one
     per Y column without any): the quartiles, the median, and whiskers to
     the furthest reading within 1.5 times the interquartile range.
     Components show or hide the readings beyond the whiskers, and the means.
     **Violins** draws each box as a violin: a Gaussian kernel density
     estimate of its readings, with Silverman's bandwidth
     (0.9 · min(sd, IQR / 1.34) · n^(−1/5)), from the lowest reading to the
     highest, each scaled to the box's width at its widest; a slim black
     box spans the quartiles, with a light dot at the median, and the
     whiskers run through the violin. Sets of more than 8,192 readings are
     binned into 2,048 bins first. On a log Y axis the density is of the
     readings' log10, leaving out readings at or below zero. Readings that
     do not vary get the slim box alone.
   - **Box and bar categories**: with several X columns, each combination
     of their values that occurs is a category, named with the values
     joined, like `site-a · room-1`, sorted by the first column and then
     the next, and the axis is titled `site · room`. Rows missing any of the
     columns are left out. Once the plot is shown, **Categories shown** in
     **General** lists the categories to untick (leaving them out) or move
     up and down the axis, applied with **Apply categories** and saved with
     the view by name. Bars sorted by value keep that order.
   - **Bar** shows a statistic for each category: mean (the default), median,
     sum, count, minimum or maximum. Groups sit side by side, or stacked.
     Bars of means can show error bars: standard deviation, standard error,
     or a 95% confidence interval (1.96 standard errors). Groups share a
     category only with the groups that have a value there, so a household
     that belongs to one group has its bar on the centre.
     - **Style** → **Points** draws a point for each category's statistic,
       with its error bar, in place of a bar (a point-range plot). Points
       float at their values, so the value axis need not reach zero, and
       take the series' marker shape and size under **Style**; they never
       stack.
     - **Horizontal** lays the plot on its side: categories down the Y
       axis, the first at the top, and values along X. The value limits,
       the value axis's log scale and reference lines at Y values turn with
       it, so a guideline stays on the value axis; under **Axes** they show
       as **X from**, **X to** and **Log X**. Titles go with what they name.
       **Style** still styles the axes where they are drawn: its X axis is
       the bottom one. Horizontal bars cannot be overlaid in a combined
       figure.
     - **Order** → **By value, rising** or **falling** sorts the categories
       by their mean value across the groups, after the statistic;
       categories without values go last.
   - **Histogram** counts each Y column's readings in equal bins (20 by
     default) shared by every group and panel, overlaid, stacked or as steps,
     as counts, percentages or densities. **Share of** sets what percentages
     and densities divide by: all readings in the panel, or each group's own
     readings. The default follows Matplotlib: stacked bars divide by the
     panel, so the stack reaches 100% (or a density of unit area), and
     overlaid and step histograms divide by each group, to compare their
     shapes. **View** → **Exceedance curve** draws instead, for each group,
     the share of its readings above each value: a line stepping down from
     100% at the lowest reading to 0% at the highest (the complement of the
     cumulative distribution). A vertical reference line, such as a
     guideline, adds each group's share above it in a corner of the plot,
     as in “Kitchen: 92% above 15”. **Cumulative distribution (ECDF)** draws
     its complement, the share at or below each value, rising from 0% to
     100%, with a reference line's share written as “Kitchen: 8% at or below
     15”. The curves take the series' line width and dash under **Style**.
   - **Paired** draws one line for each pair, such as a household, across
     the values of a condition column, such as baseline and follow-up.
     **Conditions (X axis)** and **Pairs (one line each)** each take a
     text, number or datetime column, and **Y axis** a numeric one. Each
     line runs through a statistic of the pair's readings at each condition
     (**Statistic of each pair** under **Components**: mean by default, or
     median, sum, count, minimum or maximum), breaking where a pair lacks a
     condition. **Summary line** draws a bold line through the mean
     (default) or median of the pairs at each condition, or none. Each
     group, such as a trial arm, and each Y column gets its own block of
     conditions, side by side and named over its middle in its colour
     (cut short with "…" when the name is wider than its block); panels
     split them further. When not every condition's name fits under the
     axis, every block names the same ones, such as every second. The pairs' lines are faint (35% opacity)
     and thin, and the summary line bold, from the series' style under
     **Style**: its opacity and width set the pairs' lines, which the
     summary line keeps its colour over at 1.75 times the width.
   - **Events** draws the readings around events, such as cooking starting,
     over the minutes from each event's start. **Time (X axis)** takes a
     datetime column and **Y axis** numeric ones; **Marker column** is
     optional. Under **Components**, **Events from** finds them in one of
     two ways. **Rise above a level**: an event starts at a reading above
     **Level** that follows one at or below it, when no reading was above
     it for the **Quiet gap** (60 minutes by default) before; the gap must
     lie within the readings, so a rise sooner after the first reading is
     left out, as what came before it is unknown. **Marker column
     changes**: an event starts where the marker column changes to
     **Marker value** (matched as written, ignoring case, or as a number),
     or, left empty, to any value that is set (not missing, empty, zero or
     false), so a status column that reads "cooking" while it lasts starts
     an event each time cooking begins. Events are found in each source's
     readings separately, and each group and Y column gets its own line.
     **Window before** and **Window after** (30 and 120 minutes by default)
     set the span drawn around each start; the time before is shaded and
     the start marked with a dashed line. **Each event's trace** draws every
     event faint and thin (30% opacity by default), and **Summary line** a
     bold line through their mean (default) or median at evenly spaced
     moments, as often as the readings come (each event's readings near a
     moment are averaged first, so each counts once there). **Band** goes
     around the summary across the events at each moment: ± the standard
     deviation, ± the standard error or the 95% confidence interval
     (Student's t, the default) around a mean, or the interquartile range
     around a median; it needs two events. A box in the plot gives each
     group's number of events, its name cut short with "…" where it would
     take more than two fifths of the plot's width; when no group has any,
     the plot says why instead. Changing any of these only redraws the
     plot.
     X limits and vertical reference lines are in minutes from the start,
     and Log Y applies, with events found in the readings as they are. In
     a combined figure, an events plot takes a grid cell; overlays take
     line and scatter plots only.
   - **Heatmap** colours a grid of cells: **Columns (X axis)** and **Rows
     (Y axis)** each take a text, number or datetime column, and each cell
     shows a statistic (**Cell statistic**: mean by default, or median, sum,
     count, minimum or maximum) of the readings of the **Colour by** column
     that have its column and row values. Aggregating by calendar parts
     first gives the familiar patterns: hour of day against weekday, or a
     one-day time bin's **Window start** against hour of day. Weekdays and
     months are named, and datetimes that all fall at midnight are labelled
     by date. Rows run down from the first, as in Matplotlib's `imshow` and
     seaborn's `heatmap`; cells without readings are left blank. A colour
     bar at the right (shown while **Show legend** is ticked) replaces the
     legend, and its scale spans every panel's cells, or the typed **Colour
     from** and **Colour to**, beyond which cells take the end colours. The
     colour maps, chosen under **Style → Heatmap cells**, are Matplotlib's
     Viridis (the default), Magma, Cividis, Greys and the diverging
     Coolwarm, sampled from its lookup tables.
     **Write values in cells** writes each cell's value to three
     significant figures, in dark or light text to suit the cell, when every
     value fits its cell. **Mark cells below** outlines in red, inside its
     edges, each cell whose value is below the number typed (a cell too
     small to outline gets a red stroke across it). Each group and each colour column gets its own
     titled panel, as cells would otherwise cover each other. An axis shows
     at most 1,000 distinct values; aggregate first for more. Axis limits and
     reference lines do not apply to heatmaps, whose axes hold categories.
   - **Map** draws readings at their positions: **Longitude (X axis)** and
     **Latitude (Y axis)** take numeric columns in decimal degrees, and the
     optional **Colour by** a numeric column whose values colour the marks
     through the heatmap's colour map, with a colour bar in place of the
     legend (and **Colour from** and **Colour to** limits). Without one,
     each group takes its series colour. Readings that are missing, outside
     ±180° longitude or ±90° latitude, or exactly at 0, 0 (which GPS
     loggers write before a fix) are left out. **Marks**: **Points** draws
     each reading, the highest values last, so on top, one marker per
     screen position; **Tracks** joins each source's readings (by
     identifier, else by file) in time order, the mean of each segment's
     two ends colouring it, and breaks the line where a gap exceeds five
     times the track's median interval; **Grid** bins readings into cells
     of **Cell size** metres (by default a round size about 1/40 of the
     map's wider side; at most a million cells), from the south-west
     corner of all readings, each showing the **Cell statistic** of its
     colour values, or its number of readings without a colour column.
     The map is drawn in an equirectangular projection about its middle
     latitude, accurate to well under 1% across a city or region: a degree
     of longitude is cos(latitude) as long as one of latitude, and the
     narrower of the two ranges is widened about its middle to fill the
     plotting box, after any typed limits: the typed area shows in full,
     centred, and only the other side widens. **Scale bar and north arrow**
     (on by default) draws a bar of a round length (1, 2 or 5 times a power
     of ten metres) no longer than a fifth of the map's width at the bottom
     left, and an arrow at the top right. Gridlines are lines of longitude
     and latitude. Log axes do not apply.
     **Overlays → Add GeoJSON…** reads a GeoJSON file (a FeatureCollection,
     a Feature or a bare geometry; every geometry type, with altitudes
     ignored and features without a geometry skipped) and keeps its shapes
     in the view, rounded to a millionth of a degree, as **Join table**
     keeps its table, so a saved view does not depend on the file. Overlays
     draw beneath the readings, in their listed order: filled polygons (when
     **Fill** is on, at 22% opacity, holes left open), then polygon
     outlines and lines, then points as small circles, labelled by the
     chosen property (by default one called `name`, in any case). **Fit map
     to it** includes the overlay's bounds in the map's extent; otherwise
     the map fits its readings and overlays are clipped to it. Positions
     must be longitude and latitude in degrees: a file whose `crs` names
     another system, or with a position outside ±180°/±90°, is refused,
     as is one of more than 250,000 vertices.
     **Background image → Add image…** reads a PNG, JPEG or TIFF (at most
     30,000 pixels a side) and keeps it in the view as a PNG, scaled with a
     triangle filter to at most 4096 pixels a side. It is placed by, in
     order: a GeoTIFF's ModelTiepoint and ModelPixelScale (or
     ModelTransformation) tags, with its GeoKeys saying whether they are
     degrees or Web Mercator (EPSG:3857) metres, and PixelIsPoint ties
     moved to the pixel's corner; else a world file beside the image (the
     extension's first and last letters with `w`, the extension with `w`,
     or `.wld`), its system read from a `.prj` file beside it, or, with
     none, from its numbers (degrees if they are within ±180°/±90°, else
     Web Mercator metres). Rotated images, and other projected systems
     (a national grid or UTM, say), are refused. A Web Mercator image is
     resampled when read so that its rows are evenly spaced in latitude,
     and its edges converted to degrees. An image with no placement takes
     typed **West**, **East**, **South** and **North** edges. It draws
     first, beneath the reference ranges, gridlines, overlays and
     readings: bilinear where enlarged, averaged where reduced, its own
     transparency kept, and at **Opacity** blended with the canvas colour
     (in SVG, embedded as a PNG at the canvas's resolution, with its
     transparency). **Fit map to it** includes its edges in the map's
     extent. **Credit** is drawn small at the bottom right of the map, on
     a pale backing, above everything else.
     **Web map → Fetch map for the area shown** fetches a background for
     the area the shown map's first panel draws (after its proportions are
     kept), from OpenStreetMap's standard tiles or a custom address with
     `{z}`, `{x}` and `{y}` (and its credit), kept in the app's settings
     file rather than the dataset. It picks the most detailed zoom level
     whose tiles number at most 36 (OpenStreetMap) or 64 (custom) and
     stops at the first that draws the area at least as wide as the
     plotting box is drawn; downloads them one at a time, on the click
     only, with a `SWBench/<version>` User-Agent and a 30-second
     limit (cancellable between tiles); stitches them (256- or 512-pixel
     tiles), crops to the area, and places the result as a Web Mercator
     image with the source's credit, in the draft, to Apply. Nothing is
     prefetched or kept besides the stitched image, and only the map's
     edges are sent.
   Groups sit side by side within each category of box and bar plots, and
   categories get no vertical gridlines. Statistics such as box quartiles
   and histogram counts are kept with the plot, so a legend, axes or other
   appearance change redraws without recomputing them.
   **Reference lines** adds lines at fixed values, such as a guideline level,
   to every plot type and panel: horizontal at a Y value, or vertical at an
   X value (a date and time on a time axis, such as `2026-03-01 06:30`).
   Vertical lines are left out of box and bar plots, whose X axis holds
   categories. A value in **To** shades the range between the two values
   instead. Each has a colour, a style (dashed, solid or dotted, with
   Matplotlib's dash lengths) and an optional label, written beside the line
   on a light backing; labels of vertical lines run up the line. As with
   Matplotlib's `axhline` and `axvspan`, lines and ranges widen the
   automatic axis range to stay in view, ranges lie beneath the gridlines,
   and lines are drawn over the data. Reference lines are a plot step, so
   they are undone, saved and exported with the other steps.
   Use **Axes** to set axis limits (axis titles are set under **Style**).
   Leave a field empty to keep it automatic. Y limits are numbers; X limits
   are numbers for scatter plots and histograms, and dates such as
   `2026-03-01` or `2026-03-01 06:30` for line plots. Box and bar plots
   always show every category. Marks beyond the limits are clipped to the
   plotting box.
   **Log X** and **Log Y** put a numeric axis on a logarithmic scale, with
   ticks at powers of ten (every few powers over a wide range), or at 1, 2
   and 5 times each power over a narrow one, and minor ticks between. They
   apply to the Y axis of every plot type but heatmaps, and to numeric X
   axes: lines over numbers (not times or named calendar parts), scatter
   plots and histograms. Values at or below zero are left out, as
   Matplotlib masks them, and a line breaks where one was. Limits and
   reference lines on a log axis must be above zero. Details by plot type:
   - Histograms on a log X axis bin in log space, so the bins are equally
     wide on the axis; a density is then per power of ten.
   - Boxes and bars are worked out from the readings and then drawn on the
     log scale, so a mean is the mean of the readings, not of their logs.
     Error bars reach unequally above and below. Bars and histogram bins
     rise from the power of ten below the lowest.
   - Scatter fits on log axes fit the logs of the values, which is a power
     law on two log axes; the summary reads, for example,
     `log₁₀ y = 1.25 log₁₀ x − 0.38`. With one log axis, the Y = X line is
     drawn as the curve it becomes. Agreement plots keep linear axes, as
     their differences can be negative.
   - Overlaid plots in a combined figure share a scale on each axis, so
     plots with a log scale and plots without one on the same axis cannot
     be overlaid.
   To split a plot into panels, apply grouping, open **Panel**, enable
   **Panel mode**, and select one or more applied grouping variables. Each
   observed combination gets a titled panel, with the remaining groups drawn as separate
   series. Colours and legend entries follow only the remaining groups, so a
   group has the same colour in every panel and appears once in the legend.
   Panels share axis ranges by default. Clear **Share X range** or **Share Y
   range** under **Axes** to fit each panel to its own readings; typed limits
   apply to every panel. An outside legend lists every remaining group,
   while an inside legend lists those in its own panel. Use **Apply panel
   settings** to redraw the plot.
   **Design panels…** (once the panel variables are applied, with at least
   two panels on screen) sets the grid: **Columns** is **Automatic** (the
   columns that fit the canvas best) or **Fixed** at a number, and the cards
   show the order the panels fill it, left to right and then down, as
   Matplotlib subplots do. The window shows the grid the plot will draw,
   such as “Automatic · 3 columns × 2 rows at this canvas size”: automatic
   columns are worked out from the room the plot was last drawn in, so the
   preview wraps where the plot does. Drag a card by its name, or use ◀ ▶,
   to move it; type in its **Title** to give the panel a title of its own
   (empty keeps its own); **Add blank cell** adds an empty cell to drag where
   a gap is wanted, such as to line up rows, and **×** removes it; **Reset
   order** goes back to sorted order, keeping typed titles. **Apply** draws
   it and records one Panel step, so the design is kept by Undo, saved
   views, duplicated tabs and exported steps (as `columns`, and `order`
   listing each panel by its grouping values, with any typed `title`, and
   `null` for a blank). Panels are known by their values rather than their
   titles, so a missing site and a site called “Missing” are told apart, and
   a date keeps its place when the table's time basis changes; orders saved
   by title are still read.
   Panels the order does not name, such as new ones after a filter, follow
   in sorted order, and named panels the plot no longer has are skipped
   but kept in the design: a site a filter hides keeps its title and place,
   and gets them back when the filter changes, even if the design was
   edited meanwhile. A heatmap's panels are known by their groups and the
   measurement they colour, so a room's PM2.5 and temperature heatmaps are
   two panels with titles of their own; a heatmap design saved when they
   were known by their groups alone gives each of a group's panels its
   title, and keeps them together in its place. A panel keeps its title
   and place when a filter leaves it the only one, and a lone heatmap shows
   a title typed for it.
   Applying other panel variables clears the order. Fixed columns that leave
   panels too small for the canvas say so; more columns than cells give one
   per cell.
   To combine plots of several views into one figure, right-click a view
   tab and choose **Combine with…**, or choose **New → Combined figure…**.
   **Combine plots** lists the open Full and Simplified Views with their
   plot type and Y columns; tick two or more, choose **Grid** or
   **Overlay**, and press **Create**. For an overlay, the dialog checks the
   plots from their columns' types and units before anything is read: it
   shows which columns go on each side, or why they cannot be overlaid
   (with **Create** unavailable until that is fixed), and offers **Overlay
   different X columns**. The figure opens as a new tab, such
   as “Combined figure 1”. Each plot in it is a copy of its view's applied
   steps, so the figure stands on its own: it is kept by **Save tab** or
   **Save view as…** (and loaded from **Load view** as a Combined figure),
   duplicated by **Duplicate tab**, and is not changed by later edits to
   the view. **Refresh** on a plot copies the steps of the open view of the
   same name again, to pick up its changes; apply to keep them.
   A figure has its own sections, each with its own Apply and a step in
   **History**: **Plots and layout** and **History** in the left sidebar,
   and the look (**Options**, **Legend**, **Visual**, **Canvas**, **Style**
   and **Export**) in the right one, each side keeping its own open section:
   - **Plots and layout**: **Columns** (**Automatic**, the columns whose
     cells come closest to Matplotlib's 4:3, or **Fixed**), and the plots in
     the order they fill the grid, left to right and then down, as
     Matplotlib subplots do. Each plot has a title, a span of one or more
     columns (a wide time series can run across the top; a plot too wide
     for what is left of a row starts the next one), ◀ ▶ to move it, and
     **Remove**. **Add blank cell** leaves a gap, and **Add plot** adds
     another open view's plot. A sketch shows the grid as it will be drawn
     at the canvas's shape, with its columns and rows (such as “Automatic ·
     2 columns × 2 rows”, worked out from the room the figure was last
     drawn in), spans, blanks and where the legend goes. **Row heights**
     give each row its share of the height in any proportion, such as 2 and
     1 for a top row twice as tall.
   - **Options**: **Grid** or **Overlay**, **Labels** ((a), (b), (c) in each
     cell's corner, optionally with the plot's title), and **Share X
     range**: in a grid, time series take one time range and show dates only
     along the bottom of each column, as Matplotlib's `sharex`: a plot
     leaves its dates and X title to the time plots below it only where they
     cover its whole width, so a full-width plot over one half-width plot
     keeps its own. Their
     plotting boxes line up at both ends, measured with the legends they
     draw, so the same time sits at the same place in each; this holds for
     plots in the same columns with the same span, and plots of several
     panels keep their own.
   - **Legend**: one legend for the figure (each group once, with the same
     colour in every plot), or, in a grid, **A legend for each plot** with
     each plot's own legend settings. An overlay always has one legend for
     the figure. Heatmaps keep their colour bars.
   - **Visual** and **Canvas**: the figure's size, DPI, text sizes and
     gridlines, used by every plot. Each plot keeps its own axes, components
     and reference lines.
   - **Style**: the figure's own look, and settings laid over every plot's
     own **Style**. It has the plot's components, and also the **Figure
     title** above the grid, the **Part labels** (when parts are labelled)
     and the figure legend. Each setting made here applies to every plot
     in the figure and replaces the plot's own; each left automatic keeps
     each plot's. So a plot that sets a font keeps it until the figure sets
     one, and a figure palette or **Each series** setting applies to that
     series in every plot. Axis title text stays each plot's. A plot's own
     background and title are not drawn in the figure: the figure's
     background shows behind every plot, and each plot is labelled by its
     part label. The figure's background moved here from **Canvas**, and
     its font from **Visual**; a figure saved with them there opens with
     them as the automatic values.
   - **Export**: PNG or SVG of the figure as applied, from its finished
     drawing of the open data: while an applied change or changed data is
     still drawing, the buttons wait (“Drawing…”), so an export never mixes
     the new settings or data with the last drawing's plots. A figure with
     a plot drawn as a message instead, such as an overlay of plots that
     cannot share axes, says why and is not exported; the export checks
     again at the canvas size and writes nothing if a plot does not fit.
     The figure is drawn again when its dataset changes, such as after a
     rescan.
   - **History**: the figure's steps. Click a step to go to just before
     it, × to remove it (the first step, which holds the plots as made,
     stays); **Undo**, **Redo**, **Redo all** and **Break history** work as
     for views. A step applied after Undo replaces the next step and keeps
     the later ones. **Export steps…** saves the figure as a steps file
     (format `sensor-workbench-figure`), which **Import steps…** opens as a
     new figure.
   **Overlay** draws the plots on one set of axes. It takes line and
   scatter plots over the same kind of X (all times, or all numbers),
   without panels. Every X and Y column is checked for what it measures:
   its unit, or, when the unit is not known, the column itself, so two
   columns without units are one quantity only if they are the same column.
   All X columns must measure one quantity; differently named X columns of
   the same unit overlay only when **Overlay different X columns** is
   ticked, such as two reference instruments, and the X title then names
   both. A plot whose Y columns measure different quantities cannot be
   overlaid as one, and a column without a unit is shown as “unit
   unknown”. At most two units
   are shown: the first plot's on the left, the other on a right-hand axis
   with its own range, as Matplotlib's `twinx`. Each axis is titled as
   its plot titles its Y axis: with the Y title typed in that plot's view,
   or its own. **Options** shows which
   columns go on each side, such as “Left: PM2.5 (µg/m³) · Right:
   Temperature (°C)”, before the overlay is applied. Every plot's series gets its own colour, and legend entries are
   named by plot title. Box plots, histograms and heatmaps have their own
   kinds of axes, and bar plots run over a text column's categories, which
   lines and points cannot, so they combine in a grid only; when the plots
   cannot be overlaid, **Options** says why and the figure shows it. A
   plot that cannot be prepared shows why in its cell, and the rest draw.
   The plots are prepared in the background, and kept while the figure is
   shown, so changing its layout, labels or appearance only redraws it.
   Prepared plots are also shared between view tabs and figures: a plot is
   prepared once for the same dataset revision, table steps, plot type,
   axes and grouping, whichever tab or figure asks first, so combining
   plots already shown in their tabs, or going back to a figure, does not
   prepare them again. Plots that differ only in legend, appearance, axis
   limits, components or reference lines share them too. Shared plots count
   against **Settings → Background memory** together with the tabs kept in
   the background, the least recently used going first, and the settings
   window shows what both keep, and how many plots were prepared and how
   many were taken from the shared plots instead since the app started.
   Plotters draws the legend as part of the figure. The **Legend** section
   controls its position, placement inside or outside the axes, and columns.
   Use **Visual** to set the canvas width and height and the PNG export DPI,
   from 72 to 300, within 4096 pixels a side (the font, text sizes and
   colours are set under **Style**). Canvas and
   text sizes use reference pixels at 96 DPI, so a higher DPI exports a larger
   PNG with the same proportions and relative text sizes. An outside legend
   is placed within the canvas, beside the axes. The defaults export a
   640 × 480 PNG at 100 DPI, with DejaVu Sans and the Matplotlib colour cycle.
   The preview does not depend on the DPI: it is drawn for your screen, with
   one image pixel per screen pixel, at the canvas size or scaled down to fit
   the pane. It redraws at the new size after the window or pane is resized.
   Lines and text are smoothed by drawing at twice the resolution and
   averaging. **Export** saves the plot as shown with the applied settings:
   **PNG…** at the export DPI (recorded in the file), or **SVG…** at the
   canvas size, with text set in the chosen font, which the viewer needs
   installed to match.
   Use **Canvas** to toggle major or minor gridlines (their colours are set
   under **Style**). The default is a white background with major gridlines.
   Click **Apply visual settings** to redraw the plot
   with the current series. Clear **Resize preview** to show the canvas at
   its full size and scroll when it is larger than the pane. Save the
   view to keep these settings. Helvetica and Arial are available when the
   corresponding regular system font is installed. A saved view using an
   unavailable font draws with DejaVu Sans and keeps its original selection.
   Restart the app after installing a font.
   Use **Style** to set how each part of the plot looks, without changing
   what is shown or where. Pick a component from the list, grouped as
   **Canvas** (figure background, plot area, plot frame, major and minor
   gridlines), **Text and axes** (all text, plot title, X axis, X tick
   labels, Y axis, Y tick labels, and the shared date when it is shown),
   **Series** (all series, each series, and the legend order), **Legend**
   (box, entries and labels, when a legend is shown), **Plot parts** (the parts of the plot's type, below) and
   **Panels** (panel titles, when the plot is split into panels). The list
   shows only what the plot draws; a heatmap has no series, and its cells
   take a colour map instead.
   - Colours take an opacity. Lines take a colour, a width in pixels
     (0.1–20) and a dash: solid, dashed, dotted, dash-dot or long dash.
   - Text takes a font, a size (6–72), a colour, bold and italic. **All
     text** sets the font and colour every other piece of text starts from.
     DejaVu Sans has its own bold and italic faces; other fonts use the
     system's bold and italic faces when they are installed. In SVG, bold
     italic is written as italic.
   - Each axis has its line, ticks (with their length), tick labels (with
     their direction, horizontal or vertical), a number format (decimals,
     thousands separators or scientific notation), the date format of a
     time axis (`strftime` codes such as `%H:%M` or `%d %b`; a custom format
     labels each tick in full, without the shared date), and its title text
     and look. Leave the title text empty for the automatic title. An axis
     line or tick left unset is drawn like the plot frame.
   - The plot title is shown above the plot when its text is set.
   - **X tick labels** and **Y tick labels** list the labels the plot last
     drew along that axis, each with a field for its own wording; left
     empty, a label keeps its automatic text. A wording goes with the label
     as drawn, such as "Kitchen", "10" or "Mar", so it returns wherever that
     label does, and a worded label the plot does not draw now stays listed,
     greyed, until cleared. A label not listed, such as one a combined
     figure's plots draw, can be added by typing it as drawn. Ticks are
     still placed and thinned automatically, by the width of the wording.
     The labels drawn are reported for rewording as their automatic text.
   - The legend has its fill, its border, its entries' text, and the length
     of each entry's line. **Legend labels** lists every series with a
     field for its legend wording: the same wording as **Legend name**
     under **Each series**, all in one list.
   - Typed text takes escapes for what a keyboard does not type: `\n`
     starts a new line, `\t` is a tab (four spaces), `\\` a backslash, and
     `\u00B2` or `\u{B2}` the character with that Unicode code, such as ²
     (`PM\u2082.\u2085` gives PM₂.₅). Any other backslash stays as typed.
     They work in the plot and figure titles, the axis titles, legend
     labels, tick labels, panel titles typed in the panel designer and
     reference line labels. Text of several lines takes the room it needs:
     the plot moves down below a title, an axis title or a row of tick
     labels of two lines, the legend's row grows, with the key centred on
     the lines, and the Y axis title's lines stack across, read upwards.
     Lines are spaced 1.2 times the text size, as in Matplotlib. Where a
     line break does not fit, as in a fit or event summary, a Paired
     block's title or a combined figure's part labels, the lines are
     joined with spaces.
   - **All series** sets the palette and what every series starts from.
     The palettes are **Default** (Matplotlib's Tableau 10 colour cycle),
     **Okabe–Ito** (eight colours told apart with any common colour vision
     deficiency), and **Greyscale** and **Viridis**, which spread their
     colours along the scale in legend order however many series there are.
     A group keeps its place in the palette: switching palettes recolours
     each group with the colour in the same place (with eight colours,
     Okabe–Ito leaves a ninth and tenth group their default colours). Then,
     by plot type: line
     width and dash (lines, and histograms drawn as steps), marker shape
     (circle, square, triangle, diamond, cross or plus) and size (scatter),
     and opacity (lines, markers, bars, bins and boxes, with their own
     automatic values such as 80% for boxes and half for overlaid
     histograms). Line plots add the band opacity; bars, histograms and
     boxes add an outline, which bars and bins have none of until set.
   - **Each series** picks a series by its automatic legend name and sets
     its own colour, the settings above, and the legend's wording for it.
     Settings left automatic follow **All series**. A series' style stays
     with its name: a series the plot no longer draws, such as after a
     filter, keeps its style for when it returns, and **All series** offers
     to remove such styles.
   - **Legend order** moves entries earlier or later; entries never moved
     follow in their automatic order. Marks and panels keep their places.
   - **Plot parts**, by plot type:
     - **Box parts**: the whiskers and their caps, and the median, as
       lines; outliers and means as markers with an edge, fill, shape and
       size (a transparent fill leaves a marker hollow). Outliers and means
       show when ticked under **Components**.
     - **Fit and agreement lines** (scatter): the fit line, the Y = X line
       (no difference in an agreement plot), the mean difference and the
       limits of agreement, and the fit summary's text. A line or summary
       row left without a colour takes its series' colour.
     - **Heatmap cells**: the colour map, edges between cells (none until
       set), and the values written in cells (dark on light cells and light
       on dark, unless given a colour).
     - **Colour bar**: its frame and ticks, labels with their number
       format, and title. Its labels follow the Y tick labels, and its title
       the Y axis title, until styled themselves.
     - **Reference lines**: the width of every line, the shading of ranges
       (20% by default), and the labels' text, in each line's colour unless
       given one. Each line keeps its own colour and dash, set with its
       value under **References**.
   The marker size and opacity, the band opacity and the heatmap colour map
   moved here from **Components**; a view saved with them there opens with
   them as the automatic values. The legend's text, left automatic, reads
   on the legend's fill: dark on a light fill, light on a dark one.
   A changed component is marked “changed” in the list, with **Reset** beside
   its name; **↺** beside a setting returns that setting to automatic.
   **Reset all styles** clears every component, and **Apply style** redraws
   the plot. Anything left automatic draws as before, so a view saved
   before **Style** existed opens unchanged: its font, text sizes,
   background and axis titles show here as the automatic values.
   **Style presets**, at the top of **Style** for plots and combined
   figures, keep a look under a name: the style without the words that
   belong to one plot (its title, axis titles, tick label wording, and each
   series' own settings and order), the canvas, and the visual settings
   (fonts, text sizes, date labelling, canvas size and DPI). **Apply** lays
   a preset over the plot or figure as one step (**Apply a style preset**
   in **History**), keeping its own words and, with **Canvas size and DPI
   too** unticked, its size and DPI; whether the preview resizes stays its
   own. Presets are saved in `style-presets.json` beside `settings.toml`,
   for every dataset; a saved view keeps the look itself, so it opens the
   same after a preset is changed or deleted.
   Only visible rows are rendered, using 18-point rows.
   Use **Columns**, **Filters**, and **Sort** in the table's left sidebar to configure
   the view. The column selector in a Simplified Table lists only columns in
   that preset. Drag a column by its handle in **Columns**, then press **Apply
   columns**, to change their order; the search box lists only the columns
   whose name, or name as shown (Datetime for `timestamp`), contains its
   text, and **Select matches** and **Clear matches** tick or untick those.
   Every drop-down list of columns (filters, sort, the other steps' column
   choices, the plot's axes and grouping, **Insert column**) starts with a
   search field, empty and focused each time it opens. In **Filters**, choose one of the displayed columns.
   Text categories load automatically from the rows currently in the table.
   You can also match text with a regular expression or set inclusive numerical
   or datetime bounds in the selected column's clock. Datetime filters accept time-of-day bounds, and
   duration bounds, such as for length, take `2:30:00`, `1d 02:00:00` or `2.5h`. **Positive** keeps matches and **Negative**
   removes them. Applying another filter narrows the current result, even when
   it uses the same column. **Highlights** adds a colour to a column: on
   every cell and its heading (**Whole column**), or only on cells whose
   value is between two inclusive bounds (numbers, durations, or datetimes
   on the table's clock, either end open), equals a text or true/false
   value as shown, matches a regular expression, or is missing. Rules are
   matched on each cell's value as the table shows it, when its rows are
   read for the grid. Where highlights on a column overlap, the one added
   later shows (up to 255 are used). Highlights are steps
   (**Highlight …**, **Remove highlight on …**, **Clear highlights**,
   removal matched by the highlight itself, not its position), saved with
   the view and in exported steps, but they never change the table: the
   view is not prepared again, and plots, CSV exports and statistics
   ignore them. A highlight on a column the table lacks is kept and shown
   greyed in the list. Applying an operation prepares its form for the
   next operation. The **Undo** and **Redo** icons are at the top of the
   table sidebar. Each step is recorded when **Apply** (or a button that
   acts at once, such as **Clear sort**, a filter's **Remove**, or a
   **Table time** choice) is pressed, with the settings applied, the sidebar
   section they came from, that section's own inputs, and whether the view
   showed its table or its plot just then. Only one section's settings are
   applied at a time; inputs left unapplied in other sections stay there
   while you work, but are not part of the step. **Undo**, **Redo**, **Redo
   all** and clicking a step in **History** all show the step they reach as
   it was just before Apply: its section opens (on whichever sidebar it
   belongs to) with its inputs, the central pane shows the table or plot as
   it did then, and every other section is at its default; for plot
   sections that is the settings in effect at that step. Redoing to the end
   shows the last step's section as right after Apply. Views saved before
   these were recorded take a step's section from its kind, the plot for
   plot steps and the table otherwise, and its inputs from what was saved.
   **History** lists
   the operations: applied ones, then undone ones (dimmed). Applying a
   change after undoing replaces the next undone step: go back to step 7,
   change it, and the change becomes step 7 while steps 8 onwards stay, to
   be redone on top of it. With **Insert step** ticked (under **History** on
   the left sidebar) the change is inserted as step 7
   instead, and the old step 7 stays as step 8. The hint below the box, and
   the status bar after applying, say which happened.
   **Redo** redoes the next step and **Redo all** redoes them in order to
   the end. Each step is checked first against the view's columns and the
   steps before it, as importing steps checks them, with a calculation's
   result type worked out again; a step that no longer fits (such as a sort
   by a column an inserted aggregation removed) is not applied, and redoing
   stops there. That step is shown in red in **History**
   with the reason, **Redo** and **Redo all** are unavailable and their
   tooltips give the reason, and the status bar repeats it. The step stays
   in the history: once a later change makes it fit again (say, a
   calculated column restoring the missing column), it can be redone.
   **Remove filter** steps record the filter they removed, so they remove
   the same filter wherever inserted steps moved it. **Break history**
   deletes every step after the current one, to start a clean history from
   there; it is not itself an undoable step. Click a step in **History** to
   go to just before it, as undoing it would: the steps before it are
   applied, it and the steps after it are undone, and it is highlighted.
   Its sidebar section opens with the inputs it was applied with (for a
   plot step, its settings), so that changing and applying them replaces
   it, and the central pane shows what it did then. Going back undoes;
   going forward redoes with the same checks,
   stopping at a step that no longer fits. **End**, after the last step,
   applies every step the same way. The 🗑 button beside
   a step removes it. Removing an undone step changes nothing else; removing
   an applied step redoes the applied steps after it without it, with the
   same checks, so one that depended on it is left undone and marked in
   red. Removing is not itself an undoable step. A saved view opens even when
   its undone steps no longer fit; only the applied steps must.
   Double-click a Full, Simplified or Coverages view's tab to rename it:
   type the name, then press Enter or click elsewhere to keep it, or Escape
   to keep the old one. Names must not be empty or another open tab's, and
   are kept with the dataset. Right-click a tab for **Duplicate tab**, which
   opens a copy named "*name* (copy)" holding the applied steps up to the
   current one (so that step is the copy's last; undone steps are not
   copied) and showing the table or plot as the original does, and **Save
   tab**, which saves the view in the open dataset under its tab name,
   replacing a saved view of that name. A saved view is a copy: renaming a
   tab does not rename what was saved under its old name.
   Use the **Save view as…** icon in the left sidebar to name the current view and save
   its edits and undo/redo position in the open dataset. The **Load** icon
   lists saved Full, Simplified, and Coverage views, and includes an option
   to delete a saved view. **Dataset → Save dataset** writes these changes to
   the dataset file. A saved table runs against the current dataset,
   including newly scanned sources.
   Use the **Export table as CSV or Parquet…** icon at the top of the left
   sidebar to choose a file name and folder in the system's save dialog (the
   view's name is suggested) and export the current table, or **Tools →
   Export table…** to type a path. A name ending in `.parquet` writes
   Parquet: columns typed as Float64 (numbers), Int64 (whole numbers),
   String, Boolean, Datetime in milliseconds without a time zone (as shown
   on the table's clock; `timestamp_utc` is UTC) and Duration in
   milliseconds, in row groups of 65,536 rows. Otherwise it writes CSV.
   **Add column** inserts an empty text, numeric, boolean or datetime column. **Map column
   values** sets a column from typed conditions, with AND evaluated before OR.
   **Cast column values** turns numbers into text, into durations (read as
   hours) or into true/false (zero is false), text into true/false (`true`,
   `yes`, `y`, `t`, `on` or `1`, and `false`, `no`, `n`, `f`, `off` or `0`,
   ignoring case), into durations (`2:30:00`, `1d 02:00:00`, `90m`, `2.5h`),
   into numbers or into datetimes (written as for datetime
   metadata and read on the table's clock; text with an offset is that
   instant, shown on the table's clock, so in a Dar es Salaam table
   `2026-05-12T09:00Z` and `2026-05-12 12:00` are the same),
   durations into numbers of hours or into text (`0d 02:30:00`), and
   true/false into text or into 1 and 0. Text that can't be read as the
   chosen type casts to a blank. As for datetime metadata, in a
   **Source local time** table a clock time the source's clocks skipped or
   repeated, such as `2026-10-25 01:30` in London, names no single instant
   and casts to a blank; write the offset (`+01:00` or `+00:00`) to say
   which is meant. A UTC table reads text without an offset as UTC.
   **Calculate column values** accepts column names (use `col('name')` for names
   with spaces or punctuation), numbers, booleans, quoted text, arithmetic,
   comparison, and boolean operators. For example, `PM - mean(PM)` centers a
   measurement on the rows left by earlier filters. The supported aggregate
   functions are `mean`, `sum`, `min`, `max`, and `count`. They skip missing
   values.

   | Form | Meaning |
   | --- | --- |
   | `+ - * / % **` | Arithmetic on numbers |
   | `== != < <= > >=` | Comparisons of numbers, text, booleans or times |
   | `& \| ~` | And, or, not of true/false values |
   | `'text'` or `"text"` | Text to compare with, exactly and case-sensitively: `col('filter type') == 'PTFE'`. Write `\'` for a quote inside |
   | `if(condition, value_if_true, value_if_false)` | One of two values, by a true/false condition |
   | `is_missing(x)` | True where `x` is blank |
   | `days(n)`, `hours(n)`, `minutes(n)`, `seconds(n)` | A duration of `n` of that unit: `hours(1.5)` |
   | `datetime - datetime` | The duration between them: `timestamp - col('start')` |
   | `datetime + duration`, `datetime - duration` | A datetime: `timestamp + hours(2)` |
   | `duration + duration`, `duration - duration` | A duration |
   | `duration * number`, `duration / number` | A duration: `elapsed / 2` |
   | `duration / duration` | A number: `elapsed / hours(1)` is hours, `elapsed / minutes(1)` minutes |

   Durations between datetimes are real time, whichever clock the table
   shows: in **Source local time** tables the calculation reads each
   datetime's instant (the readings' own UTC times, and datetime metadata as
   entered), so across a clock change `timestamp - col('installed_at')` is
   not off by an hour, and two readings shown at the same 01:30 when the
   clocks go back are an hour apart. Adding a duration to a datetime adds
   real time too, shown on the clock: in London on the night the clocks go
   forward, 00:30 plus `hours(1)` is 02:30. Every datetime in the table's
   calculations is an instant, whether read, calculated, cast or mapped, so
   a column calculated from a calculated datetime is exact too, and so are
   `min`, `max` and `mean` of durations between datetimes. Each is shown on
   the clock only in the table. **Map column values** compares datetimes as
   shown, on the table's clock, and a datetime it writes is read on that
   clock; as for casts, a clock time the source skipped or repeated is
   blank. **Datetime (UTC)** stays UTC throughout: it is shown, sorted,
   filtered, compared in conditions and exported in UTC beside any column
   edits. A datetime calculated from it is shown on the table's clock, like
   every calculated datetime.
   After an aggregation, rows mix sources, so datetimes there are the clock
   times shown.
   **Join table** brings columns into the view from a CSV file, matching
   one of its columns (unique and set in every row) with a view column at
   that step. It is a left join: every row stays, and rows whose key the file
   lacks get blanks. Keys are read as the view column's type: text matches
   exactly after trimming spaces, numbers by value, true/false, durations,
   and datetimes as shown on the table's clock. Columns brought in are
   numbers if every set value is a finite number, datetimes if every one
   reads as datetime metadata does (a value without an offset is a clock
   time on the table's clock; one with an offset is that instant), and text
   otherwise. Their names must be new to the view. The whole file, up to
   100,000 rows and 10 MB, is kept in the step. **Check matches** counts the
   file's keys found among the view column's values at that step, and gives
   examples of keys on either side without a match.
   **Link dataset** brings columns into the view from another dataset file,
   or from the table of a view saved in it, matching rows by one or more
   pairs of columns, all of which must hold. The other dataset's value can
   equal the row's, be at or before it, at or after it, or be the nearest to
   it among the rows that meet the other pairs (one such pair at most); all
   but equal take numbers, durations or datetimes and an optional greatest
   distance, inclusive. Text is trimmed and compared exactly, numbers and
   text by value as numbers, and blanks match nothing. Before an aggregation
   datetimes are compared as instants; if either table is aggregated, as
   shown. A row that matches several stops the step, unless it takes the
   first or last by a column (which stops too if the matches tie, equally
   near ones included), the smallest of a formula, or summarises each column
   over them. Or it is repeated for each match, next to each other and in the
   other dataset's order: later steps, plots and exports take every copy,
   while what earlier steps worked out is kept. That makes at most 20,000,000
   rows, or 5,000,000 after an aggregation, and stops beyond. With `once`,
   two rows that match the same row of the other dataset stop it too. A
   formula, `condition`, may take the place of the pairs or stand beside
   them. It is an expression as for calculated columns, without whole-column
   statistics, whose columns are `this.name` and `other.name`, or
   `this.col('name')`; nearest is then of the rows it leaves. Its parts that
   read one row are worked out once per row, with dates on that row's source
   clock, and `==` between a part of each at its top level is looked up. The
   rest is tried on each remaining pair, up to 500,000,000. Rows with no
   match get blanks, also in a count. The step keeps this rule and the
   file's place, relative to the dataset's own folder where they share one;
   saving elsewhere updates it. The other dataset is read as last saved, up
   to 5,000,000 rows, whenever the table is prepared, and open views are
   prepared again within a few seconds of its file changing. Links that lead
   back to a view being read are refused.
   **Match readings** adds a column of readings from other sources at about
   the same time as each row, before an aggregation. **Nearest reading**
   takes the reading of the chosen column closest in time to the row's
   (earlier on a tie) within the tolerance either side; **Mean of
   readings** averages all those within it. Readings are never the row's
   own source's, come from every reading in the dataset whatever the
   filters above the step (with earlier column edits applied), and can be
   limited to sources with the row's value of a column (**From sources with
   the same**) or to sources whose column has a value (**Only from sources
   where**; text compares after trimming spaces). Times are compared as
   instants. Missing readings are left out; a row with none in reach gets a
   blank. Nearest keeps the column's type (numbers, durations, datetimes,
   true/false); a mean takes numbers or durations. The column is worked out
   once when the table is prepared.
   **Values over time** adds a column worked out at each row from the rows
   around it in time, along a chosen datetime column (`timestamp` by
   default, `window_start` after an aggregation). Before an aggregation each
   source is a timeline; after one, each combination of the aggregation's
   **Group by** columns is, or all rows when it has none. Rows are taken in
   time order regardless of the table's sort, and rows without a time get a
   blank. Filters above the step decide the readings it sees; filters after
   it only hide rows. The value of each row is worked out once when the table
   is prepared.
   - **Running mean, median, minimum, maximum, sum, count, standard
     deviation**: over the readings in (t − length, t], or
     (t − length/2, t + length/2] with **Centre the window on each row**,
     leaving out missing values. An empty window is blank, or a count of 0.
     The standard deviation is the sample one, blank for fewer than two
     values.
   - **Change from previous reading** and **Change per hour**: from the
     previous reading in time that has a value, per hour of the time between
     them for the rate. A datetime column's change is a duration.
   - **Cumulative sum**, and **Time integral** by the trapezoidal rule in
     value-hours.
   - **Previous reading** and **Next reading**: the value a number of rows
     back or ahead in time order.
   - **Bridging gaps up to** (all but the running statistics): the longest
     gap between two readings to span; longer gaps leave the change, the
     previous or next value blank and add nothing to an integral. Empty
     spans any gap.
   In **Source local time** tables lengths of time are between instants,
   and datetimes a step gives are shown on the table's clock. Running
   statistics, cumulative sums, changes and earlier or later values keep
   durations as durations; the rate and integral need numbers.
   Comparisons take durations too, such as `elapsed > minutes(30)`, and
   `abs`, a minus sign, `mean`, `sum`, `min` and `max` of durations are
   durations (`count` is a number). Other combinations, such as a duration
   plus a number, are refused with a message saying what durations combine
   with. In `if`, both values must be numbers, both true/false, both
   durations or both datetimes; mixing them is refused. A missing condition gives a missing result. Only the chosen value
   counts, so `if(volume == 0, 0, mass / volume)` gives 0 rather than blank
   where the volume is zero. `if` can be nested,
   `if(x > 0, 1, if(x < 0, -1, 0))`, and combined with `is_missing` to fill
   gaps, `if(is_missing(x), y, x)`. Statistics may appear inside, as in
   `if(PM > mean(PM), 1, 0)`. A column named `if` or `is_missing` is still
   reached by its name, or with `col('if')`.
   The **Expression syntax** panel lists supported math functions. Missing
   operands and non-finite results produce missing values. `date`, `year`,
   `month`, `day`, `hour`, `minute` and `weekday` read a datetime as the table
   shows it (each source's local time before an aggregation in a source-local
   table, and UTC for `timestamp_utc`); schemas' calculations cannot use them.
   `lower`, `upper`, `trim`, `replace`, `extract` (a Rust regular expression),
   `contains`, `number` and `text` work on text, and `+` joins it; empty text
   is a blank. The texts and pattern given to `replace`, `extract` and
   `contains` are quoted, not columns. Calculations return
   a number, boolean, text, duration or datetime and preserve the type when updating
   an existing column.
   The form checks the expression as it is typed against the view's columns,
   showing the type it gives or why it cannot be worked out, and enables
   **Calculate column** only for a valid one. **Insert column** puts a column
   at the cursor, bare when its name is a plain identifier and as
   `col('name')` otherwise. **Preview** works out the calculation on the view
   in the background without adding a step: the first ten values beside the
   view's first datetime column (else its first column), and the number of
   rows, out of all of them, left missing.
   Edits replay from the saved table history over the imported dataset. Row-wise
   transformations are evaluated when a page is read. Filtering and sorting
   scan just the columns they need. Whole-table statistics scan their input
   columns once per calculation step.
   Aggregations offer `mean`, `sum`, `min`, `max`, `count`, `median`, `q1`
   and `q3` (the first and third quartiles, interpolated linearly between
   readings as NumPy's `percentile` does by default), `std`
   (the sample standard deviation, n − 1), `se` (the standard error of the
   mean, std / √n) and `ci`: a confidence interval for the mean from Student's
   t distribution with n − 1 degrees of freedom, as two columns such as
   `pm25_ci95_low` and `pm25_ci95_high`. **Confidence level** sets its level,
   from 50% to 99% (95% by default), which the column names show. Groups with
   a single reading leave `std`, `se` and `ci` empty. `se` and `ci` assume
   each group's readings are independent. Readings close in time from one
   monitor are not, nor are several days from the same monitor or
   household, nor several monitors in one household, and treating them as
   independent makes the interval far too narrow. Aggregate to the
   independent unit first, usually the household (in a trial, the unit
   that was randomised), then aggregate those means with `se` or `ci`.
   Means per monitor and day are still repeated measures of the same
   monitor. Statistics of a
   duration, such as `elapsed`, are durations, apart from `count`.
   `twmean`, `time_above` and `pct_above` weight each reading by the time it
   stands for: within a row, each monitor's readings are put in time order
   (by their instants), and each stands for the time until that monitor's
   next reading in the row, unless that is more than twice the monitor's
   usual (median) interval in the row; a reading before such a gap, and
   its last reading, stand for the usual interval. A monitor with a single
   reading in the row takes the median of the other monitors' usual
   intervals, and with none known every reading counts equally.
   `twmean` is the weighted mean; `time_above` the time stood for by
   readings above the aggregation's **Threshold** (a duration);
   `pct_above` that time as a percentage of all of it. They are taken of
   readings only, not of an aggregated table, and read rows rather than
   whole columns, so they are slower on large tables.
   **Time bins** also take a duration as the **Time column**: bins of
   `elapsed` count from each source's first reading, so 1-hour bins give,
   for example, the mean temperature in each hour of every deployment, lined
   up from their starts. Such bins start at zero whatever the unit, and
   **Window start** is a duration. Calendar parts, completeness and
   **Minimum completeness** need a datetime.
   **Show empty windows** also gives the time bins with no readings
   between each group's first and last, so counts over time read zero
   rather than skipping: their `count` and `sum` are 0, and their other
   statistics blank. No bins are added before a group's first or after its
   last, and at most a million are added in all. It needs time bins of a
   datetime, without calendar parts.
   `completeness` gives the share of the readings expected in a row that
   are there, in percent (`pm25_completeness`, unit %). Each monitor is
   expected to read once per cadence of the value column (its
   `sampling_seconds`, else the cadence measured at scan, else the
   monitor's) from its first reading until one cadence past its last, so a
   monitor that misses nothing reads 100% and one that started late is not
   counted against for the time before. With time bins, a row expects the
   readings of its bin within that span, a bin in source-local time
   taking its true length; without them, those of the whole span. A blank
   value is not a reading, readings are counted after the table's filters,
   and the share is capped at 100%. Each row must be one monitor's
   readings: group by `identifier`, and otherwise only by columns each
   source holds one value of, such as folder tags. It does not combine with
   calendar parts or **Minimum completeness**, and is blank where a
   monitor's cadence is unknown.
   **Events** makes one row per event instead of per window, and does not
   combine with time bins, calendar parts or completeness. An event, as the
   Events plot finds them, starts at a reading of the event column above the
   level that follows one at or below it, with none above it for the quiet
   time before (measured from the first reading for the first event); a
   rise within the quiet time continues the event before; an event ends at
   its last reading above the level; missing values are passed over.
   Events shorter than **lasting at least**, from first to last reading
   above, are left out. Each source is searched on its own (each group of
   an aggregated input). Rows hold the **Group by** values, `event_start`
   and `event_end` (shown on the table's clock), `event_duration` (real
   time), and the statistics of the value columns over the readings from
   start to end, sorted by group and start.
   **Minimum completeness** keeps only readings from windows (such as each
   monitor's hours) complete enough, before time bins or calendar parts pool
   them. Each value column is screened on its own, against the readings
   expected from its own cadence: the field's `sampling_seconds`, else the
   cadence measured for that field at scan, else the monitor's. So a PM2.5
   value logged once a minute by a monitor writing a row every 10 seconds
   expects 60 readings an hour, not 360. A column incomplete in a window is
   left out of it, while the window's other columns still count. A column
   left out of every window an output row pools is blank in that row, its
   `count` too, and a window incomplete for every column is not used.

3. Choose **Dataset → Save dataset** and use the system save dialog to
   choose a folder and filename for the portable `.swb` file.
   **Dataset → Open dataset** opens only **Sources**. Use **New** to create a
   view or **Load** to open one you saved.
   Use **Dataset → Close dataset** to release the open dataset and its views,
   with its figures' drawings and the shared prepared plots.
   Datasets opened, scanned, imported or merged open beside those open. While
   there are several, a row above the view tabs switches between them and
   closes them; each keeps its tabs, forms, histories and drawings, and
   prepared tables and plots of all of them share the background memory. A
   scan, save or other work must finish before switching. A file already
   open is shown rather than opened again, and a dataset can't be saved over
   the file of another open one. ODK's refresh and update read the dataset
   again in its place.
   **Project** keeps datasets to open and close together: a folder with a
   `project.json` (format `wbench-project`), which lists the steps made
   (`name`, `add_dataset`, `remove_dataset`, `rename_dataset`,
   `move_dataset`, `collect`, `set_link`, `remove_link`, `set_main_link`,
   `set_links_on`, `keep_unmatched`, `add_shared_filter`,
   `remove_shared_filter`, `clear_shared_filters`, `set_way`, `set_view`,
   `rename_view`, `remove_view`, `check_view`) and how many are
   applied. Files are named from the project's folder, or absolutely if they share none. Each step, undo and
   redo is written at once, after checking that the file is as last read;
   otherwise nothing is written. A new step replaces those undone. A link
   names two of its datasets, their pairs of columns and what several
   matches do; **Link dataset** fills its form from it, turned around for
   the second dataset, and the view's step keeps its own copy. **Collect
   into folder** copies datasets from elsewhere into `datasets/`, under new
   names if taken, and saves again those whose views link to one that
   moved; it needs every dataset present and without unsaved changes. The Rust
   API is `sensor_workbench::projects`.
   The **map** draws a line between two datasets by the matches of the main
   link between them. Whether an end has many is counted over the whole
   tables, in the background, one pair of datasets at a time, and again when
   a file read for it changes; past 200,000,000 matches it stops, as those
   are many to many. The main link is the one chosen (`set_main_link`), or
   else the one with the fewest matches if each is a match of every other
   link too; links to different saved views can't be compared, and neither
   can those with more than 20,000,000 matches each. `project.json` keeps
   the places of the circles and the main links told apart from its steps,
   under `map`. The Rust API is `sensor_workbench::linked::pairs`.
   While **links are on** (`set_links_on`), each **shared filter**
   (`add_shared_filter`: a dataset and a filter on its whole table) also
   filters the datasets linked to its own. The rows that pass are followed
   by the main links along the shortest way; `set_way` holds the choice
   between ways as short. A row is kept if it matches one that passes, for
   each dataset filtered, and one that matches nothing is hidden unless
   `keep_unmatched` is set. The rows are worked out in the background from
   the files as saved, one dataset at a time, and again when a file read for
   it changes. Every view then starts from them: calculated columns are
   worked out on all rows, and aggregations, filters, plots and exports on
   those kept. Links in the view find only the rows kept in the datasets
   they lead to. Views and exported steps don't hold shared filters. The Rust
   API is `sensor_workbench::linked::shared`.
   A column chosen from another dataset under a **Dataset** box, in the
   plot's or the table's sidebar, comes in by a link step of the view, with the main
   links' rules. A way through several datasets is one step, whose `through`
   lists each hop: its dataset, `pairs`, `condition` and `several` (which
   match to go on from; all, unless it takes one). A row reached in several
   ways counts once, and `several` of the step itself then says what to do
   with those reached. With `joined`, a step that repeats rows adds its
   columns to an earlier one that repeated them for the same matches. The
   view is saved in the project once. The Rust API is
   `sensor_workbench::linked::through`.
   A view of the project (`set_view`) names the dataset its rows start from
   and holds the steps made on them, as **Export steps** writes, with links
   to the project's datasets as `project:NAME`. It opens as a tab of that
   dataset, marked **(project)**. **Save in project** in a tab's menu writes
   its steps to the project, not to the dataset, and closing the tab, its
   dataset, the project or the app asks if there are any not saved there.
   Each view keeps, in `used`, a digest of every dataset it reads as it was
   when last checked: its sources, columns and rows, and the steps of a saved
   view that a link goes through. A message above the view and on the
   project's screen names those that differ now, looking again every two
   seconds, until **Mark as checked** (`check_view`) records them as they
   are. The Rust API is `sensor_workbench::project_versions`.
   Closing one, or quitting, which asks about each in turn, asks to **Save
   dataset…**, **Don’t save** or **Cancel** when it has changes a save keeps:
   one never saved (such as a new scan), or one changed since it was opened
   or saved, such as by added sources, source edits, saved views, figures
   or Coverages tabs. Open table tabs and the selected tab are not kept by
   a save, so they do not ask.

With a dataset open, **Dataset → Export metadata columns…** saves a CSV with one
row per source: `identifier`, `start`, `end` (UTC), then every metadata column,
including folder tags, scan tags and schema `metadata_columns`. **Dataset →
Import metadata columns…** reads such a CSV, matches rows to sources by
`identifier`, and updates any metadata value that differs, as one change that
**Save dataset** keeps. A CSV column that is not yet a metadata column is
created for all sources, so you can add columns by editing the CSV; a name that
clashes with an existing column (ignoring case) is an error and nothing is
applied. `start` and `end` are read-only and skipped, columns with blank or
reserved names are ignored, and the status line reports added columns and rows
with unknown identifiers.

Per-source calculated columns (see `calculated_columns` under Import
options) are filled in when sources are scanned, from the metadata known
then. After entering or importing the metadata they use, choose **Dataset →
Evaluate columns** to recompute them for every source, as one change that
**Save dataset** keeps. Statistics of readings, such as `mean()`, read each
source's data, so evaluation runs in the background and can be cancelled.
Per-reading calculated columns need no evaluation: they are computed as the
data is read. It also uses the calculations in the schemas chosen in the
scan dialog, matched by schema ID and version, so a calculation added to or
changed in a schema file after scanning applies without a rescan. The status
line reports how many values were calculated, how many were left blank, and
which inputs were missing.

Use **Dataset → Merge datasets…** to append two or more saved `.swb`
datasets. Add files with the system chooser, reorder them if needed, and
click **Merge datasets**. The result opens on **Sources**. Use **Save
dataset** to save the result as a new `.swb`. As when a scan is added, a
metadata column's type applies to the whole result: sources from one
dataset take a type the other declares, and values that can't be read as
it are kept as written and listed under **Needs attention**.

The **New** icon in the left sidebar opens a Full View, Simplified View,
Sources View, or Coverages View. Click a view tab to activate it, or **×**
to close it. Click a sidebar section header to expand its controls and
collapse the other sections; click an expanded header to close it.
Ctrl-click (Cmd-click on macOS) a header to open or close that section
alone, leaving the others open. Table sections are listed under **Columns**,
**Over time and other tables**, **Rows**, **Look** and **Steps**, each
group in its own colour. A header says what the section holds: the columns
shown (**Columns · 12 of 40**), the plot type (**General · Line**), the
grouping columns, a figure's plots, the steps applied (**History · 5**, or
**5 of 7** with undone steps), or how many applied steps the section made
(**Filters · 2**).
The Sources sidebar has
**Summary**, **Delete sources**, **Add column**, and **Map column values**.
**Summary** describes the whole dataset, regardless of the table's filters:
the number of sources and readings; the time span from the first reading to
the last in UTC, and the sources' lengths added up ("logged without gaps");
the stored size of the readings on disk, from the files in the working
folder or as embedded in the dataset file it was opened from; the sources
and readings per monitor name, per schema ID and version, and per time
zone; and each measurement column (read from files or calculated per
reading, not metadata) with its unit, the most common interval between its
readings among the sources that have it (the shorter one when tied), and
how many sources have it. **Copy summary** copies it as text.
**Add column** creates an empty metadata column with the entered name, of
the chosen **Datatype**: **Text** (the default), **Number** or **Datetime**.
A datetime column takes values written year-month-day, padded or not, with
a time after a space or `T` if wanted (seconds and fractions optional), such
as `2026-05-12` (midnight) or `2026-5-12 12:00:12`, and optionally `Z` or an
offset such as `+02:00` (hours 00 to 23, minutes 00 to 59). Without an
offset, a value is a time on its source's clock: in the source's time zone
(its **Sources time zone**, else its schema's, else UTC). A clock time that
did not happen there, because the clocks went forward, is refused, and so is
one that happened twice when they went back; the message gives the offsets
to write instead, such as `2026-10-25 01:30+01:00` for the first and
`+00:00` for the second. Day-first and month-first dates such as
`12/05/2026` are refused, since they cannot be told apart. A number
column takes digits with a dot for decimals, such as `12.5`, `-3` or
`1.2e3`; `12,5`, thousands separators, units and words are refused.
Values are checked where they are entered: a cell, **Edit visible
cells…**, **Map column values** and a metadata CSV import all refuse a
value that is not a number or datetime, naming the column and source. The
value is kept as written. A column's type applies to the whole dataset:
sources added by a later scan take it (and the dataset takes a type the new
sources declare), and their values are checked. Values that can't be read,
whether from a scan, an older dataset or an appended batch, are kept as
written: a scan lists each under **Needs attention** with its file and
column, and **Summary** counts those in the dataset now ("2 metadata values
can't be read") and lists them, with the reason on hover. They count as
missing in tables and plots. In tables, a datetime column is a datetime like the readings'
times: shown on each source's clock in **Source local time** tables and as
an instant in **UTC** ones, filtered by a range of datetimes, sorted in time
order, grouped, and used in calculations, such as
`timestamp - col('installed_at')` for the time since installation.
**Map column values** maps a text metadata column using conditions on Sources
columns. Join conditions with AND or OR (AND takes precedence). For list
membership, enter one value per line. **Matches regex** is true when the
column's text matches the regular expression anywhere (use `^` and `$` to match
the whole value, `(?i)` to ignore case); missing values never match. Set a value for matching sources and
either keep or set the value for other sources. The operation evaluates all
sources against their original values, regardless of the table filters.
Drag either sidebar's inner edge to resize it. The arrow at the top of each
sidebar collapses it and reopens it at its previous width when space allows;
**Ctrl+B** does so for the left sidebar and **Ctrl+Shift+B** for the right
one (Cmd on macOS). A collapsed sidebar beside a view or figure shows a
button for each of its sections, with two letters, its name on hover and the
dot of unapplied changes; a click opens the sidebar at that section. The
widths and open state are kept in `settings.toml` (under `[sidebars]`):
saved when a sidebar opens or closes, and on quitting after a resize. The
left sidebar starts 260 points wide and the right one 325. The right
sidebar shows only beside a view or a combined figure.
**Activity** controls the scan and operation log.
Older table views display imported
records without applying historical analysis settings.

## Coverages View

A **Coverages View** (**New → Coverages View**) shows how completely each
monitor recorded a measurement: a map of windows shaded by completeness,
and a summary. Its settings are in the left sidebar, applied with **Apply
coverage settings**; they are kept with the view, and with it when saved
under a name (a coverage saved before it had settings opens with the
defaults).

- **Measurement**: a numeric column, or **Any reading** (a row logged,
  whatever it holds).
- **Window**: an amount of seconds, minutes, hours, days (the default) or
  weeks; weeks start on Mondays.
- **Minimum completeness**: the share of its expected readings a window
  needs to be complete, 75% by default.
- **Two-level rule**: a window's completeness is instead the share of its
  **Inner window**s (an hour by default) within the monitor's span that
  are complete themselves, at the **Inner minimum** of their readings
  (75% by default). With days and the defaults, a day is complete with 18
  of its 24 hours at 75% or more each, the usual air-quality rule. The
  inner window must be shorter than the window and divide it.
- **Shortest gap**: the shortest time from a reading to the next that
  counts as a gap, 60 minutes by default.
- **Clock**: windows in each source's local time or in UTC.
- **Name rows by**: source columns, such as a room, that name each
  monitor's row; monitors sharing a name are told apart by the start of
  their identifiers. Without any, rows are named by identifier.
- **Monitors**: every monitor, or those whose chosen source column holds
  one of the ticked values.

Each monitor is expected to read once per cadence of the measurement (its
`sampling_seconds`, else the cadence measured at scan, else the
monitor's) from its first reading until one cadence past its last, as
Aggregate's `completeness` statistic counts them; a blank value is not a
reading. Its span is its own, so a monitor that started late is not
counted against for the time before.

The map is a heatmap of the windows (columns) by monitors (rows), from 0%
to 100% in the heatmap's colour map, with a window outlined in red when it
is below the minimum. A window a monitor has no reading in is 0%; windows
outside a monitor's span are blank. Hovering a cell names the monitor and
window and gives its readings against those expected. The map shows at
most 5,000 windows: choose a wider window for more. **Map PNG…** and **Map
SVG…** export it at a 960-pixel-wide canvas.

The summary gives each monitor's first and last readings (on the map's
clock), its cadence and where it comes from (hover it), its readings
against those expected, its completeness over its span, its complete
windows out of the windows in its span, its longest time from a reading
to the next, and how many gaps it has. Click a column's name to sort by
it, and again to reverse. Under the two-level rule, the map and complete
windows follow the inner windows, and hovering a cell gives its complete
inner windows too; the completeness over the span stays the share of
readings.

Below it, the gaps list each time of at least the shortest gap from a
reading of the measurement to the next (a blank value is not a reading),
by monitor and time: the last reading before, the next reading, and the
length between them. The first 500 are listed.

**Summary CSV…** exports the summary, with times in UTC; **Windows CSV…**
exports every window of every monitor's span: its readings, those
expected, its completeness, whether it is complete and, under the
two-level rule, its complete inner windows and those in its span; and
**Gaps CSV…** exports every gap, in UTC, with its length in seconds.
Gaps are found from the readings in time order, read in the table's
order; a monitor whose rows are out of time order is read again, its
times sorted.

## File and folder dialogs

Browse buttons open system folder, open-file, or save-file dialogs. You can
also type a path directly. On Linux, the dialogs use an XDG Desktop Portal
backend that supports file selection, with Zenity available as a fallback.

## Import CSV or Excel

**Dataset → New dataset → Import CSV or Excel…** imports one `.csv`, `.txt`, `.tsv` or
`.xlsx` file (one worksheet) without a schema. **Read file** reads the whole
file and shows an import screen:

- The layout, detected from the first rows and corrected here before
  **Read again**: the **Delimiter** (comma, semicolon, tab or bar), the
  one-based **Header row** (rows above it are skipped), **Decimal comma**,
  the **Blank values** besides empty cells (`NA`, `N/A`, `NaN`, `null` and
  `None` to start with, ignoring case) and a **Datetime format** to try
  first, in chrono's notation. ISO 8601, day-first and month-first dates
  with `/`, `-` or `.`, and a few other layouts are tried; when every date
  could be either, day-first wins.
- A row per column: sample values and blanks, the **Type** (**Datetime**,
  **Number**, **True/false**, **Duration** or **Text**, the strictest that
  reads all but one in a hundred values, with the datetime layout shown),
  the **Role**, the dataset **Name** and **Unit** (a unit in brackets in the
  column name, as in `PM2.5 (µg/m³)`, is split off), and **Problems** in
  red, with the first rows affected on hover.
- Roles: at most one **Timestamp**; an **Identifier**, one source per value; a
  **Sensor**, one sensor type per value; **Measurement**; **Metadata**, each
  source's first value; or **Ignore**. Columns named `identifier` and
  `sensor` take those roles, a column named like a timestamp (or else the
  first datetime column) is the timestamp, columns whose value never changes
  within a source are suggested as metadata, and empty columns are ignored.
  Choosing another identifier or sensor column reads the file again to
  count the sources.
- Without an identifier column the file is one source, named after the
  file; without a sensor column every source has the **Sensor type**
  entered. With both, each identifier and sensor pair is a source, and an
  identifier with several sensor types is named with it, as in
  `H01 · particle`. Each sensor type is a generated schema with only the
  measurement columns that have values in its rows; its columns are named
  `particle_PM2.5` and so on, and merge with a sensor type of the same name
  already in the dataset.
- **Timestamps without an offset are in** (an IANA zone, UTC when blank),
  **Sources time zone**, metadata tags, the **Cache folder** and, with a
  dataset open, **Import files already in the dataset again**.
- A line saying what the import will make, such as "Will create 8 sources
  of 2 sensor types (climate: 4 sources, 2 columns; particle: 4 sources,
  3 columns) from 1,536 rows."

**Import** stores the readings in the cache as Parquet, as a scan does,
with each source's rows in time order, and opens **Sources** (or adds the
sources to the dataset shown, if chosen, with the same duplicate, type and identifier
rules as adding a scan). **Needs attention** lists rows left out (no
readable timestamp, a local time the clock skipped, no identifier or
sensor), measurement values left blank because they don't fit their type,
and metadata that changes within a source. Measurements are numbers or
text: datetime, true/false and duration columns are checked, written as
`2026-11-02 06:00:00+03:00`, `true` or `0d 01:30:00` and stored as text for
**Cast column values** to turn into their type in a view. Metadata can be a
number, a datetime or text; values that don't fit are kept and listed, as
for a scan.

Without a **Timestamp** column every row is kept, in the file's order, and
has no time: the time column is null in its Parquet shards, and the
shards' `min` and `max` in the catalog are `null`. Time-based steps (window
and match steps, time-window, calendar and event aggregation), line and
events plots over time, coverage, cadence and source length leave such rows
out; the `timestamp`, `elapsed`, `start`, `end` and `length` columns are
blank for them, and the dataset summary counts them as **Without times**.

**Save settings** writes the screen's choices to the **Settings file**
(TOML); **Apply saved settings** reads it, reads the file again with its
layout and applies each column's choices by its name in the file. The demo
includes `households.csv`, long-format readings from four households with
`particle` and `climate` sensors; **Help → Importing a CSV or Excel file**
opens the import screen with it.

## Import options

- Use **Browse…** beside **Source folder** to choose a directory. The scan
  visits nested folders. Enable **Bundled monitor schemas** for UPAS (`upas`
  v1, and v2 for the layout with its header on row 115), PurpleAir, LCM
  (`lcm` v1, and v2 for the OES1 CSV export), Lascar CO loggers and stove use
  monitor (SUMs) export zips. They are the files in `schemas/`, one per
  monitor and version, with the folder tag levels in `scan-tags.toml`; to
  bundle another, add its file there and to `BUNDLED_SCHEMAS` in
  `src/model.rs`. Enable **Custom schemas** and choose **Folder** to load your own TOML
  schemas. Choose **TOML file** to use a combined configuration or a single schema file, such as a copy saved from **Bundled schemas…**. Use **Tools → Dataset tools… → Propose a schema from a sample**
  to draft a custom schema.
- A schema folder is scanned at its top level for `.toml` files. Each
  monitor can have its own file with top-level `id`, `version`, and
  `timestamp` keys and `[[fields]]` entries. See `demo/schemas/` for
  examples. A `scan-tags.toml` file can set shared `tag_levels`. Set
  these once or use identical values across files. Legacy `[[schemas]]`
  files also work inside a folder. Duplicate schema IDs with the same
  version and conflicting tag levels are reported as errors.
- Set `simplified_view = true` in a `[[fields]]` entry (or `[[schemas.fields]]`
  in a combined file) to show that measurement by default in a Simplified Table.
  The default is `false`. This setting only controls the starting columns in that view.
- Set optional `sampling_seconds` in a numeric `[[fields]]` entry
  (`[[schemas.fields]]` in a combined file) to set the expected spacing of that
  measurement for line plots. Use a positive whole number of seconds.

  ```toml
  [[fields]]
  name = "PM2_5MC"
  source = "PM2_5MC"
  kind = "number"
  sampling_seconds = 300
  ```

  If omitted, the scanner looks for a regular cadence in the source's valid
  readings and saves it with the source. A line connects readings across
  scheduled blanks and breaks when the next reading is more than 25% late.
  For unknown cadence, blank rows continue to break the line. Older datasets
  infer cadence from their stored measurements as needed. Regular aggregated
  plots use their time-bin width. The field's cadence (declared or measured)
  also sets how many readings of it an aggregation's completeness screen
  expects. It does not affect source lengths.
- A number cell holding `NaN` (any case) is read as a missing reading, as
  a schema's `missing` values are, rather than rejecting the file. Other
  text in a number column, and infinite numbers, still reject it.
- With a schema `time_zone` that changes its clock, local timestamps
  around the change are read in the order the file logs them: a time the
  clock passes twice, when it goes back, is its first occurrence until the
  readings have passed it, then its second. A time the clock skipped, when
  it goes forward, cannot be placed: that reading is left out and
  **Needs attention** says how many were and where the first is; the rest
  of the file is imported.
- Set `metadata_columns` at the top level of a schema (or inside a
  `[[schemas]]` entry). Each entry can be a text column name, `[name, kind]`, or
  `[name, kind, unit]`. For example:

  ```toml
  metadata_columns = ["operator", ["sample_mass", "number", "g"], ["batch", "text"],
                      ["installed_at", "datetime"]]
  ```

  Each matching source gets these columns, empty until filled in through source
  editing or metadata CSV import. The `number` and `text` kinds are the same as
  for measurement fields; `datetime` is for metadata only, read as described
  under **Add column** in **Sources**. Names must be unique, must
  not repeat a folder tag level or scan tag, and cannot use reserved names such
  as `identifier`, `start` or `end`.
- Set `[[calculated_columns]]` (`[[schemas.calculated_columns]]` in a
  combined file) to add number columns computed from others. Expressions use
  the same syntax as **Calculate column values**, without whole-column
  statistics. What a calculation uses decides what it gives:

  - **One value per source** when it uses only source metadata: schema
    `metadata_columns`, header metadata, folder and scan tags, or columns
    added later. The result is a metadata column, shown in **Sources**. It is
    calculated when sources are scanned and again on **Dataset → Evaluate
    columns**. For example, a UPAS gravimetric concentration in µg/m³ from
    filter weights in mg and sampled volume in m³:

    ```toml
    [[calculated_columns]]
    name = "gravimetric"
    expression = "((col('post_weight [mg]') - col('pre_weight [mg]')) / col('sampled volume [m3]')) * 1000"
    unit = "ug*m^-3"
    ```

  - **One value per source** also when it uses measurements only inside
    statistics of the source's readings: `mean()`, `sum()`, `min()`, `max()`
    and `count()`, each over all of the source's readings, leaving blank
    readings out. Statistics can use measurements, per-reading calculated
    columns and metadata, and are calculated at scan and on **Evaluate
    columns**, which then reads the data in the background. For example, a
    UPAS gravimetric correction factor, then the corrected readings:

    ```toml
    [[calculated_columns]]
    name = "correction_factor"
    expression = "col('gravimetric') / mean(col('PM2_5MC'))"

    [[calculated_columns]]
    name = "PM2_5_corrected"
    expression = "col('PM2_5MC') * col('correction_factor')"
    unit = "ug*m^-3"
    ```

  - **One value per reading** when it uses a measurement outside
    statistics. The result is a
    measurement column named like the schema's others (`upas_PM2_5_corrected`),
    computed whenever the data is read, so it follows metadata edits without
    re-evaluating or rescanning. It can mix measurements with the source's
    metadata, and works in tables, filters, sorting, aggregations and plots.
    Line plots use the cadence of the measurement it is calculated from. Set
    `simplified_view = true` to show it in Simplified tables:

    ```toml
    [[calculated_columns]]
    name = "PM2_5_corrected"
    expression = "col('PM2_5MC') * col('correction_factor')"
    unit = "ug*m^-3"
    simplified_view = true
    ```

  Columns are calculated in order, and each can use the ones before it; one
  that uses a per-reading column outside statistics gives a value per reading
  too. A per-reading column cannot use statistics itself: calculate the
  statistic in a column of its own and use that column, as above. A blank or
  missing input, or a result that is not a finite number (such as a division
  by a zero volume), leaves the value empty; use `if` to give another value
  instead. Numbers declared in the schema, and metadata columns whose
  filled-in values are all numbers, read as numbers; datetime metadata reads
  as datetimes, in each source's time zone, so
  `(col('removed_at') - col('installed_at')) / hours(1)` gives the hours
  deployed; other metadata reads as text, including a text column declared in
  the schema while it is still blank. For example, a correction that applies only to one filter type, and
  a sampled volume with a default where none was entered:

  ```toml
  [[calculated_columns]]
  name = "volume_m3"
  expression = "if(is_missing(col('sampled volume [m3]')), 1.44, col('sampled volume [m3]'))"

  [[calculated_columns]]
  name = "PM2_5_adjusted"
  expression = "if(col('filter type') == 'PTFE', col('PM2_5MC') * 0.9, col('PM2_5MC'))"
  unit = "ug*m^-3"
  ```

  A calculated column must give numbers, so a true/false `if` belongs in a
  condition, not as the result. Metadata takes precedence over a
  measurement of the same name: a header row or metadata column such as UPAS
  `SampledVolumeOffset`, which is also a measurement in the log, gives its
  metadata value. A calculation that refers to itself or a later calculated
  column, or does not give numbers, and a per-reading column named like a
  measurement, are reported when the schema loads. Per-source values are kept
  to 12 significant digits, so floating-point noise does not show. Evaluation never overwrites values entered in an
  existing column of the same name. Removing or renaming a per-source
  calculated column in **Sources** removes or renames its calculation.
- A CSV schema can capture file header rows as metadata. Add a
  `[csv.header_metadata]` table (`[schemas.csv.header_metadata]` in a combined
  file) for logs whose rows above the header row look like
  `name,value,unit/info`, as in UPAS logs:

  ```toml
  [csv]
  header_row = 118
  data_row = 120

  [csv.header_metadata]
  first_row = 2                  # default 1
  last_row = 117                 # default: the row before header_row
  prefix = "upas_"               # optional, added to every tag name
  include = ["UPASserial", "SampleName", "FlowRate"]   # optional; default captures every row
  exclude = ["LogFilename"]      # optional
  columns = [["UPASserial", "text"], ["FlowRate", "number", "L/min"]]
  ```

  Each captured row becomes a metadata tag on that source, like a folder tag:
  the name is the first field and the value is the second, trimmed, with the
  schema's `missing` values stored as empty. Rows with fewer than two fields
  (blank lines, section headings) are skipped. The optional `columns` entries use
  names before the prefix is added. A declared field selected by the include and
  exclude rules appears even when its value is absent. A schema unit takes
  precedence over the third field from the file. Hover over the column header
  in **Sources** to see the unit or note. Numeric metadata is available for
  filtering and aggregation in **Full Table**. Blank values are missing. A
  declared number or datetime value that can't be read, such as `24,5`, is
  kept as written, listed under **Needs attention** with the file and
  column, and read as missing. A name that is reserved, repeated, or already used by a folder
  tag, schema metadata column, or scan tag fails that file and is listed under
  **Needs attention**; set a `prefix` or `exclude` the row. Header metadata
  cannot be combined with `concatenate_by_folder` or worksheets. The bundled
  UPAS schema captures a short list (serial, firmware, sample name, cartridge
  ID and the main setup values); remove its `include` list to capture every row.
- A stove use monitor (SUMs) export zip is scanned like a folder of logs,
  with one source per mission. An export holds a `metrics/` folder with a
  file of readings for each mission (`.json.gz`, or `.csv` in older
  exports) and `missions.csv` (or `mission.csv`) beside it; `tags.csv`,
  `sensors.csv` and `events.csv` are read when present, and other files,
  such as `mission_logs.csv`, are not. Other zips are passed over. The
  bundled `sums` schema and `demo/schemas/sums.toml` (the same schema,
  used once when both are selected) read exports; a schema of your own does when it
  has a `[sums_export]` section (`[schemas.sums_export]` in a combined
  file):

  ```toml
  id = "sums"
  version = 1
  timestamp = "timestamp"
  sampling_seconds = 300

  [sums_export]
  tag_columns = [
    { name = "fuel", values = ["lpg", "charcoal", "firewood"] },
    { name = "household", pattern = "^[0-9]+$" },
  ]
  events = { column = "cooking" }

  [[fields]]
  name = "dot_temperature"
  source = "ch0_temperature"
  kind = "number"
  unit = "°C"

  [[fields]]
  name = "cooking"
  source = "cooking"
  kind = "number"
  optional = true
  ```

  - **Readings.** Each channel and sensor type gives a column named
    `ch{channel}_{measurement}`, with the measurement named in
    `sensors.csv` (the standard SUMs list when the file is absent), such as
    `ch0_temperature`; map it to a field as above, or scan with **All
    variables** to keep every channel. Times are UTC: enter a zone such as
    `Africa/Kigali` in **Sources time zone** for local times. A mission's
    readings are sorted by time; a time a channel repeats keeps its first
    reading.
  - **Metadata.** Each source gets `mission_id`, `mission_name`,
    `meter_name`, `device_id`, `sample_interval` (seconds), `mission_start`,
    `campaign`, `organization_name`, `creator_username`, `notes` and
    `last_data_transfer_at` from `missions.csv`, and `tags`, all of the
    mission's tags joined with ", ". Each `tag_columns` entry adds a column
    of the tags that are one of its `values` (ignoring case) or match its
    `pattern`, a regular expression; several matches are joined with ", ".
    These names cannot repeat another metadata column of the schema; a zip
    whose folder levels give a tag of the same name, such as a `household`
    folder level, is listed under **Needs attention** until the folder level
    or the tag column is renamed. The
    source's identifier in **Needs attention** is `export.zip [mission ID]`.
  - **Events.** With `events`, the named column is 1 for the readings inside
    an event in `events.csv` (from its start up to, not including, its
    stop) and 0 for the others, as for cooking found by a processor such as
    FireFinder. When the export has no events at all, the column is blank
    rather than 0, since nothing was looked for. When the export has events
    from several processors, the scan stops to ask which to use, giving
    each one's events and missions; **Cancel scan** there stops the scan.
    Overlapping events count once. `event_processors` names the processors
    used. Plot cooking with **Events** and **Marker column changes**, or
    aggregate the column: its mean is the share of time spent cooking.
  - **Repeated missions.** Later exports repeat earlier missions. A mission
    already in the dataset, or imported from another zip earlier in the same
    scan, is skipped and listed under **Needs attention**.
  - **Scanning.** Missions are imported in parallel and **Activity** counts
    them. Rescanning an unchanged zip reuses the imported missions;
    choosing other processors imports them again. A mission that cannot be
    read, such as one with an unreadable time, is listed under **Needs
    attention** while the others import.
- **Folder tag levels** names the metadata derived from nested folders.
  Use **Add metadata tag** in the scan dialog to add source-wide metadata.
  The scan assigns a
  stable `identifier` tag and a `sensor` tag. PurpleAir files belonging
  to the same folder share an identifier, and their original paths are
  shown in the table. Such a folder (`concatenate_by_folder`) becomes one
  source: tags its files agree on are kept, and where they disagree the
  first file's value is kept and the disagreement is listed under **Needs
  attention**, such as `operator: a.csv "bof", b.csv "Bof"`. Metadata
  types and units are merged, and the readings left out for local times
  the clock skipped are counted across all its files.
- **All variables** also imports named columns outside the schema.
  Schema-defined fields retain their types. Extra fields are stored as
  text to preserve values such as serial numbers with leading zeroes.
  In the table, schema-specific columns are qualified with the schema ID.
- Use **Needs attention → Review import** to inspect source rows, test or
  draft a schema, select a matching schema, set a UTC offset or IANA time
  zone, or set a file aside. PurpleAir files flagged as having a potentially
  unset clock can be included after their timestamps have been checked.
  Rescan applies the updated import settings. The previous revision
  remains available.
- **Activity** shows progress, the scan log, and job outcomes.
  **Cancel scan** stops the import without publishing a new revision.
  The dataset inspector also retains UPAS filter-summary import and export.

## Dataset files

A portable `.swb` contains the imported Parquet data and its metadata.
Its SQLite `user_version` is the dataset format: 1 when every reading has
a time, and 2 when some rows have none (tables imported without a
timestamp column). The app reads both and saves the lower one that holds
the dataset, so datasets of timestamped readings stay readable by older
versions, which refuse format 2.
It reopens without the original logs or import cache. The app reads the
catalog at open and loads Parquet shards from the archive as needed,
checking each shard's checksum on first read. Small shards use a bounded
memory cache and oversized shards use temporary files that are released
after the read. Keep the archive available while the dataset is open.

Saving view or catalog changes back to the same archive usually updates
only the catalog. Saving to a new filename or saving changes to the
embedded set of shards needs room for a complete output file. Use
`verify-dataset` to check all embedded data. The original logs are needed
for rescans and import repairs.

**Save view** and **Open view** also support lightweight JSON files that
refer to a revision in the original cache. Keep that cache available at
the path stored in the file. Older project and JSON files retain their
saved analysis settings and history on round-trip.

## Packaging

Installers are made with [cargo-packager](https://github.com/crabnebula-dev/cargo-packager),
configured under `[package.metadata.packager]` in `Cargo.toml`: a `.deb`
and an AppImage for Linux, an app in a `.dmg` for macOS, and an NSIS
installer (`.exe`) for Windows that installs for the current user without
administrator rights. Each is built on its own system:

```bash
cargo install cargo-packager --locked
cargo build --locked --profile dist
cargo packager --profile dist --formats deb,appimage   # or app,dmg / nsis
```

The installers land in `target/packages`. The `dist` profile is `release`
with whole-program optimisation and stripped symbols: a smaller, faster
app, but a much slower build, so tests keep using `release`. The icon is
`assets/icon/icon.png` (1024 px), with `icon.icns` made from it for macOS;
the window uses `assets/icon/icon-256.png`.

`.github/workflows/ci.yml` checks every pull request, and `main` after each
merge: formatting (`cargo fmt --check`) and clippy with warnings as errors
on Linux, and the tests on Linux, macOS and Windows. The pull request page
shows the results before it is merged.

`.github/workflows/release.yml` makes the installers. Pushing a tag such
as `v0.2.0` runs the tests (on Linux, which a release needs, and on
macOS and Windows, reported only) and builds the installers on Ubuntu 22.04
(so the Linux builds run on that and newer), macOS (one universal app for
Apple silicon and Intel) and Windows, then makes a draft release with them
to check and publish. Running the workflow by hand builds them as
downloadable artifacts without a release. Set the version in `Cargo.toml`
to match the tag first.

Signing:

- macOS: the app is signed ad hoc, so macOS runs it but, when it was
  downloaded, asks the user to allow it once (Control-click → **Open**, or
  **System Settings → Privacy & Security → Open Anyway**). To sign and
  notarize it, join the Apple Developer Program and add the repository
  secrets `APPLE_SIGNING_IDENTITY` (such as
  `Developer ID Application: Name (TEAMID)`), `APPLE_CERTIFICATE` (the
  base64 `.p12`), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_PASSWORD`
  (an app-specific password) and `APPLE_TEAM_ID`; the workflow then signs
  with that identity and notarizes.
- Windows: the installer is unsigned, so SmartScreen warns about it until
  it is better known. To sign it, set `sign-command` under
  `[package.metadata.packager.windows]` to a signing tool such as Azure
  Trusted Signing's.
- Linux packages are not signed.

`identifier` (`org.swbench.app`) is the app's identity to macOS
(its bundle identifier, which signing and notarization use) and Linux;
changing it after a release makes the system treat it as a different app,
so choose it before the first release: a reversed domain you control.

On Windows the app has no console window; the command line below prints to
the console it is started from.

## Command line

```bash
cargo run --locked -- scan demo/logs demo/schemas sensor-cache demo.swb
cargo run --locked -- scan demo/logs demo/schemas sensor-cache demo.swb --verify-contents
cargo run --locked -- export demo.swb imported-records.csv
cargo run --locked -- save-dataset sensor-view.json dataset.swb
cargo run --locked -- verify-dataset dataset.swb
cargo run --locked -- summary dataset.swb
cargo run --locked -- apply-steps dataset.swb steps.json table.csv
cargo run --locked -- render dataset.swb "PM2.5 by site" figure.png --dpi 300
cargo run --locked -- render-all dataset.swb figures --svg
cargo run --locked -- propose demo/logs/site-a/room-1/particles.csv timestamp
cargo run --locked -- eval-prompts eval/demo.toml replies
cargo run --locked -- eval-prompts eval/demo.toml replies-compact --prompt compact
cargo run --locked -- eval-score eval/demo.toml replies report.md
cargo run --locked -- eval-score eval/demo.toml --answers
cargo run --locked -- eval-run eval/demo.toml runs/local --url http://localhost:8080/v1 --model NAME
cargo run --locked -- models download qwen3.5-4b
cargo run --locked -- eval-run eval/demo.toml runs/qwen4b --local qwen3.5-4b
```

`apply-steps` applies a steps file exported from a view to a dataset (a
`.swb` or a JSON view file) and writes the resulting table to CSV, or to
Parquet with typed columns when the output ends in `.parquet`. It stops
with the failing step and the reason if the steps do not fit the dataset.

`summary` prints the dataset's summary as **Sources → Summary → Copy
summary** copies it.

`eval-prompts` writes the prompt for each request in an evaluation set
(`--prompt full`, `compact` or `bare` for the prompt's style), and `eval-score` judges the replies saved beside them and writes a report;
`--answers` scores the set's own answers instead. `eval-run` asks a model
each request, as the app's **Ask** does, and scores its replies. `models`
lists, downloads, serves and removes the models the app runs itself. See
[Trying assistants on a set of requests](assistant-eval.md).

`render` draws a saved view to a PNG or SVG file, chosen by the file's
extension, exactly as the app's **Export** draws it: a table view's plot
or a combined figure, at its canvas size, style and resolution.

- `--dpi N` draws PNGs at N DPI instead of the view's own resolution,
  from 72 to 300.
- `render-all DATASET FOLDER` draws every saved table view with a plot and
  every combined figure into FOLDER (made if needed), each named after its
  view, with characters file systems refuse replaced by `_`. PNG unless
  `--svg`. Views without a plot, and coverage views, are skipped. A view
  that cannot be drawn is reported, the rest are still drawn, and the
  command then fails.
- A view keeps the colours its plot gave each group, so `render` colours
  them as the app showed them when the view was saved. A view saved before
  views kept colours gets them in the plot's own order, as when it is
  first opened in the app.

Set `SENSOR_WORKBENCH_PROFILE_TABLE=1` when launching the app to log the
query phases for an edited table (raw filters, filters on edited values,
whole-column statistics and sorting), plus viewport read timings. The **Activity** panel shows the
total duration of table preparation.

Run `cargo test --locked` for the scan, table, and persistence tests.

The plot tests compare what they draw with the reference renders in
`tests/renders`, pixel for pixel (SVGs byte for byte). A plot that no
longer matches fails its test and is written to `target/render-diffs` for
review; CI uploads that folder when a test fails. After a change meant to
alter how plots look, draw them again with `RENDERS_WRITE=1 cargo test
--release` and review the changed pictures before committing them.
`REVIEW_OUT=DIR` also writes every render to DIR.

`tests/compatibility.rs` opens the demo dataset as earlier releases saved
it (`tests/fixtures/demo-RELEASE.swb`), with its saved views and figures.
When a release changes the dataset format or the settings views keep, keep
the old fixtures, set `CURRENT` in that file to the new release and add its
fixture with `cargo test --release --test compatibility -- --ignored`.
The supplied-sensor integration tests also run with
`SENSOR_WORKBENCH_SAMPLE` set to the extracted sensor sample directory
and the test argument `--ignored`.

## Query benchmark

Sorted views reuse projected Parquet row groups between viewport reads.
The decoded cache is limited to 128 MiB per sorted view, with separate
limits on the number of retained groups and Parquet footers.

The headless benchmark measures table preparation, Linux peak process RSS
at preparation, and read latency for 20 deterministic 256-row pages.
Use the same build profile and thread settings for comparisons.

```bash
python3 examples/generate_query_bench.py /tmp/swb-bench/logs
cargo run --locked -- scan /tmp/swb-bench/logs /tmp/swb-bench/schema.toml /tmp/swb-bench/cache /tmp/swb-bench/views.json
export RAYON_NUM_THREADS=4 POLARS_MAX_THREADS=4
for operation in filter sort sort-scroll aggregate; do
    cargo run --locked --example query_bench -- /tmp/swb-bench/views.json synthetic_m00 "$operation"
done
```

The `sort` run jumps across the sorted table. The `sort-scroll` run walks through adjacent pages.

The generator creates 32 CSV files with 1.6 million rows across 100 measurement
columns in total. The benchmark also accepts an existing `.swb` and a numeric
field name. Preparation and page timings start after the dataset opens.

## Dataset methods in Rust

The `sensor-workbench` package at the repository's root is the library
(`sensor_workbench`) that the app, in `swbench/`, is built on. The library's `desktop` module is the app's windows, behind the
`desktop` feature, which is on by default; `desktop::launch()` opens them.
Without the feature (`default-features = false`) the library has no GUI
dependencies: datasets, imports, queries and plot rendering only.

### Apps built on the workbench

`desktop::launch_app(App { … })` opens the same windows as another app.
`App` has its `identity` (`AppIdentity { name, slug, replaces }`), the window icon
(`icon_png`), the About dialog's `tagline`, the `welcome` line shown when
nothing is open, and an optional `extension`. The identity names the app
everywhere it shows, and the per-user folders and environment variables:
for the slug `swbench`, settings in `~/.config/swbench` (the name in
`%APPDATA%` on Windows and in `~/Library/Application Support` on macOS),
data in `~/.local/share/swbench`, and the variables `SWBENCH_DATA` and
`SWBENCH_SETTINGS`. An app that `replaces` others starts with a copy of
their settings, and uses the local models and media they kept where they
are. The file formats are the same for every app,
so each opens the others' datasets, views and steps.

An `Extension` adds ways to make a dataset (`new_datasets`), the app's own
menus (after Settings), tabs (first in
the tab bar) and windows. Each hook gets a `Workbench`, through which it
reads the `document()` and `revision()` of the dataset shown, checks whether
the workbench is `busy()`, opens a dataset file (`open_dataset`, beside the
others or again in its place), shows another open dataset (`show_dataset`;
the `dataset_shown` hook says when one is), opens the import screen with a CSV or Excel file read
(`import_file`), shows one of its tabs (`show_tab`), and reports in the
status bar (`set_status`, `show_error`). The `desktop::extension` module
has an example.

The CLI and desktop can open the portable datasets produced by the Rust API.
Use the same public field names for tags, measurements, and timestamps:

```rust
use sensor_workbench::{Dataset, dataset::{Condition, Filter, Value}};
use std::path::Path;

let a = Dataset::open(Path::new("campaign-a.swb"))?;
let b = Dataset::open(Path::new("campaign-b.swb"))?;
let combined = a.append(&b)?;
let filtered = combined.subset(&[
    Filter { field: "site", condition: Condition::Eq(Value::Text("site-a".into())) },
    Filter { field: "particle-monitor_PM2.5", condition: Condition::Gt(Value::Number(25.0)) },
])?;
let sites = filtered.set_variable("site")?;
filtered.save(Path::new("subset.swb"))?;
# Ok::<(), anyhow::Error>(())
```

- `field_names()` lists the names accepted by both `subset` and `set_variable`.
- `append` stacks rows in input order, including repeated imports. Source identifiers
  are namespaced in the result and the original identifier is retained for provenance.
- `subset` combines conditions with AND. `In` matches one of several values for a field.
  Comparisons skip missing values. Use `IsMissing` or `IsPresent` to select them.
  Timestamps use UTC milliseconds. The source's original start and end metadata remain
  available after subsetting.
- `set_variable` returns sorted distinct typed values, including `Value::Missing`
  when at least one row lacks the field. An empty dataset returns an empty set.

Operations leave the inputs intact. Append and metadata-only subsets reuse
Parquet files through hard links when possible, with copies as a fallback.
Row filters process one Parquet shard at a time and write changed shards into
the derived work area. Save the result as `.swb` to keep it independently.
These methods are available through the Rust API.

### Querying without creating a dataset

`Dataset::query` takes the same filters as `Dataset::subset`. A query can
produce a scrollable table data source or stream projected batches for a plot:

```rust
let query = combined.query(&filters)?;
let fields = ["timestamp_utc", "particle-monitor_PM2.5"];
let table = query.table(&fields)?;
let rows = table.read(0..256)?;
let plot = query.plot(&fields)?;
plot.for_each_batch(|rows| {
    // Pass these typed rows to the plot's reducer or series builder.
    Ok(())
})?;
```

Both results support additional AND conditions through `subset` and distinct
values through `set_variable`. Filtering on a field outside the projection is
supported. Table preparation builds an index of matching row positions for
random access, which may require scanning the filter columns once. Plot
preparation defers reads until iteration and processes one shard at a time.
Neither query writes Parquet. Use `Dataset::subset` to create a saveable dataset.
These are Rust APIs for table and plot consumers.
