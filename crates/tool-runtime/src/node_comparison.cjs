// The host stages both source trees into the same offline sandbox. Resolve
// each module and its relative file reads against the corresponding tree.
const {isDeepStrictEqual} = require("node:util");
const {createHash} = require("node:crypto");
const {fileURLToPath, pathToFileURL} = require("node:url");
const {MessageChannel, Worker} = require("node:worker_threads");
const fs = require("node:fs");

function canonical(value) {
  if (Object.is(value, -0)) return "-0";
  if (Array.isArray(value)) return "["+value.map(canonical).join(",")+"]";
  if (value !== null && typeof value === "object") {
    return "{"+Object.keys(value).sort().map(k=>JSON.stringify(k)+":"+canonical(value[k])).join(",")+"}";
  }
  return JSON.stringify(value);
}

async function measure({module, export: name, args}) {
  const fs = require("node:fs");
  const path = require("node:path");
  const {pathToFileURL} = require("node:url");
  const stringify = JSON.stringify.bind(JSON);
  const parse = JSON.parse.bind(JSON);
  const is = Object.is.bind(Object);
  const rawJSON = JSON.rawJSON?.bind(JSON);
  const asText = String;
  const byteLength = Buffer.byteLength.bind(Buffer);
  const own = Object.hasOwn.bind(Object);
  const invoke = Reflect.apply.bind(Reflect);
  try {
    const root = process.cwd();
    const entry = path.resolve(root, module);
    // Windows runs on read-only copies made through confined handles. The
    // AppContainer may open the staged files without resolving DOS paths.
    const resolved = process.platform === "win32" ? entry : fs.realpathSync.native(entry);
    const relative = path.relative(root, resolved);
    if (relative === ".." || relative.startsWith(".." + path.sep) || path.isAbsolute(relative)) {
      throw new Error("module resolves outside the selected tree");
    }
    const exports = await import(pathToFileURL(resolved).href);
    const owner = own(exports, name) ? exports : exports.default;
    if (owner == null || !own(owner, name) || typeof owner[name] !== "function") {
      throw new Error("export is not an own callable property");
    }
    const value = await invoke(owner[name], owner, args);
    if (value === undefined) return {kind: "undefined"};
    const json = stringify(value, (_key, item) => {
      if (typeof item === "function" || typeof item === "undefined" || typeof item === "symbol"
          || (typeof item === "number" && !Number.isFinite(item))) {
        throw new Error("result must be JSON data or a top-level undefined");
      }
      if (is(item, -0)) {
        if (!rawJSON) throw new Error("measuring negative zero requires Node JSON.rawJSON support");
        return rawJSON("-0");
      }
      return item;
    });
    if (byteLength(json) > 4096) throw new Error("result exceeds 4096 JSON bytes");
    return {kind: "value", value: parse(json)};
  } catch (error) {
    return {kind: "error", message: asText(error?.message ?? error).slice(0, 240)};
  }
}

// Measure each input with a fresh module graph and globals. Only the trusted
// driver creates workers; project code starts with its own read-only flags.
const workerProgram = `
  const {parentPort} = require("node:worker_threads");
  parentPort.once("message", async ({input, reply}) => {
    // The driver terminates the worker after receiving the result. Keep the
    // worker alive until then: its exit event and the private message use
    // different channels and an idle worker could exit first.
    reply.ref();
    const send = reply.postMessage.bind(reply);
    send(await (${measure.toString()})(input));
  });
`;

async function runCase(rootPath, input) {
  // Use the same Windows path spelling as the file-URL module loader in
  // worker permissions, including when the host passed a verbatim path.
  const root = process.platform === "win32" ? fileURLToPath(pathToFileURL(rootPath)) : fs.realpathSync.native(rootPath);
  process.chdir(root);
  const worker = new Worker(workerProgram, {
    eval: true,
    execArgv: ["--permission", `--allow-fs-read=${root}`, "--preserve-symlinks", "--preserve-symlinks-main"],
    stdout: true,
    stderr: true,
  });
  worker.stdout.resume();
  worker.stderr.resume();
  const {port1, port2} = new MessageChannel();
  try {
    return await new Promise((resolve, reject) => {
      // The result channel is local to the measurement callback; the tested
      // module can only access the ordinary worker parent port.
      port1.once("message", resolve);
      worker.once("error", reject);
      worker.once("exit", code => reject(new Error(`comparison worker exited before reporting a value (${code})`)));
      worker.postMessage({input, reply: port2}, [port2]);
    });
  } catch (error) {
    return {kind: "error", message: String(error?.message ?? error).slice(0, 240)};
  } finally {
    port1.close();
    port2.close();
    await worker.terminate();
  }
}

function checkCases(rows) {
  const valid = row => row && typeof row.module === "string"
    && /\.(cjs|mjs|js)$/.test(row.module)
    && row.module.split("/").every(part => /^[a-z0-9_-][a-z0-9_.-]*$/i.test(part))
    && typeof row.export === "string" && /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(row.export)
    && Array.isArray(row.args) && row.args.length <= 12
    && ["preserve", "observe", "change"].includes(row.mode)
    && (row.mode !== "change" || Object.hasOwn(row, "expected"));
  if (!Array.isArray(rows) || rows.length < 1 || rows.length > 12 || !rows.every(valid)) {
    throw new Error("submit 1–12 cases with a project-relative module, own export, positional args and mode; change needs expected");
  }
  if (rows.some(row => Object.hasOwn(row, "literal"))) {
    throw new Error("node.compare expects concrete inputs; put each literal variant in a separate case");
  }
}

function resultText(result) {
  if (result.kind === "error") return "error: " + result.message;
  return result.kind === "undefined" ? "undefined" : canonical(result.value);
}

async function compare() {
  const receipt = process.env.AGENT_COMPARE_RECEIPT;
  delete process.env.AGENT_COMPARE_RECEIPT;
  const emit = console.log.bind(console);
  const cases = JSON.parse(process.env.AGENT_VERIFICATION_CASES ?? "[]");
  checkCases(cases);
  const liveRoot = process.cwd();
  const baseline = process.env.AGENT_VERIFICATION_BASELINE;
  delete process.env.AGENT_VERIFICATION_CASES;
  delete process.env.AGENT_VERIFICATION_BASELINE;
  let failures = 0;
  let assertions = 0;
  const outcomes = [];
  const after = [];
  const detail = [];
  const originals = [];
  for (const row of cases) {
    const input = {module: row.module, export: row.export, args: row.args};
    const prior = baseline ? await runCase(baseline, input) : {kind: "error", message: "baseline unavailable"};
    originals.push(prior);
    const expected = row.mode === "change" ? {kind: "value", value: row.expected} : prior;
    const actual = await runCase(liveRoot, input);
    after.push(actual);
    const matched = expected.kind !== "error" && actual.kind !== "error"
      && isDeepStrictEqual(expected, actual);
    const outcome = row.mode === "observe" ? "OBSERVED" : matched ? "PASS" : "FAIL";
    if (row.mode !== "observe") assertions++;
    if (row.mode !== "observe" && !matched) failures++;
    outcomes.push(row.mode === "observe" ? "O" : expected.kind === "error" ? "I" : matched ? "P" : "F");
    detail.push(`${outcome} ${row.mode} ${row.module}/${row.export} args=${canonical(row.args).slice(0, 220)} original_or_expected=${resultText(expected).slice(0, 280)} current=${resultText(actual).slice(0, 280)}${row.mode === "change" && baseline ? " original_observed=" + resultText(prior).slice(0, 280) : ""}`);
  }
  if (receipt) {
    emit("CASE RECEIPT " + receipt + " " + outcomes.join(""));
    const digests = results => results.map(r => r.kind === "value"
      ? createHash("sha256").update(canonical(r.value)).digest("hex") : "-").join(" ");
    emit("CASE VALUES " + receipt + " " + digests(after));
    emit("CASE ORIGINALS " + receipt + " " + digests(originals));
  }
  for (const line of detail) emit(line);
  emit(`NODE COMPARISON checked=${cases.length} assertions=${assertions} failed=${failures}`);
  process.exitCode = assertions === 0 ? 2 : failures ? 1 : 0;
}

process.exitCode = 2;
compare().catch(error => {
  console.error(String(error.message).slice(0, 500));
});
