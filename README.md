# Plugins for Binah

Plugins add new kinds of data and files to [Binah](https://github.com/WaterloggedSoftware), a
desktop tool for looking at data by Waterlogged Software LLC.

In Binah, choose **Data ▸ Plugins ▸ Get Plugins…** to download one.

| Plugin | What it does | License | For |
|---|---|---|---|
| Tableau workbook | Reads the data, sheets and dashboards of `.twbx` and `.twb` files | Apache 2.0 | Windows |

This is not made, sponsored or approved by Tableau or Salesforce. Tableau is a trademark of its
owner, named here only to say which files the plugin reads.

## How it works

- [`plugins.json`](plugins.json) lists the plugins, with the checksum of each file. The files
  themselves are attached to the [releases](../../releases).
- `plugins.json.sig` is the signature of that list. Binah only installs what is in a list that
  Waterlogged Software LLC has signed, and only if the checksum fits.
- A plugin is a program of its own and can do whatever a program can that you start. Binah
  asks before it runs one for the first time.

Each plugin comes with its own license.
