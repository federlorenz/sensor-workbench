# Joining and matching data

Three sections of a view's left sidebar bring in data from elsewhere, beside each row:

- **Join table** adds columns from a CSV file with one row per key: households with their stove type, devices with their calibration, sites with their latitude and longitude, or days with an outside temperature.
- **Link dataset** adds columns from another saved dataset, matching rows by the columns you choose: a survey's answers beside each household's readings, or the visit before each reading.
- **Match readings** adds another monitor's readings at about the same time as each row: an outdoor monitor's PM2.5 beside each indoor reading, or a reference instrument's beside a low-cost sensor's.

Use **Join table** for a small table of facts that hold for a whole key, **Link dataset** for data that has a dataset of its own, and **Match readings** for values that change over time within this dataset.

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

## Linking another dataset

**Linking examples** shows what links can be used for.

1. Choose the other dataset's `.swb` file with **Browse…**, or pick it under **Open datasets** if it is open and saved. In a project, **Project's links** fills in this form from a link made on the project's screen. Under **Its table**, link all its data, or the table of a view saved in it, such as one filtered or aggregated to a row per household.
2. Under **Match rows where**, choose a column of each dataset and how they compare. **Add columns to match** adds another pair; a row must meet them all.
3. Say what to do **If a row matches several**.
4. Tick the columns to bring in, and change their names if you like. A name the view already has gets the dataset's name added.
5. Press **Check matches** to count the rows that match, match nothing or match several, with examples. It also says how many of the other dataset's rows are used more than once or never. **Matched rows** shows some of the matches side by side, with how far apart they are, furthest first. Then press **Link**.

The other dataset's value can **equal** the row's, be **at or before** it, **at or after** it, or be the **nearest** to it. The last three need numbers, durations or datetimes, and can be limited to **within** a distance. For example:

- *household* equals *household* and *visit date* is nearest to *date*, within 3 days: the visit made around each day.
- *household* equals *household* and *changed on* is at or before *Datetime*: the changes of stove up to each reading. Take the last by *changed on* for the stove in use.
- *hhid* equals *hhid* and *visit time* is nearest to *Datetime*, within 6 hours: each monitor's visit, when both datasets have a row per visit and the times differ a little. Set a distance: without one, a row takes the nearest visit however long before or after it was.
- *from* is at or before *Datetime* and *to* is at or after it: the period each reading falls in.

Columns can be tidied first with **Calculate column values**: `date(timestamp)` for the day, or `number(extract(hhid, '[0-9]+'))` for IDs written differently. For the other dataset, save a view with such a column and choose it under **Its table**.

### Matching by a formula

**Add formula** adds a rule that pairs of columns cannot say. It is written as in **Calculate column values**, with `this.` before a column of the row being matched and `other.` before one of the linked dataset. The **Insert this.…** and **Insert other.…** menus write them for you; a name with spaces or signs is written `other.col('visit time')`.

- Another way of writing IDs: `number(extract(this.hhid, '[0-9]+')) == number(extract(other.hhid, '[0-9]+'))`
- The same day, or a few hours apart: `date(this.start) == date(other.visit) | abs(this.start - other.visit) < hours(3)`
- A visit up to 30 minutes after the monitor started, or before it: `other.visit <= this.start + minutes(30)`

`&` is and, `|` is or, `~` is not; put brackets round an "or" that stands beside an "and". The pairs above it must hold as well. A row for which the formula is blank does not match.

- Dates and hours are read on each dataset's own clock, so two sites' local days match. Datetimes themselves are compared as moments in time.
- Text in a formula matches exactly, with its spaces and capitals: use `trim` and `lower` where they vary.
- In a large dataset, match something as equal too, such as the household, by a pair of columns or by `==` with one dataset on each side. The formula is then tried only within each household. Without that, SWBench stops after 500 million pairs of rows and says so.

A formula is true or false for two rows, so it cannot say "nearest". For that, use a pair that **is nearest to**, which picks among the rows the formula leaves, or **Take the smallest of** below.

### How values compare

Text in a pair matches exactly, apart from spaces around it; a number matches text that reads as the same number (`07` and `7`). A blank matches nothing. Datetimes match as moments in time, whatever time zone each dataset shows. After an aggregation, on either side, they match as the tables show them.

### When a row matches several

A link expects one match for each row, and never picks one silently. Under **If a row matches several**:

- **Don't link; tell me**: the link does not apply, and says which rows have several. Often the answer is another column to match by.
- **Take the first by** or **Take the last by** a column you choose, such as the visit's date. If that column is blank or the same in the matches, the link stops rather than guess.
- **Take the smallest of** a formula over the two rows, such as `abs(this.start - other.visit)` for the nearest in time, or `-other.score` for the highest score. If it is blank or the same for the best matches, the link stops. **Matched rows** then shows its value, largest first.
- **Summarise them**: each column becomes a count, mean, median, minimum, maximum, sum or list of the matches' values.
- **Repeat the row for each**: the row is there once for each match, the copies next to each other, such as a household once for each of its stoves. The app says how much longer that makes the table, such as *2 match several and are repeated: 4 rows become 6*.

Rows without a match stay, with blanks. The section shows how many there are.

Take care after repeating rows. Counts, means and plots take a repeated row once for each match, so a household with two stoves weighs twice in a mean over households. Columns that compare a reading with the previous one see the copies too. Do such steps before the link: they keep what they worked out then.

### When several rows match the same one

This is often right: every reading of a household takes its one stove type. Where each row should have its own match, such as a monitor for each visit, tick **Use each of its rows only once**. The link then does not apply while two rows match the same one, and says which. Add another column to match, or a shorter distance.

### When the other dataset changes

The link keeps your rule, not a copy of the data, and always shows the other dataset as it was last saved. When you save or refresh it, tables and plots that link to it are made again. If a row now matches several, or two rows match one that is to be used only once, the link stops and tells you. If you chose to repeat rows, the table grows instead, and the section shows by how much.

The other dataset is found from this one's folder, so keep the two together when you move or send them. Without it, the view cannot be shown until you put the file back, or undo the link.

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
