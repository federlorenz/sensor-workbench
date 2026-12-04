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

## Filters

Choose a column in **Filters**, then how to match it. **Positive** keeps the rows that match and **Negative** removes them, and each filter narrows the one before, even on the same column:

- **Categories**: tick the values, for text columns. They load from the rows in the table at that step.
- **Range**: numbers, datetimes (`2026-05-12 06:00`, on the table's clock) or durations (`2:30:00`, `2.5h`, `90m`), from and to inclusive, with either end left open. **Include missing values** keeps blank rows too.
- **Filter by time of day**: a datetime range by clock time only, such as `07:00` to `19:00` every day.
- **Match regex**: text that matches a regular expression.

## Calculated columns in short

**Calculate column values** takes an expression, such as `col('particle-monitor_PM2.5') * 1.2` or `elapsed / hours(1)`. The column's type follows from the expression, and the form shows it as you type. **Preview** shows the first values and how many rows would be missing before you add the column.

[[demo: Help: Edited table]]

The demo view above adds `Hours = elapsed / hours(1)`, keeps site-a's readings and sorts them by PM2.5, highest first. Open **History** in its left sidebar to see its four steps.

## Values over time in short

**Values over time** adds a column worked out from the rows around each one in time, within each source: a running mean over the last hours, the change since the previous reading, a cumulative sum or time integral. See **Values over time**.

## Time columns

Every view has **Datetime** (`timestamp` in expressions), shown on the table's clock (each source's own time zone by default), and **Elapsed** (`elapsed`), each reading's time since its source's first reading. When a source has a local zone, **Datetime (UTC)** (`timestamp_utc`) is offered too, always in UTC. **Table time** at the top of the sidebar switches the table between **Source local time** and **UTC**. See **Time and time zones**.

## Keeping views

- The **Save view as…** icon saves the view, with all its steps, in the dataset; **Save tab** in the tab's menu saves it under its tab name.
- The **Load view** icon opens a saved view in a new tab.
- **Duplicate tab** copies a view to try something else without losing it.
- Saved views are kept when you save the dataset, and are applied again to the data after a rescan.

> A step that can no longer apply, such as a filter on a column a rescan removed, is marked in **History** with the reason, and the steps after it wait until it is fixed or removed.
