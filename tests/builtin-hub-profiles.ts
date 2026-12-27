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
const rust = ["./target/release/agentio"], bun = ["bun", "../src/index.ts"];
const services = catalog.services;
assert.equal(services.length, 33);
const phrase = "temporary migration fixture";
const from = "Team #1", to = "Équipe 2%";
const refs = (name:string) => services.map(id => id + "/" + name);
const grant = (id:string) => ({marker:"PRIVATE_FIXTURE_" + id});
const metadata = (id:string,name:string) => ({name, extra:id, readOnly:true, description:"Renewals"});
const initial = await encryptVault(JSON.stringify({
  version:1,
  config:{profiles:Object.fromEntries(services.map(id => [id, [metadata(id,from), "keep"]]))},
  credentials:Object.fromEntries(services.map(id => [id, {[from]:grant(id), keep:{}}]))
}), phrase);

async function exercise(server:string[], client:string[]) {
  const home = mkdtempSync("/tmp/builtin-hub-");
  const path = home + "/vault.enc";
  const env = {...process.env, HOME:home, AGENTIO_HOME:home, AGENTIO_PASSPHRASE:phrase,
    NODE_ENV:"test", AGENTIO_KEEPALIVE_HOURS:"0", AGENTIO_NO_AUTO_UPDATE:"1", AGENTIO_TOKEN:""};
  writeFileSync(home + "/vault.path", path);
  writeFileSync(path, initial, {mode:0o600});
  const daemon = spawn(server[0], [...server.slice(1), "daemon", "start", "--host", "127.0.0.1",
    "--port", "0", "--json"], {env});
  const lines = createInterface({input:daemon.stdout!}), exit = once(daemon,"exit");
  daemon.stderr!.resume();
  const timer = setTimeout(() => daemon.kill("SIGKILL"), 180000);
  try {
    const [line] = await once(lines,"line", {signal:AbortSignal.timeout(15000)});
    const {url} = JSON.parse(line);
    const key = Bun.spawnSync([...server, "key", "create", "migration", "--url", url,
      "--profiles", refs(from).join(","), "--can-manage-profiles", "--requests-per-minute", "unlimited"],
      {env,stdin:"ignore",timeout:15000});
    assert.equal(key.exitCode,0,key.stderr.toString());
    const remote = {...env, HOME:home+"/client", AGENTIO_HOME:home+"/client",
      AGENTIO_TOKEN:key.stdout.toString().trim(), AGENTIO_PASSPHRASE:""};
    assert(remote.AGENTIO_TOKEN);
    const results = [];
    async function run(ok:boolean,...args:string[]) {
      const r = Bun.spawn([...client,...args],{env:remote,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:15000});
      const [code,out,err] = await Promise.all([r.exited,new Response(r.stdout).text(),new Response(r.stderr).text()]);
      assert(!(out+err).includes("PRIVATE_FIXTURE") && !(out+err).includes(remote.AGENTIO_TOKEN));
      assert.equal(code===0,ok,args.join(" ")+" "+err);
      // Each hub binds an ephemeral port. Verify the actual address before comparing.
      if (!ok) {
        assert.equal(code,3);
        assert(err.includes("This machine uses the vault hub at "+url+"."));
      }
      results.push({args,code,out,err:err.replaceAll(url,"<hub>")});
      return out;
    }
    async function check(name?:string) {
      const data = JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
      for (const id of services) {
        assert.deepEqual(data.config.profiles[id],name ? [metadata(id,name),"keep"] : ["keep"],id);
        assert.deepEqual(data.credentials[id],name ? {[name]:grant(id),keep:{}} : {keep:{}},id);
      }
      assert.deepEqual(data.config.apiKeys[0].allowedProfiles,name ? refs(name) : []);
      const visible = await run(true,"profile","list");
      assert(!visible.includes("keep"));
      if (name) assert.equal(visible.split(name).length-1,services.length);
      else assert.match(visible,/^No profiles configured\./);
    }
    // The hub owner controls the description and read-only flag.
    for (const id of services) await run(false,id,"profile","update","--profile",from,"--no-read-only");
    await check(from);
    for (const id of services) await run(true,id,"profile","rename","--profile",from,"--to",to);
    await check(to);
    for (const id of services) await run(true,id,"profile","remove","--profile",to);
    await check();
    assert(!existsSync(remote.AGENTIO_HOME+"/vault.path"));
    console.log(client[0],"client against",server[0],"hub passed",results.length,"commands");
    return results;
  } finally {
    daemon.kill();
    await exit;
    clearTimeout(timer);
    rmSync(home,{recursive:true,force:true});
  }
}

const settled = await Promise.allSettled([exercise(bun,bun),exercise(bun,rust),exercise(rust,bun),exercise(rust,rust)]);
const [reference,...runs] = settled.map(result => {
  if (result.status==="rejected") throw result.reason;
  return result.value;
});
for (const results of runs) {
  assert.equal(results.length,reference.length);
  for (const [i,row] of results.entries()) assert.deepEqual(row,reference[i]);
}
console.log("Matched scoped profile access and edits across all 33 services and four client/hub combinations");
