# Getting started

SWBench is for field data: sensor logfiles, CSV and Excel files, and ODK forms. This page follows folders of sensor logfiles: CSV and Excel files from loggers, and SUMs export zips. It checks each file against a **schema** that says what its columns are, imports the readings once into a fast local cache (a single CSV or Excel file can also be imported without a schema), and keeps everything you do with them (metadata edits, tables, plots and figures) in one dataset file that opens on any computer.

## How the app is laid out

- **The menu bar**: **Dataset** (**New dataset**, open, save, merge, metadata import and export), **Tools** (**Export table…**, **Dataset tools…** and **Analysis assistant…**), **Settings** and **Help**. An **ODK** menu joins them once you use ODK.
- **Tabs** under the menu bar: **Sources**, **Info** with the dataset's notes (**New → Info View**), **Help** while these pages are open, one tab for each view or combined figure you open, and **Scan report** after a scan. Double-click a tab to rename it, right-click it for **Duplicate tab**, **Save tab** and **Combine with…**, and close it with its **×**.
- **The left sidebar** of a view shapes its table, in groups: **Columns** (choose, add, map, calculate and cast columns), **Over time and other tables** (values over time, joined tables and matched readings), **Rows** (aggregation, filters, sorting), **Look** (highlights and the view's info text) and **Steps** (an assistant's steps and **History**). Its icons at the top make, load and save views, undo and redo, export the table as CSV, and switch between table and plot.
- **The middle** shows the table or its plot. The display icon beside **Undo** and **Redo** switches between them.
- **The right sidebar** sets up the plot, in sections from **General** to **Style**. It is there while the table is shown too, so you can set up a plot and then press **Show plot**. Only views and combined figures have one; other tabs use the room.
- **Sections** open with a click on their header, which closes the others; **Ctrl-click** (**Cmd-click** on a Mac) opens or closes one and leaves the rest open. A header says what the section holds, such as **Filters · 2**, **General · Line** or **Columns · 12 of 40**. A dot on a plot or figure section means its changes aren't applied yet; a bar at the bottom of the sidebar lists those sections, opens one to apply it, or **Discard**s their changes.
- **Collapse** a sidebar with the arrow at its top, **Ctrl+B** for the left one or **Ctrl+Shift+B** for the right one (**Cmd** on a Mac). Collapsed, it shows a small button for each section, which opens the sidebar there. Drag a sidebar's inner edge to resize it; the app remembers both sidebars' widths and whether they are open.
- **The status bar** at the bottom says what the app is doing and reports problems.

## The main steps

1. **Scan** a folder of logfiles: **Dataset → New dataset → Scan folder**. Folder names become metadata tags, such as site and room. See **Scanning files**. Or import one CSV or Excel file: **Dataset → New dataset → Import CSV or Excel…**; see **Importing a CSV or Excel file**. For an ODK Central server or export, see **ODK forms and entities**.
2. **Check the sources** on the **Sources** tab: one row per source, with its time range, length and metadata, which you can edit. See **Sources and metadata**.
3. **Explore the readings** in a view: **New → Full View** or **Simplified View**. Filter, sort, highlight and calculate new columns. See **Tables**, **Calculated columns** and **Values over time**.
4. **Bring in other data** if you need it: a table of households or sites with **Join table**, or another monitor's readings at the same times with **Match readings**. See **Joining and matching data**.
5. **Summarise**: hourly means, daily maxima, per-household or per-event statistics. See **Aggregation**.
6. **Plot** the view: switch it from **Table** to **Plot** and choose a plot type under **General**. See **Plots**, **Plot types**, **Maps**, and **Panels and combined figures**.
7. **Save** the dataset with **Dataset → Save dataset**, and export tables and figures. Views you save go with it. See **Exports and saving**.

## Try it on the demo

The app has a small demo built in: particle monitors logging PM2.5 and temperature every 3 minutes at two sites for a day, a climate logger at the first site in an Excel workbook, and a 50-minute walk around a park with a portable monitor that logs its GPS position every 15 seconds. The particle monitors show a daily rise and fall, a short evening peak at both sites, and site-b running a little higher. The demo comes with a saved view for each plot type and two combined figures, and the buttons on these pages open them.

[[demo: Help: PM2.5 by site]]

> The demo opens beside any dataset you have open. It never needs saving; **Dataset → Save dataset** keeps a copy if you want one. **Help → Open demo dataset** opens it without a particular view, and **Load view** lists all its views.

## Steps, undo and history

Every change to a view, from a filter to a plot's legend, is a **step**. Nothing changes the imported readings: a view is its steps applied to them, so you can always go back.

- **Undo** and **Redo** move through the steps, table and plot steps alike, with the icons at the top of the left sidebar. **Ctrl+Z** undoes and **Ctrl+Shift+Z** (or **Ctrl+Y**) redoes the shown view's or figure's last step; on a Mac, use **Cmd**. While you type in a field, they undo the typing instead.
- **History** lists the steps: click one to go back to just before it, or × to remove it. **Redo all** brings back every undone step.
- After an **Undo**, a new step replaces the next one and keeps those after it, so you can change a step in the middle and keep the rest.
- **Break history** makes the current state the first step, for a long history you no longer need.
- **Export steps…** writes a view's steps to a file, and **Import steps…** applies them to another dataset with the same columns: a way to repeat an analysis on new data. **Dataset → Export views…** and **Import views…** do the same for several views at once.

## Saving and coming back

**Dataset → Save dataset** writes one `.swb` file with the readings, the metadata, your edits and your saved views. **Dataset → Open dataset** opens it again, here or on another computer, without the original logfiles. The app asks before closing a dataset with unsaved changes. **Ctrl+S** (**Cmd+S** on a Mac) saves the dataset, asking where as the menu does, and **Ctrl+O** opens one.

## Your data stays on your computer

The app works offline: readings, metadata and views stay in your files. The only time it goes online is when you ask it to fetch a street map for a map plot (see **Maps**).

## More detail

These pages cover the everyday work. The reference guide, `docs/reference.md` in the app's repository on GitHub, describes every option, file format and setting in full.

## Several datasets at once

Opening, scanning or importing makes a dataset beside those already open. While there are several, a row at the top lists them: click a name to switch, or **×** to close one. Each keeps its own tabs, forms and undo steps, and is saved to its own file. Opening a file that is open already just shows it.

- **Scan folder** and **Import CSV or Excel…** ask whether the sources go into a new dataset or the one shown.
- You can switch once a scan, save or other work in progress has finished.
- To open the same datasets together again, keep them in a project: see **Projects**.
- To use one dataset's columns beside another's, see **Linking another dataset** under **Joining and matching data**.
