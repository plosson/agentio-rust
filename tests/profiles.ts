import assert from "node:assert/strict";
import {decryptVault} from "../../src/vault/crypto";
import {existsSync,mkdtempSync,readFileSync} from "node:fs";
import {spawn} from "node:child_process";
import {createInterface} from "node:readline";
import {once} from "node:events";

assert(existsSync("/.dockerenv"));
const rust="./target/release/agentio";
const base=mkdtempSync("/tmp/profiles-");
const children:ReturnType<typeof spawn>[]=[];
const clients=["bun","rust"].map((kind)=>{
  const home=base+"/"+kind;
  const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",
    AGENTIO_PASSPHRASE:"disposable profiles fixture",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  let url="",manager="",reader="";
  function run(args:string[],mode="local",native=false){
    const token=mode==="reader"?reader:mode==="manager"?manager:"";
    const cmd=native||kind==="rust"?[rust]:["bun","../src/index.ts"];
    const child=Bun.spawnSync([...cmd,...args],{env:token?{...env,AGENTIO_TOKEN:token,AGENTIO_HOME:home+"/client"}:env,stdin:"ignore",timeout:12000});
    const normalize=(s:Buffer)=>url?s.toString().replaceAll(url,"HUB"):s.toString();
    return {status:child.exitCode,out:normalize(child.stdout),err:normalize(child.stderr)};
  }
  function owner(...args:string[]){
    const r=run(args,"local",true);
    assert.equal(r.status,0,r.err);
    return r.out.trim();
  }
  owner("vault","init","--no-migrate");
  const seed=Bun.spawnSync(["bun","-e",`
    import {updateVault} from "../src/vault/vault";
    await updateVault(v=>{
      v.config.profiles.secrets=["legacy",{name:"flag",readOnly:false,extra:"keep"}];
      v.credentials.secrets={legacy:{values:{}},flag:{values:{}}};
      v.config.profiles.retired=[{name:"old"}];
      v.credentials.retired={old:{key:"synthetic"}};
    });`],{env});
  assert.equal(seed.exitCode,0,seed.stderr.toString());
  async function start(){
    const hub=spawn(rust,["daemon","start","--host","127.0.0.1","--port","0","--json"],
      {env:{...env,AGENTIO_KEEPALIVE_HOURS:"0"}});
    children.push(hub);
    const lines=createInterface({input:hub.stdout!});
    url=JSON.parse((await once(lines,"line"))[0]).url;
    manager=owner("key","create","manager","--profiles","secrets/demo","--url",url,"--can-manage-profiles");
    reader=owner("key","create","reader","--profiles","secrets/demo","--url",url);
  }
  async function entries(){
    const path=readFileSync(env.AGENTIO_HOME+"/vault.path","utf8").trim();
    return JSON.parse(await decryptVault(readFileSync(path,"utf8"),env.AGENTIO_PASSPHRASE)).config.profiles.secrets;
  }
  return {run,start,owner,entries};
});
let count=0;
function compare(command:string|string[],mode="local"){
  const args=typeof command==="string"?command.split(" "):command;
  const [expected,actual]=clients.map(c=>c.run(args,mode));
  assert.deepEqual(actual,expected,mode+" "+args.join(" ")+" "+JSON.stringify({actual,expected}));
  count++;
  return actual;
}
try{
  const empty=["secrets","list","--profile",""];
  compare(empty);
  compare("secrets profile update --profile flag --no-read-only");
  compare(["secrets","profile","update","--profile","legacy","--description","  "]);
  compare("profile add secrets --profile legacy");
  const [bun,rustEntries]=await Promise.all(clients.map(c=>c.entries()));
  assert.deepEqual(rustEntries,bun);
  compare("profile remove secrets flag");
  assert.equal(compare(empty).status,0);
  compare("profile remove secrets legacy");
  compare(empty);
  compare(["dropbox","profile","add","--app-key"," "]);
  for(const cmd of [
    "profile list notes","profile list rss","profile add nonexistent","profile rename unknown abc def",
    "profile remove unknown demo","profile list retired","profile rename retired old new",
    "profile remove retired old","profile list retired","profile add secrets --profile constructor",
    "profile add secrets --profile a/b","secrets profile update --profile absent",
    "profile rename secrets absent x/y","profile add secrets --profile demo --read-only --description Team",
    "profile add secrets --profile demo","profile list","secrets profile list",
    "secrets profile update --profile demo --read-only --no-read-only",
    "secrets profile update --profile demo --no-read-only --read-only",
    "secrets profile update --profile demo","secrets profile add","secrets profile add --read-only",
    "secrets profile add --read-only","profile rename secrets demo default",
    "secrets profile rename --profile default --to default","profile list secrets",
    ["profile","add","secrets","--profile","demo","--description","two\nlines"],
    ["profile","add","secrets","--profile","demo","--description","x".repeat(301)],
    ["profile","add","secrets","--profile","default","--description",""],
  ]) compare(cmd);
  await Promise.all(clients.map(c=>c.start()));
  for(const mode of ["reader","manager"]){
    compare(empty,mode);
    for(const cmd of ["profile list notes","profile list","secrets profile update --profile demo --no-read-only",
      "profile add secrets --profile demo --description changed","profile add secrets --profile demo",
      "profile rename secrets demo constructor","profile remove secrets absent"])compare(cmd,mode);
  }
  for(const cmd of ["profile list","profile add secrets --profile added --read-only",
    "profile rename secrets demo added","profile rename secrets demo replacement","profile list",
    "secrets profile remove --profile added"])compare(cmd,"manager");
  const visible=compare("profile list","reader");
  assert.match(visible.out,/replacement \[read-only\] — Team/);
  compare("profile remove secrets replacement","manager");
  assert.match(compare("profile list","reader").out,/No profiles configured/);
  compare("profile list");
  console.log(count+" local and hub profile comparisons passed, including key scopes and metadata");
}finally{
  for(const child of children)child.kill();
}
