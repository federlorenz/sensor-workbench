# Panels and combined figures

Two ways to put several plots together: **panels** split one view's plot by a grouping column, and **combined figures** put the plots of several views into one figure.

## Panels

To split a plot into panels:

1. Group the plot under **Grouping**, such as by `site`, and apply it.
2. Open **Panel**, tick **Panel mode**, and choose one or more of the grouping columns.
3. Press **Apply panel settings**.

Each combination of the chosen columns gets its own titled panel. The remaining grouping columns still colour the series, so a group has the same colour in every panel and appears once in the legend.

![PM2.5 in a panel for each site, one above the other.](panels.png)

[[demo: Help: Panels by site]]

- Panels share axis ranges by default, so they compare at a glance. Clear **Share X range** or **Share Y range** under **Axes** to fit each panel to its own readings.
- **Design panels…** (with at least two panels on screen) sets the grid: **Columns** automatic or fixed, the order the panels fill it (drag a card, or use ◀ ▶), a title of each panel's own, and blank cells to line up rows.
- An outside legend lists every group; an inside legend lists those in its own panel.
- Every plot type can have panels; a heatmap gets a panel for each group anyway, as cells would cover each other.

The demo's panel view groups by site and panels by site, with one column, so the two sites sit one above the other on the same axes.

## Combined figures

A combined figure puts the plots of several views into one figure, for a paper or report. To make one, right-click a view's tab and choose **Combine with…**, or choose **New → Combined figure…**. **Combine plots** lists the open views with their plot type and Y columns: tick two or more, choose **Grid** or **Overlay**, and press **Create**.

Each plot in a figure is a copy of its view's applied steps, so the figure stands on its own: later changes to the view don't change it, until you press **Refresh** on that plot. Save it like a view (**Save tab** or **Save view as…**) and it is kept in the dataset.

### Grid

Each plot in its own cell, with its own axes, like Matplotlib subplots.

![The demo's line plot across the top, with its box and bar plots below, labelled (a) to (c).](figure-grid.png)

[[demo: Help: Figure grid]]

A figure has its own sections: its plots and layout, and its history, in the left sidebar, and its look in the right one.

- **Plots and layout**: **Columns** (automatic or fixed), the plots in the order they fill the grid, each with a title and a **span** of one or more columns (a wide time series can run across the top), ◀ ▶ to move them, **Add blank cell** and **Add plot**, and **Row heights** in any proportion. A sketch shows the grid as it will be drawn.
- **Options**: **Grid** or **Overlay**, **Labels** ((a), (b), (c), optionally with each plot's title), and **Share X range**, which gives time series one time range with dates only along the bottom.
- **Legend**: one legend for the figure, or a legend for each plot.
- **Visual**, **Canvas** and **Style**: the figure's size, DPI, gridlines, title and part labels, and settings laid over every plot's own style, such as one font for the whole figure. **Style presets** at the top of **Style** save the figure's look, or give it one saved from a plot or another figure.
- **Export**: PNG or SVG of the whole figure.
- **History**: the figure's own steps, with **Export steps…** and **Import steps…**.

The demo's grid has two columns: the PM2.5 line plot spans both across the top, and the box and bar plots share the row below, each labelled with its letter and title.

### Overlay

Every plot on one set of axes. Line and scatter plots over the same kind of X (all times, or all numbers) can be overlaid. Y columns in two different units get two Y axes: the first plot's on the left, the other on the right, as Matplotlib's `twinx`. **Options** shows which columns go on each side before you apply it.

![PM2.5 at the two sites on the left axis, and the climate logger's room temperature on a right-hand axis.](figure-overlay.png)

[[demo: Help: Figure overlay]]

- Box plots, histograms, heatmaps and bar plots have axes of their own kinds, so they combine in a grid only.
- Differently named X columns of the same unit overlay when **Overlay different X columns** is ticked.
- If plots can't be overlaid, **Options** says why.

> The plots in a figure are prepared once and shared with the views' own tabs, so changing a figure's layout, labels or style only redraws it.
