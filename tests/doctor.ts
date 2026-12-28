import {resolve} from "node:path";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/doctor-"),config=home+"/config",path=config+"/vault.enc";
const pass="synthetic diagnostic passphrase";
const env={...process.env,HOME:home,AGENTIO_HOME:config,NODE_ENV:"test",PATH:home+":"+process.env.PATH,
  AGENTIO_PASSPHRASE:pass,AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1"};
const rust=[resolve("./target/release/agentio")],reference=[process.execPath,resolve("../src/index.ts")];
let mode="",failed=0,count=0;
const calls:string[]=[];
const hub=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const route=new URL(req.url).pathname;
  calls.push(route);
  if(route==="/health")return Response.json({locked:mode==="locked"});
  if(route!=="/v1/profiles")return new Response(null,{status:404});
  if(mode.startsWith("custom-"))return Response.json(JSON.parse(mode.slice(7)));
  if(mode.startsWith("error-"))return Response.json({code:mode.slice(6),error:"fixture failure",suggestion:"try again"},{status:403});
  return Response.json({canManageProfiles:mode==="manager",profiles:["spotify","chatgpt","claude"].map(service=>({
    service,name:"demo",readOnly:false,hasCredentials:true}))});
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:hub.url.origin,kid:"fixture"})).toString("base64url")+".demo";
async function compare(label:string,extra:Record<string,string>={},cwd=process.cwd(),args=["doctor"]){
  mode=label;
  async function run(cmd:string[]){
    calls.length=0;
    for(const name of ["claude","codex"])rmSync(home+"/"+name+".started",{force:true});
    const p=Bun.spawn([...cmd,...args],{cwd,env:{...env,...extra},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
    const [code,out,err]=await Promise.all([p.exited,new Response(p.stdout).text(),new Response(p.stderr).text()]);
    assert(![pass,token].some(value=>out.includes(value)||err.includes(value)));
    const probes=["claude","codex"].filter(name=>existsSync(home+"/"+name+".started"));
    return {code,out,err,calls:[...calls],probes};
  }
  const expected=await run(reference),actual=await run(rust);
  if(label.startsWith("broken-")){
    assert.equal(expected.code,1);
    assert.equal(expected.out,"","a failed probe must not print a partial report");
    assert.match(expected.err,/ENOENT: no such file or directory, posix_spawn/);
  }
  count++;
  try{assert.deepEqual(actual,expected)}catch(e){failed++;console.error(label,e.message.slice(0,900))}
}
try{
  await compare("unconfigured");
  assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env}).exitCode,0);
  await compare("empty");
  writeFileSync(config+"/vault.path",config+"\n");
  await compare("pointer to directory");
  writeFileSync(config+"/vault.path",path+"\n");
  await compare("wrong",{AGENTIO_PASSPHRASE:"wrong"});
  await compare("absent",{AGENTIO_PASSPHRASE:""});
  const data=JSON.parse(await decryptVault(readFileSync(path,"utf8"),pass));
  async function save(dates:unknown[]){
    const ids=dates.map((_,i)=>"demo"+i);
    data.config.profiles.spotify=ids.map(name=>({name}));
    data.credentials.spotify=Object.fromEntries(ids.map((id,i)=>[id,{authorizedAt:dates[i]}]));
    writeFileSync(path,await encryptVault(JSON.stringify(data),pass));
  }
  const ago=(days:number)=>new Date(Date.now()-days*86400000).toISOString();
  for(const dates of [[ago(1)],[ago(175)],[null],["2020-01-01"],["2020-02-01T04:30:12"],
    ["2020-02-01T04:30:12+0230"],["2020-02-01T04:30:12.123Z",null],[null,ago(200),ago(175)],["invalid"],
    ["03/14/2020, 9:17:12 AM","January 2, 2020, 10:34 AM","01-Jan-2020","2020/01/01 04:30:00+0100","2020-01-02 10:34:12+01"],
    ["-270000-01-02","+270000-01-02"],["+275760-09-13T00:00:00.000Z"],
    ["01/02/2020","2020/01/02","January 2, 2020","02 Jan 2020"],["January 2, 2020 10:34:12 GMT"],
    ["Thu Jan 02 2020 10:00:00 GMT+0100 (Central European Standard Time)"],
    [["2020-01-02"]],[true],[2020],[0],[{}],
    ["2020-01-02 01:34:12 GMT+05:30","2020-01-02 01:34:12 GMT+0200 (test)"],
    ["12/31/49","12/31/50","01-02-2020","1/12/20"],["20-01-02"],["2020-01-01 01:59:60"],
    ["2020-01-02 10:34:56 UTC"],["2020-01-02T10:34:56.123+01:00"]]){
    await save(dates);
    await compare(JSON.stringify(dates));
  }
  data.config.profiles.claude=[{name:"one"},{name:"two"}];
  data.config.profiles.chatgpt=[{name:"three"}];
  await save([]);
  await compare("tools absent");
  // Both probes must start together and still render in a stable order.
  for(const [name,other] of [["claude","codex"],["codex","claude"]]){
    writeFileSync(home+"/"+name,`#!/bin/sh
[ "$1" = --version ] || exit 2
touch "$HOME/${name}.started"
for i in $(seq 1 80); do
  if [ -e "$HOME/${other}.started" ]; then echo "  ${name} version 1"; echo ignored; exit 0; fi
  sleep .025
done
echo timed-out
`,{mode:0o700});
  }
  writeFileSync(config+"/daemon.json",JSON.stringify({pid:process.pid,url:hub.url.origin}));
  await compare("locked");
  await compare("unlocked");
  for(const label of ["manager","reader","error-VAULT_LOCKED","error-AUTH_FAILED","error-RATE_LIMITED"]){
    await compare(label,{AGENTIO_TOKEN:token});
  }
  // Hub reachability uses profiles.length even when references cannot be listed.
  // A null row invalidates the probe list, so neither CLI should launch.
  for(const profiles of ["a🌿",{},false,[],[{service:"claude",name:"demo"},null]]){
    await compare("custom-"+JSON.stringify({profiles,canManageProfiles:1}),{AGENTIO_TOKEN:token});
  }
  // A found executable may return a nonzero exit code or print no version.
  for(const [label,output] of [["multiline","\ufeff  build 17\r\nsecond"],["blank","\ufeff \n"],["control","\u0085build 9\u0085"]]){
    for(const name of ["claude","codex"]){
      writeFileSync(home+"/"+name,`#!/bin/sh
[ "$1" = --version ] || exit 2
printf '%s' '${output}'
echo ignored >&2
exit 3
`,{mode:0o700});
    }
    await compare(label);
    await compare(label,{AGENTIO_TOKEN:token});
  }
  // Distinguish a missing executable from one whose interpreter is gone.
  // Each tool is checked with and without a remote profile listing.
  for(const name of ["claude","codex"]){
    const tool=home+"/"+name,original=readFileSync(tool);
    writeFileSync(tool,"#!"+home+"/missing-interpreter\n");
    await compare("broken-"+name);
    await compare("broken-"+name,{AGENTIO_TOKEN:token});
    if(name==="claude"){
      const before=readFileSync(path);
      await compare("broken-setup",{},process.cwd(),["claude","profile","add","--method","setupToken","--model","test"]);
      assert.deepEqual(readFileSync(path),before);
    }
    writeFileSync(tool,original);
  }
  // Empty PATH components must not run tools from the current directory.
  for(const PATH of ["",":",":/bin","/bin:","/bin::/usr/bin",".:/bin"]){
    await compare("path "+PATH,{PATH},home);
  }
  // Counting stored profiles is separate from listing the references
  // needed for provider checks. A failed listing must skip both probes.
  for(const name of ["claude","codex"]){
    writeFileSync(home+"/"+name,`#!/bin/sh
touch "$HOME/${name}.started"
echo "fixture version"
`,{mode:0o700});
  }
  const original=data.config.profiles;
  for(const list of [[null],"a🌿",false,{length:2},{length:"3"},null]){
    data.config.profiles={claude:["one"],bad:list,chatgpt:["two"],spotify:[{}, {name:null}, {name:7}]};
    writeFileSync(path,await encryptVault(JSON.stringify(data),pass));
    for(const args of [["doctor"],["vault","status"],["vault","status","--json"],["vault","set",path]]){
      await compare(JSON.stringify(list)+" "+args.join(" "),{},process.cwd(),args);
    }
  }
  data.config.profiles=original;
  await save([]);
  // Version probes have no use for vault or hub credentials.
  for(const name of ["claude","codex"]){
    writeFileSync(home+"/"+name,`#!/bin/sh
if env | grep -Eq '^AGENTIO_(PASSPHRASE|TOKEN|VAULT_KEY|KEY|CONFIG)='; then echo exposed; else echo isolated; fi
`,{mode:0o700});
  }
  const probe=Bun.spawnSync([...rust,"doctor"],{env:{...env,AGENTIO_VAULT_KEY:"fixture",AGENTIO_KEY:"fixture",AGENTIO_CONFIG:"fixture"},timeout:8000});
  assert.equal(probe.exitCode,0);
  assert.equal(probe.stdout.toString().match(/found, isolated/g)?.length,2);
  assert.equal(failed,0);
  console.log(count+" doctor and vault diagnostic reports matched Bun, including Spotify expiry, daemon health and simultaneous CLI checks");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
