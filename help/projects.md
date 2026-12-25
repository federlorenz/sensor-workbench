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

## Links between datasets

A link says how two of the project's datasets match, once, for all their views to use.

### The map

With two datasets or more, **Links** starts with a map of them. Each circle is a dataset, with its number of rows, and each line the links between two.

- **Link two datasets**: click one, then the other. The form opens with both chosen; the rows of the first match the second.
- **See the links between two**: click their line. **Show all links**, or a click beside the lines, goes back to all of them.
- **Move a dataset**: drag its circle. The project keeps where it is.
- **Open a dataset**: double-click its circle.

The number beside a line is how many links there are. Its color says how their rows match, and it forks at an end where there are many:

| Line | Meaning |
|---|---|
| One to one | No row matches more than one, on either side |
| Many to one | Several rows of one dataset match the same row of the other, such as the visits of a household |
| Many to many | Rows on both sides match several |
| Not known | Dashed: being checked, without a match, or not to be worked out. Solid, with a **?**: the main link is still to be chosen |

This is told from the data as last saved, and told again when a dataset is saved. If a link takes one of several matches, such as the last, only that one counts.

### The main link

Two datasets can have several links, such as one by household and one by visit. One of them is the **main link**, which gives the line its color.

- If each match of one link is a match of all the others too, that is the main link, as it says the most. Two rows of the same visit are of the same household, so it is the one by visit.
- If none does, as with links by interviewer and by supervisor, the line has a **?**. Click it, and press **Make main** at the link that counts.
- **Make main** also replaces a link the app found; **Let the matches tell** goes back.
- If new data tells another main link, the app says so under the map, and changes nothing until you choose.

Rows that match only by another link are counted, such as a reading in a month without a visit.

### Making a link

1. Click two datasets on the map, or press **Add link…** and choose them: the rows of one match the other. Only **Add link…** can link a dataset to itself.
2. Choose the columns to match and what to do if a row matches several, as in **Linking another dataset** under **Joining and matching data**. For the second dataset you can choose a view saved in it, such as one with a row per household.
3. Press **Check matches** to count the rows that match, and those that match nothing or several. Then press **Save link**.

In a view of either dataset, open **Link dataset** and choose it under **Project's links**. The form is filled in, and you tick the columns to bring in. From the second dataset's side the pairs are turned around, and you choose again what to do if a row matches several.

- The assistant can use the project's links too: see **Asking an assistant for steps**.
- **Check** counts the matches again, as the datasets were last saved.
- A view keeps its own copy of the rule, so its dataset also works without the project. Changing or removing a project's link does not change views already made with it.
- Removing a dataset from the project removes its links; **Undo** brings both back.
- Links and main links are steps under **History**. Where the circles are is not.

## Views of the project

A table or plot that puts several datasets together can belong to the project rather than to one dataset.

1. Under **Views**, choose **New view of…** and the dataset whose rows it starts from. It opens as a tab of that dataset, marked **(project)**.
2. Open **Link dataset**, choose a link under **Project's links** and tick the columns to bring in. Then filter, aggregate or plot as in any view.
3. Right-click the tab and choose **Save in project**. A tab you made earlier can be saved in the project the same way.

On the project's screen, **Open** shows a view again, opening its dataset if needed, **Save** keeps steps you added since, and **Rename…** renames its tab too.

- The project keeps the view's steps, not its rows: the view is made again from the datasets each time.
- Nothing is added to the dataset's file. **Save tab** is what keeps a view there.
- SWBench asks before closing a view with steps that are not saved in the project. **Don't save** leaves the project's view as it was.
- A dataset that a view uses cannot be removed from the project until the view is.
- Combined figures belong to a dataset, not to the project.

### When a dataset changes

The project remembers how each dataset was when you last checked a view that uses it. If one has changed since, such as after a newer export, a message says so above the view and beside it on the project's screen: **visits has changed: 5 rows, was 4.**

The view already shows the new data. Look whether it is still right, then press **Mark as checked**.

- It looks at every dataset the view reads, including those behind a saved view it links to. It also tells you if the steps of that saved view changed.
- A dataset saved again with the same data is not a change, nor are new views, figures or notes in it.
- Rows are counted over all of a dataset's sources, or all the tables of an ODK form.
- **Save in project** keeps your steps but leaves the message until you mark the view as checked.

## History

Every change to a project is a step, listed under **History**. **Undo** and **Redo**, or **Ctrl+Z** and **Ctrl+Shift+Z**, step through them, also after closing and opening the project. A new step takes the place of those undone.

Each step is written to `project.json` as you make it, so a project is always saved. Its datasets are not, nor are the steps you add in an open view of the project, until you save them. **Project → Close project** closes both, and asks first if they have changes.

## Sharing a project

Press **Collect into folder** first if some datasets are kept elsewhere. It copies them into a `datasets` folder in the project's, and the project uses the copies from then on; the originals stay as they are. Views that link one of the datasets to another link to the copies. Then send the whole folder.

- Save the datasets first: the copies are of the files as saved.
- It tells you if a view links to a file that is not one of the project's datasets. Add that one to the project and collect again.
- **Undo** goes back to the originals. The copies stay in the folder.
- An ODK dataset's photos and recordings are in its file only with **ODK → Keep media in the dataset**.

If you do not collect them, keep datasets outside the folder in the same place beside it.

If `project.json` changes while you have the project open, such as in a folder shared with someone, SWBench does not write over their change: it asks you to close the project and open it again.
