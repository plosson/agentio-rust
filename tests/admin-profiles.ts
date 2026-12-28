import { encryptVault, decryptVault } from "../../src/vault/crypto";
import {version} from "../../package.json";
import { INDEX_HTML, PAGE_SCRIPT, MODEL_SCRIPT } from "../../src/daemon/ui/assets";
import { withRustScreens } from "./dashboard-sources";
import { Database } from "bun:sqlite";
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const phrase="temporary dashboard passphrase";
async function exercise(cmd:string[]){
  const expectedScript=cmd===rust?withRustScreens(PAGE_SCRIPT):PAGE_SCRIPT;
  const expectedHtml=INDEX_HTML.replace(PAGE_SCRIPT,()=>expectedScript);
  const home=mkdtempSync("/tmp/admin-");
  const plugin=home+"/fixture.ts";
  writeFileSync(plugin,`export default {apiVersion:1,id:"installed",displayName:"Installed plugin",
    description:"Dashboard fixture",brand:{color:"#5F3aB1",url:"https://example.test/brand"},
    profile:{async setup(){return {credentials:{}}},validate(){return {valid:true,info:"installed"}}},commands:[]};`);
  const env={...process.env,AGENTIO_PLUGIN_PATHS:plugin,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
  function cli(args:string[]){
    const child=Bun.spawnSync([...rust,...args],{env,timeout:10000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  cli(["vault","init","--no-migrate"]);
  const path=readFileSync(home+"/vault.path","utf8").trim();
  const tool={name:"search",slug:"search",inputSchema:{type:"object"},access:"read"};
  const server=(tools:object[],displayName="Workspace")=>({
    v:1,displayName,url:"https://example.test/mcp",
    catalog:{fetchedAt:"2026-01-01",hash:"fixture",fromProfile:"one",tools}
  });
  const mcp={
    // These definitions predate installation of the corresponding plugins.
    installed:server([{...tool,held:true}],"Stored name"),
    slack:server([tool],"Storage"),gmail:server([tool,tool],"Ignored"),
    oldaccess:server([{...tool,access:undefined},{...tool,slug:"other",name:"other",access:"unknown"}]),
    oldfetch:{...server([]),catalog:{...server([]).catalog,fetchedAt:123}},
    around:server([tool],"  Around  "),nocatalog:{v:1,url:"https://example.test/mcp",displayName:"Old"},
    nullurl:{...server([]),url:null},oldurl:{...server([]),url:42},
    oldtime:{...server([]),catalog:{tools:[],fetchedAt:false}},
    badtitle:server([{...tool,title:23}]),baddesc:server([{...tool,description:false}]),
    badschema:server([{...tool,inputSchema:null}]),noschema:server([{...tool,inputSchema:undefined}]),
    noid:server([{...tool,name:undefined}]),labelled:server([{...tool,name:undefined,title:"Search"}]),
    badrequired:server([{...tool,inputSchema:{required:1}}]),
    badchoices:server([{...tool,inputSchema:{properties:{tag:{enum:"yes"}}}}]),
    noaccess:server([{...tool,description:" ",access:undefined}]),
    absenturl:{...server([]),url:undefined},
    workspace:server([tool,{...tool,name:"review",slug:"review",held:true},
      {...tool,name:"publish",slug:"publish",access:"write"}]),
    legacyhold:server([{...tool,held:1},{...tool,slug:"second",name:"second",held:0}]),
    empty:server([]),duplicate:server([tool,tool]),reserved:server([{...tool,slug:"profile"}]),
    conflict:server([{...tool,slug:"call"}]),malformed:server([{...tool,slug:"bad.name"}]),
    unnamed:server([tool],"  "),blank:server([{...tool,description:"  "}]),
    missing:server([{...tool,slug:undefined}])
  };
  const data={version:1,config:{mcp,profiles:{
    secrets:["legacy",{name:"flag",readOnly:false,description:"",extra:7},{name:"one",readOnly:true,description:"First"},"two",{name:"missing"}],
    sql:[{name:"create",readOnly:true},{name:"existing"},{name:"readonly"},{name:"explicit"},{name:"memory"},{name:"blank"}],
    imported:[{name:"flagged",readOnly:1,description:42},{name:"text",readOnly:"false"},{name:"zero",readOnly:0,description:null},{name:"unset",readOnly:null}],
    installed:[{name:"lab"}],uninstalled:[{name:"retired"}]
  }},credentials:{secrets:{one:{values:{A:"PRIVATE"}},two:{values:{}},stray:{values:{B:"PRIVATE"}}},
    sql:{
      create:{url:"sqlite://"+home+"/create.db",displayName:"Local"},
      existing:{url:"sqlite://"+home+"/existing.db?mode=rw",displayName:"Existing"},
      readonly:{url:"sqlite://"+home+"/readonly.db?mode=ro",displayName:"Read only"},
      explicit:{url:"file://"+home+"/explicit.db?mode=rwc",displayName:"New"},
      memory:{url:":memory:"},blank:{url:":memory:",displayName:""}
    },
    installed:{lab:{secret:"PRIVATE"}},uninstalled:{retired:{secret:"PRIVATE"}}}};
  writeFileSync(path,await encryptVault(JSON.stringify(data),phrase));
  cli(["secrets","list","--profile","one"]);
  cli(["secrets","list","--profile","two"]);
  function history(){
    const db=new Database(home+"/usage.db",{readonly:true});
    try{
      return db.query("SELECT profile FROM events WHERE service='secrets' AND command='secrets list' ORDER BY profile").all().map(row=>row.profile);
    }finally{db.close()}
  }
  assert.deepEqual(history(),["one","two"]);
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
  const timer=setTimeout(()=>child.kill("SIGKILL"),120000);
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  let audit="";
  child.stderr!.on("data",part=>audit+=part.toString());
  const events:any[]=[];
  try {
    const {url}=JSON.parse((await once(lines,"line"))[0]);
    cli(["key","create","fixture","--url",url,"--profiles","secrets/one,secrets/two"]);
    const manager=cli(["key","create","manager","--url",url,"--profiles","secrets/one,secrets/legacy,secrets/flag,imported/flagged,imported/text,imported/zero,imported/unset","--can-manage-profiles"]);
    let cookie="";
    async function request(route:string,method="GET",body?:unknown){
      const response=await fetch(url+(route.startsWith("/v1/")?"":"/ui/api/")+route,{method,
        headers:{"content-type":"application/json",cookie,...(route.startsWith("/v1/")?{authorization:"Bearer "+manager}:{})},body:body instanceof Uint8Array?body:JSON.stringify(body),
        signal:AbortSignal.timeout(6000)});
      cookie=response.headers.get("set-cookie")?.split(";")[0]??cookie;
      const value=response.status===204?null:await response.json();
      assert(!JSON.stringify(value).includes("PRIVATE"));
      events.push({method,route,status:response.status,type:response.headers.get("content-type"),cache:response.headers.get("cache-control"),value});
      return value;
    }
    const unlock=()=>request("unlock","POST",{passphrase:phrase});
    async function page(session:string,stage:string,compare=true){
      const response=await fetch(url+"/ui/",{headers:{cookie:session}});
      assert.equal(response.status,200);
      const html=await response.text();
      const script=html.match(/<script nonce="[^"]+">([\s\S]+?)<\/script>/)![1];
      // Check the served classic script parses, including the embedded names.
      new Function(script);
      const screens=expectedScript.slice(expectedScript.indexOf(MODEL_SCRIPT));
      assert(script.includes(screens), "unexpected admin browser bundle");
      const metadata=JSON.parse(script.match(/const PLUGIN_METADATA = (.*);/u)![1]);
      // Compare the entire page including markup, styles and icon. The
      // distribution installer and spelling of isIpHost differ by build.
      const nonce=html.match(/<script nonce="([^"]+)">/)![1];
      assert(response.headers.get("content-security-policy")?.includes("script-src 'nonce-"+nonce+"'"));
      const normalize=(text:string)=>text
        .replace(/const INSTALL_COMMAND = .*?;\n/,"")
        .replace(/const isIpHost = [\s\S]*?const MCP_CMD_PATTERN = /,"const MCP_CMD_PATTERN = ");
      const template=html.replaceAll(nonce,"__CSP_NONCE__")
        .replaceAll("?v="+encodeURIComponent(version), "?v=__VERSION__")
        .replace(/const PLUGIN_METADATA = .*;/,"const PLUGIN_METADATA = __PLUGIN_METADATA__;");
      assert(normalize(template)===normalize(expectedHtml),"unexpected served admin page");
      assert(!html.includes("PRIVATE"));
      assert(!html.includes("https://example.test/mcp"));
      assert(!html.includes("</script><b>"));
      for(const entry of Object.values(metadata))assert(!("mcp" in entry));
      if(compare)events.push({route:"page "+stage,metadata});
      else assert(!metadata.workspace && !metadata.added && !metadata.escaped && !metadata.legacyhold,stage);
      return metadata;
    }
    await request("session");
    await request("profiles");
    await unlock();
    assert((await request("session")).authenticated);
    await request("profiles");
    const hubProfiles=(await request("/v1/profiles")).profiles;
    // Stored values remain visible to the owner. Machines receive a boolean.
    for(const name of ["flagged","text","zero","unset"])await request("/v1/profiles/imported/"+name);
    const flag=hubProfiles.find(p=>p.name==="flag");
    assert(flag && !("description" in flag));
    await page(cookie,"after unlock");
    const services=(await request("services")).services;
    for(const id of Object.keys(mcp))events.push({route:"service "+id,value:services[id]});
    assert.equal(services.installed.displayName,"Installed plugin");
    assert.equal(services.installed.reauth,false);
    assert.deepEqual(services.installed.mcp.held,["search"]);
    assert.equal(services.slack.displayName,"Slack");
    assert.equal(services.slack.mcp.tools,1);
    assert(!services.duplicate);
    // Inspecting a colliding definition must not change profile dispatch.
    assert.equal((await request("profiles/installed/lab/status")).info,"installed");
    assert.deepEqual(services.workspace.mcp,{url:"https://example.test/mcp",tools:3,write:2,held:["review"],fetchedAt:"2026-01-01"});
    // The running hub must follow catalog edits made by a separate vault writer.
    const updated=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    // A malformed imported entry should not hide the rest of the dashboard.
    const mixed=structuredClone(updated);
    delete mixed.config.profiles.sql; // Keep database creation isolated to the checks below.
    mixed.config.profiles.secrets.push({}, {name:null}, {name:42}, {name:false,readOnly:true}, {name:["group"]});
    mixed.credentials.secrets["42"]={values:{A:"PRIVATE"}};
    mixed.config.profiles.elastic=["array","string","long","custom"];
    mixed.credentials.elastic={
      array:[{apiKey:"PRIVATE"},null],string:"🌿a",long:"x".repeat(256),
      custom:{cloud:{apiKey:"PRIVATE"},"10":{},"2":{}}
    };
    writeFileSync(path,await encryptVault(JSON.stringify(mixed),phrase));
    await request("profiles");
    const preview=await request("status?test=false");
    assert.deepEqual(preview.services.elastic.map(row=>row.account),
      ["0 · 1","0 · 1 · 2",undefined,"2 · 10 · cloud"]);
    const checked=await request("status?test=true");
    assert.deepEqual(checked.services.elastic.map(row=>row.account),
      preview.services.elastic.map(row=>row.account));
    await request("profiles/secrets/one/status");
    await request("profiles/secrets/42/status");
    await request("profiles/secrets/group/status");
    // A machine's scope uses service/name strings, but the listing must
    // retain the imported JSON names and must not grant a string alias.
    mixed.config.profiles.workspace=[{name:17}, {name:"hidden"}];
    mixed.config.profiles.added=[{name:18}];
    mixed.config.mcp.added=server([],"Added");
    const scoped=mixed.config.apiKeys.find(k=>k.name==="manager");
    writeFileSync(path,await encryptVault(JSON.stringify(mixed),phrase));
    const refs=["secrets/42","secrets/false","secrets/group","workspace/17","secrets/missing"];
    const change=await fetch(url+"/ui/api/keys/"+scoped.id,{method:"PATCH",
      headers:{cookie,"content-type":"application/json"},body:JSON.stringify({allowedProfiles:[...refs,"secrets/42"]})});
    const result=await change.json();
    events.push({route:"scope update",status:change.status,refs:result.allowedProfiles});
    assert.deepEqual(result.allowedProfiles,refs);
    const visible=await request("/v1/profiles");
    assert(!visible.profiles.some(p=>p.name==="hidden"||p.service==="added"));
    assert(visible.profiles.some(p=>p.name===42 && p.hasCredentials));
    assert.deepEqual(visible.services.map(s=>s.id),["workspace"]);
    await request("/v1/services/workspace");
    await request("/v1/services/added");
    await request("/v1/services/workspace","DELETE");
    await request("/v1/services/added","DELETE");
    const alias=await request("/v1/profiles/secrets/42/credentials","POST");
    assert.equal(alias.code,"PROFILE_NOT_FOUND");
    await request("profiles/secrets/missing","DELETE");
    const pruned=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    assert.deepEqual(pruned.config.apiKeys.find(k=>k.name==="manager").allowedProfiles,refs.slice(0,-1));
    scoped.allowedProfiles="*";
    scoped.readOnly=true;
    writeFileSync(path,await encryptVault(JSON.stringify(mixed),phrase));
    const all=await request("/v1/profiles");
    assert(all.profiles.every(p=>p.readOnly===true));
    await request("/v1/services/added");
    // A colliding definition is summarized for the owner even when it cannot
    // register as a service. Capture failures before replacing the catalog.
    for(const entry of [null,{}, {catalog:{tools:null}}, {catalog:{tools:[null]}},
        {catalog:{tools:false}}, {catalog:{tools:{}}}, {catalog:{tools:"broken"}}]){
      updated.config.mcp={installed:entry};
      writeFileSync(path,await encryptVault(JSON.stringify(updated),phrase));
      await request("profiles");
      await request("services");
    }
    updated.config.mcp={workspace:server([tool],"Renamed"),added:server([],"Added"),escaped:server([],"Lab </script><b> & café")};
    writeFileSync(path,await encryptVault(JSON.stringify(updated),phrase));
    await request("profiles");
    const changed=(await request("services")).services;
    assert.equal(changed.workspace.displayName,"Renamed");
    assert.equal(changed.workspace.mcp.write,0);
    assert.equal(changed.added.mcp.tools,0);
    assert(!changed.empty);
    for(const id of ["installed","slack","gmail"]){
      assert(!changed[id].mcp);
      assert.equal(changed[id].displayName,services[id].displayName);
    }
    assert.equal((await request("profiles/installed/lab/status")).info,"installed");
    await page(cookie,"after catalog change");
    if(cmd===rust){
      await page("","anonymous",false);
      await page("agentio_session=unknown","invalid session",false);
    }
    // Loading the dashboard must not open databases. Checking one profile
    // opens only its database. The connection URL controls creation.
    const files=()=>["create","existing","readonly","explicit"].map(id=>existsSync(home+"/"+id+".db"));
    for(const query of ["?test=false","?test=%66alse"]){
      await request("status"+query);
      assert.deepEqual(files(),[false,false,false,false]);
    }
    await request("profiles/sql/create/status");
    events.push({route:"files after single check",value:files()});
    for(const query of ["?test=true&test=false",""])await request("status"+query);
    events.push({route:"files after full check",value:files()});
    if(cmd===reference)assert.deepEqual(files(),[true,false,false,true]);
    for(const name of ["secrets/one","secrets/missing","uninstalled/retired","secrets/absent",
        "secrets/a%2Fb","secrets/constructor","bad.name/one","_/one","constructor/one",
        "secrets/","secrets/%FF","secrets/%zz","%73ecrets/%6Fne","secrets/one/more"])
      await request("profiles/"+name+"/status");
    const api="/v1/profiles/";
    // Only credential routes contribute usage. A decoded name may refer to a
    // legacy entry even if a new profile with that name could not be created.
    for(const name of ["bad.name/a","constructor/a","secrets/%zz","secrets/%FF","secrets/a%2Fb",
        "secrets/constructor","secrets/%20","%73ecrets/%61bsent","secrets/two","secrets/one/extra"])
      await request(api+name+"/credentials?refresh=false","POST");
    const log=new Database(home+"/usage.db",{readonly:true});
    try{
      const rows=log.query("SELECT service,profile,outcome,refreshed FROM events WHERE key_name='manager' ORDER BY rowid").all();
      events.push({route:"remote usage",rows});
    }finally{log.close()}
    for(const name of ["bad.name/a","constructor/a","secrets/%zz","secrets/%FF","secrets/a%2Fb",
        "secrets/one","%73ecrets/%6Fne","secrets/two","uninstalled/retired","secrets/absent","secrets/one/"])
      await request(api+name);
    for(const body of [undefined,null,[],{}, {name:42},{name:"/"},{name:"two"}])
      await request(api+"secrets/one","PATCH",body);
    for(const body of [undefined,null,[],{}, {readOnly:23},{replaceOnly:23},{credentials:[]},
        {credentials:{values:{}},replaceOnly:true}])
      await request(api+"secrets/new","PUT",body);
    for(const id of ["legacy","flag"]){
      await request("profiles/secrets/"+id,"PATCH",{description:" ",readOnly:false});
      await request(api+"secrets/"+id,"PUT",{credentials:{values:{}},readOnly:false});
    }
    for(const name of ["flagged","text","zero","unset"]){
      const route=api+"imported/"+name;
      await request(route,"PUT",{credentials:{updated:true},replaceOnly:true});
      await request(route);
    }
    await request(api+"whatsapp/new","PUT");
    await request(api+"secrets/a%2Fb","PUT",{credentials:{values:{}},replaceOnly:true});
    await request(api+"secrets/constructor","PUT",{credentials:{values:{}}});
    await request(api+"secrets/absent","PATCH",{name:"/"});
    await request(api+"secrets/stray","DELETE");
    const stillStored=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    assert(stillStored.credentials.secrets.stray);
    await request(api+"uninstalled/new","PUT",{credentials:{sample:true}});
    await request(api+"uninstalled/new","PATCH",{name:"changed"});
    await request(api+"uninstalled/changed","DELETE");
    // A remote sign-in reads the old credentials before prompting. The
    // owner can edit, rename or delete that profile while it is waiting.
    const renewal=api+"secrets/renewal",replacement={replaceOnly:true,credentials:{values:{A:"updated"}}};
    await request(renewal,"PUT",{credentials:{values:{A:"original"}}});
    await request(renewal+"/credentials?refresh=false","POST");
    await request("profiles/secrets/renewal","PATCH",{readOnly:true,description:"edited while signing in"});
    assert.equal((await request(renewal,"PUT",replacement)).readOnly,true);
    await request("profiles/secrets/renewal","PATCH",{name:"moved"});
    assert.equal((await request(renewal,"PUT",replacement)).code,"PROFILE_NOT_FOUND");
    const moved=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    assert.equal(moved.credentials.secrets.moved.values.A,"updated");
    assert.equal(moved.config.profiles.secrets.find(p=>p.name==="moved").description,"edited while signing in");
    await request("profiles/secrets/moved","DELETE");
    assert.equal((await request(api+"secrets/moved","PUT",replacement)).code,"PROFILE_NOT_FOUND");
    const one="profiles/secrets/one";
    // A profile write can include metadata from another client. Validate
    // the whole document, then read the fields used for this operation.
    const deep="[".repeat(540)+"0"+"]".repeat(540);
    for(const extra of [deep,"1e400",'"\\udfff"']){
      await request(one,"PATCH",Buffer.from('{"description":" first ","extra":'+extra+'}'));
      await request(one,"PATCH",Buffer.from('{"description":'+extra+',"description":"second","readOnly":true}'));
      await request(one,"PATCH",Buffer.from('{"name":"one","description":'+extra+'}'));
      await request(one,"PATCH",Buffer.from('{"readOnly":'+extra+'}'));
      if(!extra.startsWith('"')){
        await request(one,"PATCH",Buffer.from('{"name":'+extra+'}'));
        await request(one,"PATCH",Buffer.from('{"description":'+extra+'}'));
      }
      await request(api+"secrets/flag","PATCH",Buffer.from('{"name":"flag","extra":'+extra+'}'));
      await request(api+"secrets/flag","PUT",Buffer.from('{"extra":'+extra+',"replaceOnly":true,"credentials":{"values":{"LABEL":"saved"}}}'));
      await request(api+"secrets/flag","PUT",Buffer.from('{"readOnly":'+extra+',"credentials":{"values":{}}}'));
    }
    await request(one,"PATCH",Buffer.from('{"description":"ignored","extra":'+deep+',}'));
    await request(one,"PATCH",Buffer.from('{"description":"ignored"} true'));
    await request(one,"PATCH",Buffer.from(deep));
    await request(api+"secrets/flag","PUT",Buffer.from('{"credentials":{"values":{}},"extra":[0,]}'));
    const afterEdit=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    assert.equal(afterEdit.credentials.secrets.flag.values.LABEL,"saved");
    assert.equal(afterEdit.config.profiles.secrets.find(p=>p.name==="one").description,"second");
    // Send raw bytes to exercise Request.json() rather than the test client's encoder.
    const bom=Buffer.from("\ufeff");
    const patch=Buffer.from(JSON.stringify({description:"with BOM"}));
    assert.equal((await request(one,"PATCH",Buffer.concat([bom,patch]))).description,"with BOM");
    await request(one,"PATCH",Buffer.concat([bom,bom,patch]));
    const malformed=Buffer.concat([Buffer.from('{"description":"start'),Buffer.from([255]),Buffer.from('end"}')]);
    assert.equal((await request(one,"PATCH",malformed)).description,"start\ufffdend");
    await request(one,"PATCH",Buffer.concat([bom,Buffer.from("null")]));
    await request(api+"secrets/flag","PUT",Buffer.from('\ufeff{"credentials":{"values":{}},"replaceOnly":true}'));
    await request(api+"secrets/flag","PATCH",Buffer.from('\ufeff{"name":"flag"}'));
    for(const body of [undefined,null,[],{}, {name:42},{name:""},{name:"/"},{name:"constructor"},
        {name:"two"},{name:"one"},{name:"\uFEFF "},{description:null},
        {description:"\uFEFF"+"😀".repeat(150)+"\uFEFF"},{description:"😀".repeat(150)+"!"},
        {description:"\u0085 Team \u0085"},{description:"\uFEFF"},{readOnly:"true"},{description:"x".repeat(220)},
        {description:"a\nb"},{description:"   Hello   ",readOnly:false},{description:"  "}])
      await request(one,"PATCH",body);
    await request("profiles/secrets/absent","PATCH",{name:"/"});
    await request("profiles/secrets/two","PATCH",{readOnly:true});
    await request(one,"PATCH",Buffer.from('{"name":"new name","readOnly":23,"description":'+deep+'}'));
    await request("profiles");
    await request("profiles/secrets/new%20name/status");
    assert.deepEqual(history(),["new name","two"]);
    await request(api+"secrets/new%20name","PATCH",Buffer.from('{"name":"via-hub","extra":'+deep+'}'));
    assert.deepEqual(history(),["two","via-hub"]);
    await request(api+"secrets/via-hub","PATCH",{name:"new name"});
    for(const name of ["secrets/stray","secrets/two","secrets/two","uninstalled/retired"])
      await request("profiles/"+name,"DELETE");
    await request("profiles");
    const oldSession=cookie;
    await request("logout","POST",{});
    if(cmd===rust)await page(oldSession,"after logout",false);
    await request("session");
    await unlock();
    const beforeLock=cookie;
    await request("lock","POST",{});
    if(cmd===rust)await page(beforeLock,"after lock",false);
    await request("session");
    // Deleting a profile preserves its past usage.
    assert.deepEqual(history(),["new name","two"]);
    const saved=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    assert.equal(saved.credentials.secrets["new name"].values.A,"PRIVATE");
    events.push({route:"vault",profiles:saved.config.profiles,
      keys:saved.config.apiKeys.map((k:any)=>k.allowedProfiles),
      credentials:Object.keys(saved.credentials.secrets).sort()});
    // Compare writes that reached the store, including refused edits.
    // Malformed bodies fail before the audited operation begins.
    assert.doesNotMatch(audit,/PRIVATE|agio1[.]/);
    const writes=audit.split("\n").filter(line=>line.match(/ v1 action=(save|rename|delete) /))
      .map(line=>line.replace(/^.* v1 /,"").replace(/ key=\S+ /," key=ID "));
    assert(writes.some(line=>line.includes("profile=secrets/renewal outcome=profile_not_found")));
    events.push({route:"profile audit",writes});
    return events;
  }finally{
    child.kill();await exit;clearTimeout(timer);rmSync(home,{recursive:true,force:true});
  }
}
const expected=await exercise(reference),actual=await exercise(rust);
assert.equal(actual.length,expected.length);
let failures=0;
for(const [i,event] of expected.entries()){
  try {assert.deepEqual(actual[i],event)}
  catch(e){console.error(i,event.route,String(e).slice(0,500)); failures++;}
}
assert.equal(failures,0);
console.log(expected.length,"dashboard profile comparisons passed");
