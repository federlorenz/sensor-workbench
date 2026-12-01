# Aggregation

The **Aggregate** section of a view summarises its readings: one row for each group and time window, with the statistics you choose.

## Setting it up

- **Group by**: the columns whose values make a group, such as `site` or `identifier`.
- **Value columns**: the measurements to summarise.
- **Statistics**: `mean`, `median`, `min`, `max`, `sum`, `count`, the quartiles `q1` and `q3`, `std`, `se`, `ci` (a confidence interval for the mean, at the **Confidence level**), and `completeness`.
- **Time bins**: windows of a set length, such as 1 hour, from a datetime column, or from **Elapsed** to line deployments up from their starts. Each window's start is **Window start**.
- **Calendar parts**: group by hour of day, weekday or month instead, for daily, weekly or seasonal profiles.
- **Screen incomplete windows**: leave out windows, such as a monitor's hours, with fewer readings than a **Minimum completeness**.

Press **Apply aggregation**. The result is a table like any other: you can filter, sort, calculate and plot it, and the steps after it reuse its result.

![Hourly mean PM2.5 at each demo site, with their 95% confidence intervals as bands.](hourly-means.png)

[[demo: Help: Hourly means]]

The demo view above groups by site in 1-hour bins, takes the mean and confidence interval of PM2.5, and plots the means over **Window start**, with the interval as a band (**Components → Band**).

## Independence

> `se` and `ci` assume each group's readings are independent. Readings close in time from one monitor are not, nor are several days from the same monitor or household. Aggregate to the independent unit first, usually the household (in a trial, the unit that was randomised), then take `se` or `ci` of those means.

## Time zones

Windows and calendar parts follow **Table time**: in **Source local time**, an hour is each source's local hour. Choose **UTC** before aggregating to use UTC throughout.
