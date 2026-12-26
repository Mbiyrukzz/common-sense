# Common Sense for VS Code

For `.cns` files of the [Common Sense](https://github.com/Mbiyrukzz/common-sense) language:

- colours, also for SQL in `sql"..."` and for code in Markdown,
- mistakes while you type, in the whole project,
- formatting whenever you save,
- "Run test" above each test.

## What it needs

All but the colours comes from `cns`, which you can [download](https://github.com/Mbiyrukzz/common-sense/releases). The extension looks for it where
the terminal does. If it is somewhere else, write that into the setting `commonSense.path`.

## Settings

| Setting | |
|---|---|
| `commonSense.path` | where `cns` is, such as `~/bin/cns` |

To save files without formatting them:

```json
"[cns]": { "editor.formatOnSave": false }
```

After an update of `cns`, use the command *Common Sense: Start cns again*, or start VS Code again.
