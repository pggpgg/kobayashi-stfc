# Run simulations and crew searches from a script

Use `catalog` to find IDs. Use `evaluate` for a `POST /api/simulate` request
and `search` for a `POST /api/optimize` request. All three commands work
without a server or a browser. The older `simulate` command uses numerical
combat parameters.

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

Run the [search example](examples/search.json) with the demo roster.

```sh
./target/release/kobayashi search --input docs/examples/search.json
```

The example returns the first three crews in the ranking. Read
`total_recommendations` for the full count. Change `result_limit` to see more
crews. A small search can miss stronger crews. Check promising crews with
more trials. See [the request fields](#run-a-search) for details.

For your own request, select **Download search JSON** after a Workspace search.
The download includes the seed, warm-start crews and constraints from that run.
It omits the profile ID and the local cache key. Results can differ if the
original search used saved history or learned officer scores. Check the crew
details before you share the file. The link is unavailable after a page reload
because the browser keeps only the job reference and tracking details.

A search with the default objective saves which officers did well in
`profiles/<id>/officer_learning.json`. Later `tiered` and `exhaustive` searches
of the same fight seat these officers below decks more often, also if the
request omits `strategy`. Thus the same request can return other crews. To
repeat a result, start each run with the same copy of this file, or without it.
Other strategies and objectives do not use the scores.

Use the same `--profile`, standard input and `--jsonl` options as `evaluate`.
Each response includes the optimizer's scenario and warnings when available.
For an invalid field, check `errors[].field` and `errors[].messages`.
A parse error has only `status` and `message`.

The flag-based `optimize` command still returns a JSON array of recommendations.

## Use the HTTP API

Start `kobayashi serve`. The examples use the default address and the bundled demo profile.
Read the [deployment guide](DEPLOYMENT_SECURITY.md) before you change the bind address.
The server publishes [the schema](openapi/kobayashi-openapi.yaml) at `/api/openapi.json`.

### Find IDs with a small response

```sh
curl -fsS 'http://127.0.0.1:3000/api/catalog/ships?q=Enterprise-D&limit=3'
curl -fsS 'http://127.0.0.1:3000/api/catalog/officers?q=Ent-E%20Picard'
curl -fsS 'http://127.0.0.1:3000/api/catalog/hostiles?level=55&system=Had%27met&resource=Antimatter&limit=5'
```

Use the same filters and page rules as [the CLI](#find-the-target-and-crew).
The HTTP query uses `q` for the name or ID. Send UTF-8 URL-encoded values.
Read `items[].id` as a string. This search does not read the player profile.
An empty page returns HTTP 200. Invalid filters return HTTP 400 and a JSON message.

### Run a search

```sh
curl -fsS 'http://127.0.0.1:3000/api/optimize' \
  -H 'Content-Type: application/json' -H 'X-Profile-Id: demo' \
  -d '{"ship":"uss_enterprise_d","ship_tier":5,"ship_level":7,"hostile":"267224388","sims":100,"seed":42,"max_candidates":32,"result_limit":3}'
```

- `max_candidates` controls the search. `result_limit` controls the response.
  Use a positive integer to get only the first rows after ranking and any novelty adjustment.
  Omit `result_limit` to get all rows.
- With a limit, `total_recommendations` gives the number of ranked crews before the limit.
  The search still compares the full set for Pareto tags. Row-specific warnings refer to the returned rows.
- Check `warnings`, `scenario.resolved_context`, and each crew's `trials_run` and
  `uncertainty_reason`. An analytical estimate can have zero trials.

### Track a long search

1. Send the same JSON to `POST /api/optimize/start`. Save `job_id`. The request can wait for CPU capacity.
2. Poll `GET /api/optimize/status/{job_id}` or read the SSE events from `GET /api/optimize/jobs/{job_id}/stream`.
3. While `status` is `running`, treat `progress_preview` as preliminary. Check `phase` before you interpret the counters.
4. On `done`, read `result`. It has the same shape as the synchronous response. On `error`, read `error`.

To stop a job, send `POST /api/optimize/jobs/{job_id}/cancel` with a JSON body of `{}`.
Cancellation takes effect at a checkpoint. A lost connection does not cancel a job.
A server restart or eviction can make the ID unavailable. Handle HTTP 404 explicitly.
For HTTP 503 with `code: cpu_busy`, wait for the `Retry-After` interval before you retry.
