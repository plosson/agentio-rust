import {createHash} from "node:crypto";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync,statSync,writeFileSync,readFileSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/status-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",NODE_ENV:"test",
  AGENTIO_PASSPHRASE:"status comparison password",AGENTIO_NO_AUTO_UPDATE:"1"};
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const calls:string[]=[];
let mode="",failed=0,count=0;
let generation=1;
function definition(){
  const definition={v:1,url:hub.url.origin+"/tool",displayName:"Sample "+generation,
    era:{kind:"legacy",protocolVersion:"2025-03-26",checkedAt:"now"},
    catalog:{fetchedAt:"now",fromProfile:"one",hash:"fixture",tools:[]}};
  const hash=createHash("sha256").update(JSON.stringify(definition)).digest("hex");
  return {kind:"mcp",hash,definition};
}
const hub=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=new URL(req.url).pathname;
  calls.push(req.method+" "+path);
  const failure=(code:string,status:number)=>Response.json({error:"fixture failure",code,suggestion:"fixture help"},{status});
  if(mode==="mcp"){
    if(path==="/v1/profiles")return Response.json({canManageProfiles:false,
      services:[{kind:"mcp",id:"demo",hash:definition().hash}],
      profiles:["one","two"].map(name=>({service:"demo",name,hasCredentials:true,readOnly:false}))});
    if(path==="/v1/services/demo")return Response.json(definition());
    if(path.endsWith("/credentials"))return Response.json({credentials:{v:1,auth:"none",headers:{}},refreshed:false});
    if(path==="/tool"){
      if(req.method==="DELETE")return new Response(null,{status:204});
      const {id,method}=await req.json();
      calls.push(method);
      if(method==="notifications/initialized")return new Response(null,{status:202});
      const result=method==="initialize"?{protocolVersion:"2025-03-26",capabilities:{},serverInfo:{name:"sample"}}:{tools:[{name:"one"}]};
      return Response.json({jsonrpc:"2.0",id,result},{headers:{"Mcp-Session-Id":"sample"}});
    }
  }
  if(path==="/v1/profiles"){
    if(mode.startsWith("diagnostic:"))return Response.json(JSON.parse(mode.slice(11)),{status:503});
    if(mode.startsWith("listing-"))return failure(mode.slice(8),401);
    if(mode==="object")return Response.json({profiles:{legacy:[]}});
    if(mode==="string")return Response.json({profiles:"legacy"});
    if(mode==="bad-description")return Response.json({profiles:[
      {service:"secrets",name:"first",hasCredentials:false},
      {service:"secrets",name:"second",hasCredentials:false,description:[{toString:null}]},
      {service:"secrets",name:"last",hasCredentials:true}
    ]});
    if(mode==="imported")return Response.json({profiles:[
      {service:"secrets",name:"shared",hasCredentials:false,description:"first"},
      {service:"secrets",name:"shared",hasCredentials:true,description:"second",readOnly:true},
      {service:"secrets",name:"old",hasCredentials:1,readOnly:1,description:42},
      {service:"secrets",name:"empty",hasCredentials:0,readOnly:0},
      {service:"orphan",name:"shared",hasCredentials:false}
    ]});
    if(mode==="service-order")return Response.json({profiles:["lab-\uE000","lab-🌿","secrets","lab-🌱","lab-A"].map(service=>({
      service,name:"imported",hasCredentials:false,readOnly:false
    }))});
    if(mode==="legacy")return Response.json({profiles:[]});
    return Response.json({canManageProfiles:false,profiles:[
      {service:"secrets",name:"empty",hasCredentials:false,readOnly:true},
      {service:"secrets",name:"ok",hasCredentials:true,description:"read me",readOnly:false},
      {service:"secrets",name:"last",hasCredentials:true,readOnly:true},
      {service:"orphan",name:"missing",hasCredentials:true,readOnly:false}
    ]});
  }
  if(mode==="slow" && path.endsWith("/credentials"))await Bun.sleep(300);
  if(path==="/v1/profiles/secrets/last/credentials" && mode){
    if(mode.startsWith("credential:"))return Response.json(JSON.parse(mode.slice(11)),{status:403});
    if(mode==="no-store")return Response.json({code:"NOT_FOUND",error:"No credentials stored for secrets/last"},{status:404});
    return failure(mode==="slow"?"AUTH_FAILED":mode,403);
  }
  if(path.endsWith("/credentials"))return Response.json({credentials:{values:{demo:"private-fixture"}},refreshed:false});
  return failure("NOT_FOUND",404);
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:hub.url.origin,kid:"fixture"})).toString("base64url")+".demo";
async function compare(flags:string[],overrides:Record<string,string>,command=["status"]){
  async function run(cmd:string[]){
    calls.length=0;
    const clientEnv={...env,...overrides};
    if(mode==="mcp")clientEnv.AGENTIO_HOME=home+(cmd===rust?"/rust":"/bun");
    const c=Bun.spawn([...cmd,...command,...flags],{env:clientEnv,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
    const [status,out,err]=await Promise.all([c.exited,new Response(c.stdout).text(),new Response(c.stderr).text()]);
    assert(!out.includes("private-fixture")&&!err.includes("private-fixture"));
    return {status,out,err,calls:[...calls]};
  }
  const expected=await run(reference),actual=await run(rust);
  count++;
  try{assert.deepEqual(actual,expected)}
  catch(e){failed++;console.error(mode,[...command,...flags].join(" "),e.message.slice(0,1050))}
}
try{
  assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env}).exitCode,0);
  const seed=Bun.spawnSync(["bun","-e",`
    import {updateVault} from "../src/vault/vault";
    await updateVault(v=>{
      for(const id of ["lab-\uE000","lab-🌿","lab-🌱","lab-A"])v.config.profiles[id]=["imported"];
      v.config.profiles.secrets=[
        {name:"imported",description:42,readOnly:1},
        {name:"array",description:["a","b"],readOnly:"false"},
        {name:"blank",description:"",readOnly:false},
        {name:"🌿",description:"label\\ufeff",readOnly:true},
        {name:"other",description:"note\\u0085"}
      ];
      // A stale imported grant must fail locally without interrupting the other rows.
      v.config.profiles.revolut=["baduri","nokey","badkey"];
      v.credentials.revolut=Object.fromEntries(v.config.profiles.revolut.map(name=>[name,{
        environment:"sandbox",expiryDate:1,refreshToken:"private-fixture",
        redirectUri:name==="baduri"?"bad":"https://example.test/callback",
        privateKey:name==="badkey"?"invalid":null
      }]));
      v.credentials.secrets={blank:{values:{demo:"private-fixture"}}};
    });
  `],{env});
  assert.equal(seed.exitCode,0,seed.stderr.toString());
  // The hub's message and its suggested fix are independent fields. Either
  // can contain multiple lines, including a literal "Suggestion:" heading.
  for(const body of [
    {error:"",suggestion:"Retry later"},
    {error:"Service busy  \n",suggestion:"Retry later  "},
    {error:"Offline\nSuggestion: from proxy"},
    {error:"Busy\nSuggestion: from proxy",suggestion:"Retry\nSuggestion: from hub"},
    {code:"AUTH_FAILED",error:"Rejected\nSuggestion: from proxy"},
    {error:"Offline",suggestion:["wait","retry"]},
  ]){
    mode="diagnostic:"+JSON.stringify(body);
    for(const args of [["status"],["status","--json"],["doctor"]]){
      await compare([],{AGENTIO_TOKEN:token},args);
      assert.deepEqual(calls,["GET /v1/profiles"]);
    }
  }
  for(const code of ["AUTH_FAILED","PERMISSION_DENIED","NOT_FOUND","TOKEN_EXPIRED"]){
    mode="credential:"+JSON.stringify({code,error:"Rejected\nSuggestion: from proxy",suggestion:"Retry"});
    for(const flags of [[],["--json"]]){
      await compare(flags,{AGENTIO_TOKEN:token});
      assert.deepEqual(calls,["GET /v1/profiles","POST /v1/profiles/secrets/ok/credentials",
        "POST /v1/profiles/secrets/last/credentials"]);
    }
  }
  for(const flags of [[],["--json"],["--no-test"],["--no-test","--json"]]){
    mode="local metadata";await compare(flags,{});
    mode="locked";await compare(flags,{AGENTIO_PASSPHRASE:"wrong"});
    mode="bad-token";await compare(flags,{AGENTIO_TOKEN:"bad"});
    for(mode of ["","imported","bad-description","service-order","object","string","legacy","listing-AUTH_FAILED","listing-VAULT_LOCKED","listing-RATE_LIMITED",
      ...(!flags.includes("--no-test")?["no-store","PERMISSION_DENIED","TOKEN_EXPIRED","AUTH_EXPIRED","AUTH_FAILED","RATE_LIMITED","VAULT_LOCKED","NOT_FOUND"]:[])]){
      await compare(flags,{AGENTIO_TOKEN:token});
    }
  }
  // Exercise several frames, then a fatal credential error. Both paths
  // must clear the progress line before writing the result to the terminal.
  mode="slow";
  async function terminal(cmd:string[]){
    const child=Bun.spawn(["script","-qec",cmd.join(" ")+" status","/dev/null"],{
      env:{...env,AGENTIO_TOKEN:token},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000
    });
    const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
    for(const name of ["ok","last"])assert(out.includes("⠙ checking secrets "+name+" "),out);
    assert(!out.includes("private-fixture"));
    // Elapsed time can change the number of frames. Keep the first one
    // and the line clear for each row in the comparison.
    return {status,out:out.replace(/(\r\x1b\[K  ⠋ checking [^\r\n]+)(?:\r\x1b\[K  . checking [^\r\n]+)*/gu,"$1"),err};
  }
  assert.deepEqual(await terminal(rust),await terminal(reference));
  count++;
  mode="mcp";
  await compare(["--json"],{AGENTIO_TOKEN:token});
  assert.equal(calls.filter(s=>s==="GET /v1/services/demo").length,1);
  await compare(["--json"],{AGENTIO_TOKEN:token});
  assert(!calls.includes("GET /v1/services/demo"));
  const scope=createHash("sha256").update(hub.url.origin).digest("hex").slice(0,24);
  for(const client of ["bun","rust"]){
    const path=home+"/"+client+"/cache/mcp/"+scope+"/demo.json";
    assert.equal(statSync(path).mode & 0o777,0o600);
    assert.deepEqual(JSON.parse(readFileSync(path,"utf8")),definition());
    writeFileSync(path,"broken cache");
  }
  await compare(["--json"],{AGENTIO_TOKEN:token});
  assert(calls.includes("GET /v1/services/demo"));
  generation++;
  await compare(["--json"],{AGENTIO_TOKEN:token});
  assert(calls.includes("GET /v1/services/demo"));
  await compare(["--json"],{AGENTIO_TOKEN:token,AGENTIO_SAFE_MODE:"1"});
  mode="unreachable";
  hub.stop(true);
  for(const flags of [[],["--json"]])await compare(flags,{AGENTIO_TOKEN:token});
  // Remote listings discard non-text descriptions. An imported local
  // vault keeps them intact until a command needs to print the label.
  mode="local description";
  const imported=Bun.spawnSync(["bun","-e",`
    import {updateVault} from "../src/vault/vault";
    await updateVault(v=>{
      v.config.profiles={secrets:["a",{name:"b",description:[{toString:null}]},"c"]};
    });
  `],{env});
  assert.equal(imported.exitCode,0,imported.stderr.toString());
  for(const command of [["status"],["profile","list"],["secrets","profile","list"]]){
    await compare([],{},command);
    if(command[0]!=="secrets")await compare(["--json"],{},command);
  }
  assert.equal(failed,0);
  console.log(count+" status comparisons matched Bun output, requests and exit codes");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
