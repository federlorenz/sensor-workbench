# SWBench, the app

This folder is the app's own package: its entry point, name and installers (`Cargo.toml`), and everything for ODK Central (`src/`). The datasets, tables, plots and windows it is built on are the library at the repository's root. See the [main README](../README.md) for what the app does, and [ODK forms and entities](../help/odk.md) for its ODK guide.

`src/app.rs` adds the ODK parts to the windows, through the hooks in the library's `desktop::extension`: ways to make a dataset, a menu, the Server and Form tabs, and dialogs. The other modules in `src/` do the work without a window and are tested in `tests/`.

The tests use the made-up form and export in `tests/fixtures`, and a stand-in for a Central server that runs inside the tests. `make_fixtures.py` makes them again; it needs [pyxform](https://github.com/XLSForm/pyxform).
