# Plots

Every view can also be shown as a plot: use the display icon beside **Undo** and **Redo** to switch between **Table** and **Plot**. The plot draws the table as it is after its filters, calculations and aggregation, so to plot hourly means, aggregate first and plot the result.

## Making a plot

The right sidebar sets up the plot, one section at a time, whether the table or the plot is shown: with the table shown, set the plot up and press **Show plot** at the top of the sidebar to see it. Each section has its own **Apply**, and each applied section is a step, so **Undo** reaches it and a saved view keeps it. A section with changes not yet applied has a dot on its header, and the bar at the bottom of the sidebar lists it until you apply or discard them.

Lists of columns, here and in the table's sections, start with a search field: type part of a name to narrow a long list.

1. **General**: the plot type, and its axes: the X and Y columns, or the columns each type asks for. A section that can't draw says what is missing, such as "Select a datetime X column".
2. **Grouping**: columns whose values give each group its own colour and legend entry, such as `site`. Several columns give one group per combination.
3. Everything else is optional, and has sensible defaults.

![PM2.5 at the demo's two sites: a line plot grouped by site.](pm25-by-site.png)

[[demo: Help: PM2.5 by site]]

## The sections

- **General**: plot type and axes. See **Plot types** for what each type takes, and **Maps** for maps.
- **Grouping**: colour by one or more columns.
- **Axes**: axis limits, **Log X** and **Log Y**, and, with panels, **Share X range** and **Share Y range**. See **Axis limits** below.
- **Reference lines**: lines at fixed values, such as a guideline of 15 µg/m³: horizontal at a Y value, vertical at an X value (a date and time on a time axis), or a shaded range when **To** is filled in. Each has a colour, dash and optional label.
- **Legend**: its position, inside or outside the plot, and columns.
- **Visual**: the canvas width and height, the PNG export DPI, and date labelling on time axes.
- **Canvas**: major and minor gridlines.
- **Components**: what the plot type draws beyond its basic marks: bands around lines, fitted lines and agreement statistics, histogram bins and views, error bars, box outliers and violins, event windows, and a map's marks, overlays and background.
- **Panel**: split the plot into panels. See **Panels and combined figures**.
- **Style**: how every part looks: fonts, sizes and colours of text, axis titles and tick labels, number and date formats, the palette, each series' colour, line, marker and legend name, and the parts of each plot type.

The view's steps, table and plot alike, are in **History** in the left sidebar.

## Axis limits

Type a **From** and a **To** under **Axes** to fix an axis's range; leave either empty to keep that end automatic.

- Datetime axes take dates such as `2026-03-01`, optionally with a time (`2026-03-01 08:00`), on the table's clock. Event plots take minutes from each event's start, and maps degrees.
- On a log axis, limits are typed as values, such as `1` to `100`.
- With panels, the limits apply to every panel, whether ranges are shared or not.
- Axes that hold categories always show every category, so their limits are greyed out: the X axis of box, bar, paired and heatmap plots, and a heatmap's Y axis. On horizontal bars, the value limits are typed as Y and run along X. To leave categories out, use **Categories shown** (see **Plot types**).
- A map shows the typed area in full and centred, widening one side to keep its true proportions.

## Lines and gaps

A line plot joins each group's readings in time order. It breaks where a reading is missing, or where the next reading comes later than expected: more than the column's usual interval (the commonest spacing between its readings in each source), plus a quarter. A reading with no neighbour within that is drawn as a dot, so gaps in the logging show. **Components → Hide isolated values** leaves those out instead, as Matplotlib's plain line style does.

Long logs draw quickly: each line keeps only the readings that change what a pixel shows.

## Style

**Style** has a list of the plot's parts, grouped as **Canvas**, **Text and axes**, **Series**, **Legend**, **Plot parts** and **Panels**, showing only what the plot draws. Pick a part to set its look:

- **All text** sets the font and colour every other text starts from.
- **X axis** and **Y axis** set the axis titles (empty for the automatic title), ticks, number format and date format (`%H:%M`, `%d %b`).
- **All series** sets the palette (**Default**, **Okabe–Ito** for colour vision deficiency, **Greyscale**, **Viridis**) and the line width, marker, marker size and opacity every series starts from; **Each series** sets one series' colour, line, marker and legend name. Scatter plots and maps' points take markers; lines and maps' tracks take widths.
- **Heatmap cells** sets the colour map of heatmaps and maps coloured by value, and **Colour bar** its bar.
- Typed text takes `\n` for a new line and `²` for a character by its code, so `PM₂.₅` gives PM₂.₅.

### Style presets

**Style presets**, at the top of **Style**, give plots and figures the same look, such as one for a journal's figures:

- **Save this plot's look as** keeps the applied look under a name: fonts, text sizes, colours, the palette, lines, gridlines, number and date formats, and the canvas size and DPI. A name already used is replaced.
- Choose a preset and **Apply** gives the plot that look, as one step that **Undo** takes back. Untick **Canvas size and DPI too** to keep the plot's own size.
- The plot keeps its own words: its title, axis titles, tick label wording, and each series' own colour, name and order.
- Combined figures have the same presets under their **Style**.
- Presets are kept with the app, not the dataset, so every dataset can use them. **Delete** forgets one; plots it was applied to keep their look.

## Exporting

**Export** in the right sidebar saves the plot as applied: **PNG…** at the DPI set under **Visual**, or **SVG…** for editing in a drawing program. The default is 640 × 480 at 100 DPI, in DejaVu Sans with Matplotlib's colours. The preview on screen fits the pane; exports use the canvas size.

> Changing appearance (legend, style, axes, components) redraws without reading the table again, so it is quick even for large datasets.
