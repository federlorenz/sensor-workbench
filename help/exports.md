# Exports and saving

## Saving your work

- **Dataset → Save dataset** writes one `.swb` file holding the imported readings, the metadata, your edits and your saved views. It opens on any computer with **Dataset → Open dataset**, without the original logfiles.
- **Save view as…** keeps a view's steps in the dataset; save the dataset to keep them on disk.
- **Dataset → Merge datasets…** joins saved datasets into one.

The app asks before closing a dataset with unsaved changes.

## Exporting

- **Tools → Export table…** writes the current view as CSV, as filtered, calculated and aggregated, in its **Table time**. Durations are written as hours past 24, such as `26:15:00`, which pandas and spreadsheets read.
- **Export** in a plot's sidebar saves the plot as **PNG…**, at the DPI set under **Visual**, or **SVG…** for editing in a drawing program. Combined figures export the same way.
- **Dataset → Export metadata columns…** writes the sources' metadata as CSV.
- **Export steps…** under **History** writes a view's steps, to apply to another dataset with **Import steps…**.

> Exports use the settings as applied: press **Apply** first if you have changed a section.
