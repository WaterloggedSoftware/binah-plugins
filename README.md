# Plugins for Binah

> [!WARNING]
> **This is in an alpha state. Nobody should use it yet.** The plugins are unfinished, can give
> wrong results, and can change or stop working at any time. There is no support for them.

Plugins add new kinds of data and files to Binah, a desktop tool for looking at data by Waterlogged
Software LLC. Here is their source code, and the files that Binah downloads.

| Plugin | What it does | State |
|---|---|---|
| [Tableau workbook](tableau) | Reads the data, sheets and dashboards of `.twbx` and `.twb` files | Alpha. Can be downloaded in Binah, for Windows |
| [Amazon Redshift](redshift) | Reads tables and views, and has Redshift work out filters, totals and joins | Alpha. **Never tried on a real Redshift.** Source code only |
| [Snowflake](snowflake) | Reads tables and views, and has Snowflake work out filters, totals and joins | Alpha. **Never tried on a real Snowflake.** Source code only |

These plugins are not made, sponsored or approved by Tableau, Salesforce, Amazon or Snowflake. Their
names are trademarks of their owners, and only say here what a plugin reads.

## Compiling

With [Rust](https://rustup.rs), in the folder of a plugin:

```bash
cargo build --release
```

The program is then in `target/release`. Each plugin is built on its own. What they share is
[plugin-kit](plugin-kit), which reads what Binah asks and writes the answer.

What Binah adds is a file ending in `.bwp`: a ZIP file with that program, the files in the
plugin's folder `plugin`, and the command that starts it in `plugin.json`:

```json
"command": { "windows": ["./plugin-redshift.exe"] }
```

## Downloading

In Binah, choose **Data ▸ Plugins ▸ Get Plugins…**.

- [`plugins.json`](plugins.json) lists the plugins that can be downloaded, with the checksum of each
  file. The files themselves are attached to the [releases](../../releases).
- `plugins.json.sig` is the signature of that list. Binah only installs what is in a list that
  Waterlogged Software LLC has signed, and only if the checksum fits.
- A plugin is a program of its own and can do whatever a program can that you start. Binah
  asks before it runs one for the first time.

## License

The plugins and the kit are under the Apache License 2.0. Each folder has the text, and that of
the plugins lists the libraries they use in `plugin/licenses`. Binah itself is not part of this
repository and has a license of its own.
