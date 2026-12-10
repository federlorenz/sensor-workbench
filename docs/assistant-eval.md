# Trying assistants on a set of requests

Before the app talks to a language model itself, we want to know how well models do at the job: turning a request such as *hourly mean PM2.5 by site* into steps that do it. `eval/demo.toml` is a set of requests about the demo, and two commands try any assistant on them and score the replies.

## The set

Each request in a set has:

- `id`: a short name, used for its files.
- `category`: such as `filters`, `aggregation` or `maps`, for the report's summary.
- `request`: what a user would type.
- `before` (optional): steps the view already has, as a JSON list, for follow-up requests such as *remove the site filter*.
- `answer`: a reference answer, as a JSON list of steps. `[]` means the request should get no steps, such as one about a column the data does not have.
- `match`: what a reply's result must match of the reference's.

Replies are judged by what their steps make, not by how they are written: a filter on `site` written with `Eq` or with `SelectedCategories`, or a column named `pm_mg` or `PM mg`, both count. The rules:

| Rule | Matches when |
|---|---|
| `rows` | the table has the same number of rows |
| `columns` | the table shows the same columns, in the same order |
| `values:C` | column C has the same values, in any order |
| `order:C` | column C has the same values in the same order |
| `same:C` | some column, named anything, has the values of the answer's column C in order, such as a calculated column |
| `plot` | the plot type, its axes, colour and row columns and its groups are the same, in any order |
| `plot:PATH` | one plot setting is the same, such as `components.map_marks` or `references.lines.0.value` |
| `highlights` | the highlights colour the same cells, whatever their colours and however their rules are written |

Numbers match to nine significant digits. A request whose answer has no steps is right when the reply has none, and a reply with no steps is wrong for any other request.

## Trying an assistant by hand

```bash
sensor-workbench eval-prompts eval/demo.toml replies
```

writes one prompt per request into `replies/`, as `ID.prompt.md`. They are the prompts the app's **Assistant** section copies, for the view each request is made in. Give each to the assistant in a new conversation, and save its whole reply beside the prompt as `ID.reply.txt`. Text around the JSON is fine. Requests without a reply count as missing.

```bash
sensor-workbench eval-score eval/demo.toml replies report.md
```

judges each reply and writes a Markdown report: a table by category of how many replies there were, how many fit the view and how many were right, then each request with its verdict and what went wrong. Without `report.md`, the report is printed. The verdicts:

- **correct**: the steps fit and their result matches the answer's.
- **wrong**: the steps fit, but their result differs, or there are steps where none were expected, or none where some were.
- **does not fit**: a step does not fit the view, such as one naming a column the table does not have.
- **unreadable**: the reply has no steps in the format.
- **no reply**.

`eval-score eval/demo.toml --answers` scores the set's own answers, which are all correct for a set that works. The tests run this, so a change to the app that breaks an answer is found.

## A set for your own data

Copy `eval/demo.toml`, and set `dataset` to the path of a saved dataset (`.swb`), relative to the set's file. Write the requests you would make of it in your own words, and the answers as JSON steps. To write an answer, make the view in the app, export its steps (**History → Export steps…**) and copy the `steps` list from the file. Check the set with `eval-score YOUR-SET.toml --answers` before trying assistants on it.

The prompts describe the dataset's columns, metadata values and steps, not its readings. They are still worth keeping private, as the dataset's names can say something about a study.
