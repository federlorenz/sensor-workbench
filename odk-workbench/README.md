# ODK Workbench

ODK Workbench brings forms and submissions from [ODK Central](https://docs.getodk.org/central-intro/) into tables and plots. It is [Sensor Workbench](../README.md) with an **ODK** menu added, so it saves the same `.swb` datasets and offers the same tables, plots and saved views, and the two apps can open each other's datasets.

It only reads from the server: nothing it does changes your projects, forms or submissions.

## Sign in to a server

The app opens on its **Server** tab (also under **ODK → Server**).

1. Write the server's address, such as `https://central.example.org`. You can paste it from your browser's address bar. Then write your web account's email and password, and choose **Sign in**.
2. Your projects are listed on the left, and the chosen project's published forms on the right, with their number of submissions and when the latest arrived. **Refresh** lists them again.
3. **Open…** downloads the form's published definition and all its submissions. It then shows the same choices as **Open export** below. **Stop** ends a download you no longer want.

The password goes to the server once and isn't saved. The session's token is kept in memory only, and ends when you choose **Sign out** or close the app. The servers and emails you sign in with are remembered: **Recent**, beside the address, lists them, and **Forget these** clears the list.

Password sign-in works for Central's web users. The address must use https, except for a server on your own computer.

Servers that sign in through single sign-on (OIDC) can't be used. Central turns off password sign-in on them, and offers no other way for an app to sign in.

### Encrypted forms

When a form's submissions are encrypted, **Open…** asks for the project's encryption passphrase, showing its hint if there is one. Central decrypts the submissions with it as they download. The passphrase goes to the server in the download's request and isn't saved, so a refresh asks for it again.

Central can't decrypt submissions encrypted with a key of the form's own, rather than the project's managed encryption. Those, and any downloaded without the passphrase, come without answers, and the dataset's **Info** says how many.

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

- **Submissions per day**, by the rows' time. Days with none count zero.
- **Submissions per day by submitter**, and **Submissions by submitter** in all, when submissions have submitter names.
- **Submissions by review state**, once some are reviewed.
- A map of each table with a location question, such as **Sampler locations**.

## Entity lists

A project's entity lists, such as households or samplers shared between forms, are listed under its forms in the Server tab. **Open…** downloads a list with all its entities, to save as a dataset of its own:

- Each entity is a row, and its time is when it was created. The list's properties come first, then the server's columns: creator, updates and version.
- The server keeps every property as text. A property is read as a number, date or location when the forms that fill the list ask for one, and every value is one. Other properties, such as IDs, stay text.
- The dataset has a view of the list, and a map if its entities have locations.
- **ODK → Refresh from server** downloads the list again and keeps your views, as for a form.
- Only each entity's current values are included, not its earlier versions.

## Changing the server

ODK Workbench only reads from the server until you tick **Allow changes** in the Server tab. That lasts until you sign out or close the app. What you can change also depends on your role in the project.

Open the form or list as a dataset, then right-click a row of a table and choose **Change on the server…**. To change many rows, filter a view to those rows and choose **ODK → Change these rows on the server…**, up to 1,000 submissions or entities at a time.

| For submissions | For entities |
| --- | --- |
| Set the review state: approved, has issues or rejected | Change a property |
| Add a comment | Change the label |
| Change an answer | Delete |
| Delete | **ODK → Add entities…**: one, or many from a CSV file |

- **You see every change before it is sent:** each row as it is on the server now, and what it becomes. Untick any you don't want. Nothing is sent until you press the button that names the server.
- **Someone else's change isn't overwritten.** If an answer or entity changed after you looked, the server refuses yours, and the window says so. Look again to redo it. Review states and comments have no such check: the last one stands.
- **Changing an answer** changes only that answer. Questions calculated from it, or shown because of it, are not worked out again; edit the submission on the server's website for that. The new answer must suit the question's type and choices. Photos, recordings, files, lines and areas can't be changed here, nor answers in encrypted submissions.
- **Deleted** submissions and entities can be put back for 30 days, with **ODK → Restore deleted…**.
- **If the connection drops** while a change is being sent, it may or may not have been made. The app says so, sends no more, and doesn't try again: refresh to see.
- **The tables show the changes** once the dataset is refreshed.

Try it first on a test project with a copy of a form, especially before changing many rows.

## Questions removed from a form

A new version of a form can take questions or choices out. Answers given before are still on the server, and a dataset opened from a server includes them:

- Each removed question gets its type, label and choices from the last version that asked it. The dataset's info marks it "no longer asked", with that version.
- A choice since removed from a question that is still asked shows its label too. A choice in several versions shows its latest label.
- Only removed questions and choices that have answers are included. A removed question with the same name as a current one, such as one moved to another group, becomes a column ending in `_before`.
- **Include answers to … questions**, when opening the form, leaves them out if you untick it. The dataset remembers the choice when refreshed. Datasets made before this option existed stay without them: open the form again to have them.
- If two repeats in different versions share a name, their answers can't be told apart, and the form opens without its removed questions.

An export opened from files has one form definition, so removed questions in it, if you chose to export them, are kept as text.

## See the form, and its questions in tables

**The form.** While a form's dataset is open, the **Form** tab shows the Excel file (XLSForm) the form was written in. The left sidebar lists its sheets, such as `survey`, `choices` and `settings`. It is to read only; **Save a copy…** saves the file to change elsewhere. The file is kept in the dataset, so it shows without the server. Datasets made before this show it while you are signed in to their server, and keep it once refreshed. A form that wasn't made from an Excel file has none to show.

**The questions.** In a Full or Simplified view, tick **Show questions** at the top of the left sidebar. A row under the columns' names then shows the question each column answers, in the dataset's language: up to three lines, and all of it when you point at it. A choice's column adds the choice. Columns that answer no question, such as `KEY`, stay blank. The setting applies to every table and is remembered. Refresh a dataset made before this once to have its questions.

## Photos and other media

A form's photo, audio, video and file questions hold their files' names. In a table, those names are links: click one to open the file in a viewer window.

- **Photos** are shown in the window: fitted to it, or at their own size with **Actual size**.
- **Recordings** play in the window: **Play** and **Pause**, and drag the slider to another point. M4A (what ODK Collect records), MP3, WAV, FLAC and Ogg Vorbis play; others, such as the AMR files of Collect's voice-only quality, open in your system's player.
- **Videos and other files** open in your system's default app.
- **Previous** and **Next** step through the same question in the table's other rows, skipping rows without a file. A filtered view gives, for example, one submitter's photos.
- **Open in default app** and **Save a copy…** work for any file.

The dataset keeps only the files' names. The files themselves are kept on this computer, in ODK Workbench's data folder, with a folder for each server's form:

- **A dataset from a server:** each file is downloaded when you first open it. Sign in to the dataset's server for that. Once kept, it opens without signing in.
- **A dataset from an export:** the files come from the export ZIP it was made from, if it was downloaded with its media (Central's **Download** has an option for it).
- **ODK → Download all media** keeps every file of the dataset's form at once: for working offline, or before moving the export ZIP. It runs in the background, with **Stop**. For an encrypted form it asks for the passphrase, since Central decrypts files only in an export.
- **ODK → Kept on this computer…** shows how much is kept, and **Remove all…** clears it. Datasets keep their files' names, and download them again when shown.

### Sending a dataset with its media

The local media folder stays on your computer. To send a dataset with its photos and recordings, keep them inside the dataset's file:

- **ODK → Keep media in the dataset** puts every media file of the dataset into its `.swb` file. Files already on this computer are copied; the rest are downloaded from the server (in one export, asking for an encrypted form's passphrase) or taken from the export ZIP. Run it again to add files that are missing; the menu shows how many the dataset keeps.
- Whoever receives the file sees the media without the server, the export or a sign-in. The file grows by the size of the media.
- The files stay in the dataset when it is saved, saved under another name, refreshed or updated from an export. A refresh of a dataset that keeps its media also adds the new submissions' files.
- **ODK → Remove media from the dataset…** makes the file small again. The files' names stay, and they are shown from this computer, the export or the server as before.
- **ODK → Save media folder…** copies every media file into a folder you choose, by its file name, for example to send with a CSV export. It uses the files kept in the dataset or on this computer, and downloads the rest.
- Sensor Workbench opens such a dataset as any other, and ignores the files.

## Update from export

**ODK → Update from export…** rebuilds an ODK dataset from a newer export of its form, as a refresh does, without signing in. It suggests the files the dataset was made from: choose the newer export ZIP and the form's definition, then **Update dataset**. The dataset keeps the choices it was made with, and its views as a refresh keeps them. A dataset opened from a server can be updated from an export too, and can still be refreshed from the server after.

## Refresh from server

A dataset opened from a server remembers its server, form and choices. **ODK → Refresh from server** downloads the form and all its submissions again and rebuilds the dataset's file. The dataset then opens again with the new data.

- The views and info made when it was opened are rebuilt, unless you changed them. Views you changed, and your own views and figures, are kept as they are. A view you deleted stays deleted.
- Save the dataset first, and sign in to its server in the Server tab.
- **Stop** ends a refresh; the dataset then stays as it was.
- A refresh downloads only what changed since the form was last downloaded on this computer: it compares the server's list of submissions with the last one, downloads from the oldest change on, and takes out what was deleted. Edits, deletions, review changes and photos that arrived later are all picked up, and the dataset is the same as after a full download. The status bar says what changed.
- Everything is downloaded the first time, when the form has a new version, when much has changed, and whenever the app can't be sure of the result. An encrypted form downloaded with its passphrase is always downloaded in full, and its decrypted answers are not kept outside the dataset.
- For this, each form's last submissions are kept on this computer, in ODK Workbench's data folder. **ODK → Kept on this computer… → Remove all…** clears them, and the next refresh is then a full one.
- Changes made in the **Sources** tab, such as deleted sources or added columns, are not carried over.

## Building

From the repository's root folder:

```bash
cargo run --release --locked -p odk-workbench
cargo test --release --locked -p odk-workbench
```

On Linux, building needs ALSA's development files for the sound: `sudo apt-get install libasound2-dev` on Debian and Ubuntu, `alsa-lib-devel` on Fedora.

The tests use the made-up form and export in `tests/fixtures`, and a stand-in for a Central server that runs inside the tests. `make_fixtures.py` makes them again; it needs [pyxform](https://github.com/XLSForm/pyxform).
