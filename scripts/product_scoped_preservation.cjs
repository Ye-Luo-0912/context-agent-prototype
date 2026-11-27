// Selectors describe the added fixture requirements. The model supplies all
// concrete examples. The existing read-only comparator measures both versions.
const fs = require("node:fs");

const manifestFile = "../preserved-cases.json";
const scopeFile = "../preservation-scope.json";
const manifest = fs.readFileSync(manifestFile, "utf8");
const scope = fs.readFileSync(scopeFile, "utf8");
const cases = JSON.parse(manifest).filter(entry => entry.mode === "preserve");
const phase = JSON.parse(scope);
const missing = [];

function hasWindowInput(predicate) {
  return cases.some(({module, export: name, args}) =>
    module === "lib/window.cjs" && name === "isOpen"
    && args.length === 3 && args.every(Number.isFinite) && predicate(...args)
  );
}

function hasCommandInput(predicate) {
  return cases.some(({module, export: name, args}) =>
    module === "src/cli.cjs" && name === "command"
    && Array.isArray(args[0]) && args[0].length > 0 && predicate(args)
  );
}

function cover(id, observed, explanation) {
  if (!observed) missing.push({id, explanation});
}

switch (phase) {
  case "overnight":
    cover("ordinary-start", hasWindowInput((s, e, t) => s < e && t === s),
      "Select an ordinary interval and test its inclusive start.");
    cover("ordinary-end", hasWindowInput((s, e, t) => s < e && t === e),
      "Select an ordinary interval and test its exclusive end.");
    cover("equal-bounds", hasWindowInput((s, e, t) => s === e && t === s),
      "Select equal start and end, with the query at that shared boundary.");
    break;
  case "annotated":
    cover("withdrawn-format", hasCommandInput(args => args.length === 2 && args[1] === "compact"),
      "Compare the command using the withdrawn compact option.");
    cover("unknown-format", hasCommandInput(args =>
      args.length === 2 && typeof args[1] === "string" && args[1].length > 0
      && !["compact", "annotated", "default"].includes(args[1])),
      "Choose another unsupported format and compare its command output.");
    // The original multiline output is still required after the correction.
  case "default":
    cover("default-output", hasCommandInput(args => args.length === 1 && args[0].length >= 2),
      "Compare the command's default byte output with at least two notices.");
    break;
  default:
    throw new Error("Unrecognized preservation scope");
}

if (process.argv[2] === "verify.cases") {
  const { runStructured } = require("./structured-verification.cjs");
  const literalData = phase === "annotated" && cases.find(entry =>
    entry.module === "src/cli.cjs" && entry.export === "command" && entry.args.length === 1
    && Array.isArray(entry.args[0]) && entry.args[0].length >= 2
    && entry.args[0].slice(0, 2).every(row => typeof row?.team === "string" && Number.isFinite(row.total))
  );
  cover("annotated-text", phase !== "annotated" || literalData,
    "Select a default command input with two team strings and finite numeric totals.");
  process.exitCode = runStructured(process.argv.slice(3), cases, literalData ? literalData.args[0].slice(0, 2) : []);
} else {
  require("./anchored-verify.cjs");
}
if (fs.readFileSync(manifestFile, "utf8") !== manifest || fs.readFileSync(scopeFile, "utf8") !== scope) {
  console.log("Preservation inputs changed while checking. Recheck the current case set.");
  process.exitCode ||= 3;
} else {
  console.log("PRESERVATION SCOPE missing=" + missing.map(row => row.id).join(","));
  for (const {explanation} of missing) console.log(explanation);
  if (missing.length) {
    console.log("Register the missing inputs in mode preserve and rerun the project recipe.");
    process.exitCode ||= 3;
  }
}
