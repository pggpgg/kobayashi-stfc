# Run a Workspace simulation from a script

Use `catalog` to find IDs. Use `evaluate` for the same request and response as
`POST /api/simulate`. Both commands work without a server or a browser. The older
`simulate` command takes numerical combat parameters and uses a different model input.

The examples use a release build from the [source instructions](../README.md#build-from-source).
Run them at the repository root. On Windows, the executable has the suffix `.exe`.

## Find the target and crew

```sh
./target/release/kobayashi catalog ships "Enterprise-D"
./target/release/kobayashi catalog hostiles "Jem'Hadar" --level 55 --limit 5
./target/release/kobayashi catalog hostiles --system "Had'met" --resource "Antimatter" --level 55
./target/release/kobayashi catalog officers "Ent-E Picard"
```

Read `items[].id` as a string. The search checks names and IDs without regard to case.
Exact matches come first. The same name and level can refer to different hostiles.
Confirm the ID before you compare crews. The catalog does not check which officers
your profile owns.

Omit the query to list all matches. Each page has `total`, `offset` and `items`.
The default limit is 20. Use `--limit` from 1 to 100 and advance `--offset` by the
number of items you receive. Only hostiles support `--level`, `--system` and `--resource`.
The last two filters match part of any spawn system name and the primary resource name.
When metadata exists, use `system_names`, `warp` and `has_loot` to tell variants apart.

## Replay one request

```sh
./target/release/kobayashi evaluate --input docs/examples/crew.json
```

The [example](examples/crew.json) runs 100 fights with seed 42 and the demo profile.
For your own scenario, select **Download request JSON** after a Workspace simulation.
Pass that file to `--input`. The path is relative to the directory where you start
the command. Omit `--input` to read standard input.

- `--profile` selects the local attacker profile by ID. The default is always `demo`,
  even if you selected a different profile in the browser.
- The download includes the actual seed and crew. It omits the attacker profile,
  credentials and HTTP headers. Inspect the file for private scenario details before you share it.
  Keep profiles, sync tokens, backups and raw captures private.
- For a repeatable result, keep the request, build, data catalogs and profile files
  the same. This includes the defender profile if the request uses one.
- Check `status`, `warnings` and `resolved_context` before you compare results.
  `stats.n` counts completed trials. Rates are fractions from 0 to 1.
  The Wilson interval in `stats.win_rate_95_ci` describes uncertainty from a finite
  sample. It does not measure errors in the combat model.

## Compare a batch with Python

Use `--jsonl` to load the registry once and process one compact JSON request per line.
KOBAYASHI skips blank lines and flushes each response in input order. This example
uses only the Python standard library.

```python
import json
from pathlib import Path
import subprocess
import sys

binary = "kobayashi.exe" if sys.platform == "win32" else "kobayashi"
example = json.loads(Path("docs/examples/crew.json").read_text(encoding="utf-8"))
requests = [dict(example, seed=seed) for seed in (42, 43)]
run = subprocess.run(
    [str(Path("target/release") / binary), "evaluate", "--jsonl"],
    input="".join(json.dumps(item) + "\n" for item in requests),
    capture_output=True, encoding="utf-8",
)
if run.returncode not in (0, 2) or len(run.stdout.splitlines()) != len(requests):
    sys.exit(run.stderr or "Incomplete batch")
for line in run.stdout.splitlines():
    result = json.loads(line)
    if result["status"] == "error":
        print(result["message"], file=sys.stderr)
        continue
    print(result["seed"], result["stats"]["win_rate"], result.get("warnings", []))
sys.exit(run.returncode)
```

| Exit code | Meaning |
| --- | --- |
| 0 | All requests succeeded. An empty catalog page is also a success. |
| 1 | Setup, input or output failed. Check stderr. A batch can end early. |
| 2 | A request failed. Read its `{"status":"error","message":"…"}` record. The batch continues. Invalid command syntax also exits with 2 and prints help on stderr. |

Use UTF-8 and a maximum of 2 MiB per request. An empty JSONL stream, invalid UTF-8,
or an oversized request stops the process with exit code 1. Keep stdout separate from stderr.

## Search for a crew

For a short example with the demo roster, run the optimizer with an explicit profile.

```sh
./target/release/kobayashi optimize --ship uss_enterprise_d --hostile 267224388 --sims 100 --max-candidates 12 --profile demo
```

This command prints a JSON array of recommendations. A small search can miss
stronger crews. Check promising crews with more trials. Use `evaluate` for
the full response with warnings and the resolved combat context.

## Use the HTTP API

For a long-lived service or a crew search, start `kobayashi serve`.
See [the API schema](openapi/kobayashi-openapi.yaml) for `SimulateRequest` and
the optimizer routes. The server also exposes the schema at `/api/openapi.json`.
Read the [deployment guide](DEPLOYMENT_SECURITY.md) before you change the bind address.
