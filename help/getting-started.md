# Getting started

Sensor Workbench reads folders of sensor logfiles (CSV, Excel and SUMs export zips), checks each file against a **schema** that says what its columns are, and imports them as **sources**: one per file, worksheet or SUMs mission. You then browse the sources and their metadata, build tables and plots from the readings, and save everything as one dataset file.

## The main steps

1. **Scan** a folder of logfiles: **Dataset → Scan folder**. Folder names become metadata tags, such as site and room. See **Scanning files**.
2. **Check the sources** on the **Sources** tab: one row per source, with its time range, length and metadata, which you can edit. See **Sources and metadata**.
3. **Explore the readings** in a view: **New → Full View** or **Simplified View**. Filter, sort, calculate new columns and aggregate. See **Tables** and **Aggregation**.
4. **Plot** the view: switch it from **Table** to **Plot** with the display icon beside **Undo** and **Redo**. See **Plots**.
5. **Save** the dataset with **Dataset → Save dataset**. Views you save go with it. See **Exports and saving**.

## Try it on the demo

The app has a small demo built in: particle monitors logging PM2.5 every 3 minutes at two sites for a day, and a climate logger in an Excel workbook. It comes with saved views, and the buttons on these pages open them.

[[demo: Help: PM2.5 by site]]

> Opening the demo replaces the open dataset, after asking whether to save any changes. The demo itself never needs saving; **Dataset → Save dataset** keeps a copy if you want one.

## Undo, history and steps

Every change to a view, from a filter to a plot's legend, is a **step**. **Undo** and **Redo** move through them, and **History** lists them: click one to go back to just before it. Steps are kept when you save a view, and **Export steps…** under **History** writes them to a file that **Import steps…** applies to another dataset with the same columns.

## More detail

These pages cover the everyday work. The README that comes with the app describes every option in full.
