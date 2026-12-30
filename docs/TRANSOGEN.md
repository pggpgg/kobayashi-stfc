# Serene Squall and Transogen

## Run the loop

1. Open **Loops**. Choose **Transogen · Transports & Runners** for ordinary nodes or **Epic Transogen · Serene Squall** for Epic nodes.
2. Select a hostile family and a ship. Use **Farming loot** to measure a sequence of kills. The Epic loop requires the Squall. A catalog ship lets you test a hull missing from your roster. It starts at tier 1 and level 1.
3. Run a climb or open **Optimize** on one level. Both paths model the miner as the defender. Squall runs start with **Squall Automated Defenses** active. In the workspace, clear the ability under **Support buffs** to test the same attack without it.
4. Return to the loop and expand **Plan an exchange**. Select the exact input and enter your inventory and the current single-exchange cost. Change the preview tier to compare payouts without changing your combat ship.

| Target | Levels in the catalog | Refinery input |
| --- | --- | --- |
| Suliban Transport | 32, 36, 40, 42, 46, 52, 56, 62, 68 | G3–G6 Transogen Canisters |
| Suliban Runner | 46, 50, 56, 60, 62, 66, 68, 70 | G4–G6 Transogen Containment |
| Suliban Stealth Cruiser | 30, 32, 36, 40, 42, 46, 48, 50, 52, 54, 56, 58, 60, 62, 64, 66, 68, 70 | Transogen Manipulators |

Each family has its own ladder. Some Uncommon systems include Runners. System rarity alone cannot identify the attacker. The normalizer checks faction `3292196998`, family IDs `80101–80103`, ship type 2 and the outpost flag. The loop also checks class, name, spawn systems and loot. All 35 records use battleship combat stats, including those named Stealth Cruiser. The hostile ability resolver reads the level-specific Apex Barrier and Isolytic Damage values.

## Ship and combat model

Hull `697653604` is an Epic G3 survey ship with 18 tiers and 90 levels. The cached ship and both Scopely launch articles agree on G3. The help page says G4. We use the cached grade and retain the Shipyard 30 requirement. The Squall can mine Epic Transogen at tier 1 and has Tempest immunity. [Scopely ship overview](https://startrekfleetcommand.com/news/serene-squall-passport-to-epic-transogen/) · [Scopely help](https://scopely.helpshift.com/hc/en/19-star-trek-fleet-command/faq/8416-serene-squall/)

| Source | Condition | Applied effect |
| --- | --- | --- |
| Transogen Haul, ability 2686586954 | Raw Epic mining | Shows the ship-level bonus to base speed. It has no combat or loot effect. |
| Black Flag, ability 2520552521 | Squall kills a Stealth Cruiser | Adds the ship-level bonus only to Manipulators, resource 2810892605, before the cargo cap. |
| Automated Defenses, ability 3488429048 | Squall defending a mining node from a Suliban chaser | +150,000% base weapon damage, +4,000 flat Apex Barrier, +4,000% Isolytic Defense, +5,000% base SHP repair uncapped at round start |
| Same ability, player branch | Selected Squall defending a mining node from a player ship | +250,000% base weapon damage and +400,000 flat Apex Barrier |
| Research 2659367229, buff 2600848580 | Squall defending against a chaser away from the station | +7,000 to +95,000 flat Apex Barrier |
| Research 875080799, buff 888837465 | Same defense condition, independent of the ability | +200% to +475% Isolytic Damage |
| Research 2299152101, buff 1565158 | Automated Defenses active during a qualifying mining defense | +20 to +88 percentage points of critical chance |

For API runs, set `game_context` to `mining_node`, `attacker_is_defending` to `true` and include `squall_automated_defenses` in `support_buffs`. The selected ship occupies the API attacker slot even when it defends. The player branch applies to that slot only. The PvP alliance buff menu does not expose the ship ability.

The ship file stores fractions of base. The percentage format in `translations-ship_buffs.json` entries 81001 and 81002 sets the display units. For example, a Black Flag value of 50 gives +5,000%, or 51 times the base drop before other bonuses and capacity limits. The model uses the existing additive loot pool. The specific game description and help page restrict this passive to Stealth Cruisers despite broader wording in the launch article.

The activation text in `translations-hud.json` entry 81001 distinguishes the two defense cases. The model uses the research descriptions in `translations-research.json` and the native condition lists in `data/research/client_buff_coverage_2026-10-20.json`. The defense and away-from-station gates are interpretations of conditions 14 and 137. The model reads ranks 1–18 from the project, with an unexpired imported buff as fallback. It never adds both representations of one upgrade.

## Refinery calculations

- A new Squall takes 200 blueprints. The tracker assumes two per claim day through Refined Uncommon Transogen. It excludes purchases and missed claims. [Blueprint source](https://scopely.helpshift.com/hc/en/19-star-trek-fleet-command/faq/8416-serene-squall/)
- The number of exchanges is the whole part of inventory divided by price. Each grade keeps a separate currency. Enter the current price because offers can change with Operations level and ship tier. [Transogen mining](https://startrekfleetcommand.com/news/commanders-prepare-for-transogen-mining/) · [Update 81.1](https://startrekfleetcommand.com/news/update-81-1-flashpoint-strange-new-worlds-pt-2-patch/)
- Raw Epic and hostile loot use separate tier schedules. At T5 one mined exchange yields 25 Refined Epic and one hostile exchange yields 19. The Strongbox is a separate offer. The preview shows its refined resources, dust and parts for published grades. Rare starts at T5 and SNW Black Ops Chapel shards start at T10. [Scopely reward tables, 5 August 2025](https://startrekfleetcommand.com/news/serene-squall-buffs-research-refinery/)
- For loot, divide the shortfall by the best positive saved mean per sortie and round up. The estimate checks the current fingerprint, ship, tier, level, ladder, currency, engagement and, for the Squall, active defenses. It shows the actual kill target. This is a planning estimate, not a guaranteed number of trips.
- For mined resources, enter the effective hourly rate from the game. The planner rounds uninterrupted time up to whole minutes. This rate already includes the ship, crew, research and node effects.

## Limits and verification

Live captures verify the +5,000% shield repair triggers uncapped at round start (`+50` times base max SHP) and resets between fights. A run assumes the ability remains active for the requested fights. It does not simulate cooldowns, chaser arrival times, environmental ticks, travel, depletion, mined cargo already aboard or a shared mining and battle clock. The planner omits variable pricing, claim limits, speed-ups and random Strongbox drops. Published rewards are a reference and can differ from live offers.

The simulator reads the three combat projects directly. The profile research summary can still list them as unmapped. The planner does not calculate the Squall's Warp Range, Jump Drive access, Common, Uncommon or Rare Transogen mining bonuses, or the prerequisites for each research rank. The effective rate you enter accounts for any mining bonuses already active in the game.

The implementation uses the checked-in ship and research details under `data/upstream/data-stfc-space/`. The hostile snapshot is `stfcspace-hostiles-2026-12-28+native-vger-gorn-l62-2026-11-10`. See `data/pipeline_manifest.json` for catalog hashes. The optimizer hashes the combat and loot curves separately. Engine version 65 invalidates results from the previous behavior.

Run the Rust tests from an isolated checkout with the demo profile as described in `AGENTS.md`. The filter `cargo test --locked --lib optimizer::transogen::tests` checks the families, ability curves, role and research gates, seeded fights and capped loot. Frontend tests cover the ladder, preview, replay and offer math. The Transogen test in `e2e/track-b-and-loops.spec.ts` exercises the optimizer and the saved estimate together. These checks establish simulator behavior. Live battle logs would be needed to measure combat accuracy.
