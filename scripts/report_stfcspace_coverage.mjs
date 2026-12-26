#!/usr/bin/env node
import fs from "node:fs/promises";
import path from "node:path";
import { parseArgs } from "node:util";
import { coverageGates, formatCoverage, scrapeCoverage } from "./lib/stfcspace_coverage.mjs";
import { atomicWriteFile, atomicWriteJson } from "./lib/stfcspace_http.mjs";

const { values: args } = parseArgs({
  options: {
    "catalog-fetch": { type: "string" },
    "compare-ref": { type: "string" },
    "json-out": { type: "string" },
    "markdown-out": { type: "string" },
    strict: { type: "boolean" },
  },
});
const catalog = args["catalog-fetch"]
  ? JSON.parse(await fs.readFile(args["catalog-fetch"], "utf8"))
  : null;
const report = await scrapeCoverage(path.resolve(import.meta.dirname, ".."), catalog, args["compare-ref"]);
const markdown = formatCoverage(report);
if (args["json-out"]) await atomicWriteJson(path.resolve(args["json-out"]), report, 2);
if (args["markdown-out"]) await atomicWriteFile(path.resolve(args["markdown-out"]), markdown);
else process.stdout.write(markdown);
if (args.strict && coverageGates(report).length) process.exitCode = 1;
