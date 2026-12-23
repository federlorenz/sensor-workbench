# Asking an assistant for steps

A chat assistant, such as a language model, can set up a view for you: you describe what you want, and it replies with the steps that do it. The app checks the steps against your data and shows them before anything changes. Kept steps are ordinary steps in the view's history, so you can see, change or undo them like any other.

The app can ask a model itself, one running on your computer or Anthropic's, once it is connected under **Settings → Assistant…**. Without one, you copy a prompt into any chat assistant and paste its reply back.

## Asking a model

1. Open the view, and the **Assistant** section of the left sidebar.
2. Type your request under **Request**, such as *hourly mean PM2.5 by site, as a line plot*.
3. Press **Ask**. A reply whose steps cannot be read or do not fit is sent back with the reasons, for the model to correct, up to twice. The reply appears under **Reply**, with how long it took and how many corrections it needed.

**Show prompt** shows exactly what is sent.

## Asking a chat assistant

1. Type your request, and press **Copy prompt**.
2. Paste the prompt into the assistant and send it.
3. Paste the assistant's whole reply under **Reply**, and press **Check steps**. Text and code fences around the steps are fine.

## Checking and applying

The app lists the reply's steps, with the assistant's explanation:

- **✔** a step fits after the steps before it.
- **✖** a step does not fit, with the reason below the list. The steps after it are not checked.

When every step fits, **Apply** adds them after the view's current step, and shows the plot if they set one up. **Undo them** goes back to before them, while they are still the last steps. Steps you had undone stay after them, to redo.

When a step does not fit, or the reply cannot be read, **Copy problems** copies the reasons as a message asking the assistant to correct its steps. Paste it into the assistant, then paste its new reply.

## Using other datasets of a project

When the view's dataset is in an open project, the assistant can bring in columns from the datasets it is linked to: *mean weight by stove*, with the weights in one dataset and the stoves in another.

- It uses only the links made on the project's screen, as they are. It does not make links or choose which columns to match. If two datasets have no link, make one first, under **Links**.
- Under each such step, the app says what happens to a row that matches several. If the link leaves that open, the assistant may propose an answer, such as the latest or the mean. Applying the step is agreeing to it, so read it first.
- After applying, **Link dataset** in the left sidebar says how many rows matched.

## Connecting a model

**Settings → Assistant…** chooses the model:

- **Local server (OpenAI-compatible)**: a model running on your computer, or on a server you trust, through llama.cpp's server, Ollama, LM Studio or another server that answers as OpenAI's API does. Give its **Address** (the buttons fill in each one's usual address) and the **Model**'s name as the server lists it. Nothing leaves the computer the server runs on.
- **Anthropic API**: Claude models, with an API key. Give the **Model**'s name, and the key in an environment variable named under **API key** (such as `ANTHROPIC_API_KEY`), or for this session only. The app never saves keys.

### Models on this computer

With **Local server** chosen, **Models on this computer** offers three models, chosen for writing steps on an ordinary computer, without a graphics card:

| Model | Download | Memory | |
|---|---:|---:|---|
| Qwen3.5 4B | 2.7 GB | about 4 GB | small and quick: a first try |
| Gemma 4 26B-A4B | 17 GB | about 18 GB | a mixture of experts, fast on a CPU |
| Qwen3.6 35B-A3B | 22 GB | about 23 GB | a mixture of experts, the strongest of the three |

- **Download** fetches the model from Hugging Face, and the first time llama.cpp's server from its releases on GitHub. A download that stops carries on where it left off with **Resume**, and the model is checked against the checksum Hugging Face gives.
- **Use** starts llama.cpp's server with the model, with a long enough context and with thinking turned off, and connects the Assistant to it. Loading takes from seconds to minutes. The model stays in memory until **Stop**, or until the app closes, and the server stops with the app.
- Once a model is chosen, the Assistant section offers **Start** after the app opens again, to load it before asking.
- **Delete…** removes a model's files.

They are kept in a `local-models` folder in the app's data folder, shown below the list. On a computer without a graphics card the first request reads the whole prompt and takes minutes; later ones reuse its fixed part and take one or two.

Other settings:

- **Corrections**: how many times a reply that does not fit is sent back (2 by default).
- **Time limit**: how long to wait for a reply.
- **Ask the server to keep replies to the format**: for local servers that can (structured output), the reply is held to the format, so it can always be read. Turn it off for a server that refuses it.
- **Send the compact prompt**: leaves out the plot's styling settings, for models with little room.

The prompt is about 15,000 tokens. A local model needs a context of at least 32,768 tokens, or its server cuts the prompt and the replies go wrong: start llama.cpp's server with `-c 32768`, set Ollama's `OLLAMA_CONTEXT_LENGTH` variable, or choose the context length in LM Studio when it loads the model. The app warns when a server seems to have cut it.

## Plot settings in a reply

A step that sets some of a plot section's settings, such as only a map's scale bar, changes only those, and keeps the rest of the section as it was. The plot type and axes, and the groups, are set whole.

## What the prompt holds

The prompt describes the view, not your readings:

- The number of sources, their schemas, the number of readings and their time range.
- The table's columns, with their types and units, and the values of metadata columns such as site. Above 60 columns, only those your request or the view's steps mention are described, and the rest are listed by name.
- The view's current steps.
- In a project, the names of its links from this dataset, the columns they match, and the names and types of the other datasets' columns.
- Instructions, the format of the steps with a description of each, a short guide to how steps work, examples and the help on calculated columns.

No readings are included. Column names and metadata values can still say something about a study, so think about where you send them: a local model keeps them on your computer.

## Planning views of the whole dataset

**Tools → Analysis assistant…** asks a different question: which views would answer a question about the whole dataset, such as *an overview of what this dataset holds and how complete it is* or *how do the sites compare through the day*. The assistant proposes a plan, a list of views, and you choose which to open.

1. Describe the dataset in its **Info** tab (**New → Info View**, or **Edit info** in the window): what it holds, how and where it was collected, how sources and metadata columns relate, and what you want to learn. The assistant reads this, with the columns, so the better the description, the better the plan.
2. Type the request, and press **Ask**, or **Copy prompt** for a chat assistant and paste its reply under **Reply**, then press **Read plan**.
3. The plan shows each view with its name, layout, **Info** text and **Request**. Change any of them, and untick views you do not want. The plan's **Notes** say what the views cannot show, such as statistical tests to run in other software: **Add to dataset info** keeps them.
4. **Make views** makes each ticked view in turn: its info text, then the steps the model proposes for its request, checked and corrected as in the Assistant section, keeping the steps that fit. Each view opens behind the one you are looking at as soon as it is made, and when all are made the first is shown, with a list of what became of each. **Cancel** stops after the view being made. A view not made in full keeps its request in its **Assistant** section, to ask again or change.
5. **Open views** instead opens each ticked view with only its info text, its request waiting in its **Assistant** section: a way to make the steps one view at a time, or with a chat assistant.

A planned view can start from another view, taking its steps first: one of the dataset's views, such as one with columns joined from a file, or an earlier view of the plan, with the steps it was made with. Making views asks the model once for each view, so on a model on this computer without a graphics card it can take several minutes a view.

In a project, planned views can use its links too. Their steps are applied without showing them to you first, so where a link does not say what to do with a row that matches several, the assistant leaves that to you: the view shows a message instead of its table if there are such rows. Undo its steps, and link again under **Link dataset** with your choice. For views of the first dataset of a link, you can avoid that by choosing in the project's link before planning.

The plan's prompt describes the dataset's info text, its sources and time range, the columns of the Full and Simplified Views, and its open and saved table views with their steps and info, and the links it can use in a project, never its readings.
