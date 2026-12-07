# Tables

A **view** shows the readings of every source as one table, a row per reading, with each source's metadata beside its readings.

- **New → Full View** starts with every measurement and metadata column, named by schema, such as `particle-monitor_PM2.5`.
- **New → Simplified View** starts with the identifier, time, elapsed time and the main measurements of each schema.

Large tables stay fast: only the rows on screen are read, and the view is prepared in the background, with **Activity** showing progress.

## Shaping the table

The left sidebar's sections each change the table and record a step when you press **Apply**:

- **Columns**: tick the columns to show, and use **Up** and **Down** to order them.
- **Add column**: an empty text, number, true/false, datetime or duration column, to fill with **Map column values**.
- **Map column values**: set a column's values where conditions hold, such as `period = evening` where the hour is from 17 to 22.
- **Calculate column values**: a new column from an expression over the others. See **Calculated columns**.
- **Cast column values**: change a column's type, such as text to numbers, datetimes, true/false or durations (an imported file's true/false, duration and datetime measurements are text until cast), numbers to true/false, or durations to numbers of hours.
- **Aggregate**: summaries by group and time window. See **Aggregation**.
- **Filters**: keep or remove rows.
- **Sort**: by one column, rising or falling.
- **Highlights**: colour a column, or only its cells that meet a rule. See below.

## Filters

Choose a column in **Filters**, then how to match it. **Positive** keeps the rows that match and **Negative** removes them, and each filter narrows the one before, even on the same column:

- **Categories**: tick the values, for text columns. They load from the rows in the table at that step.
- **Range**: numbers, datetimes (`2026-05-12 06:00`, on the table's clock) or durations (`2:30:00`, `2.5h`, `90m`), from and to inclusive, with either end left open. **Include missing values** keeps blank rows too.
- **Filter by time of day**: a datetime range by clock time only, such as `07:00` to `19:00` every day.
- **Match regex**: text that matches a regular expression.

## Highlights

**Highlights** colours a column so that values stand out as you scroll. Choose a column and a colour, then what to colour:

- **Whole column**: every cell, and the column's heading.
- **Values between**: numbers, durations or datetimes from one value to another, inclusive, with either end left open, such as PM2.5 from `250`. Datetimes are written as the table shows them, on its clock.
- **Values equal to**: text exactly as shown, or `true` or `false`.
- **Text matching**: text that matches a regular expression.
- **Missing values**: blank cells, to spot gaps.

Press **Add highlight**. Add several to a column for bands, such as amber from `35` and red from `250`: where highlights overlap, the one added later shows. **Remove** or **Clear highlights** takes them away.

Highlights change only how the table looks: they keep every row, and plots and exports ignore them. Each is a step in **History**, so it can be undone, and is saved with the view and the dataset. A highlight on a column the table no longer has, such as one renamed by an aggregation, waits in the list, greyed, until the column is back.

## Calculated columns in short

**Calculate column values** takes an expression, such as `col('particle-monitor_PM2.5') * 1.2` or `elapsed / hours(1)`. The column's type follows from the expression, and the form shows it as you type. **Preview** shows the first values and how many rows would be missing before you add the column.

[[demo: Help: Edited table]]

The demo view above adds `Hours = elapsed / hours(1)`, keeps site-a's readings and sorts them by PM2.5, highest first. Open **History** in its left sidebar to see its four steps.

## Values over time in short

**Values over time** adds a column worked out from the rows around each one in time, within each source: a running mean over the last hours, the change since the previous reading, a cumulative sum or time integral. See **Values over time**.

## Joining a table

**Join table** brings columns into the view from a CSV file with one row per key, such as households with their stove type and number of members, devices with their calibration, or days with an outside temperature:

1. Type the file's path or press **Browse…**, then **Load**.
2. Choose the file's key column under **Match its column**, and the view's column it matches under **with the view's column**. A view column of the same name is chosen for you.
3. Tick the columns to bring in. A column the view already has cannot be brought in; rename it in the file if you need both.
4. Press **Check matches** to see how many of the file's keys are in the view, and examples of keys that match nothing on either side, such as `H07` against `h07`. Then press **Join**.

Each key can have only one row in the file. Rows whose key the file lacks get blanks. Text keys match exactly, apart from spaces around them; numbers match however they are written (`7` and `7.0`). Datetime keys match datetimes as the table shows them.

Each column brought in is numbers if all its values are, datetimes if all are dates or datetimes, and text otherwise; **Cast column values** can change it. A datetime without an offset is a clock time on the table's clock, as for datetime metadata.

The file is kept in the step, so the view, the dataset file and exported steps work without it. A table can have up to 100,000 rows and be up to 10 MB. Join before an aggregation to group by the columns brought in, such as `stove`, or after one to add values per group, such as each day's outside temperature.

## Matching readings from other sources

**Match readings** adds a column of another monitor's readings at about the same time as each row: an outdoor monitor's PM2.5 beside each indoor reading, a reference instrument's beside a low-cost sensor's, or the room temperature beside each particle reading.

- **Take the** **Nearest reading** (the one closest in time; the earlier of two equally close) or the **Mean of readings**.
- **Of column**: the column to take, such as the outdoor monitor's PM2.5.
- **Within**: how far from each row's time a reading may be, either side. A row with no reading that close gets a blank. For a mean, every reading within that time either side counts.
- **From sources with the same**: take readings only from sources with the row's value of a column, such as the same `site` when each site has its own reference monitor.
- **Only from sources where**: take readings only from sources whose column has a value, such as `location` is `outdoor`.

A row never takes its own source's readings. Readings come from the whole dataset, whatever the filters above the step, so you can filter to the indoor monitors first and still match the outdoor one. Times are matched as instants, so monitors in different time zones match the readings taken at the same moment.

Match before aggregating, on each reading. To compare hourly means, match first and then aggregate both columns by the hour. With the two side by side, a scatter plot with a fitted line, or its Bland–Altman view, compares the instruments; a calculated column such as `PM - outdoor_PM` gives the difference, or `PM / outdoor_PM` the indoor/outdoor ratio.

## Time columns

Every view has **Datetime** (`timestamp` in expressions), shown on the table's clock (each source's own time zone by default), and **Elapsed** (`elapsed`), each reading's time since its source's first reading. When a source has a local zone, **Datetime (UTC)** (`timestamp_utc`) is offered too, always in UTC. **Table time** at the top of the sidebar switches the table between **Source local time** and **UTC**. See **Time and time zones**.

## Keeping views

- The **Save view as…** icon saves the view, with all its steps, in the dataset; **Save tab** in the tab's menu saves it under its tab name.
- The **Load view** icon opens a saved view in a new tab.
- **Duplicate tab** copies a view to try something else without losing it.
- Saved views are kept when you save the dataset, and are applied again to the data after a rescan.

> A step that can no longer apply, such as a filter on a column a rescan removed, is marked in **History** with the reason, and the steps after it wait until it is fixed or removed.
