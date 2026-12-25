import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";

assert(existsSync("/.dockerenv"));
const rust = ["./target/release/agentio"];
const phrase = "temporary dashboard passphrase";

async function exercise(cmd: string[]) {
  const home = mkdtempSync("/tmp/passkey-store-");
  const env = {...process.env, HOME:home, AGENTIO_HOME:home, AGENTIO_PASSPHRASE:phrase,
    AGENTIO_NO_AUTO_UPDATE:"1", NODE_ENV:"test", AGENTIO_KEEPALIVE_HOURS:"0"};
  const init = Bun.spawnSync([...rust,"vault","init","--no-migrate"], {env,timeout:10000});
  assert.equal(init.exitCode,0,init.stderr.toString());
  const file = home + "/passkeys.json";
  const key = {id:"one",name:"Laptop",publicKey:"PRIVATE-key",transports:["internal"],counter:0,
    createdAt:"2026-01-01",lastUsedAt:null,prfSalt:"PRIVATE-salt",wrapped:"PRIVATE-wrap"};
  const store = {version:1, vaultPath:readFileSync(home+"/vault.path","utf8").trim(),
    userHandle:"PRIVATE-handle", passkeys:[key], notify:null};
  writeFileSync(file,"broken");
  const child = spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],
    {env:{...env,AGENTIO_PASSPHRASE:""}});
  const timer = setTimeout(()=>child.kill("SIGKILL"),60000);
  const exit = once(child,"exit"), lines = createInterface({input:child.stdout!});
  let logs = "";
  child.stderr!.on("data",chunk=>logs+=chunk);
  const events = [];
  try {
    const {url,locked} = JSON.parse((await once(lines,"line"))[0]);
    assert(locked);
    let cookie = "";
    async function request(route:string, method="GET", body?:unknown) {
      const res = await fetch(url+"/ui/api/"+route,{method,headers:{cookie,"content-type":"application/json"},
        body:JSON.stringify(body),signal:AbortSignal.timeout(6000)});
      cookie = res.headers.get("set-cookie")?.split(";")[0] ?? cookie;
      const raw = await res.text();
      assert(!raw.includes("PRIVATE"));
      const value = raw ? JSON.parse(raw.replaceAll(home,"HOME")) : null;
      events.push({route,method,status:res.status,value});
      return value;
    }
    assert.equal((await request("session")).passkeys,false);
    if (cmd === rust) {
      const probe = await fetch(url+"/ui/api/passkeys/unlock/options", {
        method:"POST",headers:{host:"localhost","content-type":"application/json"},body:"{}"
      });
      assert.equal(probe.status,500);
      assert.deepEqual(await probe.json(),{code:"CONFIG_ERROR",error:"passkeys.json is unreadable"});
    }
    await request("unlock","POST",{passphrase:phrase});
    assert((await request("session")).authenticated);
    const invalid = [
      "broken", "null", "[]",
      ...[{version:2},{userHandle:null},{vaultPath:42},{passkeys:{}},{notify:undefined},
          {notify:{url:"PRIVATE",profile:"phone"}},{notify:[]}]
        .map(fields=>JSON.stringify({...store,...fields})),
      ...[{transports:[123]},{transports:[null]},{transports:"internal"},{lastUsedAt:undefined},
          {lastUsedAt:42},{counter:null},{counter:-1},{counter:1.5},{name:null},{wrapped:undefined}]
        .map(fields=>JSON.stringify({...store,passkeys:[{...key,...fields}]})),
    ];
    for (const raw of invalid) {
      writeFileSync(file,raw);
      await request("session");
      await request("passkeys");
      await request("passkeys/notify","PUT",{profile:123});
      await request("passkeys/notify","PUT",{profile:"missing"});
      await request("passkeys/notify","PUT",{profile:null});
      await request("passkeys/one","DELETE");
      events.push({unchanged:readFileSync(file,"utf8")===raw});
    }
    for (const raw of [
      JSON.stringify({...store,vaultPath:"other"}),
      JSON.stringify(store).replace('"counter":0','"counter":2.0'),
      JSON.stringify(store).replace('"counter":0','"counter":4294967296'),
      JSON.stringify({...store,passkeys:[{...key,transports:[],lastUsedAt:"2026-01-01"}]}),
    ]) {
      writeFileSync(file,raw);
      await request("session");
      await request("passkeys");
      assert.equal(readFileSync(file,"utf8"),raw);
    }
    await request("passkeys/one","DELETE");
    await request("session");
    assert.equal(statSync(file).mode&0o777,0o600);
    const saved = readFileSync(file,"utf8");
    events.push({newline:saved.endsWith("\n"),removed:JSON.parse(saved).passkeys.length===0});
    if (cmd === rust) {
      const probes = logs.split("\n").filter(line=>line.includes(" passkeys stage=probe "));
      assert.equal(probes.length,invalid.length+2);
      for (const line of probes) assert.match(line,/ passkeys stage=probe reason=passkeys\.json is unreadable$/);
    }
    assert(!logs.includes("PRIVATE"));
    return events;
  } finally {
    child.kill(); await exit; clearTimeout(timer); rmSync(home,{recursive:true,force:true});
  }
}
const expected = await exercise(["bun","../src/index.ts"]);
const actual = await exercise(rust);
assert.equal(expected.length,actual.length);
const differences = [];
for (const [i,event] of expected.entries()) {
  if ("unchanged" in event) assert(event.unchanged);
  try { assert.deepEqual(actual[i],event); }
  catch { differences.push({i,expected:event,actual:actual[i]}); }
}
assert.equal(differences.length,0,JSON.stringify(differences.slice(0,3)));
console.log("Matched",actual.length,"passkey store and dashboard recovery checks");
