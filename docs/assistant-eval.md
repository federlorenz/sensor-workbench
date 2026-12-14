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

## Asking a model from the command line

The app's own local models (see the help on asking an assistant) can be downloaded, listed and served from the command line too:

```bash
sensor-workbench models                        # the models, and which are downloaded
sensor-workbench models download qwen3.5-4b    # or gemma4-26b-a4b, qwen3.6-35b-a3b, all
sensor-workbench models serve qwen3.5-4b       # serve one until Ctrl+C
sensor-workbench models remove qwen3.5-4b
sensor-workbench eval-run eval/demo.toml runs/qwen4b --local qwen3.5-4b
```

`--local ID` starts the model's server for the run, and stops it after. For any other server, or Anthropic's API:

```bash
sensor-workbench eval-run eval/demo.toml runs/my-model --url http://localhost:8080/v1 --model my-model
sensor-workbench eval-run eval/demo.toml runs/claude --anthropic --model MODEL-NAME
```

asks the model each request, as the app's **Ask** does: replies that cannot be read or do not fit are sent back to be corrected (`--corrections N`, 2 by default). It saves each request's prompt, the model's last reply as `ID.reply.txt` and a log of each round as `ID.rounds.json` (time, tokens, the problems sent back and each reply), then scores them into `report.md`, which adds the mean number of rounds and the median time for each category. Requests that already have a reply are skipped, so a run that stopped carries on where it left off; `--again` asks them all again.

- `--url` is the address of an OpenAI-compatible server (llama.cpp's server, Ollama, LM Studio), and `--anthropic` uses Anthropic's API with the key in `ANTHROPIC_API_KEY`, or in the variable `--key-variable` names.
- `--prompt full|compact|bare` chooses the prompt's style, `--no-constrain` stops asking a local server to keep replies to the format, and `--timeout SECONDS` limits each reply (300 by default).
- The run prints a line for each request, with a warning when a local server read far fewer tokens than the prompt holds: its context is too short, and it cut the prompt.

## Prompt styles

`--prompt STYLE` after the folder writes the prompts in another style, to see what helps an assistant:

| Style | What it holds | Size (demo) |
|---|---|---:|
| `full` (the default, and what the app copies) | the whole format of the steps with a description of each step and setting, and a guide to how steps work: the order they apply in, how values and datetimes are written, the columns an aggregation leaves, and that a plot step replaces its section | about 58,000 characters |
| `compact` | as `full`, without the plot's styling sections (style, look, legend, visual and canvas) | about 45,000 |
| `bare` | the whole format without its descriptions or the guide: what a schema alone tells an assistant | about 32,000 |

Every style has the instructions, the examples, the help on calculated columns and the view's context. A character is roughly a quarter of a token, so the full prompt is about 15,000 tokens. Score each style's replies into its own folder to compare them:

```bash
sensor-workbench eval-prompts eval/demo.toml replies-compact --prompt compact
```

## Trying the Analysis assistant

**Tools → Analysis assistant…** answers a different kind of question: which views would answer a question about the whole dataset. A plan has no single right answer, so `eval/plans-demo.toml` says what a good plan does instead:

- `request`: the question, as a user would ask it.
- `info` (for the set, or for one question): the dataset's info text, which the assistant reads.
- `min_views`, `max_views`: how many views a good plan has (1 to 12 by default).
- `uses`: columns some view must use, by their exact names.
- `plots`: plot types some view must draw, such as `line`, `scatter` or `map`.
- `statistics`: statistics some view must work out, such as `mean` or `completeness`.
- `none = true`: the dataset cannot answer the question, so a good plan has no views and says why.

```bash
sensor-workbench eval-plan-run eval/plans-demo.toml runs/plans-qwen --local qwen3.6-35b-a3b --make
sensor-workbench eval-plan-run eval/plans-demo.toml runs/plans-claude --anthropic --model MODEL-NAME --make
```

asks the model for each question's plan, as the window's **Ask** does, with plans that cannot be read or have problems sent back to be corrected. It takes the same options as `eval-run`. With `--make`, it then makes each plan's views as **Make views** does, asking for each view's steps in turn. It saves, for each question:

- `ID.prompt.md`, the plan's prompt; `ID.plan.txt`, the last reply; and `ID.plan.rounds.json`, each round's time, tokens, problems and reply.
- With `--make`: `ID.views.json`, the views made, as a views file that **Dataset → Import views…** opens; and `ID.views.log.json`, what became of each view and how long its steps took.

Questions that already have a plan, and views with `--make`, are skipped, so a run that stopped carries on; `--again` asks again. The run ends by scoring the plans into `report.md`.

The verdicts:

- **good**: the plan has the right number of views, and they use every column, plot type and statistic expected; or, for a question the dataset cannot answer, it has no views.
- **misses**: a column, plot type or statistic expected is not used. With `--make` this is judged on the steps of the views made; without, on the words of the views' requests, which is looser.
- **wrong size**: too few or too many views, or views for a question it should have declined, or none for one it should not.
- **problems**: the plan has problems the app would send back, such as a view with no request.
- **unreadable**, and **no plan**.

The report also says how many views were made in full, with every step asked for, how long the plans and the views took, and lists each view not made in full with the reason. Making views asks once a view, so a run of the six demo questions with `--make` asks about 20 to 50 times: with a local model on a computer without a graphics card, expect it to take an hour or more.

To try a chat assistant by hand, `eval-plan-prompts eval/plans-demo.toml plans` writes each question's prompt; save each reply beside it as `ID.plan.txt`, and score them with `eval-plan-score eval/plans-demo.toml plans [report.md]`. To try views made by hand, export them from the app with **Dataset → Export views…** as `ID.views.json`.

For your own data, copy `eval/plans-demo.toml`, set `dataset` to the path of a saved dataset, describe it in `info`, and write the questions you would ask with what a good plan must use.

## A set for your own data

Copy `eval/demo.toml`, and set `dataset` to the path of a saved dataset (`.swb`), relative to the set's file. Write the requests you would make of it in your own words, and the answers as JSON steps. To write an answer, make the view in the app, export its steps (**History → Export steps…**) and copy the `steps` list from the file. Check the set with `eval-score YOUR-SET.toml --answers` before trying assistants on it.

The prompts describe the dataset's columns, metadata values and steps, not its readings. They are still worth keeping private, as the dataset's names can say something about a study.
