# Tables

A **view** shows the readings of every source as one table, a row per reading, with each source's metadata beside its readings.

- **New → Full View** starts with every measurement and metadata column, named by schema, such as `particle-monitor_PM2.5`.
- **New → Simplified View** starts with the identifier, time, elapsed time and the main measurements of each schema.

Large tables stay fast: only the rows on screen are read, and the view is prepared in the background, with **Activity** showing progress.

## Shaping the table

The left sidebar's sections each change the table and record a step when you press **Apply**:

- **Columns**: tick the columns to show, and drag a column by its handle to move it. Type in the search box to list only the columns whose names match; **Select all** and **Select none** then become **Select matches** and **Clear matches**.
- **Add column**: an empty text, number, true/false, datetime or duration column, to fill with **Map column values**.
- **Map column values**: set a column's values where conditions hold, such as `period = evening` where the hour is from 17 to 22.
- **Calculate column values**: a new column from an expression over the others. See **Calculated columns**.
- **Cast column values**: change a column's type, such as text to numbers, datetimes, true/false or durations (an imported file's true/false, duration and datetime measurements are text until cast), numbers to true/false, or durations to numbers of hours.
- **Values over time**: a running mean, a change between readings or a running total along each source's timeline. See **Values over time**.
- **Join table**: columns from a CSV file matched on a key, such as each household's stove type. See **Joining and matching data**.
- **Link dataset**: columns from another saved dataset, matched by any columns you choose. See **Joining and matching data**.
- **Match readings**: another monitor's readings at about the same time as each row, such as an outdoor monitor's. See **Joining and matching data**.
- **Aggregate**: summaries by group and time window, or by event. See **Aggregation**.
- **Filters**: keep or remove rows.
- **Sort**: by one column, rising or falling.
- **Highlights**: colour a column, or only its cells that meet a rule. See below.
- **Info**: a note on what the view shows, above its table and plot. See below.
- **Assistant**: steps proposed by a chat assistant, checked before they apply. See **Asking an assistant for steps**.

Steps apply in the order they were added, each to the table the steps before it made: a filter before an aggregation leaves readings out of it, and one after it removes whole groups.

## Filters

Choose a column in **Filters**, then how to match it. **Positive** keeps the rows that match and **Negative** removes them, and each filter narrows the one before, even on the same column:

- **Categories**: tick the values, for text columns. They load from the rows in the table at that step.
- **Range**: numbers, datetimes (`2026-05-12 06:00`, on the table's clock) or durations (`2:30:00`, `2.5h`, `90m`), from and to inclusive, with either end left open. **Include missing values** keeps blank rows too.
- **Filter by time of day**: a datetime range by clock time only, such as `07:00` to `19:00` every day.
- **Match regex**: text that matches a regular expression.

In a project with **Links on**, a filter can be on any of its datasets and filters those linked to it too, unless **Only this view** is ticked. **Columns**, **Calculate column values**, **Values over time**, **Aggregate**, **Sort** and **Highlights** can take columns from any of them too. See **Links on** under **Projects**.

## Highlights

**Highlights** colours a column so that values stand out as you scroll. Choose a column and a colour, then what to colour:

- **Whole column**: every cell, and the column's heading.
- **Values between**: numbers, durations or datetimes from one value to another, inclusive, with either end left open, such as PM2.5 from `250`. Datetimes are written as the table shows them, on its clock.
- **Values equal to**: text exactly as shown, or `true` or `false`.
- **Text matching**: text that matches a regular expression.
- **Missing values**: blank cells, to spot gaps.

Press **Add highlight**. Add several to a column for bands, such as amber from `35` and red from `250`: where highlights overlap, the one added later shows. **Remove** or **Clear highlights** takes them away.

Highlights change only how the table looks: they keep every row, and plots and exports ignore them. Each is a step in **History**, so it can be undone, and is saved with the view and the dataset. A highlight on a column the table no longer has, such as one renamed by an aggregation, waits in the list, greyed, until the column is back.

## Info text

**Info** keeps a note with the view: what it shows, how it was made, what to look for. Type it and press **Set info**. It shows above the view's table and its plot as an **Info** region that opens and closes with a click on its heading. **Revert** goes back to the text set, and **Clear info** removes it.

Like a highlight, the info text is a step in **History**: undo goes back to the text before, and it is saved with the view and the dataset, and written in the view's JSON as `{"operation": "info", "text": "…"}`. It changes nothing in the table.

The dataset has info text of its own: **New → Info View** opens it in an **Info** tab beside the views. Type notes on the dataset, such as where and when the readings were collected, and press **Save info** (or Ctrl+Enter). **Revert** goes back to the text saved. Saved info is part of the dataset, kept in its file when the dataset is saved; text typed and not saved is dropped when the tab closes.

## An example

[[demo: Help: Edited table]]

The demo view above adds `Hours = elapsed / hours(1)` with **Calculate column values**, keeps site-a's readings and sorts them by PM2.5, highest first. Open **History** in its left sidebar to see its four steps.

## Time columns

Every view has **Datetime** (`timestamp` in expressions), shown on the table's clock (each source's own time zone by default), and **Elapsed** (`elapsed`), each reading's time since its source's first reading. When a source has a local zone, **Datetime (UTC)** (`timestamp_utc`) is offered too, always in UTC. **Table time** at the top of the sidebar switches the table between **Source local time** and **UTC**. See **Time and time zones**.

## Keeping views

- The **Save view as…** icon saves the view, with all its steps, in the dataset; **Save tab** in the tab's menu saves it under its tab name.
- The **Load view** icon opens a saved view in a new tab.
- **Duplicate tab** copies a view to try something else without losing it.
- Saved views are kept when you save the dataset, and are applied again to the data after a rescan.

> A step that can no longer apply, such as a filter on a column a rescan removed, is marked in **History** with the reason, and the steps after it wait until it is fixed or removed.
