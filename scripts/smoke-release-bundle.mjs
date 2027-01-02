#!/usr/bin/env node

import { execFile, spawn } from "node:child_process";
import { promisify } from "node:util";
import net from "node:net";
import { cp, mkdir, mkdtemp, readFile, rm, stat } from "node:fs/promises";
import os from "node:os";
import path from "node:path";

function parseBundleDir(argv) {
  if (argv.length !== 2 || argv[0] !== "--bundle-dir") {
    throw new Error("usage: smoke-release-bundle.mjs --bundle-dir <dir>");
  }
  return path.resolve(argv[1]);
}

async function reservePort() {
  const server = net.createServer();
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const address = server.address();
  const port = typeof address === "object" && address ? address.port : null;
  await new Promise((resolve, reject) => server.close((error) => (error ? reject(error) : resolve())));
  if (!port) throw new Error("failed to reserve smoke-test port");
  return port;
}

async function waitForJson(url, child, timeoutMs = 60_000) {
  const deadline = Date.now() + timeoutMs;
  let lastError;
  while (Date.now() < deadline) {
    if (child.exitCode != null || child.signalCode != null) {
      throw new Error(
        `bundle server exited early (code=${child.exitCode ?? "none"}, signal=${child.signalCode ?? "none"})`,
      );
    }
    try {
      const response = await fetch(url);
      if (response.ok) return response.json();
      lastError = new Error(`${response.status} ${response.statusText}`);
    } catch (error) {
      lastError = error;
    }
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
  throw new Error(`timed out waiting for ${url}: ${lastError}`);
}

async function assertNonEmptyCollection(url, key, child) {
  const value = await waitForJson(url, child);
  if (!Array.isArray(value[key]) || value[key].length === 0) {
    throw new Error(`${url} did not return a non-empty ${key} array`);
  }
  return value[key];
}

async function main() {
  const stagedDir = parseBundleDir(process.argv.slice(2));
  const binaryName = process.platform === "win32" ? "kobayashi.exe" : "kobayashi";
  const stagedBinary = path.join(stagedDir, binaryName);
  const binaryInfo = await stat(stagedBinary).catch(() => null);
  if (!binaryInfo?.isFile()) throw new Error(`bundle binary missing: ${stagedBinary}`);

  // The server and the example search write files into the bundle's profiles, such as learned
  // officer scores. Test a copy, so that no release ships them.
  const tempDir = await mkdtemp(path.join(os.tmpdir(), "kobayashi-release-smoke-"));
  const bundleDir = path.join(tempDir, "bundle");
  await cp(stagedDir, bundleDir, { recursive: true });
  const binary = path.join(bundleDir, binaryName);
  const outsideCwd = path.join(tempDir, "outside");
  await mkdir(outsideCwd);
  const port = await reservePort();
  const baseUrl = `http://127.0.0.1:${port}`;
  let stderr = "";
  // Exercise discovery beside the binary even when the developer has a local checkout configured.
  const env = { ...process.env, KOBAYASHI_BIND: `127.0.0.1:${port}` };
  delete env.KOBAYASHI_HOME;
  const child = spawn(binary, ["serve"], {
    cwd: outsideCwd,
    env,
    windowsHide: true,
    // The server can emit enough startup diagnostics to fill macOS's smaller
    // child-process pipe buffer. We do not inspect stdout, so never pipe it.
    stdio: ["ignore", "ignore", "pipe"],
  });
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk) => {
    stderr += chunk;
  });

  try {
    const health = await waitForJson(`${baseUrl}/api/health`, child);
    if (health.status !== "ok") throw new Error(`unexpected health payload: ${JSON.stringify(health)}`);
    await assertNonEmptyCollection(`${baseUrl}/api/officers`, "officers", child);
    await assertNonEmptyCollection(`${baseUrl}/api/ships`, "ships", child);
    const hostiles = await assertNonEmptyCollection(`${baseUrl}/api/hostiles`, "hostiles", child);
    if (!hostiles.some((target) =>
      target.system_names?.some((name) => !/^System \d+$/.test(name)) &&
      target.has_loot && target.primary_resource_name
    )) {
      throw new Error("bundled hostile catalog lacks spawn systems or loot names");
    }

    async function runExample(command, file) {
      const examplePath = path.join(bundleDir, "examples", file);
      const request = JSON.parse(await readFile(examplePath, "utf8"));
      const { stdout } = await promisify(execFile)(binary, [command, "--input", examplePath], {
        env,
        cwd: outsideCwd,
        windowsHide: true,
        timeout: 60_000,
      });
      return [request, JSON.parse(stdout)];
    }
    const [request, result] = await runExample("evaluate", "crew.json");
    if (result.status !== "ok" || result.seed !== request.seed || result.stats?.n !== request.num_sims) {
      throw new Error("bundled simulation did not reproduce the requested seed and trial count");
    }
    const [search, ranking] = await runExample("search", "search.json");
    if (ranking.status !== "ok" || ranking.scenario?.seed !== search.seed ||
        ranking.recommendations?.length !== search.result_limit ||
        !(ranking.total_recommendations > search.result_limit)) {
      throw new Error("bundled search did not return the requested shortlist");
    }

    const coverage = await waitForJson(`${baseUrl}/api/mechanics/coverage`, child);
    if (coverage.status !== "ok" || coverage.lcars_officers_files <= 0) {
      throw new Error(`mechanics coverage did not load bundled assets: ${JSON.stringify(coverage)}`);
    }

    const page = await fetch(baseUrl);
    if (!page.ok || !(await page.text()).includes("Kobayashi")) {
      throw new Error("bundled SPA root did not load");
    }
    const indexHtml = await readFile(path.join(bundleDir, "frontend", "dist", "index.html"), "utf8");
    const asset = indexHtml.match(/["'](\/assets\/[^"']+)["']/)?.[1];
    if (!asset || !(await fetch(`${baseUrl}${asset}`)).ok) {
      throw new Error("bundled SPA asset did not load");
    }
  } catch (error) {
    throw new Error(`${error.message}\nserver stderr:\n${stderr}`);
  } finally {
    child.kill("SIGTERM");
    await Promise.race([
      new Promise((resolve) => child.once("exit", resolve)),
      new Promise((resolve) => setTimeout(resolve, 5_000)),
    ]);
    if (child.exitCode == null) child.kill("SIGKILL");
    // Windows can keep the binary locked for a moment after the server exits.
    await rm(tempDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
  process.stdout.write(`Self-contained bundle smoke test passed (${stagedDir})\n`);
}

await main();
