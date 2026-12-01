# Sources and metadata

The **Sources** tab lists one row per source: its identifier, monitor, number of rows, first and last reading, **Length** (logging time without gaps) and its metadata: folder tags, scan tags, header values and any columns you add.

## Finding sources

Click a column header to sort by it or filter it. Text columns filter by ticking categories; numbers, datetimes and lengths by a range. Filters combine, and affect only this table. Hover over an identifier to see the file it came from. **Summary** in the sidebar counts the sources and readings.

## Editing metadata

- Click a metadata cell to edit it; **Enter** keeps the change, **Escape** cancels it.
- A header's **Edit visible cells…** sets one value for every source the current filters show, such as all of one site.
- **Add column** adds a metadata column of type **Text**, **Number** or **Datetime**.
- **Map column values** fills a column from conditions on other columns, such as `fuel = LPG` where `household` is one of a list.
- Headers also rename and remove columns, and **Delete sources** removes sources.

Number columns take digits with a dot for decimals (`12.5`, not `12,5`). Datetime columns take year-month-day with an optional time and offset, such as `2026-05-12 12:00` or `2026-05-12T09:00Z`; without an offset the time is in the source's time zone. A value that doesn't fit is refused where you type it. Values that came in from files and can't be read are shown in red, with the reason on hover, and **Summary** lists them.

## Editing many sources at once

**Dataset → Export metadata columns…** writes a CSV with a row per source. Edit it in a spreadsheet, adding columns if you like, and **Dataset → Import metadata columns…** reads it back, matching rows by identifier.

> Metadata edits are part of the dataset: **Dataset → Save dataset** keeps them.
