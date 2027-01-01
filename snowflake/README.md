# The plugin for Snowflake

Reads the tables and views of one database. Filters, totals and joins are worked out there, so only
results are sent.

To compile it, run `cargo build --release` here. It needs version 0.4.18 of Binah.
Nothing else has to be installed: it uses Snowflake's SQL API, over HTTPS.

## Connecting

The account looks like `myorg-myaccount`. The address of the Snowflake page does too. A login is
only ever sent to `snowflakecomputing.com` and `snowflakecomputing.cn`, encrypted.

Snowflake does not let programs in with only a password. There are two other ways:

- **An access token.** In Snowflake, in the settings of the user, under programmatic access tokens.
  It lasts 15 days unless more is chosen. The user usually needs a network policy first, or
  Snowflake refuses the token.
- **A private key.** Its public half is set for the user with `ALTER USER … SET RSA_PUBLIC_KEY`.
  It does not expire. The file can have a password.

A role that may only read is best. It needs the warehouse too: the warehouse does the work, and
costs credits while it runs, also for listing the tables.

Names mean what they do in Snowflake: `sales` is `SALES`, and `"sales"` is `sales`.

## What is shown

| In Snowflake | Here |
|---|---|
| `NUMBER` without places | A whole number. One with more than 18 digits cannot be shown, and says so. |
| `NUMBER` with places, `FLOAT`, `DECFLOAT` | A number, with about 15 digits. |
| `VARIANT`, `OBJECT`, `ARRAY` | Text, as JSON. |
| `TIME` | Text. |
| `TIMESTAMP_TZ`, `TIMESTAMP_LTZ` | A date and time, in the time zone that the user has there. |
| `BINARY`, `GEOGRAPHY`, `GEOMETRY`, `VECTOR`, `MAP`, `FILE` | Left out. |
| `NaN`, infinities, and dates outside the years 1 to 9999 | Blank. |

## Good to know

- Each question starts the plugin anew, and is one or more requests. A chart can send several.
- A table that is read whole, as for a median or a formula about rows without a filter, is sent
  whole. On a large one that takes long.
- A question with no answer within two minutes is given up, and Snowflake is told to stop.

## Testing

`cargo test` here tests what needs no server. The keys in `tests` were made for that and are used
nowhere.

`examples/stand_in.rs` stands in for Snowflake: it speaks as the SQL API is described, and has a
PostgreSQL work out the answers, once `tests/as-snowflake.sql` and `tests/tables.sql` have been run
there. Then `agree`, a tool that comes with Binah's own code, asks for everything the plugin
offers, and compares it with what the application works out from the same rows:

```bash
agree <plugin> <settings.json> plugin_test.odd plugin_test.people t
```

**It has not been tried on a Snowflake yet**, which it has to be before it can be
downloaded in Binah. These
are known from the documentation only, or not even from there:

- Logging in, with a token and with a key.
- Whether a `FLOAT` is sent with all of its digits.
- `COLLATE 'utf8'` on a column that has rules of its own for comparing text, and in `CONTAINS`.
- The time zone of a `TIMESTAMP_TZ` once it is a `TIMESTAMP_NTZ`.
- How long a question takes, with a warehouse that has to wake up first.
