import {strict as assert} from "node:assert";
import {existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/choices-"), phrase="selection fixture password";
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PASSPHRASE:phrase,
 NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_TOKEN:"",TERM:"xterm"});
const rust="./target/release/agentio",bun="bun ../src/index.ts";
const key="ad12".repeat(16);
type Step=[string,string];
async function choose(binary:string,args:string,steps:Step[],success=true,interrupt=false,piped=false){
 const command=binary+" "+args;
 const p=Bun.spawn(["script","-qec",piped?"bash -o pipefail -c '"+command+" | cat'":command,"/dev/null"],{
   env:process.env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:9000});
 let i=0,transcript="",start=0;
 const decoder=new TextDecoder();
 try{
   for await(const part of p.stdout){
     transcript+=decoder.decode(part,{stream:true});
     const clean=transcript.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
     if(i===steps.length||!clean.includes(steps[i][0],start))continue;
     start=clean.length;
     await Bun.sleep(125);
     for(const char of steps[i++][1]){
       p.stdin.write(char);p.stdin.flush();
       await Bun.sleep(32);
     }
   }
   const code=await p.exited;
   assert.equal(i,steps.length,binary+" missing "+steps[i]?.[0]+" "+transcript.slice(-250));
   assert.equal(code,success?0:1,binary+" "+transcript.slice(-400));
   if(binary===rust||piped){
     const hidden=transcript.lastIndexOf("\x1b[?25l");
     assert(hidden>=0&&transcript.lastIndexOf("\x1b[?25h")>hidden,"menu left the terminal cursor hidden");
   }
   if(piped){
     assert.match(transcript,/\x1b\[\d+A/,"menu must move back up through the pipe");
     assert.match(transcript,/\x1b\[(?:0J|2K)/,"menu must clear the old choices");
   }
   if(interrupt)assert.match(transcript,/User force closed the prompt with SIGINT/);
   else if(!success)assert.match(transcript,/At least one option must be selected/);
   return transcript;
 }finally{p.kill()}
}
try{
 const init=Bun.spawnSync([rust,"vault","init","--no-migrate"],{env:process.env});assert.equal(init.exitCode,0,init.stderr.toString());
 const {updateVault}=await import("../../src/vault/vault");
 const names=["first","second","third"];
 await updateVault(v=>{v.config.profiles.notes=names.map(name=>({name}))});
 for(const [index,binary] of [bun,rust].entries()){
   const vault=process.env.AGENTIO_HOME+"/vault.enc";
   const before=readFileSync(vault);
   // The input stays interactive when output is piped back to the terminal.
   for(const [args,label] of [["sql profile add --interactive","Database type"],["reauth","Select profiles to re-authenticate:"]]){
     await choose(binary,args,[[label,"\x1b[B\x03"]],false,true,true);
     // Keep the terminal foreground process group so the producer can read
     // from the PTY. No keystroke should be needed after the consumer exits.
     const command="before=$(stty -g); bash -o pipefail -c '(sleep .05; exec timeout --foreground -k 1 5 "+
       binary+" "+args+") | head -c0'; status=$?; "+(binary===rust?'[ "$(stty -g)" = "$before" ] || exit 99; ':"")+"exit $status";
     const child=Bun.spawn(["script","-qec",command,"/dev/null"],{env:process.env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:8000});
     const output=await new Response(child.stdout).text();
     assert.equal(await child.exited,1,output.slice(-250));
     assert.match(output,/EPIPE/);
     assert(before.equals(readFileSync(vault)));
   }
   await choose(binary,"sql profile add --interactive",[["Database type","\x03"]],false,true);
   await choose(binary,"reauth",[["Select profiles to re-authenticate:","\x03"]],false,true);
   const eof=await choose(binary,"sql profile add --interactive",[["Database type","\x04"]]);
   assert(!eof.includes("Host [")&&!eof.includes("Database file path"));
   const stopped=await choose(binary,"reauth",[["Select profiles to re-authenticate:","\x04"]]);
   assert(!stopped.includes("Skipping notes")&&!stopped.includes("Done."));
   assert(before.equals(readFileSync(vault)));
   for(const [keys,expected] of [["\x1b[1;5B ",["first","third"]],["\x1b[1;2B\x1b[1;2A ",["second","third"]],["2",["first","third"]],["a3",["third"]],["1i",["first"]],["a",[]],
     ["2\x04",["first","third"]],[" \x04",["second","third"]],["\x013",["third"]],
     ["\x1b ",["second","third"]],["2\x1b ",names],
     ["\x1b[b ",["first","third"]],["\x1bOb ",["first","third"]],
     // Linux console F1/F2 are not "toggle all" or a down arrow.
     ["\x1b[[A ",["second","third"]],["\x1b[[B ",["second","third"]],
     ["2\x1b[[A ",names],["\x1b[10B ",["second","third"]],
     ["\x1b[2;5B ",["first","third"]],["\x1bO5B ",["first","third"]],
     ["3\x1b[a ",["first"]],["3\x1bOa ",["first"]],
     ["\x1b2",["first","third"]],["\x1ba2",["second"]],["\x1bi3",["third"]]] as const){
     const result=await choose(binary,"reauth",[["Select profiles to re-authenticate:",keys+"\r"]],!!expected.length);
     assert.deepEqual([...result.matchAll(/Skipping notes \/ (\w+)/g)].map(m=>m[1]),expected);
     if(!expected.length)assert(!result.includes("Done."));
     const completed=result.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"").replace(/[\r\n]/g,"");
     assert(completed.includes("✔ Select profiles to re-authenticate:"+
       expected.map((name,i)=>(i?", ":" ")+"notes / "+name+" (no credentials)").join("")),completed.slice(-300));
   }
   const path=home+"/export"+index;
   const args="vault export --file "+path+" --key "+key;
   const select:Step=["What would you like to export?","sel\r"];
   await choose(binary,args,[select,["Select profiles to export:","\r"]],false);
   assert(!existsSync(path));
   const exported=await choose(binary,args,[select,["Select profiles to export:","31\x1b[[A\r"]]);
   const summary=exported.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
   assert(summary.includes("✔ What would you like to export? Select specific profiles"),summary.slice(-350));
   assert(summary.includes("✔ Select profiles to export: notes: first, notes: third"),summary.slice(-350));
   const snapshot=JSON.parse(await decryptVault(readFileSync(path,"utf8"),key));
   assert.deepEqual(snapshot.config.profiles.notes.map(p=>p.name),["first","third"]);
   // Edit the actual database path using rxvt word navigation and deletion.
   const db=home+"/db"+index+".v2sqlite.ok";
   const editPath=home+"/db"+index+".sqlite\x1bOdv2\x1bOc.bad\x1bOd\x1b[3^\x7f\x1b[7$\x1b[8$.o"+
     "\x1b[7;2$X\x1b[7;1$\x1b[3;2$\x1b[8;2$k";
   const edited=await choose(binary,"sql profile add --interactive --profile test"+index,
     [["Database type","s\x1b[[BQl\r"],["Database file path",editPath+"\x02\x0c\x06\x1b[[A\x1b[[B\x1b[[C\x1b[[D\x1b[[E\r"]]);
   assert.match(edited,/\x1b\[1;1H\x1b\[0J[^\n]*Database file path/,"Ctrl+L must clear and redraw the question");
   assert(edited.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"").includes("✔ Database type SQLite"));
   assert(existsSync(db));
   const query=Bun.spawnSync([rust,"sql","query","SELECT 42 AS n","--profile","test"+index],{env:process.env});
   assert.equal(query.exitCode,0);
   assert.match(query.stdout.toString(),/"n": 42/);
   // Setup and a later process must agree on SQLite's file mode.
   const profile="existing"+index;
   await choose(binary,"sql profile add --interactive --profile "+profile,
     [["Database type","3\r"],["Database file path",db+"??mode=ro\r"]]);
   for(const client of [[rust],["bun","../src/index.ts"]]){
     const sql=(query:string)=>Bun.spawnSync([...client,"sql","query",query,"--profile",profile],{env:process.env});
     assert.equal(sql("SELECT 1").exitCode,0);
     const write=sql("CREATE TABLE unexpected (id INTEGER)");
     assert.notEqual(write.exitCode,0);
     assert.match(write.stderr.toString(),/readonly database/i);
   }
   console.log(binary,"verified checkbox shortcuts, empty selection, selective export and SQLite setup by name");
 }
 // Object.entries enumerates array-index service names first, even if an
 // older vault stored them after ordinary names. Row numbers select secrets.
 const file=process.env.AGENTIO_HOME+"/vault.enc";
 const raw='{"version":1,"config":{"profiles":{"notes":["work"],"10":["ten"],"02":["leading"],"2":["two"]}},"credentials":{"notes":{"work":{"value":"fixture"}},"10":{"ten":{"value":"ten"}},"2":{"two":{"value":"two"}}}}';
 writeFileSync(file,await encryptVault(raw,phrase));
 for(const [index,binary] of [bun,rust].entries()){
   const out=home+"/numbered"+index;
   await choose(binary,"vault export --file "+out+" --key "+key,[
     ["What would you like to export?","\x1b[b\x1b2\r"],["Select profiles to export:","14\r"]]);
   const selected=JSON.parse(await decryptVault(readFileSync(out,"utf8"),key));
   assert.deepEqual(selected.config.profiles,{"2":["two"],"02":["leading"]},binary);
   assert.deepEqual(selected.credentials,{"2":{two:{value:"two"}}},binary);
 }
 // String iteration must not split an emoji into two numbered rows.
 const characters={version:1,config:{profiles:{notes:"x🦀é",secrets:["last"]}},
   credentials:{notes:{x:{label:"excluded"},"🦀":{label:"selected"}},secrets:{last:{label:"last"}}}};
 writeFileSync(file,await encryptVault(JSON.stringify(characters),phrase));
 for(const [index,binary] of [bun,rust].entries()){
   const out=home+"/characters"+index;
   await choose(binary,"vault export --file "+out+" --key "+key,[
     ["What would you like to export?","2\r"],["Select profiles to export:","24\r"]]);
   const selected=JSON.parse(await decryptVault(readFileSync(out,"utf8"),key));
   assert.deepEqual(selected.config.profiles,{notes:["🦀"],secrets:["last"]},binary);
   assert.deepEqual(selected.credentials,{notes:{"🦀":{label:"selected"}},secrets:{last:{label:"last"}}},binary);
 }
 // Selecting a non-string profile must preserve the original entry and
 // include only the selected grant, even when the label also exists as text.
 const typed={version:1,config:{profiles:{notes:["42",{name:42,readOnly:true},"other"]}},
   credentials:{notes:{"42":{value:"selected"},other:{value:"excluded"}}}};
 writeFileSync(file,await encryptVault(JSON.stringify(typed),phrase));
 for(const [index,binary] of [bun,rust].entries()){
   const out=home+"/typed"+index;
   await choose(binary,"vault export --file "+out+" --key "+key,[
     ["What would you like to export?","sel\r"],["Select profiles to export:","2\r"]]);
   const selected=JSON.parse(await decryptVault(readFileSync(out,"utf8"),key));
   assert.deepEqual(selected.config.profiles,{notes:[typed.config.profiles.notes[1]]});
   assert.deepEqual(selected.credentials,{notes:{"42":{value:"selected"}}});
   // Boot a clean vault in the other implementation from the selected rows.
   const dest=home+"/restore"+index;
   const importer=index===0?[rust]:["bun","../src/index.ts"];
   const restored=Bun.spawnSync([...importer,"vault","import",out,"--key",key],{
     env:{...process.env,HOME:dest,AGENTIO_HOME:dest},stdin:"ignore",timeout:12000});
   assert.equal(restored.exitCode,0,restored.stderr.toString());
   const target=readFileSync(dest+"/vault.path","utf8").trim();
   assert.deepEqual(JSON.parse(await decryptVault(readFileSync(target,"utf8"),phrase)),selected);
 }
}finally{rmSync(home,{recursive:true,force:true})}
