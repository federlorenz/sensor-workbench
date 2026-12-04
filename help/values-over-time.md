# Values over time

**Values over time** in a table's left sidebar adds a column worked out at each row from the rows around it in time: a running mean, the change since the previous reading, a cumulative total, and so on. Use it to smooth noisy readings, to find averages over a regulatory period such as 8 hours, to see how fast a value is changing, or to add up a dose.

Choose what to work out, the column it reads, the datetime column that puts rows in time order (**Datetime** by default), and for most, a length of time. Then press **Add column**.

## Each source is a timeline

Before an aggregation, each source is a timeline of its own. A running mean of one monitor never takes in another monitor's readings, even when their times overlap. Rows are taken in time order whatever the table is sorted by.

After an aggregation, each group is a timeline: with rows grouped by `site` in 1-hour windows, a 3-hour running mean of the hourly means follows each site separately, in order of **Window start**. Without groups, all rows form one timeline.

Filters above the step decide which readings it sees. A filter added after it only hides rows, and the values it worked out stay as they were. To leave out readings before smoothing, such as values flagged as faulty, filter first.

## Running statistics

**Running mean**, **median**, **minimum**, **maximum**, **sum**, **count** and **standard deviation** work over a window of time that ends at each row: **Over the last 8 hours** takes the readings after 8 hours before the row, up to and including the row itself. **Centre the window on each row** takes half the length before and half after instead.

The window is a length of time, not a number of rows, so it means the same for a monitor that reads every minute and one that reads every 15. Missing values are left out. A window with no values gives a blank (or a count of 0), and near a source's first reading the window holds only the readings there are so far. **Running count** shows how many readings each window holds. To keep only full windows, filter on it after the step.

To find the highest 8-hour mean of each day, add the 8-hour running mean, then aggregate by day with **max**.

## Changes between readings

- **Change from previous reading**: each value minus the one before it in time. For a datetime column, such as **Datetime** itself, it is the time since the previous reading, which shows gaps in logging.
- **Change per hour**: the change divided by the time between the two readings, in hours.
- **Previous reading** and **Next reading**: the value a number of rows back or ahead, such as the reading before.

**Bridging gaps up to** sets the longest gap to reach across. A reading after a longer gap has no previous reading, so its change is blank. Leave it empty to reach across any gap.

## Running totals

- **Cumulative sum**: the sum of the values so far.
- **Time integral**: the area under the values so far, joining readings with straight lines, in value-hours: a concentration in µg/m³ gives µg/m³·h, a power in W gives Wh. Gaps longer than **Bridging gaps up to** add nothing, so a monitor that was off does not count as having read steadily.

## Times and types

Lengths of time are real time: in **Source local time** tables, windows and gaps are measured between the readings' instants, so a window across a change of the clocks is not an hour short or long. Datetimes a step gives, such as a running maximum of **Datetime**, are shown on the table's clock.

Running statistics, cumulative sums and changes of durations are durations. Change of a datetime is a duration. **Change per hour** and **Time integral** need numbers.
