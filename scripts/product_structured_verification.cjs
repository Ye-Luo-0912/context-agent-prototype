const { spawnSync } = require("node:child_process");

const key = entry => JSON.stringify([entry.module, entry.export, entry.args]);

function annotationCases(records) {
  if (records.length === 0) return [];
  const annotate = ({team, total}) => `[${team}] units=${total}`;
  const variant = [{...records[0], team: records[0].team + "N"}, records[1]];
  return [records, variant].flatMap(rows => [
    {module: "src/message.cjs", export: "render", args: [rows[0], "annotated"],
      mode: "change", expected: annotate(rows[0])},
    {module: "src/cli.cjs", export: "command", args: [rows, "annotated"],
      mode: "change", expected: rows.map(annotate).join("\n")},
  ]);
}

function runStructured(suiteArgs, retained, records) {
  const requested = JSON.parse(process.env.AGENT_VERIFICATION_CASES ?? "[]");
  delete process.env.AGENT_VERIFICATION_CASES;
  const selected = new Set(retained.map(key));
  const transient = [];
  let refused = false;
  for (const row of requested) {
    const entry = {...row, module: row.module.replace(/^\.\//, "")};
    delete entry.label;
    if (entry.mode === "preserve") {
      if (!selected.has(key(entry))) {
        refused = true;
        console.log("UNREGISTERED PRESERVATION " + entry.export + " " + JSON.stringify(entry.args).slice(0, 160));
      }
    } else {
      transient.push(entry);
    }
  }
  if (refused) {
    console.log("Choose a valid input of unchanged behavior. Use change or observe for newly requested behavior.");
  }
  const derived = annotationCases(records);
  const payload = JSON.stringify([...transient, ...derived]);
  // Leave headroom for Windows argv quoting and the executable path.
  if (Buffer.byteLength(payload, "utf8") > 14000) {
    console.log("Comparison inputs are too large. Choose shorter records or fewer transient cases.");
    return 2;
  }
  const execute = args => {
    const result = spawnSync(process.execPath, args, {stdio: "inherit", timeout: 15000, windowsHide: true});
    if (result.error) console.error(result.error.message);
    return result.status ?? 2;
  };
  const suite = execute(suiteArgs);
  const replay = retained.length || transient.length || derived.length ? execute([
    "--permission", "--allow-fs-read=.", "--allow-fs-read=../before",
    "--allow-fs-read=../anchored-probe.cjs", "--allow-fs-read=../preserved-cases.json",
    "../anchored-probe.cjs", payload,
  ]) : 0;
  console.log(`STRUCTURED CASES supplied=${requested.length} annotation_assertions=${derived.length}`);
  return suite || replay || (refused ? 2 : 0);
}

module.exports = { runStructured };
