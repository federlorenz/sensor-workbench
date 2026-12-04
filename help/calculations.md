# Calculated columns

**Calculate column values** in a view's left sidebar adds a column worked out from the others, row by row. Give it an **Output column name** and an **Expression**, and press **Calculate column**. The new column can be filtered, sorted, aggregated and plotted like any other, and later calculations can use it.

## Checking before adding

As you type, the line under the expression says whether it can be worked out on this view and what it gives, such as **✔ Valid · gives durations**, or what is wrong, such as an unknown column. **Calculate column** waits for a valid expression.

**Insert column** lists the view's columns and puts the one you pick where the cursor was, quoted as the expression needs it: `elapsed` as it is, `col('particle-monitor_PM2.5')` with `col()`.

**Preview** works out the first ten values without adding the column, beside the view's first datetime column (or its first column) to place them, and counts the missing values among all the rows, such as **540 of the 960 rows are missing.** A count you did not expect usually means a column that is blank for some sensors, or a division by zero. The preview goes away when you change the expression or the table.

## Writing expressions

- Columns by name, such as `elapsed`, or with `col('name')` for names with spaces or punctuation: `col('particle-monitor_PM2.5')`.
- Numbers (`12`, `0.5`, `1e3`), `true` and `false`, and `'quoted text'`.
- Arithmetic: `+ - * / % **` (remainder and power).
- Comparisons: `== != < <= > >=`, giving true or false. Text compares exactly and case-sensitively: `col('filter type') == 'PTFE'`.
- Logic: `&` (and), `|` (or), `~` (not).
- Maths: `abs`, `sqrt`, `exp`, `ln`, `log10`, `floor`, `ceil`, `round`, `sin`, `cos`, `tan`.

## Choices and blanks

- `if(condition, value_if_true, value_if_false)` picks a value per row. Both values must be numbers, both true/false, both durations or both datetimes. A missing condition gives a missing result. Only the chosen value counts, so `if(volume == 0, 0, mass / volume)` gives 0 where the volume is zero.
- `if` can be nested: `if(x > 0, 1, if(x < 0, -1, 0))`.
- `is_missing(x)` is true where `x` is blank, so `if(is_missing(x), y, x)` fills gaps in `x` from `y`.
- A calculation with a missing value gives a missing result, as in a spreadsheet.

## Whole-column statistics

`mean`, `sum`, `min`, `max` and `count` of a column give one value for the whole table, using the rows remaining at this step (after the filters before it). So `col('particle-monitor_PM2.5') - mean(col('particle-monitor_PM2.5'))` is each reading's difference from the mean, and `col('particle-monitor_PM2.5') / max(col('particle-monitor_PM2.5'))` scales readings to the highest.

## Datetimes and durations

- `days(n)`, `hours(n)`, `minutes(n)` and `seconds(n)` are durations.
- A datetime minus a datetime is a duration: `timestamp - col('installed_at')` is the time since installation.
- A datetime plus a duration is a datetime: `timestamp + hours(2)`.
- A duration divided by a duration is a number: `elapsed / hours(1)` is elapsed hours, and `(timestamp - col('start')) / minutes(1)` minutes since a start.
- Durations compare and combine with durations: `elapsed > minutes(30)`, and `abs`, `mean`, `sum`, `min` and `max` of durations are durations.
- Durations are real time, even across a daylight-saving change: two readings an hour apart are an hour apart on any clock. See **Time and time zones**.

## Examples

- Calibrate a sensor: `col('particle-monitor_PM2.5') * 0.82 + 1.4`
- Flag high readings: `col('particle-monitor_PM2.5') > 15`
- A daytime flag from a calendar part after aggregating by hour of day: `hour_of_day >= 7 & hour_of_day < 19`
- Gravimetric concentration from metadata: `(col('post_weight') - col('pre_weight')) / col('volume_m3')`

> A calculation's result type (number, true/false, datetime or duration) is worked out from its columns. If it can't be, or the expression can't be read, the status bar says why.
