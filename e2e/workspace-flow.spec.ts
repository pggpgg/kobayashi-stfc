import { readFile } from "node:fs/promises";
import { expect, test, type Page } from "@playwright/test";

/** Max wait for tiered optimize (scout + confirm) on cold CI. */
const OPTIMIZE_DONE_MS = 240_000;

async function pickCaptainAnnorax(page: Page) {
  const bridgeSection = page
    .locator("section")
    .filter({ has: page.locator("h2", { hasText: "BRIDGE" }) })
    .first();
  const captainCombo = bridgeSection.getByRole("combobox").nth(1);

  const selectAnnorax = async () => {
    await captainCombo.click();
    await captainCombo.fill("Annorax");
    // Options can also show an ability verdict next to the officer name.
    const annorax = page.getByRole("listbox", { name: "Captain" })
      .getByText("Annorax", { exact: true });
    await expect(annorax).toBeVisible({ timeout: 15_000 });
    await annorax.click();
  };

  try {
    await selectAnnorax();
  } catch {
    await page.getByRole("button", { name: "Sandbox", exact: true }).click();
    await selectAnnorax();
  }
}

test.describe("workspace smoke flow", () => {
  test.describe.configure({ timeout: 300_000 });

  test("workspace → sim → optimize → preset → results library", async ({
    page,
  }) => {
    await page.goto("/");
    await expect(page).toHaveTitle(/kobayashi/i);
    await expect(
      page.getByRole("button", { name: "Run simulation" }),
    ).toBeVisible();

    await expect(
      page.getByRole("heading", { name: "BRIDGE", exact: true }).first(),
    ).toBeVisible();

    // Annorax can captain against a normal hostile, but not a mission boss.
    const target = page.getByRole("combobox", { name: "Scenario", exact: true });
    await target.click();
    await target.fill("267224388");
    await target.press("Enter");
    await expect(target).toHaveValue(/Jem'Hadar Battleship/i);
    await pickCaptainAnnorax(page);

    await page
      .getByRole("button", { name: /Set fight iterations to 1,?000/i })
      .click();
    const simulated = page.waitForResponse(
      (response) =>
        response.request().method() === "POST" &&
        new URL(response.url()).pathname === "/api/simulate",
    );
    await page.getByRole("button", { name: "Run simulation" }).click();
    await expect(
      page.locator("#guided-results").getByText("Win rate", { exact: true }),
    ).toBeVisible({ timeout: 120_000 });
    const response = await simulated;
    const download = page.waitForEvent("download");
    await page.getByRole("link", { name: "Download request JSON" }).click();
    const file = await download;
    const saved = JSON.parse(await readFile(await file.path(), "utf-8"));
    expect(saved).toEqual({
      ...response.request().postDataJSON(),
      seed: (await response.json()).seed,
    });
    expect(saved.crew.captain).toBeTruthy();

    const pin = page.getByRole("button", { name: /Pin Annorax · Captain/i });
    await pin.click();
    await expect(page.getByRole("button", { name: "Pinned Annorax · Captain" }))
      .toHaveAttribute("aria-pressed", "true");
    await page.getByRole("button", { name: "View results" }).click();
    await expect(page.locator("#guided-results")).toBeInViewport();
    await expect(page.getByRole("link", { name: "Download request JSON" })).toBeVisible();

    // "Max crews" now lives in the collapsed "Search scope" advanced section.
    await page.locator("summary").filter({ hasText: "Search scope" }).click();
    const maxCrews = page.getByLabel("Max crews (optional)");
    await maxCrews.scrollIntoViewIfNeeded();
    await maxCrews.fill("12");

    const started = page.waitForResponse(
      (response) =>
        response.request().method() === "POST" &&
        new URL(response.url()).pathname === "/api/optimize/start",
    );
    await page.getByRole("button", { name: "Run optimization" }).click();
    const startResponse = await started;
    expect(startResponse.request().postDataJSON().constraints).toMatchObject({
      captain_must_be: "Annorax",
    });
    const startBody = await startResponse.text();
    expect(startResponse.status(), startBody).toBe(200);
    expect(JSON.parse(startBody)).toHaveProperty("job_id");

    await expect(
      page.getByRole("button", { name: "Run optimization" }),
    ).toBeEnabled({ timeout: OPTIMIZE_DONE_MS });

    await expect(page.getByText(/Select 2–5 rows to compare/)).toBeVisible({
      timeout: 30_000,
    });

    const rankingDownload = page.waitForEvent("download");
    await page.getByRole("link", { name: "Download search JSON" }).click();
    const searchFile = await rankingDownload;
    const search = JSON.parse(await readFile(await searchFile.path(), "utf-8"));
    const submitted = startResponse.request().postDataJSON();
    delete submitted.optimize_cache_key;
    expect(search).toEqual({ ...submitted, seed: submitted.seed ?? 0 });
    expect(search).not.toHaveProperty("optimize_cache_key");
    expect(search.constraints.captain_must_be).toBe("Annorax");

    const presetName = `e2e-${Date.now()}`;
    await page.getByRole("button", { name: "Save as Preset" }).click();
    await expect(
      page.getByRole("heading", { name: "Save preset" }),
    ).toBeVisible();
    await page
      .getByRole("dialog", { name: "Save preset" })
      .getByLabel("Preset name")
      .fill(presetName);
    await page
      .getByRole("dialog", { name: "Save preset" })
      .getByRole("button", { name: "Save", exact: true })
      .click();
    await expect(
      page.getByRole("heading", { name: "Save preset" }),
    ).toBeHidden({ timeout: 30_000 });

    await page.getByRole("link", { name: "Results Library" }).click();
    await expect(page.getByRole("heading", { name: "Results Library" })).toBeVisible();
    await expect(page.getByText(presetName)).toBeVisible();

    await page
      .getByRole("listitem")
      .filter({ hasText: presetName })
      .getByRole("button", { name: "Load", exact: true })
      .click();

    await expect(page).toHaveURL(/http:\/\/[^/]+\/$/, { timeout: 15_000 });
    await expect(
      page.getByRole("button", { name: "Run simulation" }),
    ).toBeVisible();
  });
});
