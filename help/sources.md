# Sources and metadata

The **Sources** tab lists one row per source. Its columns are:

- **identifier**: a stable name for the source, kept when you rescan. Hover over it to see the file it came from.
- **Monitor/sensor name**: the monitor's name, from its schema or file.
- **Rows**, **Start datetime (UTC)** and **End datetime (UTC)**: how many readings, and the first and last.
- **Length**: logging time without gaps, as days and hours, such as `1d 02:15:00`.
- **Time zone**: the zone its local times are shown in.
- Its **metadata**: folder tags, scan tags, header values from the file, and columns you add.

## Finding sources

Click a column header to sort by it or filter it.

- Text columns filter by ticking categories, with a search box for long lists.
- Number, datetime and **Length** columns filter by a range: leave an end empty for no limit. Datetime ranges are UTC dates and times, such as `2026-05-12` or `2026-05-12 06:00`.
- Numbers sort numerically (9 before 10), and datetimes by instant.
- Filters combine, and affect only this table.

## Summary

**Summary** in the sidebar describes the whole dataset, whatever the filters:

- How many sources and readings it has.
- The **time span** from the first reading to the last, in UTC, and the time **logged without gaps**: the sources' lengths added up.
- How much room the readings take **on disk**, as stored and compressed.
- The **monitors** and **schemas** (with their versions) the sources came from, and the **time zones** they are shown in, each with its sources and readings.
- The **measurements**: each column read from the files or calculated per reading, with its unit, how often it was logged (the most common interval among the sources that have it), and how many sources have it.
- Any metadata values that can't be read, with the source and reason.

**Copy summary** copies all of it as text, such as for a methods section. `sensor-workbench summary dataset.swb` prints the same text without opening the app.

## Editing metadata

- Click a metadata cell to edit it; **Enter** keeps the change, **Escape** cancels it.
- A header's **Edit visible cells…** sets one value for every source the current filters show: filter to one site, then set its `fuel` in one go.
- **Add column** adds a metadata column of type **Text**, **Number** or **Datetime**. Its type applies to every source.
- **Map column values** fills a column from conditions on other columns, such as `fuel = LPG` where `household` is one of a list.
- Headers also **rename** and **remove** columns, and **Delete sources** removes sources you don't want, such as a test run.

## Typed values

- **Number** columns take digits with a dot for decimals: `12.5`, `-3` or `1.2e3`. `12,5`, thousands separators and units are refused, with the reason.
- **Datetime** columns take year-month-day, an optional time and an optional offset: `2026-05-12`, `2026-05-12 12:00` or `2026-05-12T09:00Z`. Without an offset, the time is in the source's time zone. A local time the clocks skipped or repeated (when daylight saving starts or ends) is refused, and the message suggests the offset to add.
- Values that came in from files and can't be read are kept as written, shown in red with the reason on hover, sorted after the readable values, and counted as missing in tables and plots.

## Editing many sources at once

**Dataset → Export metadata columns…** writes a CSV with a row per source. Edit it in a spreadsheet, adding columns if you like, and **Dataset → Import metadata columns…** reads it back, matching rows by identifier. New columns come in as text; values for number and datetime columns are checked.

## Using metadata

Metadata columns appear in every view beside the readings, so you can filter by them, group plots by them and aggregate by them: mean PM2.5 by `fuel`, or one line per `household`. Number metadata, such as a sampled volume, can be used in calculations.

> Metadata edits are part of the dataset: **Dataset → Save dataset** keeps them.
