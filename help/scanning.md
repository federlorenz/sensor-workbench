# Scanning files

**Dataset → New dataset → Scan folder** imports a folder of logfiles, and the folders inside it, as sources: one source per file, per Excel worksheet, or per SUMs mission.

## What to fill in

- **Source folder**: the top folder of your logfiles. **Browse** picks it.
- **Bundled monitor schemas** and **Custom schemas**: which schemas to check files against. Each schema names a logger's timestamp column, its measurement columns (with their types and units) and how to read the file. The bundled ones cover UPAS (two firmware layouts), PurpleAir, LCM (including the OES1 export), Lascar CO loggers and stove use monitor (SUMs) export zips; custom ones are a TOML file or a folder of them (**Schema location**). A file is matched to the schema whose required columns it has. **Bundled schemas…** beside the checkbox lists the built-in schemas with their columns, and **Save a copy…** writes one out: edit it, give it another version or id, and choose it as a custom schema.
- **Folder tag levels**: names for the levels of folders under the source folder, separated by commas, such as `site, room`. A file in `site-a/room-1/` then gets the tags `site = site-a` and `room = room-1`. Left blank, the schemas' own levels apply. A folder named `_` leaves its level empty, for a level some files skip.
- **Sources time zone**: an IANA zone, such as `Africa/Dar_es_Salaam` or `Europe/London`, for tables and aggregation in local time. Blank uses the schema's zone, else UTC. It does not change how timestamps in the files are read: a timestamp with an offset is that instant, and one without is read as the schema says.
- **Add metadata tag**: a tag given to every source in this scan, such as `campaign = baseline`.
- **Cache folder**: where imported readings are kept as Parquet files, with a catalogue of what was read. A rescan reuses files that have not changed.
- **All variables**: also keep the columns the schema doesn't name, as text.
- **Verify source contents**: read every file in full to check it against the cache, instead of trusting its size and modification time.

Press **Scan folder**. Up to four files are read at once, the **Activity** menu shows progress, and **Cancel scan** stops it. The scan opens **Sources** when it is done.

## Files that don't fit

A file is not imported when it matches no schema, matches several equally well, or has rows whose timestamps can't be read. **Needs attention** (in the **Scan report** tab) lists each with the reason. **Review import** in the scan report lets you adjust how a file is read, such as its schema or worksheet, and scan again.

Values the schema declares as numbers or datetimes that can't be read, such as `12,5` in a number column, are kept as written and listed under **Needs attention** with the file and column, so nothing is lost. **Sources** shows them in red until you correct them.

## Adding to a dataset

With a dataset open, **Scan folder** adds the new sources to it, and each scan can use its own folder levels and tags.

- A file already in the dataset, with the same contents, is skipped and listed under **Needs attention**, even if it was renamed or moved. Tick **Import files already in the dataset again** to import it anyway.
- A file scanned from the same place whose contents changed is imported and flagged; its earlier version stays in the dataset, so check for overlapping readings.
- A metadata column's type (text, number or datetime) applies to the whole dataset: new sources take it, and their values are checked.

## Special formats

- **Excel**: a schema names the worksheet to read, and its header row.
- **UPAS** logfiles: the parameter block at the top becomes metadata, and per-file values such as the sampled volume are kept.
- **PurpleAir** day files: a folder of one sensor's day files is joined into one source (`concatenate_by_folder` in the schema). Tags the files disagree on are listed under **Needs attention**.
- **SUMs export zips**: each mission becomes a source, named by its mission ID, with its tags as metadata. If a zip holds several processors, the scan asks which to use. Missions already in the dataset are skipped when adding.
- Logfiles whose clocks were never set, such as a device that starts in 1970, stay as they are and are flagged.

## Calculated source columns

A schema can declare columns calculated once per source from its metadata, such as a gravimetric concentration from filter weights and sampled volume. After entering the weights on **Sources**, **Dataset → Evaluate columns** fills them in.

> No schema for a logger yet? **Propose a schema from a sample**, in the scan dialog, reads a sample file and drafts a schema for you to check and save.
