# KOBAYASHI

**Which crew gives your ship the best chance against a specific target?**
KOBAYASHI runs Monte Carlo simulations of [Star Trek Fleet Command](https://www.startrekfleetcommand.com/)
combat on your computer. Test one crew or let the optimizer search your roster.
Compare win rates, hull damage and loot per unit of hull lost.

[![CI](https://github.com/pggpgg/kobayashi-stfc/actions/workflows/ci.yml/badge.svg)](https://github.com/pggpgg/kobayashi-stfc/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

[Download a release](https://github.com/pggpgg/kobayashi-stfc/releases) ·
[Try the demo](#try-the-demo) · [Use the CLI](#use-the-cli) ·
[Build from source](#build-from-source) · [Documentation](docs/README.md)

![Workspace with Ent-E Picard as the required captain for a search and a simulation against a level 55 Jem'Hadar Battleship](docs/web-ui-screenshot.png)

## Start the app

The [release archive](https://github.com/pggpgg/kobayashi-stfc/releases) includes the app,
web interface, game data and demo profile. You can try it without a game account or a mod.
This guide describes the source branch. Older releases can have different controls and commands.

1. Download the archive for Windows x86-64, Linux x86-64 or macOS on Apple silicon.
2. Extract the entire archive.
3. Open a terminal in the folder that contains the executable.
4. Run the command for your system.

   | System | Command |
   | --- | --- |
   | Windows PowerShell | `.\kobayashi.exe serve` |
   | Linux or macOS | `./kobayashi serve` |

5. Open [http://localhost:3000](http://localhost:3000).
6. Keep the terminal open while you use the app.

Press **Ctrl+C** in the terminal to stop the server. By default, the server listens on
`127.0.0.1:3000`. Read the [deployment guide](docs/DEPLOYMENT_SECURITY.md) before you change the bind address.

## Try the demo

Start with the **demo** profile in **Workspace**. In **Roster** mode, KOBAYASHI uses
the tier and level of each ship in the profile.

1. Select **U.S.S. Enterprise-D**.
2. Enter `267224388` in the target field.
3. Select the level 55 **Jem'Hadar Battleship**.
4. Select **Ent-E Picard** as captain.
5. Put **Ent-E Data** and **Five Of Eleven** on the bridge.
6. Assign **Harry Kim** below decks.
7. Select **Run simulation**.
8. Select **View results**.

You can also enter `55 Jem Hadar` or `antimatter units 55` in the target field.
Check the system, warp and ID to tell similar targets apart.

Check the fight count and the 95% confidence interval. A crew can win every simulated
fight and still lose in the game. Read the warnings about conditional abilities and
missing bonuses before you compare crews.

### Find a better crew

Select **Pin** under the captain to keep that officer in the search. Leave the other
roles open to test different combinations. The **Search constraints** list shows your requirements.
Multiple captains in the list give the optimizer a choice. If no crews match, check
that your pinned officers can use their abilities against this target.

1. Select an **Optimization objective** in **Strategy**.
2. Select **Run optimization**.
3. Select **View results**.
4. Select **Cards** or **Table**.
5. Select two to five results to compare the crews.
6. Select the **Load crew** icon next to a captain to put that crew in the Workspace.
7. Select the bookmark (**Save as Preset**) to save the ship, target and crew.
8. Open **Results Library** to find the preset by name, ship or target.

Select **Make captain** to exchange a bridge officer with the captain.
This action keeps the search constraints. Check the pins before the next search.

| Your goal | Objective |
| --- | --- |
| Give wins more weight than hull | **Balanced** uses 80% win rate and 20% average hull left. |
| Win as often as possible | **Win rate** |
| Finish the fight in one round | **Round-one kills** |
| Keep more hull after combat | **Hull remaining** |
| Do more damage to a difficult target | **Enemy hull removed** |
| Get more loot for each unit of hull lost | **Loot per hull** |

For step-by-step help, select **Guided**. Choose a ship and a target.
Select **Continue to crew**. Select **Find a crew for me** to skip manual crew selection.

### Find a page

Press **Ctrl+K** (**Command+K** on macOS) to open **Quick jump**.
On a phone, use the menu at the top left. Enter a page name or a term like `presets`.
Use the arrow keys to select a page. Press **Enter** to open it.

## Use your roster

Open **Roster & Profile** to manage local profiles. See the [sync guide](docs/SYNC.md)
for the STFC Community Mod. **Sandbox** mode lets you explore the catalog and change
ship parameters. The server still checks the request.

Keep your profiles, sync tokens, backups and raw captures private. See the
[profile guide](profiles/README.md) before you share a test case.

## Use the CLI

Scripts and AI agents can find IDs, test a crew and rank crews without a server.
In the release folder, run `./kobayashi evaluate --input examples/crew.json`.
On Windows, run `.\kobayashi.exe evaluate --input examples/crew.json`.

For a [source build](#build-from-source), use the [simulation](docs/examples/crew.json)
and [search](docs/examples/search.json) examples.

```sh
./target/release/kobayashi catalog officers "Ent-E Picard"
./target/release/kobayashi catalog hostiles "Jem'Hadar" --level 55
./target/release/kobayashi evaluate --input docs/examples/crew.json
./target/release/kobayashi search --input docs/examples/search.json
```

Select **Download request JSON** after a Workspace simulation or **Download search JSON**
after a crew search. Each file includes the seed. The search file excludes the local
cache key. Use the same build, catalogs and local profile.
Both `evaluate` and `search` use `demo` by default. Use `--profile <id>` for a different profile.

See the [automation guide](docs/AUTOMATION.md) for batches, Python code and exit codes.
Use the [HTTP examples](docs/AUTOMATION.md#use-the-http-api) to find IDs or request only the top crews.
See the [OpenAPI schema](docs/openapi/kobayashi-openapi.yaml) for all routes.

## Build from source

Install Git, Rust with Cargo and Node.js with npm. CI uses Rust 1.93.1 and Node.js 24.
Run these commands in a terminal.

```sh
git clone https://github.com/pggpgg/kobayashi-stfc.git
cd kobayashi-stfc
npm ci --prefix frontend
npm run build --prefix frontend
cargo build --release --locked --bin kobayashi
./target/release/kobayashi serve
```

On Windows, use `.\target\release\kobayashi.exe serve` for the last command.
Open [http://localhost:3000](http://localhost:3000). The Rust server serves the app from
`frontend/dist`. Rebuild the frontend after you change its source.

## How to interpret results

The [combat model](docs/DESIGN.md) applies officer effects, weapon fire, shields and damage
in a sequence of rounds. Random effects can change the outcome of a fight.
More trials reduce uncertainty in the estimated win rate. They cannot correct missing
abilities or inaccurate profile data. The optimizer ranks the crews it tests.
A limited search can miss a stronger crew.

| Task | Reference |
| --- | --- |
| Inspect the events in one fight | [Combat trace](docs/COMBAT_TRACE.md) |
| Check the model against recorded fights | [Calibration scoreboard](docs/CALIBRATION_SCOREBOARD.md) |
| Add evidence for a mismatch | [Add a fight](docs/CALIBRATION_ADD_FIGHT.md) |
| Update an officer ability | [LCARS guide](docs/LCARS_CONTRIBUTING.md) |
| Run tests or submit a change | [Contributor guide](CONTRIBUTING.md) and [agent instructions](AGENTS.md) |
| Review project priorities | [Roadmap](docs/ROADMAP.md) and [scope](docs/NOT_ROADMAP.md) |

## Credits and license

[tu_optimize](https://github.com/zachanassian/tu_optimize), a deck optimizer for Tyrant Unleashed,
inspired this project. The STFC community helped determine the combat formulas.
The name comes from the [Kobayashi Maru](https://memory-alpha.fandom.com/wiki/Kobayashi_Maru_scenario).

[MIT license](LICENSE).
