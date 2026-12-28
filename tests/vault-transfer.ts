import {nestedMetadata} from "./nested-json";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const base=mkdtempSync("/tmp/vault-transfer-");
const pw="synthetic vault transfer fixture",key="a3".repeat(32);
const encrypted=(v:unknown)=>encryptVault(JSON.stringify(v),key);
const seed={version:1,config:{profiles:{secrets:["demo"],notes:["local"]},extra:"preserved"},
  credentials:{secrets:{demo:{values:{}}},notes:{local:{label:"here"}}}};
let checks=0;
async function exercise(binary:string[],home:string){
  const env={...process.env,HOME:home,AGENTIO_HOME:home,NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",
    AGENTIO_PASSPHRASE:pw,AGENTIO_KEY:key};
  const vault=home+"/vault.enc",out=home+"/export.enc";
  const bytes=()=>readFileSync(vault,"utf8");
  const read=async()=>JSON.parse(await decryptVault(bytes(),pw));
  const results:Record<string,unknown>={};
  async function run(label:string,args:string[],input?:unknown){
    const before=existsSync(vault)?bytes():null;
    const child=Bun.spawnSync([...binary,...args],{env:{...env,AGENTIO_CONFIG:input===undefined?"":await encrypted(input)},stdin:"ignore",timeout:12000});
    assert.notEqual(child.exitCode,null);
    const normalize=(s:Buffer)=>s.toString().replaceAll(home,"HOME").replaceAll(key,"KEY");
    results[label]={code:child.exitCode,out:normalize(child.stdout),err:normalize(child.stderr),changed:before!==bytes()};
    if(child.exitCode!==0)assert.equal(before===bytes(),true,label);
  }
  await run("bootstrap",["vault","import","--merge"],seed);
  assert.deepEqual(await read(),seed);
  writeFileSync(out,"\uFEFF"+await encrypted(seed)+"\r\n");
  await run("import BOM",["vault","import",out,"--merge"]);
  assert.deepEqual(await read(),seed);
  rmSync(out);
  // Number spelling and integer-index key order disappear in JSON.stringify.
  // Importing the same data must not rotate the ciphertext on disk.
  const snapshot={...seed,credentials:{secrets:{demo:{values:{},expires:123,zero:0,ids:{"2":"two","10":"ten"}}}}};
  const normal=JSON.stringify(snapshot);
  for(const [label,source] of [
    ["decimal",normal.replace('"expires":123','"expires":123.0')],
    ["exponent",normal.replace('"expires":123','"expires":1.23e2')],
    ["signed zero",normal.replace('"zero":0','"zero":-0.0')],
    ["index order",normal.replace('"2":"two","10":"ten"','"10":"ten","2":"two"')],
  ]){
    writeFileSync(vault,await encryptVault(source,pw));
    await run("equivalent "+label,["vault","import"],snapshot);
    assert.equal(JSON.stringify(await read()),normal);
  }
  writeFileSync(vault,await encryptVault(normal,pw));
  await run("changed number",["vault","import"],{...snapshot,credentials:{secrets:{demo:{...snapshot.credentials.secrets.demo,expires:124}}}});
  assert.equal((await read()).credentials.secrets.demo.expires,124);
  writeFileSync(vault,await encryptVault(JSON.stringify(seed),pw));
  // Accept equivalent JSON numbers, while refusing strings and other versions.
  const numeric=(token:string)=>JSON.stringify(seed).replace('"version":1','"version":'+token);
  writeFileSync(vault,await encryptVault(numeric("1.0"),pw));
  await run("decimal version",["profile","list"]);
  writeFileSync(vault,await encryptVault(JSON.stringify(seed),pw));
  writeFileSync(out,await encryptVault(numeric("1e0"),key));
  await run("exponent version",["vault","import",out,"--merge"]);
  rmSync(out);
  await run("same rename",["profile","rename","secrets","demo","demo"]);
  await run("same metadata",["secrets","profile","update","--profile","demo","--no-read-only"]);
  await run("same credentials",["secrets","profile","add","--profile","demo"]);
  const reversed={version:1,config:{profiles:{notes:["local"],secrets:["demo"]}},credentials:seed.credentials};
  await run("replace order",["vault","import"],reversed);
  results.order=Object.keys((await read()).config.profiles);
  await run("replace unchanged",["vault","import"],reversed);
  const added={version:1,config:{profiles:{unused:null,notes:["local",{name:"other",readOnly:true},"other"],empty:[]}},
    credentials:{empty:{},notes:{local:{label:"ignored"},other:{label:"new"}}}};
  await run("merge",["vault","import","--merge"],added);
  results.merged=await read();
  await run("merge unchanged",["vault","import","--merge"],added);
  const legacy={version:1,config:{profiles:{notes:null,secrets:["missing","demo"]}},credentials:{notes:null,secrets:{demo:null}}};
  writeFileSync(vault,await encryptVault(JSON.stringify(legacy),pw));
  await run("legacy merge",["vault","import","--merge"],seed);
  results.legacy=await read();
  const values={empty:"",off:false,zero:0,absent:null,valid:{},populated:{label:"sample",ratio:1e-7,ids:{"2":"two","10":"ten"}}};
  const data={version:1,config:{profiles:{secrets:Object.keys(values)}},credentials:{secrets:values}};
  const raw=JSON.stringify(data).replace('"2":"two","10":"ten"','"10":"ten","2":"two"');
  writeFileSync(vault,await encryptVault(raw,pw));
  const exportArgs=["vault","export","--all","--file",out,"--key",key];
  await run("filtered export",exportArgs);
  const portable=await decryptVault(readFileSync(out,"utf8"),key);
  results.exported=JSON.parse(portable);
  assert.equal(portable,JSON.stringify(results.exported));
  Object.assign(data.config.profiles,{notes:null});
  writeFileSync(vault,await encryptVault(JSON.stringify(data),pw));
  await run("null list export",exportArgs);
  for(const version of [undefined,"unsupported","1",1.5,2,null,{invalid:true},[2,null,3]])await run("version "+version,["vault","import"],{...seed,version});
  const keep={id:"limited",allowedProfiles:["notes/local","secrets/demo"]};
  const incoming={version:1,config:{profiles:{secrets:["demo"]}},credentials:{secrets:seed.credentials.secrets}};
  for(const [label,key] of [["wildcard",{allowedProfiles:"*"}],["missing",{}],["invalid",{allowedProfiles:false}]] as const){
    const current={...seed,config:{...seed.config,apiKeys:[keep,key]}};
    writeFileSync(vault,await encryptVault(JSON.stringify(current),pw));
    await run("replace scopes "+label,["vault","import"],incoming);
    const saved=await read();
    if(label==="wildcard"){
      assert.deepEqual(saved.config.apiKeys,[{id:"limited",allowedProfiles:["secrets/demo"]},key]);
    }else assert.deepEqual(saved,current);
  }
  for(const [label,list] of Object.entries({off:false,zero:0,empty:"",number:2,object:{},nested:[null]})){
    for(const mode of ["merge","replace","remove"]){
      const profiles=mode==="remove"?{...seed.config.profiles,unused:list}:seed.config.profiles;
      const current={...seed,config:{...seed.config,profiles,apiKeys:[keep]}};
      writeFileSync(vault,await encryptVault(JSON.stringify(current),pw));
      const id=mode+" list "+label;
      const input={...incoming,config:{profiles:{secrets:list}},credentials:{notes:{other:{label:"added"}}}};
      if(mode==="remove")await run(id,["profile","remove","notes","local"]);
      else await run(id,["vault","import",...(mode==="merge"?["--merge"]:[])],input);
      results[id+" data"]=await read();
    }
  }
  for(const [label,list] of Object.entries({off:false,zero:0,empty:"",number:2,object:{},nested:[null]})){
    const current={...seed,config:{profiles:{...seed.config.profiles,unused:list}}};
    writeFileSync(vault,await encryptVault(JSON.stringify(current),pw));
    writeFileSync(out,"existing data");
    await run("export list "+label,exportArgs);
    const contents=readFileSync(out,"utf8");
    results["exported "+label]=contents==="existing data"?contents:JSON.parse(await decryptVault(contents,key));
  }
  await run("null credentials",["vault","import","--merge"],{...incoming,credentials:{secrets:null}});
  // A string list iterates by Unicode code point. Export preserves repeated
  // rows, while a merge adds each new name once and keeps existing grants.
  const chars={version:1,config:{profiles:{notes:"x🦀xxé"}},
    credentials:{notes:{x:{label:"incoming"},"🦀":{label:"selected"},other:{label:"unused"}}}};
  writeFileSync(vault,await encryptVault(JSON.stringify(chars),pw));
  await run("string list export",exportArgs);
  const exported=JSON.parse(await decryptVault(readFileSync(out,"utf8"),key));
  assert.deepEqual(exported.config.profiles.notes,["x","🦀","x","x","é"]);
  assert.deepEqual(Object.keys(exported.credentials.notes),["x","🦀"]);
  const kept={version:1,config:{profiles:{notes:["x"]}},credentials:{notes:{x:{label:"kept"}}}};
  writeFileSync(vault,await encryptVault(JSON.stringify(kept),pw));
  await run("string list merge",["vault","import","--merge"],chars);
  const merged=await read();
  assert.deepEqual(merged.config.profiles.notes,["x","🦀","é"]);
  assert.equal(merged.credentials.notes.x.label,"kept");
  results.stringMerge=merged;
  for(const present of [false,true]){
    const bad={version:1,config:{profiles:{notes:[{name:[{toString:false}]}]}},credentials:present?{notes:{}}:{}};
    writeFileSync(vault,await encryptVault(JSON.stringify(bad),pw));
    writeFileSync(out,"existing data");
    await run("unprintable label "+present,exportArgs);
    if(present)assert.equal(readFileSync(out,"utf8"),"existing data");
    else assert.deepEqual(JSON.parse(await decryptVault(readFileSync(out,"utf8"),key)),bad);
  }
  const local={...seed,config:{...seed.config,apiKeys:[keep],profiles:{secrets:[{name:"demo",readOnly:true}]}},
    credentials:{secrets:{demo:false,second:null,third:0}}};
  writeFileSync(vault,await encryptVault(JSON.stringify(local),pw));
  await run("partial credentials",["vault","import","--merge"],{...incoming,
    config:{extra:"ignored",apiKeys:[],profiles:{secrets:["demo","second","third","fourth"]}},
    credentials:{secrets:{demo:{},second:{},third:{},fourth:{}}}});
  results.partial=await read();
  // Imported labels retain their JSON type. The credential map uses text
  // keys even when the profile index contains non-string or missing names.
  const mixed={version:1,config:{profiles:{secrets:[
    {name:42,description:"number"},"42",{name:false},{name:null},{},{name:["team"]},{name:{id:1}}
  ]}},credentials:{secrets:Object.fromEntries(["42","false","null","undefined","team","[object Object]"]
    .map(label=>[label,{values:{LABEL:label}}]))}};
  const original={...seed,config:{...seed.config,profiles:{secrets:[{name:42,readOnly:true},{name:null},{name:["team"]}]},
    apiKeys:[{...keep,allowedProfiles:["secrets/42","secrets/null","secrets/undefined","notes/local"]}]},
    credentials:{secrets:{"42":{values:{LABEL:"existing"}}}}};
  for(const merge of [false,true]){
    const label=merge?"typed merge":"typed replace";
    writeFileSync(vault,await encryptVault(JSON.stringify(original),pw));
    await run(label,["vault","import",...(merge?["--merge"]:[])],mixed);
    results[label+" data"]=await read();
  }
  writeFileSync(vault,await encryptVault(JSON.stringify(mixed),pw));
  writeFileSync(out,"existing data");
  await run("typed export",exportArgs);
  const typed=readFileSync(out,"utf8");
  results["typed contents"]=typed==="existing data"?typed:JSON.parse(await decryptVault(typed,key));
  const deep={...seed,credentials:{...seed.credentials,secrets:{demo:{values:{sample:"test"},extra:nestedMetadata}}}};
  await run("nested import",["vault","import"],deep);
  assert.deepEqual((await read()).credentials.secrets.demo.extra,nestedMetadata);
  await run("nested select",["vault","set",vault]);
  await run("nested reopen",["secrets","get","sample","--profile","demo"]);
  await run("nested export",exportArgs);
  assert.deepEqual(JSON.parse(await decryptVault(readFileSync(out,"utf8"),key)).credentials.secrets.demo.extra,nestedMetadata);
  return results;
}
try{
  const bun=await exercise(["bun","../src/index.ts"],base+"/bun");
  const rust=await exercise(["./target/release/agentio"],base+"/rust");
  let failures=0;
  for(const [label,expected] of Object.entries(bun)){
    checks++;
    try{assert.deepEqual(rust[label],expected)}catch(e){failures++;console.error(label,String(e).slice(0,320))}
  }
  assert.equal(failures,0);
  console.log(checks+" vault transfer and unchanged-write comparisons passed");
}finally{rmSync(base,{recursive:true,force:true})}
