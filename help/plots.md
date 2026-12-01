# Plots

Every view can also be shown as a plot: use the display icon beside **Undo** and **Redo** to switch between **Table** and **Plot**. The plot draws the table as it is after its filters, calculations and aggregation.

## Making a plot

In the right sidebar, **General** sets the plot type and its axes, and **Grouping** gives each group, such as each site, its own colour. Press **Apply** in a section to draw it.

![PM2.5 at the demo's two sites: a line plot grouped by site.](pm25-by-site.png)

[[demo: Help: PM2.5 by site]]

## Plot types

- **Line**: readings over time, or over numbers such as the hour of day. A line breaks where a reading is missing or comes later than expected, and a reading with no neighbour is drawn as a dot.
- **Scatter**: one column against another, with an optional 1:1 line, fitted line, or Bland–Altman agreement plot.
- **Box**: the spread of readings in each category.
- **Bar**: a statistic for each category, with optional error bars.
- **Histogram**: how often values occur, or an exceedance curve.
- **Heatmap**: a statistic in a grid, such as hour of day against weekday.
- **Paired** and **Events**: lines per pair across conditions, and readings around events such as cooking starting.

![PM2.5 at each demo site as a box plot.](pm25-distribution.png)

[[demo: Help: PM2.5 distribution]]

## Appearance

- **Axes**: limits and log scales. **Reference lines**: lines or shaded ranges at fixed values, such as a guideline.
- **Legend**, **Visual** (size and export resolution), **Canvas** (gridlines), **Components** (bands, markers, bins) and **Style** (fonts, colours, palettes, line widths).
- **Panel**: split the plot into panels by a grouping column. **Design panels…** arranges them.

To put several views' plots into one figure, right-click a view tab and choose **Combine with…**.

> Plot settings are steps too, so **Undo** reaches them, and a saved view keeps its plot.
