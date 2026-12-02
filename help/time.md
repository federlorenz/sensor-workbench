# Time and time zones

Loggers record time in different ways: some in UTC, some on a local clock, some with an offset. The app keeps every reading as an exact instant, and lets you look at them in UTC or on each source's own clock.

## Each source's time zone

A source's time zone comes from **Sources time zone** in the scan dialog, or else its schema, or else UTC, and is shown in the **Time zone** column on **Sources**. It decides how local times are shown; it never changes the instants.

## Table time

**Table time** at the top of a view's left sidebar sets the clock the table shows:

- **Source local time** (the default) shows each source's readings on its own clock: a logger in Dar es Salaam shows 12:00 at noon there, and one in London shows its own noon. This is what you want for daily patterns, such as cooking times, across sites in different zones.
- **UTC** shows every reading in UTC, for lining up sources in time.

Filters, sorting, time windows, calendar parts (hour of day, weekday), plots and exports all follow **Table time**. The **Datetime (UTC)** column, offered under **Columns** when a source has a local zone, is always UTC, whatever the table time.

## Daylight saving

Where clocks change, local time skips an hour in spring and repeats one in autumn. The app handles both:

- Durations are real time: readings at 00:30 and 01:30 UTC on the night London's clocks go forward are an hour apart, though their local times are 00:30 and 02:30.
- Adding a duration adds real time: 00:30 plus one hour is 02:30 that night.
- A local time that was skipped or repeated can't name one instant. Typed into a datetime metadata column, it is refused with the offset to add (such as `+01:00`); cast from text or mapped into a column, it is left blank.

## Elapsed time

**Elapsed** (`elapsed` in expressions) is each reading's time since its source's first reading, as a duration. Use it to line up deployments that started at different times, or as **Time bins** in **Aggregation** to compare the first hours of each deployment.

## Durations

Durations show as days and hours, such as `1d 02:15:00`, and are written to CSV as hours past 24, such as `26:15:00`, which spreadsheets and pandas read. Type them as `2:30:00`, `1d 02:00:00`, `2.5h`, `90m`, `45s` or `3d`.

## Datetime metadata

Datetime metadata, such as an installation time, is typed in the source's time zone unless it has an offset: `2026-05-12 12:00` or `2026-05-12T09:00Z`. In calculations it is an instant like any timestamp, so `timestamp - col('installed_at')` is exact.

> After an aggregation, rows can mix sources from different zones, so datetimes there are the clock times shown: aggregate in **UTC** if you need instants across zones.
