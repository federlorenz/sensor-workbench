# Projects

A project keeps datasets you use together, such as a trial's sensor readings, its survey and its list of households, so they open and close as one.

A project is a folder with a file named `project.json`. The file says which datasets the project has, where they are and what you call them. The datasets stay ordinary `.swb` files, inside the folder or elsewhere, and open without the project too.

## Making a project

1. Choose **Project → New project…** and a folder, new or existing. Saved datasets that are open can be added at once.
2. On the project's screen, press **Add dataset file…** for each other dataset, or **Add** beside one that is open.

**Project → Open project…** opens the folder again, with all its datasets. The row at the top starts with the project: click it for the project's screen, or a dataset's name to work on that one.

## The project's screen

- **Rename…** changes what the project or a dataset is called here. No file is renamed.
- **Show** goes to a dataset; **Open** opens one you closed.
- **Remove** leaves a dataset out of the project. Its file stays, and it stays open.
- **Missing** means its file is not where it was. **Find…** chooses where it is now.

## History

Every change to a project is a step, listed under **History**. **Undo** and **Redo**, or **Ctrl+Z** and **Ctrl+Shift+Z**, step through them, also after closing and opening the project. A new step takes the place of those undone.

Each step is written to `project.json` as you make it, so a project is always saved. Its datasets are not: **Project → Close project** closes them too, and asks about each with unsaved changes.

## Sharing a project

Send the whole folder. Datasets are found from the project's folder, so keep those outside it in the same place beside it.

If `project.json` changes while you have the project open, such as in a folder shared with someone, WBench does not write over their change: it asks you to close the project and open it again.
