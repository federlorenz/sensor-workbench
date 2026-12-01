# Scanning files

**Dataset → Scan folder** imports a folder of logfiles, and the folders inside it, as sources.

## What to fill in

- **Source folder**: the top folder of your logfiles.
- **Bundled monitor schemas** and **Custom schemas**: which schemas to check files against. Each schema names a logger's timestamp column, its measurement columns (with their types and units) and how to read the file. The bundled ones cover UPAS, PurpleAir and LCM; custom ones are a TOML file or a folder of them (**Schema location**).
- **Folder tag levels**: names for the levels of folders under the source folder, separated by commas, such as `site, room`. A file in `site-a/room-1/` then gets the tags `site = site-a` and `room = room-1`. Left blank, the schemas' own levels apply. A folder named `_` leaves its level empty.
- **Sources time zone**: an IANA zone, such as `Africa/Dar_es_Salaam`, for tables and aggregation in local time. Blank uses the schema's zone, else UTC. It does not change how timestamps in the files are read.
- **Add metadata tag**: a tag given to every source in this scan, such as `campaign = baseline`.
- **Cache folder**: where imported readings are kept, so that a rescan reuses files that have not changed.
- **All variables**: also keep the columns the schema doesn't name, as text.

Press **Scan folder**. Up to four files are read at once, and the scan opens **Sources** when it is done.

## Files that don't fit

A file that matches no schema, or whose rows can't be read, is not imported: **Needs attention** lists it with the reason. **Review import** in the scan report lets you adjust how such a file is read, such as its schema or worksheet, and scan again. Values the schema declares as numbers or datetimes that can't be read are kept as written and listed there too.

## Adding to a dataset

With a dataset open, **Scan folder** adds the new sources to it. A file already in the dataset, with the same contents (even renamed or moved), is skipped and listed under **Needs attention**; tick **Import files already in the dataset again** to import it anyway. A file scanned from the same place whose contents changed is imported and flagged, and its earlier version stays in the dataset.

## Special formats

- **Excel**: a schema names the worksheet to read.
- **UPAS** logfiles: the parameter block at the top becomes metadata.
- **SUMs export zips**: each mission becomes a source. If a zip holds several processors, the scan asks which to use.
- **Folders of day files** from one logger, such as PurpleAir, can be joined into one source per folder (`concatenate_by_folder` in the schema).

> A schema can declare per-source calculated columns, such as a gravimetric concentration from filter weights. After entering the weights on **Sources**, **Dataset → Evaluate columns** fills them in.
