# Tables

A **view** shows the readings of every source as one table, a row per reading. **New → Full View** starts with every measurement and metadata column; **New → Simplified View** with the identifier, time, elapsed time and the measurements the schemas mark as the main ones.

## Shaping the table

The left sidebar's sections each change the table and record a step when you press **Apply**:

- **Columns**: which columns to show, and in what order.
- **Filters**: keep or remove rows by categories, a regular expression, or a range of numbers, datetimes or durations (`2:30:00`, `2.5h`). Each filter narrows the one before.
- **Sort**: by one column, rising or falling.
- **Add column**, **Map column values**, **Cast column values** and **Calculate column values**: new columns from the others.
- **Aggregate**: summaries by group and time window. See **Aggregation**.

## Calculated columns

**Calculate column values** takes an expression over columns: arithmetic, comparisons, `if(condition, a, b)`, `is_missing(x)`, statistics of a whole column such as `mean(PM)`, and datetimes and durations: `timestamp - col('installed_at')` is a duration, and `elapsed / hours(1)` is hours as a number. Write `col('name')` for names with spaces or punctuation. The **Expression syntax** panel lists the functions.

[[demo: Help: Edited table]]

The demo view above adds `Hours = elapsed / hours(1)`, keeps site-a's readings and sorts them by PM2.5, highest first.

## Time

**Table time** shows datetimes in each source's own time zone (**Source local time**, the default) or in **UTC**. Filters, sorting, time windows and exports follow it. **Datetime (UTC)** is always UTC. **Elapsed** is each reading's time since its source's first reading.

## Keeping views

The **Save view as…** icon saves the view, with its steps, in the dataset, and **Load** opens saved views. Double-click a tab to rename it; right-click it to duplicate or save it.
