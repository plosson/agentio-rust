import {strict as assert} from "node:assert";
import {existsSync, mkdtempSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const url = "http://elastic:9200";
const index = "agentio-parity";
const headers = {
  Authorization: "Basic " + Buffer.from("elastic:" + process.env.ELASTIC_PASSWORD).toString("base64"),
  "Content-Type": "application/json",
};
async function admin(path: string, method = "GET", data?: object) {
  const res = await fetch(url + path, {method, headers, body: JSON.stringify(data), signal: AbortSignal.timeout(5000)});
  assert(res.ok, method + " " + path + " returned " + res.status);
  return res.json();
}
for (let attempt = 0; ; attempt++) {
  try {
    await admin("/");
    break;
  } catch (error) {
    if (attempt >= 90) throw error;
    await Bun.sleep(1000);
  }
}
const {encoded} = await admin("/_security/api_key", "POST", {
  name: "fixture", expiration: "1h",
  role_descriptors: {fixture: {cluster: ["monitor"], indices: [{names: [index], privileges: ["all"]}]}},
});
assert(typeof encoded === "string" && encoded.length > 0);
const rust = ["./target/release/agentio"];
async function exercise(client: string[]) {
  const home = mkdtempSync("/tmp/elastic-");
  const env = {HOME: home, PATH: process.env.PATH, NODE_ENV: "test", AGENTIO_HOME: home,
    AGENTIO_PASSPHRASE: "disposable elastic fixture", AGENTIO_NO_AUTO_UPDATE: "1"};
  assert.equal(Bun.spawnSync([...rust, "vault", "init", "--no-migrate"], {env}).exitCode, 0);
  const results = [];
  function run(args: string[], ok = true, profile = "writer") {
    const {exitCode,stdout,stderr} = Bun.spawnSync([...client, "elastic", ...args, "--profile", profile, ...(args[0] === "profile" ? [] : ["--json"])],
      {env, timeout: 15000});
    const out = stdout.toString(), err = stderr.toString();
    assert(!out.includes(encoded) && !err.includes(encoded), "API key leaked");
    assert.equal(exitCode === 0, ok, args[0] + " " + err + out);
    const value = out.startsWith("{") || out.startsWith("[") ? JSON.parse(out) : out;
    // A fresh index for each CLI has its own UUID, storage and timings.
    if (args[0] === "indices") {
      assert.equal(value[0]["docs.count"], "1");
      for (const field of ["uuid", "store.size", "pri.store.size", "dataset.size"]) delete value[0][field];
    }
    if (args[0] === "health") {
      assert.equal(value.number_of_nodes, 1);
      return results.push({command: "health", exitCode, err, value: value.cluster_name});
    }
    if (args[0] === "search" || args[0] === "esql") delete value.took;
    results.push({command: args[0], exitCode, err, value});
    return value;
  }
  const setup = ["profile", "add", "--es-url", url, "--es-api-key", encoded];
  run(setup);
  run([...setup, "--read-only"], true, "reader");
  run(["info"]);
  await admin("/" + index, "PUT", {settings: {number_of_replicas: 0}});
  run(["health"]);
  run(["es", "HEAD", "/" + index]);
  run(["index", index, "42", "--body", '{"name":"example","rank":7}']);
  await admin("/" + index + "/_refresh", "POST");
  run(["indices", index]);
  run(["mapping", index]);
  run(["delete", index, "42", "--force"], false, "reader");
  run(["get", index, "42"]);
  assert.equal(run(["search", index, "--query", "name:example"], true, "reader").hits.hits[0]._id, "42");
  assert.deepEqual(run(["esql", "FROM " + index + " | KEEP rank | LIMIT 1"]).values, [[7]]);
  assert.match(run(["index", "forbidden", "42", "--body", "{}"], false).message, /403/);
  run(["delete", index, "42", "--force"]);
  run(["get", index, "42"], false);
  await admin("/" + index, "DELETE");
  return results;
}
const expected = await exercise(["bun", "../src/index.ts"]);

assert.deepEqual(await exercise(rust), expected);
console.log(expected.length + " authenticated Elasticsearch comparisons passed");
