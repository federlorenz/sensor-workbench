# Joining and matching data

Two sections of a view's left sidebar bring in data from elsewhere, beside each reading:

- **Join table** adds columns from a CSV file with one row per key: households with their stove type, devices with their calibration, sites with their latitude and longitude, or days with an outside temperature.
- **Match readings** adds another monitor's readings at about the same time as each row: an outdoor monitor's PM2.5 beside each indoor reading, or a reference instrument's beside a low-cost sensor's.

Use **Join table** for facts that hold for a whole key, and **Match readings** for values that change over time.

## Joining a table

1. Type the file's path or press **Browse…**, then **Load**.
2. Choose the file's key column under **Match its column**, and the view's column it matches under **with the view's column**. A view column of the same name is chosen for you.
3. Tick the columns to bring in. A column the view already has cannot be brought in; rename it in the file if you need both.
4. Press **Check matches** to see how many of the file's keys are in the view, and examples of keys that match nothing on either side, such as `H07` against `h07`. Then press **Join**.

Each key can have only one row in the file. Rows whose key the file lacks get blanks. Text keys match exactly, apart from spaces around them; numbers match however they are written (`7` and `7.0`). Datetime keys match datetimes as the table shows them.

Each column brought in is numbers if all its values are, datetimes if all are dates or datetimes, and text otherwise; **Cast column values** can change it. A datetime without an offset is a clock time on the table's clock, as for datetime metadata.

The file is kept in the step, so the view, the dataset file and exported steps work without it. A table can have up to 100,000 rows and be up to 10 MB.

- Join before an aggregation to group by the columns brought in, such as `stove`, or after one to add values per group, such as each day's outside temperature.
- To map fixed monitors, join a table of sites (or households) with their `latitude` and `longitude`: see **Maps**.

> A column that is the same for every reading of a source, such as its stove type, can also be source metadata (see **Sources and metadata**), which every view then has. A joined table belongs to one view, and suits facts kept elsewhere, such as a trial's household list.

## Matching readings from other sources

- **Take the** **Nearest reading** (the one closest in time; the earlier of two equally close) or the **Mean of readings**.
- **Of column**: the column to take, such as the outdoor monitor's PM2.5.
- **Within**: how far from each row's time a reading may be, either side. A row with no reading that close gets a blank. For a mean, every reading within that time either side counts.
- **From sources with the same**: take readings only from sources with the row's value of a column, such as the same `site` when each site has its own reference monitor.
- **Only from sources where**: take readings only from sources whose column has a value, such as `location` is `outdoor`.

A row never takes its own source's readings. Readings come from the whole dataset, whatever the filters above the step, so you can filter to the indoor monitors first and still match the outdoor one. Times are matched as instants, so monitors in different time zones match the readings taken at the same moment.

## Comparing what you matched

Match before aggregating, on each reading. To compare hourly means, match first and then aggregate both columns by the hour. With the two side by side:

- A **Scatter** plot with the reference on X and the sensor on Y, a **Fitted line** and **Write bias, MAE and RMSE of Y − X**, shows how well they agree; its **Bland–Altman** view shows whether the difference depends on the level. See **Plot types**.
- A calculated column such as `PM - outdoor_PM` gives the difference, or `PM / outdoor_PM` the indoor/outdoor ratio. See **Calculated columns**.
