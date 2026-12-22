# ODK Workbench

ODK Workbench brings forms and submissions from [ODK Central](https://docs.getodk.org/central-intro/) into tables and plots. It is [Sensor Workbench](../README.md) with an **ODK** menu added, so it saves the same `.swb` datasets and offers the same tables, plots and saved views, and the two apps can open each other's datasets.

It only reads from the server: nothing it does changes your projects, forms or submissions.

## Sign in to a server

The app opens on its **Server** tab (also under **ODK → Server**).

1. Write the server's address, such as `https://central.example.org`. You can paste it from your browser's address bar. Then write your web account's email and password, and choose **Sign in**.
2. Your projects are listed on the left, and the chosen project's published forms on the right, with their number of submissions and when the latest arrived. **Refresh** lists them again.
3. **Open…** downloads the form's published definition and all its submissions. It then shows the same choices as **Open export** below.

The password goes to the server once and isn't saved. The session's token is kept in memory only, and ends when you choose **Sign out** or close the app. The server's address and your email are remembered for next time.

Password sign-in works for Central's web users. Servers that sign in through single sign-on (OIDC) turn it off. The address must use https, except for a server on your own computer.

## Open an export

To use an export downloaded before, without signing in:

1. In Central, open the form's **Submissions** and choose **Download** to get the export ZIP. Then get the form's definition: its XML (from the form's **Versions**) or the XLSForm it was made from.
2. In ODK Workbench, choose **ODK → Open export…** and pick both files.
3. Choose:
   - **Rows' time:** when the server received each submission (`SubmissionDate`), the form's `start` or `end`, or any date or time question. A repeat's rows take their submission's time.
   - **Choices:** shown by their labels, or by the values recorded.
   - **Language:** which of the form's languages the labels come from.
   - **Time zone:** the clock the tables use. Dates without a zone are read in it.
4. Choose **Save as dataset…**. The dataset opens when it has been saved.

The dataset has a source for each table in the export: the submissions, plus one for each repeat. It also has a saved view for each, under the folder button. The form decides each column's type, so IDs such as `000123` or `8E3` stay text. In the columns:

- Notes, which hold no answers, are left out.
- A select-multiple question gives a column of the labels chosen, plus a true or false column for each choice.
- A geopoint question gives latitude, longitude, altitude and accuracy columns.
- A repeat's rows also carry their submission's answers, and their parent repeat's.
- Columns follow the form's order, with a repeat's questions where the repeat is. Central's own columns, such as `KEY` and `SubmitterName`, come last.
- Columns take their questions' names, such as `visit_type`. A question named like one of Sensor Workbench's own columns (`start`, `end`, `length`, `group`, …) becomes `form_start` and so on. One of Central's columns named like a question becomes `server_DeviceID` and so on.
- Views open on `identifier` (which table the row is from) and `timestamp` (the rows' time), then the questions. Sensor Workbench's other built-in columns, such as a source's `start`, `end` and `length`, mean nothing for a form's tables. They are left out, but the column list still offers them.

The dataset's **Info** lists every column with its question and choices.

## Fieldwork views

Each dataset also gets views for following fieldwork, under the folder button:

- **Submissions per day**, by the rows' time.
- **Submissions per day by submitter**, and **Submissions by submitter** in all, when submissions have submitter names.
- **Submissions by review state**, once some are reviewed.
- A map of each table with a location question, such as **Sampler locations**.

## Refresh from server

A dataset opened from a server remembers its server, form and choices. **ODK → Refresh from server** downloads the form and all its submissions again and rebuilds the dataset's file. The dataset then opens again with the new data.

- The views and info made when it was opened are rebuilt, unless you changed them. Views you changed, and your own views and figures, are kept as they are. A view you deleted stays deleted.
- Save the dataset first, and sign in to its server in the Server tab.
- A refresh downloads every submission, not only the new ones, so it also picks up edits, deletions and review changes made on the server.
- Changes made in the **Sources** tab, such as deleted sources or added columns, are not carried over.

## Building

From the repository's root folder:

```bash
cargo run --release --locked -p odk-workbench
cargo test --release --locked -p odk-workbench
```

The tests use the made-up form and export in `tests/fixtures`, and a stand-in for a Central server that runs inside the tests. `make_fixtures.py` makes them again; it needs [pyxform](https://github.com/XLSForm/pyxform).
