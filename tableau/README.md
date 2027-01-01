# The plugin for Tableau workbooks

Reads the data, sheets and dashboards of `.twbx` and `.twb` files. The files are never changed.

To compile it, run `cargo build --release` here.

## Hyper

The data in a workbook is read by `hyperd`, a program of the Tableau Hyper API. At 227 MB it is too
large for this repository, so it has to be added by hand. Its license and notices are in
`plugin/hyper`.

1. Download version 0.0.27579 of [tableauhyperapi](https://pypi.org/project/tableauhyperapi/) for
   Windows. The file ends in `.whl`, and is a ZIP file.
2. Copy `tableauhyperapi/bin/hyper/hyperd.exe` from it to `plugin/hyper/hyperd.exe`.

The plugin looks for it in a folder `hyper` beside its own program, and then where the environment
variable `HYPERD_PATH` says. It is not needed for compiling, nor for `cargo test`.
