# Asking an assistant for steps

A chat assistant, such as a language model, can set up a view for you: you describe what you want, and it replies with the steps that do it. The app checks the steps against your data and shows them before anything changes. Kept steps are ordinary steps in the view's history, so you can see, change or undo them like any other.

The app does not connect to an assistant itself yet. You copy a prompt into one, and paste its reply back.

## Asking

1. Open the view, and the **Assistant** section of the left sidebar.
2. Type your request under **Request**, such as *hourly mean PM2.5 by site, as a line plot*.
3. Press **Copy prompt**, paste the prompt into the assistant and send it.
4. Paste the assistant's whole reply under **Reply**, and press **Check steps**. Text and code fences around the steps are fine.

## Checking and applying

The app lists the reply's steps, with the assistant's explanation:

- **✔** a step fits after the steps before it.
- **✖** a step does not fit, with the reason below the list. The steps after it are not checked.

When every step fits, **Apply** adds them after the view's current step, and shows the plot if they set one up. **Undo them** goes back to before them, while they are still the last steps. Steps you had undone stay after them, to redo.

When a step does not fit, or the reply cannot be read, **Copy problems** copies the reasons as a message asking the assistant to correct its steps. Paste it into the assistant, then paste its new reply.

## What the prompt holds

The prompt describes the view, not your readings:

- The number of sources, their schemas, the number of readings and their time range.
- The table's columns, with their types and units, and the values of metadata columns such as site. Above 60 columns, only those your request or the view's steps mention are described, and the rest are listed by name.
- The view's current steps.
- Instructions, the format of the steps with a description of each, a short guide to how steps work, examples and the help on calculated columns.

No readings are included. Column names and metadata values can still say something about a study, so think about where you send them.
