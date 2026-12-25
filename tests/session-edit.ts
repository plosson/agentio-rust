import assert from "node:assert/strict";
import {existsSync,readdirSync,readFileSync,unlinkSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const {HOME,AGENTIO_HOME,MANAGER,AGENTIO_PASSPHRASE}=process.env;
const {url,token}=await Bun.file(AGENTIO_HOME+"/daemon.json").json();
const root=AGENTIO_HOME+"/sessions/whatsapp";
const stores=()=>readdirSync(root).sort();
const logged=HOME+"/logged-out";
const cli=(args:string[],remote=false,ok=true)=>{
  const env=remote?{...process.env,AGENTIO_TOKEN:MANAGER,AGENTIO_HOME:HOME+"/remote"}:{...process.env};
  const r=Bun.spawnSync([HOME+"/agentio",...args],{env,timeout:6000});
  assert.equal(r.exitCode===0,ok,args.join(" ")+" "+r.stderr);
  return r.stdout.toString();
};
function removed(before:string[]){
  const after=stores();
  assert.equal(after.length,before.length-1);
  const old=before.find(id=>!after.includes(id));
  assert(old);
  assert.equal(readFileSync(logged,"utf8"),root+"/"+old);
  unlinkSync(logged);
}
const before=stores();
const headers={authorization:"Bearer "+token};
// The local token is the owner, but it cannot create a session by PUT
// or invoke a private worker method. Invalid tokens must still fail first.
for(const [method,path,status] of [["DELETE","profiles/secrets/demo",404],["PUT","profiles/whatsapp/demo",400],["POST","sessions/whatsapp/demo/logout",404]] as const){
  for(const valid of [true,false]){
    const r=await fetch(url+"/v1/"+path,{method,headers:valid?headers:{authorization:"Bearer invalid"},body:method==="DELETE"?undefined:"{}"});
    assert.equal(r.status,valid?status:401,path);
  }
}
cli(["profile","rename","whatsapp","background","demo"],false,false);
const markers=before.map(id=>root+"/"+id+"/flushed");
for(const file of markers)if(existsSync(file))unlinkSync(file);
cli(["profile","rename","whatsapp","background","renamed"]);
const flushed=markers.filter(existsSync);
assert.equal(flushed.length,1,"renaming must wait for the previous worker to flush");
const firstPid=readFileSync(flushed[0],"utf8");
assert.match(cli(["profile","list","whatsapp"],true),/renamed \[read-only\]/);
cli(["whatsapp","profile","rename","--profile","renamed","--to","other"],true);
assert.deepEqual(stores(),before);
assert.notEqual(readFileSync(flushed[0],"utf8"),firstPid,"remote rename must flush the replacement worker");
assert(!existsSync(logged));
assert.match(cli(["whatsapp","contacts","--profile","other"]),/Demo/);
cli(["whatsapp","profile","remove","--profile","other"]);
removed(before);
assert(!cli(["profile","list","whatsapp"],true).includes("other"));
const left=stores();
const unlock=await fetch(url+"/ui/api/unlock",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({passphrase:AGENTIO_PASSPHRASE})});
assert.equal(unlock.status,200);
const cookie=unlock.headers.get("set-cookie")!.split(";")[0];
for(const [method,id] of [["PATCH","+12345678-2"],["DELETE","dashboard"]]){
  const res=await fetch(url+"/ui/api/profiles/whatsapp/"+encodeURIComponent(id),{
    method,headers:{cookie,"content-type":"application/json"},body:method==="PATCH"?JSON.stringify({name:"dashboard"}):undefined
  });
  assert.equal(res.status,method==="PATCH"?200:204,await res.text());
}
removed(left);
console.log("Session rename, scope migration, worker logout and encrypted directory removal passed");
