# Aggregation

The **Aggregate** section of a view summarises its readings: one row for each group and time window, with the statistics you choose. It turns a million readings into the hourly means, daily maxima or per-household summaries an analysis needs.

## Setting it up

- **Group by**: the columns whose values make a group, such as `site`, `identifier` or a metadata column like `fuel`. Leave it empty for one group.
- **Value columns**: the measurements to summarise.
- **Statistics**: one or more of the list below. Each makes a column named after its value, such as `particle-monitor_PM2.5_mean`.
- **Time bins**: windows of a set length from a **Time column**, such as 1 hour or 1 day. Each window's start is **Window start** (`window_start`).
- **Calendar parts**: group by hour of day, weekday, day of month, month or ISO week instead, for daily, weekly or seasonal profiles: `hour_of_day` gives a diurnal profile.
- **Screen incomplete windows** with a **Minimum completeness**: leave out windows, such as a monitor's hours, with too few of their expected readings.
- **Confidence level**: for `ci`, from 50% to 99% (95% by default).

Press **Apply aggregation**. The result is a table like any other: the steps after it can filter, sort, calculate and plot it, and reuse its result instead of aggregating again.

![Hourly mean PM2.5 at each demo site, with their 95% confidence intervals as bands.](hourly-means.png)

[[demo: Help: Hourly means]]

The demo view above groups by site in 1-hour bins of **Datetime**, takes the mean and confidence interval of PM2.5, and plots the means over **Window start** with the interval as a band (**Components → Band**). The paired example on **Plot types** starts from the same aggregation, and its heatmap from one by the calendar part **hour of day**.

## The statistics

- `mean`, `median`, `min`, `max`, `sum` and `count`.
- `q1` and `q3`: the first and third quartiles, interpolated as NumPy's `percentile` does.
- `std`: the sample standard deviation (n − 1).
- `se`: the standard error of the mean, std / √n.
- `ci`: a confidence interval for the mean from Student's t, as two columns, such as `particle-monitor_PM2.5_ci95_low` and `_ci95_high`.
- `completeness`: the share of the readings expected in the row that are there, in percent, from each monitor's logging interval. A monitor that missed nothing reads 100%. Group by `identifier` for it, as each row must be one monitor's readings.

- `twmean`: the time-weighted mean. Each reading counts for the time until its monitor's next reading, up to twice the monitor's usual interval in the row, so a monitor that logged more often, or a burst of readings, does not count more. A reading before a longer gap, and a monitor's last reading in the row, count for the usual interval. With readings evenly spaced it equals `mean`.
- `time_above`: how long the readings were above the **Threshold**, as a duration, with each reading standing for time as in `twmean`.
- `pct_above`: the share of that time above the **Threshold**, in percent.

These three need readings, so take them in a first aggregation, not of an aggregated table. With **Events**, they are taken over each event's readings.

Groups with a single reading leave `std`, `se` and `ci` empty. Statistics of durations, such as `elapsed`, are durations, apart from `count`.

## Independence

> `se` and `ci` assume each group's readings are independent. Readings close in time from one monitor are not, nor are several days from the same monitor or household, nor several monitors in one household. Aggregate to the independent unit first, usually the household (in a trial, the unit that was randomised), then take `se` or `ci` of those means.

To do that, aggregate twice: first by `household` (and the condition, such as `period`) for the mean of each, then, in a second **Aggregate** step, by the condition alone with `mean` and `ci` of those household means.

## Events

Tick **Events** to make one row per event instead of per time window: each time a column rose above a level, such as each cooking episode or each exceedance. Choose the column under **When**, the level it **rises above**, how long readings must stay at or below it before a rise starts a new event (**after … at or below it**), and optionally how long an event must last.

Events are found as the **Events** plot finds them, so the two agree: an event starts at a reading above the level that follows one at or below it, with no reading above it in the quiet time before. A rise sooner than that continues the event before. An event ends at its last reading above the level, and a rise at a source's very first readings is not counted, since what came before is unknown.

Each source's readings are searched on their own, in time order. Each row has the **Group by** columns (group by `identifier` for a row per monitor's event, or by `household`), **Event start**, **Event end** and **Event duration**, then the chosen statistics of the value columns over the readings from the event's start to its end, including any below the level in between. Group by `identifier` and choose `max` and `mean` of PM2.5 for each event's peak and mean, or `count` for its readings.

The result is a table like any other aggregation's: filter it by **Event duration**, plot each event's peak, or aggregate again by household with `count` of events or `mean` of their durations. Durations are real time, also across a change of the clocks, and the start and end are shown on the table's clock.

## Lining up deployments

**Time bins** also take **Elapsed** as the time column: bins count from each source's first reading, so 1-hour bins give the mean in each hour of every deployment, lined up from their starts, whenever they began. **Window start** is then a duration. Calendar parts and completeness need a datetime.

## Completeness screening

**Minimum completeness** keeps only readings from windows complete enough, before time bins or calendar parts pool them. Each value column is judged against its own logging interval: a PM2.5 value logged once a minute by a monitor writing a row every 10 seconds expects 60 readings an hour, not 360. A column incomplete in a window is left out of it, while the window's other columns still count.

## Time zones

Windows and calendar parts follow **Table time**: in **Source local time**, an hour or a day is each source's local one, so `hour_of_day` 18 is 6 pm wherever each monitor was. Choose **UTC** before aggregating to use UTC throughout. A saved aggregation keeps the time basis it was made with.

## Checking coverage

**New → Coverages View** shows how completely each monitor recorded a measurement: a map of windows shaded by completeness, and a summary per monitor. Use it before aggregating to see which monitors and days have enough data.
