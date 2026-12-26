import {strict as assert} from "node:assert";
import {Database} from "bun:sqlite";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
import {createConnection} from "node:net";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {createInterface} from "node:readline";

assert(existsSync("/.dockerenv"));
const rust="./target/release/agentio";
const passphrase="temporary usage history fixture";

// Send separate field lines. Fetch would combine them on the client.
async function repeated(url:string,token:string){
  const {hostname,port}=new URL(url);
  const socket=createConnection({host:hostname,port:Number(port)});
  socket.setTimeout(5000,()=>socket.destroy(Error("credential request timed out")));
  try{
    await once(socket,"connect");
    socket.write([
      "POST /v1/profiles/secrets/one/credentials HTTP/1.1","Host: "+hostname+":"+port,
      "Authorization: Bearer "+token,"Content-Length: 0","Connection: close",
      "X-Agentio-Command: secrets list","x-agentio-command: secrets get",
      "X-Agentio-Host: first","X-Agentio-Host: second",
      "X-Agentio-Version: 1.2.3","x-agentio-version: 4.5.6","",""
    ].join("\r\n"));
    let reply="";
    for await(const chunk of socket)reply+=chunk.toString();
    assert.match(reply.split("\r\n")[0],/^HTTP\/1\.1 200 /);
  }finally{socket.destroy()}
}

async function exercise(cmd:string[]){
  const home=mkdtempSync("/tmp/usage-rename-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:passphrase,
    AGENTIO_TOKEN:"",AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  function cli(...args:string[]){
    const child=Bun.spawnSync([rust,...args],{env,timeout:10000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  cli("vault","init","--no-migrate");
  for(const name of ["one","taken"])cli("secrets","profile","add","--profile",name);
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  const timer=setTimeout(()=>child.kill("SIGKILL"),30000);
  child.stderr!.resume();
  try{
    const {url}=JSON.parse((await once(lines,"line"))[0]);
    const token=cli("key","create","manager","--url",url,"--profiles","secrets/one","--can-manage-profiles");
    const login=await fetch(url+"/ui/api/unlock",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({passphrase})});
    assert.equal(login.status,200);
    const cookie=login.headers.get("set-cookie")!.split(";")[0];
    const headers={authorization:"Bearer "+token,"content-type":"application/json",
      "x-agentio-command":"secrets list","x-agentio-host":"desk","x-agentio-version":"1.2.3"};
    const read=async(name:string)=>fetch(url+"/v1/profiles/secrets/"+encodeURIComponent(name)+"/credentials",{method:"POST",headers});
    const rename=async(from:string,name:string,admin=false)=>fetch(url+(admin?"/ui/api":"/v1")+"/profiles/secrets/"+encodeURIComponent(from),{
      method:"PATCH",headers:admin?{cookie,"content-type":"application/json"}:headers,body:JSON.stringify({name})});
    await repeated(url,token);
    assert.equal((await read("one")).status,200);
    const db=new Database(home+"/usage.db",{readonly:true});
    try{
      const history=()=>db.query("SELECT service,profile,command,host,key_name,version,outcome FROM events ORDER BY rowid").all();
      const before=history();
      assert.equal(before.length,2);
      assert.equal((await rename("one","taken")).status,400);
      assert.deepEqual(history(),before);
      assert.equal((await rename("one","work + café")).status,200);
      assert.deepEqual(history(),before.map(row=>({...row,profile:"work + café"})));
      assert.equal((await read("work + café")).status,200);
      assert.equal((await rename("work + café","final",true)).status,200);
      assert.equal((await read("final")).status,200);
      const rows=history();
      assert.equal(rows.length,4);
      assert(rows.every(row=>row.profile==="final"&&row.outcome==="ok"));
      return rows;
    }finally{db.close()}
  }finally{
    child.kill();await exit;clearTimeout(timer);lines.close();rmSync(home,{recursive:true,force:true});
  }
}
const expected=await exercise(["bun","../src/index.ts"]);
assert.deepEqual(await exercise([rust]),expected);
console.log("Remote and dashboard renames preserved scoped access and matched Bun usage history");
