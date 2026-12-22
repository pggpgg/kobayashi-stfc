import { expect, type Page, test } from "@playwright/test";

async function expectPageFits(page: Page) {
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  await expect
    .poll(() =>
      page.evaluate(
        () => document.documentElement.scrollWidth - window.innerWidth,
      ),
    )
    .toBeLessThanOrEqual(0);
}

test("quick navigation works from the keyboard and remembers a collapsed rail", async ({
  page,
}) => {
  await page.goto("/");
  await page.getByRole("button", { name: "Collapse navigation" }).click();
  await page.reload();
  await expect(
    page.getByRole("button", { name: "Expand navigation" }),
  ).toBeVisible();
  await page.keyboard.press("Control+k");
  const dialog = page.getByRole("dialog", { name: "Quick navigation" });
  const input = dialog.getByLabel("Find a page");
  await expect(input).toBeFocused();
  await input.fill("fleet");
  await input.press("ArrowDown");
  await input.press("Enter");
  await expect(page).toHaveURL(/\/fleet-loadouts$/);
  await expect(dialog).toBeHidden();
  await page.keyboard.press("Meta+k");
  await expect(input).toBeFocused();
  await input.press("Escape");
  await expect(dialog).toBeHidden();
});

test("small screens can jump to strategy and navigate without horizontal page scrolling", async ({
  page,
}) => {
  await page.setViewportSize({ width: 320, height: 760 });
  await page.goto("/");
  await expect(
    page.getByRole("combobox", { name: "Ship", exact: true }),
  ).toBeEnabled();
  await expectPageFits(page);
  await page.getByRole("button", { name: "Strategy", exact: true }).click();
  const objective = page.getByLabel("Optimization objective");
  await expect(objective).toBeInViewport();
  await page
    .locator("summary")
    .filter({ hasText: "Trials and finalists" })
    .click();
  await expectPageFits(page);
  await page.getByRole("button", { name: "Back to setup" }).click();
  await expect(page.getByLabel("Ship", { exact: true })).toBeInViewport();
  for (const [label, heading] of [
    ["Fleet Allocator", "Multi-Ship Fleet Allocator"],
    ["Sensitivity", "Sensitivity analysis"],
    ["Roster & Profile", "Roster & Profile"],
  ]) {
    await page.getByRole("button", { name: "Open navigation" }).click();
    await page.getByRole("dialog").getByRole("link", { name: label }).click();
    await expect(
      page.getByRole("heading", { name: heading }).first(),
    ).toBeVisible();
    if (label === "Fleet Allocator")
      await page.getByRole("button", { name: /Add Dock/ }).click();
    if (label === "Roster & Profile")
      await expect(
        page.getByRole("button", { name: "Save profile" }),
      ).toBeVisible();
    await expectPageFits(page);
  }
});

test("a long search can be followed and cancelled on a narrow screen", async ({
  page,
}) => {
  // Poll an in-flight job so the layout does not depend on local optimizer speed.
  await page.setViewportSize({ width: 320, height: 760 });
  await page.addInitScript(() => {
    Object.defineProperty(window, "EventSource", { value: undefined });
  });
  await page.route("**/api/optimize/start", (route) =>
    route.fulfill({ json: { job_id: "test-progress" } }),
  );
  await page.route("**/api/optimize/status/test-progress", (route) =>
    route.fulfill({
      json: {
        status: "running",
        progress: 42,
        phase: "tiered_scout",
        crews_done: 4200,
        total_crews: 10000,
        eta_seconds: 307,
        throughput_crews_per_sec: 18.4,
        progress_preview: [{
          captain: "Jonathan Archer",
          bridge: ["Ent-E Picard", "Five of Eleven"],
          below_decks: [],
          trials_run: 100,
          win_rate: 0.875,
        }],
      },
    }),
  );
  await page.route("**/api/optimize/jobs/test-progress/cancel", (route) =>
    route.fulfill({ json: { status: "ok" } }),
  );
  await page.goto("/");
  await expect(page.getByRole("combobox", { name: "Ship", exact: true })).not.toHaveValue("");
  await expect(page.getByRole("combobox", { name: "Scenario", exact: true })).not.toHaveValue("");
  await page.getByRole("button", { name: "Run optimization" }).click();
  await page.getByRole("button", { name: "Progress", exact: true }).click();
  const search = page.getByRole("progressbar", { name: "Search progress" });
  await expect(search).toHaveAttribute("value", "42");
  await expect(search).toBeInViewport();
  await expect(page.getByText("About 5m 7s left")).toBeVisible();
  await expect(page.getByText("Ent-E Picard · Five of Eleven")).toBeVisible();
  await expectPageFits(page);
  const cancelled = page.waitForRequest("**/api/optimize/jobs/test-progress/cancel");
  await page.getByRole("button", { name: "Cancel search" }).click();
  await cancelled;
  await expect(search).toBeHidden();
  await expect(page.getByRole("button", { name: "Run optimization" })).toBeEnabled();
});

test("mobile ranking cards load a crew without toggling comparison", async ({
  page,
}) => {
  test.setTimeout(300_000);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/");
  await page.locator("summary").filter({ hasText: "Search scope" }).click();
  await page.getByLabel("Max crews (optional)").fill("12");
  await page.getByRole("button", { name: "Run optimization" }).click();
  await expect(
    page.getByRole("button", { name: "Cards", exact: true }),
  ).toHaveAttribute("aria-pressed", "true", { timeout: 240_000 });
  await expectPageFits(page);
  const first = page.getByRole("button", { name: /^Load crew 1 with / });
  await first.click();
  await expect(
    page.getByRole("combobox", { name: "Captain", exact: true }),
  ).not.toHaveValue("");
  await expect(
    page.getByRole("checkbox", { name: "Select row 1", exact: true }),
  ).not.toBeChecked();
  await expectPageFits(page);
});
