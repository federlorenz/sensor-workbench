# Plot types

Choose the type under **General**. Each type asks for its own columns there, and has its own options under **Components**. Each example below is a saved view in the demo: open it to see its steps under **History** and change them.

## Line

Readings over time, or over a number such as elapsed hours or the hour of day. **X axis** takes one or more datetime columns, or numeric ones; **Y axis** one or more numeric columns. Each group, and each Y column, gets its own line.

![A line plot of every PM2.5 reading, a line for each site.](pm25-by-site.png)

[[demo: Help: PM2.5 by site]]

- After an aggregation, **Components → Band** shades a spread around each line of means: ± standard deviation, ± standard error or the confidence interval, from the columns the aggregation adds (`_std`, `_se`, `_ci95_low` and `_ci95_high`), or the interquartile range around medians (`_q1`, `_q3`).
- Lines break at gaps in the logging, and readings with no neighbour show as dots (see **Plots**).
- Over a datetime X, the axis labels dates concisely, as Matplotlib does, with the shared date under the right end.

![Hourly mean PM2.5 at each site, with the 95% confidence interval as a band.](hourly-means.png)

[[demo: Help: Hourly means]]

## Scatter

One numeric column against another, a marker per reading: for comparing a sensor with a reference (reference on X, sensor on Y), or one quantity with another.

![PM2.5 against the monitors' temperature, with a least-squares line and its equation for each site: R² near zero shows PM2.5 hardly follows temperature here.](scatter.png)

[[demo: Help: PM2.5 against temperature]]

- **Fitted line**: a least-squares line through each group's points, `y = ax + b` or through zero (`y = ax`). **Write equation and R² in the plot** lists each group's equation, R² and point count.
- **1:1 line (Y = X)**: a dashed line where the two agree.
- **Show → Bland–Altman** plots each point's mean of X and Y against Y − X, with the mean difference (bias) and the limits of agreement (bias ± 1.96 standard deviations).
- **Write bias, MAE and RMSE of Y − X** lists, for each group, how far Y is from X: the mean difference (bias), the mean absolute difference (MAE) and the root mean square difference (RMSE), in Y's unit. Put the sensor on Y and the reference on X to evaluate a sensor; with **Match readings** the two can come from different monitors.
- Markers' shape, size and opacity are set under **Style**; translucent markers darken where readings pile up.

## Box

The spread of readings in each category of the text X columns (or one box per Y column without any): the quartiles as the box, the median as a line, and whiskers to the furthest reading within 1.5 times the box's height.

![PM2.5 at each site as a box plot.](pm25-distribution.png)

[[demo: Help: PM2.5 distribution]]

- **Show outliers** draws the readings beyond the whiskers; **Show means** marks each box's mean.
- **Violins** draws each box as a violin: the shape of the readings' distribution from the lowest to the highest, around a slim box of the quartiles with a light dot at the median. A violin shows what a box hides, such as two clusters of readings (a kitchen with and without cooking). Each violin is scaled to the same width, so compare shapes, not areas.
- With grouping, each category gets a box per group, side by side.
- See **Categories** below for several X columns, and for leaving out or reordering categories.

## Bar

A statistic for each category of the text X columns: **Statistic** is the mean (the default), median, sum, count, minimum or maximum.

![Mean PM2.5 at each site, with 95% confidence intervals as error bars.](bar.png)

[[demo: Help: Mean PM2.5 by site]]

- **Error bars** on means: standard deviation, standard error or a 95% confidence interval.
- **Stack groups** stacks the groups' bars instead of setting them side by side.
- **Style → Points** draws a point and its error bar for each category instead of a bar.
- **Horizontal** lays the plot on its side, with categories down the Y axis.
- **Order** sorts the categories by value, rising or falling.

## Categories

Box and bar plots take any number of text X columns under **General → Categories (X axis)**.

- With two or more, each combination of their values that occurs gets its own box or bar, named like `site-a · room-1`, and the axis is titled with the columns, like `site · room`.
- Combinations are sorted by the first column ticked, then the next. To change which comes first, untick a column and tick it again: it moves last.
- Rows missing any of the columns are left out.

Once the plot is shown, **Categories shown** under the **Apply plot settings** button lists its categories:

- Untick a category to leave it out of the plot; **Show all** brings them back.
- **⬆** and **⬇** move a category along the axis; **Reset order** sorts them again.
- Press **Apply categories**. The choice is saved with the view, and applies to box and bar plots alike.
- Bars sorted by value under **Components → Order** keep that order; the order chosen here applies with **Category order**.

## Histogram

How often values occur: each Y column's readings counted in equal bins (20 by default) shared by every group.

![A histogram of PM2.5 for each site, overlaid.](histogram.png)

[[demo: Help: PM2.5 histogram]]

- **Layout**: groups overlaid, stacked or drawn as steps. **Scale**: counts, percentages or densities, and **Share of** what the percentages divide by.
- **View → Exceedance curve** draws, for each group, the share of readings above each value, from 100% down to 0%. A vertical reference line at a guideline adds each group's share above it.
- **View → Cumulative distribution (ECDF)** draws the complement: the share of readings at or below each value, rising from 0% to 100%. It compares whole distributions, such as exposures by stove type: a curve further right is higher throughout. A vertical reference line adds each group's share at or below it.

## Heatmap

A grid of cells, each coloured by a statistic of the readings with its column and row values. **Columns (X axis)** and **Rows (Y axis)** each take a text, number or datetime column, and **Colour by** a numeric one. Aggregating first gives the familiar patterns: hour of day against weekday, or a day's **Window start** against hour of day.

![Mean PM2.5 by hour of day as a heatmap: hours across, sites down, after aggregating by the calendar part hour of day.](heatmap.png)

[[demo: Help: Hourly heatmap]]

- **Cell statistic**: mean, median, sum, count, minimum or maximum.
- **Write values in cells**, and **Mark cells below** to outline cells under a value in red.
- The colour bar replaces the legend; **Style → Heatmap cells** chooses the colour map (Viridis, Magma, Cividis, Greys or Coolwarm).

## Paired

One line for each pair, such as a household, across the values of a condition column, such as baseline and follow-up. **Conditions (X axis)** and **Pairs (one line each)** each take a text, number or datetime column, and **Y axis** a numeric one.

![Each hour's mean PM2.5 at site-a and site-b, one faint line per hour, and their mean in bold.](paired.png)

[[demo: Help: Hours at both sites]]

- Each line runs through a statistic of the pair's readings at each condition (**Statistic of each pair**: mean by default).
- **Summary line** draws a bold line through the mean or median of the pairs at each condition.
- Each group, such as a trial arm, gets its own block of conditions, side by side.

The demo has no households, so its example pairs each hour's mean at the two sites: every line rising from site-a to site-b shows that site-b was higher that hour.

## Events

The readings around events, such as cooking starting, over the minutes from each event's start. **Time (X axis)** takes a datetime column and **Y axis** numeric ones.

![PM2.5 around the evening's rise above 20 µg/m³ at both sites: each event's trace, their mean and ± one standard deviation.](events.png)

[[demo: Help: PM2.5 events]]

- **Events from → Rise above a level**: an event starts where readings rise above **Level** after at least the **Quiet gap** (60 minutes by default) at or below it.
- **Events from → Marker column changes**: an event starts where a **Marker column**, such as a SUMs cooking column or a status, changes to **Marker value** (or to any value that is set).
- **Window before** and **Window after** (30 and 120 minutes) set the span drawn around each start; the time before is shaded and the start marked.
- **Each event's trace** draws every event faintly, **Summary line** their mean or median, and **Band** a spread around it, which needs two events. A box gives each group's number of events.

The demo's events start where PM2.5 first rises above 20 µg/m³ in the evening, once at each site. With only two events, its band is ± one standard deviation: a 95% confidence interval from two events would be very wide.

## Map

Readings at their positions: **Longitude (X axis)** and **Latitude (Y axis)** take numeric columns in decimal degrees, such as a GPS logger's, or a sites table's joined to the readings by **Join table**. **Colour by** colours the marks by a numeric column's values, with a colour bar in place of the legend; left at **None**, each group takes its own colour.

- **Marks → Points**: each reading's point, the highest values on top.
- **Marks → Tracks**: each source's readings joined in time order, as a route walked with a personal monitor. A gap of more than five times the track's usual interval breaks the line.
- **Style → Series** sets the points' marker, **Marker size** and **Opacity**, as on a scatter plot; the tracks' **Width**; and the grid cells' **Opacity**.
- **Marks → Grid**: square cells of a **Cell size** in metres (about 40 across the map when left empty), each coloured by the **Cell statistic** of its readings, or by their count without a colour column.
- The map keeps its true proportions: a degree of longitude is drawn cos(latitude) as long as a degree of latitude, and the narrower range widens to fill the plot. **Scale bar and north arrow** adds both.
- Readings without a usable position are left out: missing, outside ±180° and ±90°, or exactly 0, 0, which GPS loggers write before a fix.
- **Overlays → Add GeoJSON…** draws boundaries, roads or sites from a GeoJSON file beneath the readings, in a colour of your choice. Polygons can be **filled**; points can be **labelled by** one of their properties (their name, if they have one); **Fit map to it** widens the map to show the whole overlay. The shapes are kept in the view, so a saved view draws the same after the file moves.
- GeoJSON is in longitude and latitude (WGS 84). A file in another coordinate system, such as a national grid in metres, is refused: reproject it first, for example with QGIS or ogr2ogr. Files of more than 250,000 vertices are refused too: simplify them first, for example with mapshaper.
- **Background image → Add image…** places a basemap, aerial photo or site plan beneath the gridlines, overlays and readings. A GeoTIFF places itself; a PNG, JPEG or TIFF needs a world file beside it (`.pgw`, `.jgw`, `.tfw` or `.wld`), as QGIS writes when you export a map as an image; otherwise type its **West**, **East**, **South** and **North** edges in degrees. Images in longitude and latitude (WGS 84) or Web Mercator (as web maps use) are both placed correctly. **Opacity** fades it, and **Fit map to it** widens the map to show it all.
- **Credit** writes the image's source on the map, at the bottom right, as most maps' terms ask.
- The image is kept in the view, scaled to at most 4096 pixels a side, so a saved view draws the same after the file moves.
- **Web map → Fetch map for the area shown** downloads a street map for exactly the area the map shows, once, when you click it, and adds it as the background with its credit; press **Apply** to keep it. Choose the source:
  - **OpenStreetMap**: its standard map, credited © OpenStreetMap contributors. Its servers are run by volunteers, so a fetch takes at most 36 tiles, one at a time; fetch only what you need.
  - **Custom tile address**: a tile service you have a key for, or your institution's tile server, as an address with `{z}`, `{x}` and `{y}` where the zoom level, column and row go (such as `https://tiles.example.org/{z}/{x}/{y}.png?key=…`), with the credit its terms ask for. The address is kept in this computer's settings, not in datasets, so a key in it is not shared.
- Fetching sends the map's edges, not your readings, to the tile server, which tells it roughly where your readings were taken. This is the only time the app goes online; once fetched, the map is kept in the view and works offline.

The demo has no positions. To try a map, join a table of sites with their latitude and longitude, or calculate columns from your own.
