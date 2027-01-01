# The plugin for Amazon Redshift

Reads tables and views of a cluster or a serverless workgroup: those of its own, those of
Spectrum, and views that are not bound to their tables. Filters, totals and joins are worked out
there, so only results are sent.

To compile it, run `cargo build --release` here. It needs version 0.4.18 of Binah.

## Connecting

With a database user and password, always encrypted. The server is the endpoint in the AWS
console without the port and database at its end. It has to let this computer in: the cluster or
workgroup is publicly accessible or reached through a VPN or tunnel, and its security group
allows the port, usually 5439. A user that may only read is best.

Signing in with an AWS account instead (IAM, or a company's single sign-on) is not there yet.

## What is shown

| In Redshift | Here |
|---|---|
| `CHAR` | Text, without the spaces it is filled up with. |
| `SUPER` | Text, as JSON. |
| `TIME`, `INTERVAL` and the like | Text. |
| `TIMESTAMPTZ` | A date and time, in the time zone that the user's session has there. |
| `GEOMETRY`, `GEOGRAPHY`, `VARBYTE`, `HLLSKETCH` and nested columns of Spectrum | Left out. |
| `NaN`, infinities, and dates outside the years 1 to 9999 | Blank. |

## Good to know

- Each question starts the plugin, which logs in anew. A chart can send several questions.
- A table that is read whole, as for a median or a formula about rows without a filter, is sent
  whole. On a large one that takes long.
- A question with no answer within two minutes is given up. Redshift may still finish it.

## Testing

`cargo test` here tests what needs no server. With one, `tests/tables.sql` makes tables with
awkward values in a schema called `plugin_test`, and `agree`, a tool that comes with Binah's own
code, asks for everything the plugin offers and compares it with what the application works out from the same rows:

```bash
agree <plugin> <settings.json> plugin_test.odd plugin_test.people t
```

A PostgreSQL with TLS will do in place of a Redshift, once `tests/as-redshift.sql` has been run
there. **It has not been tried on a
Redshift yet**, which it has to be before it can be downloaded in Binah. What is still to be seen there:

- logging in, also to a serverless workgroup and with a password kept as SHA-256,
- `svv_columns`, and the names of types in it for the tables of Spectrum,
- `COLLATE(…, 'case_sensitive')`, also in a database that takes no notice of capitals,
- texts with spaces at their end, backslashes in a filter, `JSON_SERIALIZE`,
- the message on a mix of columns that do and do not take notice of capitals.
