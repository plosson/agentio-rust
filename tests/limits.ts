import assert from "node:assert/strict";
import {existsSync, mkdtempSync} from "node:fs";
import {once} from "node:events";
import {spawn} from "node:child_process";
import {createInterface} from "node:readline";
if (!existsSync("/.dockerenv")) throw Error("Docker only");

const home = mkdtempSync("/tmp/limits-");
const cli = "./target/release/agentio";
const env = {...process.env, HOME:home, AGENTIO_HOME:home, AGENTIO_PASSPHRASE:"docker-only test passphrase"};
function run(...args:string[]) {
  const cmd=Bun.spawnSync([cli,...args],{env});
  assert.equal(cmd.exitCode,0,cmd.stderr.toString());
  return cmd.stdout.toString().trim();
}
run("vault","init","--no-migrate");
run("secrets","profile","add","--profile","demo");
const server=spawn(cli,["daemon","start","--port","0","--host","127.0.0.1","--json"],{
  env:{...env,AGENTIO_TRUSTED_IP_HEADER:"X-Fixture-Client"}
});
const lines=createInterface({input:server.stdout});
try {
  const {url}=JSON.parse((await once(lines,"line"))[0]);
  const key=run("key","create","limited","--profiles","secrets/demo","--url",url,"--requests-per-minute","1");
  async function check(path:string, ip:string, expected:number, body?:object, token="") {
    const headers:Record<string,string>={"content-type":"application/json","x-fixture-client":ip};
    if (token) headers.authorization="Bearer "+token;
    const res=await fetch(url+path,{method:body?"POST":"GET",headers,body:JSON.stringify(body)});
    assert.equal(res.status,expected,path+" "+ip);
    const data=await res.json();
    if(expected===429) assert.equal(data.code,"RATE_LIMITED");
    return data;
  }
  for(let n=1;n<=5;n++) await check("/v1/profiles","192.0.2."+n+", 2001:db8::"+n,401);
  await check("/v1/profiles","2001:db8::6",429);
  await check("/v1/profiles","2001:db8:0:1::1",401);
  await check("/v1/profiles","2001:db8::6",200,undefined,key);
  await check("/v1/profiles","192.0.2.1",429,undefined,key);
  for(let n=0;n<40;n++) await check("/v1/device/token","192.0.2.1",404,{deviceCode:"absent"});
  await check("/v1/device","::ffff:192.0.2.1",429,{name:"device"});
  await check("/v1/device","192.0.2.2",200,{name:"device"});
  const passphrase=env.AGENTIO_PASSPHRASE;
  await check("/ui/api/unlock","192.0.2.4",200,{passphrase});
  for (const ip of ["192.0.2.1","192.0.2.2"]) {
    for(let n=0;n<5;n++) await check("/ui/api/unlock",ip,401,{passphrase:"wrong fixture"});
    await check("/ui/api/unlock",ip,429,{passphrase});
  }
  const limited=await check("/ui/api/unlock","192.0.2.3",429,{passphrase});
  assert.match(limited.suggestion,/passkey/);
  console.log("Hub authentication, key, device and shared unlock limits passed");
} finally {
  server.kill();
  lines.close();
}
