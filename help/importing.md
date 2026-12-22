# Importing a CSV or Excel file

**Dataset → New dataset → Import CSV or Excel…** imports one file without a schema: the app works out how the file is written and what each column holds, and you correct it before importing. Use it for a one-off export, or a file that holds many loggers at once. For folders of logfiles that come in the same layout again and again, **Scan folder** with a schema is quicker.

[[import: households.csv]]

## Reading the file

Enter the **File** (a `.csv`, `.txt`, `.tsv` or `.xlsx` file) and press **Read file**. For a workbook, choose the **Worksheet**. The app reads the whole file and finds:

- the **Delimiter** (comma, semicolon, tab or bar) and the **Header row**, the row of column names. Rows above it, such as a logger's preamble, are skipped.
- **Decimal comma**: whether numbers are written as `12,5`.
- **Blank values**: what means "no reading" besides an empty cell. `NA`, `N/A`, `NaN`, `null` and `None` are blank to start with; add others, such as `-9999`, separated by commas.
- **Datetime format**: how datetimes are written. The layouts read are ISO 8601 (`2026-12-31 13:59:58`, with or without `T`, seconds or an offset), day-first and month-first dates with `/`, `-` or `.`, and a few others. For another layout, enter it here in chrono's notation, such as `%d/%m/%Y %Hh%M`.

Change any of these and press **Read again**.

## Checking each column

The table has a row for each column of the file:

- **Sample values**: the first few different values, and how many cells are blank.
- **Type**: what the values are: **Datetime**, **Number**, **True/false**, **Duration** or **Text**. The app picks the strictest type that reads all but the odd value. For a datetime, the layout it read is shown beside it, as how 31 December 2026 at 13:59 would be written.
- **Role**: what the column becomes (below).
- **Name** and **Unit**: the column's name and unit in the dataset. A unit in brackets in the file's column name, such as `PM2.5 (µg/m³)`, is split off.
- **Problems**: what will happen to values that don't fit, in red. Hover for the first rows affected.

> Check the datetime layout. A date such as `02/11/2026` reads as 2 November day-first and 11 February month-first. When every date in the file could be either, the app reads them day-first.

## Roles

- **Timestamp**: the readings' time. There can be one. Rows whose timestamp can't be read are left out and counted. Without a timestamp column, as for a survey or a list of households, every row is kept and has no time (see [Tables without times](#tables-without-times)).
- **Identifier**: one source per value, such as a household or logger ID. A column named `identifier` gets this role on its own. Without one, the whole file is one source, named after the file.
- **Sensor**: one sensor type per value, such as `particle` or `climate`. A column named `sensor` gets this role on its own. A sensor type is what a schema is for scanned files: columns are named after it in Full views, such as `particle_PM2.5`, and each sensor type keeps only the columns that have values in its rows. Without a sensor column, every source has the **Sensor type** you enter, the file's name to start with.
- **Measurement**: a reading column.
- **Metadata**: a property of the source, such as its village: each source takes its first value. A column whose value never changes within a source is suggested as metadata. If it does change, the problem says in how many sources.
- **Ignore**: left out. Columns with no values start as ignored.

With both an identifier and a sensor column, each pair is a source, since a source has one sensor type. An identifier with several sensor types is then told apart by the sensor type, as in `H01 · particle`.

Within each source, rows are put in time order, or kept in the file's order without a timestamp column.

## Tables without times

A file without a timestamp column, such as a household survey, a trial's list of households or the answers to a form, imports as sources whose rows have no time. The line above the buttons ends with "without times: rows keep the file's order".

Tables, filters, calculated columns, joins, aggregation by group, and box, bar, scatter, histogram, heatmap, paired and map plots work on these rows as on readings. What goes along time leaves them out: **Values over time** and **Match readings** leave their column blank for them, aggregation by time window, calendar part or event has none of their rows, and line and events plots over time have nothing of theirs to draw. The **timestamp**, **elapsed**, **start**, **end** and **length** columns are blank for them, and the summary on the **Sources** tab counts them under **Without times**.

A dataset with rows without times is saved in a newer dataset format, which versions of the app before this one can't open; datasets whose readings all have times stay readable by older versions.

## Datetimes, true/false and durations

Measurements are stored as numbers or text. A column you mark as **Datetime**, **True/false** or **Duration** is checked against that type, written in a form the app reads back (`2026-11-02 06:00:00+03:00`, `true`, `0d 01:30:00`) and stored as text; values that don't fit are left blank. To use it as its type in a view, use **Cast column values** in the table tools: text casts to a datetime, true/false or a duration.

A metadata column can be a number, a datetime or text. As when scanning, metadata values that can't be read as their column's type are kept as written and listed under **Needs attention**.

## Time zones and tags

- **Timestamps without an offset are in**: the IANA zone the file's local times are in, such as `Africa/Dar_es_Salaam`. Blank means UTC. A timestamp with an offset or `Z` is read as that instant.
- **Sources time zone**: the zone for tables and aggregation, as when scanning. Blank uses the timestamps' zone.
- **Add metadata tag**: a tag given to every source of this import, such as `campaign = baseline`.

The line above the buttons says what the import will make, such as "Will create 8 sources of 2 sensor types (climate: 4 sources, 2 columns; particle: 4 sources, 3 columns) from 1,536 rows."

## Importing

Press **Import**. The readings go into the **Cache folder** as Parquet files, as a scan's do, and **Sources** opens. **Needs attention** lists the rows left out, the values left blank and metadata that changed within a source.

With a dataset open, the import adds its sources, by the same rules as adding a scan: a file already in the dataset is skipped unless you tick **Import files already in the dataset again**, metadata types apply to the whole dataset, and a sensor type already in the dataset shares its columns.

## Saving the choices

To import other files written the same way, enter a **Settings file** and press **Save settings**. For the next file, read it, enter the same settings file and press **Apply saved settings**: the layout, zones, tags and each column's choices are applied to the columns with the same names.
