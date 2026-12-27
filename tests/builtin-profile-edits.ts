import {strict as assert} from "node:assert";
import {existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync} from "node:fs";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {createInterface} from "node:readline";
import {networkInterfaces} from "node:os";
import {encryptVault, decryptVault} from "../../src/vault/crypto";
import catalog from "../catalog.json";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()), ["lo"]);
const services = catalog.services;
assert.equal(services.length, 33);
const phrase = "disposable profile lifecycle fixture";
const from = "Team #1", to = "Équipe 2%";
const refs = (name:string) => services.map(id => id + "/" + name);
const grant = (id:string) => ({marker:"PRIVATE_FIXTURE_" + id});
const initial = await encryptVault(JSON.stringify({
  version:1,
  config:{
    profiles:Object.fromEntries(services.map(id => [id, [{name:from, extra:id}, "keep"]])),
    apiKeys:[{id:"limited", allowedProfiles:refs(from)}, {id:"owner", allowedProfiles:"*"}]
  },
  credentials:Object.fromEntries(services.map(id => [id, {[from]:grant(id), keep:{}}]))
}), phrase);

async function exercise(binary:string[]) {
  const home = mkdtempSync("/tmp/builtin-edits-");
  const path = home + "/vault.enc";
  const env = {...process.env, HOME:home, AGENTIO_HOME:home, AGENTIO_PASSPHRASE:phrase,
    NODE_ENV:"test", AGENTIO_KEEPALIVE_HOURS:"0", AGENTIO_NO_AUTO_UPDATE:"1", AGENTIO_TOKEN:""};
  const results = [];
  function run(...args:string[]) {
    const r = Bun.spawnSync([...binary, ...args], {env, stdin:"ignore", timeout:15000});
    assert.equal(r.exitCode, 0, args.join(" ") + " " + r.stderr);
    const out = r.stdout.toString(), err = r.stderr.toString();
    assert(!(out + err).includes("PRIVATE_FIXTURE"));
    results.push({args, out, err});
  }
  async function check(name?:string) {
    const data = JSON.parse(await decryptVault(readFileSync(path,"utf8"), phrase));
    for (const id of services) {
      const expected = name ? [{name, extra:id, readOnly:true, description:"Renewals"}, "keep"] : ["keep"];
      assert.deepEqual(data.config.profiles[id], expected, id);
      assert.deepEqual(data.credentials[id], name ? {[name]:grant(id), keep:{}} : {keep:{}}, id);
    }
    assert.deepEqual(data.config.apiKeys[0].allowedProfiles, name ? refs(name) : []);
    assert.equal(data.config.apiKeys[1].allowedProfiles, "*");
  }
  try {
    writeFileSync(home + "/vault.path", path);
    writeFileSync(path, initial, {mode:0o600});
    for (const id of services) {
      run(id, "profile", "update", "--profile", from, "--description", "  Renewals  ", "--read-only");
    }
    await check(from);
    // The local session owner delegates edits to its daemon. An unpaired
    // WhatsApp profile needs no phone or worker connection for these edits.
    const daemon = spawn(binary[0], [...binary.slice(1), "daemon", "start", "--host", "127.0.0.1",
      "--port", "0", "--json"], {env});
    const lines = createInterface({input:daemon.stdout!}), exit = once(daemon,"exit");
    daemon.stderr!.resume();
    const timer = setTimeout(() => daemon.kill("SIGKILL"), 120000);
    try {
      const [line] = await once(lines,"line", {signal:AbortSignal.timeout(15000)});
      assert.equal(JSON.parse(line).event,"listening");
      for (const id of services) run(id, "profile", "rename", "--profile", from, "--to", to);
      await check(to);
      run("profile", "list");
      for (const id of services) run(id, "profile", "remove", "--profile", to);
      await check();
      run("profile", "list");
    } finally {
      daemon.kill();
      await exit;
      clearTimeout(timer);
    }
    return results;
  } finally {
    rmSync(home, {recursive:true, force:true});
  }
}

const expected = await exercise(["bun", "../src/index.ts"]);
const actual = await exercise(["./target/release/agentio"]);
assert.deepEqual(actual, expected);
console.log("Matched profile updates, renames, removals and stored access across all 33 profile services");
