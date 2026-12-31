# Plugins for Binah

Plugins add new kinds of data and files to [Binah](https://github.com/WaterloggedSoftware), a
desktop tool for looking at data by Waterlogged Software LLC.

**There is nothing here to install yet.** Choosing plugins from this list inside Binah is being
worked on.

## How it will work

- [`plugins.json`](plugins.json) lists the plugins, with the checksum of each file. The files
  themselves are attached to the [releases](../../releases).
- `plugins.json.sig` is the signature of that list. Binah will only install what is in a list that
  Waterlogged Software LLC has signed, and only if the checksum fits.
- A plugin is a program of its own and can do whatever a program can that you start. Binah
  asks before it runs one for the first time.

Each plugin comes with its own license.
