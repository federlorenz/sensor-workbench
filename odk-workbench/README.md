# ODK Workbench

ODK Workbench brings forms and submissions from [ODK Central](https://docs.getodk.org/central-intro/) into tables and plots. It is [Sensor Workbench](../README.md) with an **ODK** menu added, so it saves the same `.swb` datasets and offers the same tables, plots and saved views, and the two apps can open each other's datasets.

> Early work. This first version reads an export you have downloaded. Connecting to a Central server comes next.

## Open an export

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
- A repeat's rows also carry their submission's answers.

The dataset's **Info** lists every column with its question and choices.

## Building

From the repository's root folder:

```bash
cargo run --release --locked -p odk-workbench
cargo test --release --locked -p odk-workbench
```

The tests use the made-up form and export in `tests/fixtures`. `make_fixtures.py` makes them again; it needs [pyxform](https://github.com/XLSForm/pyxform).
