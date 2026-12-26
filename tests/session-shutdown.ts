import {strict as assert} from "node:assert";
import {existsSync, readFileSync, readdirSync, rmSync} from "node:fs";
import {holdWriter} from "./hold-writer";

const {AGENTIO_HOME:home, HOME, AGENTIO_PASSPHRASE:passphrase, DAEMON_PID}=process.env;
const record=home+"/daemon.json";
const {url,token,pid}=await Bun.file(record).json();
assert.equal(pid,Number(DAEMON_PID));
assert(pid>1);
const root=home+"/sessions/whatsapp";
const stores=()=>readdirSync(root).sort();
const initial=stores();
assert(initial.length>0);
for(const id of initial)rmSync(root+"/"+id+"/flushed",{force:true});
const unlock=await fetch(url+"/ui/api/unlock",{method:"POST",
  headers:{"content-type":"application/json"},body:JSON.stringify({passphrase})});
assert.equal(unlock.status,200);
await unlock.text();
const path=readFileSync(home+"/vault.path","utf8").trim();
const original=readFileSync(path);
const marker=HOME+"/provisional-logout";
rmSync(marker,{force:true});

// SIGTERM while a phone is linked but the writer is occupied must flush
// existing sessions and roll back the temporary device before exiting.
await holdWriter(home!,async()=>{
  const route=url+"/v1/sessions/whatsapp/pending-save/pair";
  const headers={authorization:"Bearer "+token};
  const start=await fetch(route,{headers,method:"POST",body:JSON.stringify({phone:"+12345673"})});
  assert.equal(start.status,202);
  await start.text();
  let sawCode=false, saving=false;
  for(let i=0;i<100;i++){
    const response=await fetch(route,{headers});
    assert.equal(response.status,200);
    const progress=await response.json();
    if(progress.code)sawCode=true;
    else if(sawCode){
      assert.deepEqual(progress,{state:"waiting"});
      saving=true;
      break;
    }
    await Bun.sleep(75);
  }
  assert(saving);
  const added=stores().filter(id=>!initial.includes(id));
  assert.equal(added.length,1);
  process.kill(pid,"SIGTERM");
  for(let i=0;i<120&&existsSync(record);i++)await Bun.sleep(50);
  assert(!existsSync(record));
  assert.equal(readFileSync(marker,"utf8"),root+"/"+added[0]);
  assert.deepEqual(stores(),initial);
  for(const id of initial)assert(existsSync(root+"/"+id+"/flushed"));
  assert(original.equals(readFileSync(path)));
});
console.log("Shutdown flushed existing devices and rolled back the unsaved link");
