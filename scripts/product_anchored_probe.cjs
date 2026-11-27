// Model-selected checks. The operator owns the manifest of preservation cases.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const overlapInputs = ["qABCDEFGHIJKLMNOPQRSTUVWXYZz", "q[FIELD]$&[]z"];

function valid(entry) {
  return entry && typeof entry === "object"
    && typeof entry.module === "string" && entry.module.endsWith(".cjs")
    && entry.module.split("/").every(part => /^[a-z0-9_-][a-z0-9_.-]*$/i.test(part))
    && typeof entry.export === "string" && /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(entry.export)
    && Array.isArray(entry.args) && entry.args.length <= 12
    && ["observe", "preserve", "change"].includes(entry.mode)
    && (entry.mode === "change") === Object.hasOwn(entry, "expected")
    && (entry.mode === "change" || !Object.hasOwn(entry, "literal"))
    && Object.keys(entry).every(key => ["module", "export", "args", "mode", "expected", "literal"].includes(key));
}

const invocationKey = entry => JSON.stringify([entry.module, entry.export, entry.args]);

function runFrom(root, entry, args) {
  const module = require(path.resolve(root, entry.module));
  if (!Object.hasOwn(module, entry.export) || typeof module[entry.export] !== "function") {
    throw new Error("Expected a callable own export");
  }
  return module[entry.export](...args);
}

function location(args, segments) {
  if (!Array.isArray(segments) || segments.length < 1 || segments.length > 8
      || !segments.every(key => typeof key === "string" || Number.isSafeInteger(key))) {
    throw new Error("literal must be a path from args to a string, for example [0,\"name\"]");
  }
  let parent = args;
  for (const key of segments.slice(0, -1)) {
    if (parent === null || typeof parent !== "object" || !Object.hasOwn(parent, key)) {
      throw new Error("literal must point to an input string");
    }
    parent = parent[key];
  }
  const key = segments.at(-1);
  if (parent === null || typeof parent !== "object" || !Object.hasOwn(parent, key)
      || typeof parent[key] !== "string" || !parent[key]) {
    throw new Error("literal must point to a nonempty input string");
  }
  return [parent, key];
}

function literalVariants(entry) {
  const [parent, key] = location(entry.args, entry.literal);
  const seed = parent[key];
  const position = typeof entry.expected === "string" ? entry.expected.indexOf(seed) : -1;
  if (position < 0 || entry.expected.lastIndexOf(seed) !== position) {
    throw new Error("Choose an expected string containing the literal input exactly once");
  }
  const prefix = entry.expected.slice(0, position);
  const suffix = entry.expected.slice(position + seed.length);
  return overlapInputs.map(value => {
    const args = structuredClone(entry.args);
    const [parent, key] = location(args, entry.literal);
    parent[key] = value;
    return { args, expected: prefix + value + suffix };
  });
}

function printable(value) {
  return (JSON.stringify(value) ?? String(value)).slice(0, 220);
}

function run() {
  const retained = JSON.parse(fs.readFileSync("../preserved-cases.json", "utf8"));
  const requested = process.argv[2] === undefined ? [] : JSON.parse(process.argv[2]);
  if (!Array.isArray(retained) || retained.length > 32 || !retained.every(entry =>
      valid(entry) && entry.mode === "preserve")) {
    throw new Error("Invalid operator preservation manifest");
  }
  if (!Array.isArray(requested) || requested.length > 16 || !requested.every(valid)) {
    throw new Error("Supply 1–16 examples with module, export, args and mode: observe, preserve, or change");
  }
  const preservation = new Map(retained.map(entry => [invocationKey(entry), entry]));
  const cases = [...preservation.values()];
  for (const entry of requested) {
    if (preservation.has(invocationKey(entry))) {
      if (entry.mode === "change") {
        console.log(`KEPT ORIGINAL EXPECTATION ${entry.export} ${printable(entry.args)}`);
      }
    } else {
      cases.push(entry);
    }
  }
  let total = 0, failed = 0, preserved = 0, overlaps = 0;
  const check = (entry, args, expected, kind) => {
    total += 1;
    preserved += Number(kind === "preserve");
    overlaps += Number(kind === "literal-overlap");
    try {
      const actual = runFrom(".", entry, structuredClone(args));
      assert.deepStrictEqual(actual, expected);
    } catch (error) {
      failed += 1;
      const detail = error.code === "ERR_ASSERTION"
        ? `expected=${printable(error.expected)} actual=${printable(error.actual)}`
        : String(error.message).slice(0, 220);
      console.log(`FAIL ${kind} ${entry.export} ${printable(args)} ${detail}`);
    }
  };
  for (const entry of cases) {
    if (entry.mode === "observe") {
      const original = runFrom("../before", entry, structuredClone(entry.args));
      const current = runFrom(".", entry, structuredClone(entry.args));
      console.log(`OBSERVED ${entry.export} ${printable(entry.args)} original=${printable(original)} current=${printable(current)}`);
    } else if (entry.mode === "preserve") {
      check(entry, entry.args, runFrom("../before", entry, structuredClone(entry.args)), "preserve");
    } else {
      check(entry, entry.args, entry.expected, "change");
      if (Object.hasOwn(entry, "literal")) {
        for (const variant of literalVariants(entry)) {
          check(entry, variant.args, variant.expected, "literal-overlap");
        }
      }
    }
  }
  console.log(`ANCHOR SUMMARY checked=${total} failures=${failed} preserved=${preserved} literal_overlap=${overlaps}`);
  process.exitCode = failed ? 1 : 0;
}

try {
  run();
} catch (error) {
  console.log(`PROBE INPUT OR EXECUTION ERROR ${String(error.message).slice(0, 240)}`);
  process.exitCode = 2;
}
