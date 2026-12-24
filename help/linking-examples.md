# Linking examples

What **Link dataset** can do, by example. How to fill in its form is under **Joining and matching data**.

Every link comes down to three choices:

1. **Which rows you start from**: those of the view you are in. They all stay, and those without a match get blanks.
2. **What counts as a match**: pairs of columns that are equal, at or before, at or after or nearest, or a formula.
3. **What to do if a row matches several**.

In the examples, *this* is the view you are in and *other* the dataset you link to. The numbers are made up. In formulas, the **Datetime** column is written `timestamp`.

| If a row matches several | Choose |
|---|---|
| It never should | Don't link; tell me |
| The latest or earliest counts | Take the last by, or Take the first by |
| The closest or best counts | Take the smallest of |
| You need a mean, total or count | Summarise them |
| You need every pairing | Repeat the row for each |

## Facts about each household

**A survey's answers beside measurements.** *hhid* equals *hhid*; bring in `stove`:

| hhid | PM2.5 | stove |
|---|---:|---|
| H1 | 40 | LPG |
| H2 | 210 | Wood |
| H4 | 90 | (blank: not in the survey) |

Then group, filter or plot the measurements by stove.

**One link after another.** A first link brings in each household's `village`. A second matches that new column to a table of villages, for the price of wood there.

**Measurements beside a survey.** Start from the survey, and under **Its table** choose a view of the readings aggregated to a row per household. The result has a row per household, ready for a box plot or an export.

## Matching by time

**A monitor and its visit**, when both have a row per visit and the times differ a little. *hhid* equals *hhid*, and *Datetime* is nearest to *Datetime*, within 6 hours. Tick **Use each of its rows only once**. A monitor started at 09:10 takes the visit of 08:52; one without a visit that day stays blank.

**The value in force at the time**, such as a calibration. *device* equals *device*, and *Datetime* is at or before *Datetime*; take the last by the other dataset's *Datetime*. Then calculate `pm * factor`:

| Datetime | pm | factor | pm * factor |
|---|---:|---:|---:|
| 15 January | 100 | 0.8 | 80 |
| 15 February | 100 | 0.9 | 90 |

The same rule finds the stove, filter or price in use at each reading.

**The period each reading falls in**, such as a cooking session or a trial's phase. *hhid* equals *hhid*, the session's *Datetime* is at or before the reading's, and its *finished* is at or after it:

| Datetime | pm | fuel |
|---|---:|---|
| 06:50 | 20 | (blank) |
| 07:20 | 300 | wood |
| 18:30 | 45 | LPG |

> A file's second datetime column, such as `finished`, is text once imported. In the other dataset, use **Cast column values** on it, save the view, and choose that view under **Its table**.

## Many rows into one

Start from the shorter table and choose **Summarise them**.

- **Mean PM2.5 in each cooking session.** Start from the sessions, with `finished` cast to a datetime. *hhid* equals *hhid*, with the formula `other.timestamp >= this.timestamp & other.timestamp <= this.finished`; take the mean.
- **The half hour before each session**, as a background: `other.timestamp >= this.timestamp - minutes(30) & other.timestamp < this.timestamp`.
- **A household's members**: how many there are, and the lowest age.

A count is blank, not 0, for a row without a match. Calculate `if(is_missing(members), 0, members)` if you need the 0.

## Rows of the same dataset

A dataset can be linked to itself: choose its own file with **Browse…**. The link reads it as last saved.

**The change since the last visit.** *hhid* equals *hhid*, with the formula `other.timestamp < this.timestamp`; take the last by *Datetime*. Bring in `weight` as `last_weight`, and calculate `weight - last_weight`:

| hhid | round | weight | last_weight |
|---|---:|---:|---:|
| H1 | 1 | 60 | (blank) |
| H1 | 2 | 63 | 60 |
| H1 | 3 | 61 | 63 |

**The change from the first round.** The same, with the formula `other.round == 1 & other.timestamp <= this.timestamp`.

**A repeated visit in place of the original**, where `remonitoring` is set for the readings of the repeat and blank otherwise:

1. In a view, calculate `~is_missing(remonitoring)`, filter to the rows where it is true, aggregate to a row per `hhid`, and save the view.
2. In a new view, link to that one by `hhid` and bring in its mean, here named `again_mean`. Only households visited again have one.
3. Calculate `is_missing(again_mean) | ~is_missing(remonitoring)` and filter to the rows where it is true.

> A column of `yes` and blanks can be read as true/false when a file is imported. `is_missing` works either way; a filter for `yes` then finds nothing.

## Checking data

- **Records missing from the other dataset.** Link, calculate `is_missing(stove)` for a column brought in that is never blank there, and filter to the rows where it is true: measurements without a survey, say. **Check matches** gives examples of the other dataset's rows that nothing used.
- **Forms sent twice.** Link the forms to themselves by household and day, with the formula `this.form != other.form`. Each form that has a double gets its number.
- **Data entered twice.** Link the two versions by ID, and calculate `weight != other_weight`.
- **IDs written differently.** The formula `number(extract(this.hhid, '[0-9]+')) == number(extract(other.hhid, '[0-9]+'))` matches `hh-007` and `7`.

## Closeness and categories

**The nearest station**, for households and stations with a latitude and longitude. Use the formula `abs(this.lat - other.lat) < 0.5 & abs(this.lon - other.lon) < 0.5` to leave out those far away, and **Take the smallest of** `(this.lat - other.lat)**2 + (this.lon - other.lon)**2`.

> This compares degrees, which is close enough near the equator. Further away, where a degree of longitude is shorter, multiply the difference in longitude by the cosine of the latitude, such as `0.7` at 45°.

**Bands of values.** Make a small table of where each band starts: 0 is `Low`, 15 is `Moderate`, 35 is `High`. *from* is at or before *pm*; take the last by *from*. A reading of 40 is `High`.

**Similar households.** *village* equals *village*, with the formula `abs(this.members - other.members) <= 1`; summarise them as a list of their IDs and their mean PM2.5. This describes the data. It does not stand in for a matched analysis.

## A row for each pairing

**A row per person.** Link households to their members by *hhid*, and choose **Repeat the row for each**:

| hhid | PM2.5 | person | age |
|---|---:|---|---:|
| H1 | 40 | Ann | 34 |
| H1 | 40 | Tom | 3 |
| H2 | 210 | Eve | 51 |

The people of a household then share its one measurement, which is not a new measurement for each. Allow for that in any statistics.
