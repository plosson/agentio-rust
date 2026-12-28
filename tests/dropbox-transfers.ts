import assert from "node:assert/strict";
import {randomBytes} from "node:crypto";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
import catalog from "../catalog.json";
import {withDashboard} from "./with-dashboard";

const https=process.argv.includes("--https");
assert(existsSync("/.dockerenv")&&(https||process.env.RUST_TEST_BIN));
const tls=https?{key:Bun.file(process.env.HOME+"/server.key"),cert:Bun.file(process.env.HOME+"/server.pem")}:undefined;
const home=mkdtempSync("/tmp/dbx-files-"),phrase="temporary Dropbox fixture passphrase";
const payload=randomBytes(128*1024+53),input=home+"/input.bin",output=home+"/output.bin";
const folder="/Équipe",file=folder+"/notes 🌲.bin",copy=folder+"/copy.bin",moved=folder+"/final.bin";
const clients=[["bun","../src/index.ts"],["./target/release/agentio"]];
const profiles=[{name:"reader",readOnly:true},{name:"writer",readOnly:false}];
const credentials=Object.fromEntries(profiles.map(({name})=>[name,{
  appKey:"fixture",accessToken:"fixture-"+name,refreshToken:"fixture-renew",expiryDate:Date.now()+3600000
}]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{dropbox:profiles}},
  credentials:{dropbox:credentials}}),phrase);
const files=new Map<string,Buffer>();
const calls:any[]=[];
let malformedPath=false;
function metadata(path:string){
  return {".tag":path===folder?"folder":"file",name:path.split("/").at(-1),id:"id:5",path_display:path,
    size:files.get(path)?.length,rev:"rev1",server_modified:"2026-03-01T10:00:00Z"};
}
const server=Bun.serve({hostname:"127.0.0.1",port:https?443:0,tls,async fetch(req){
  const u=new URL(req.url);
  if(https)assert(["api.dropboxapi.com","content.dropboxapi.com"].includes(u.hostname));
  const route=(u.hostname==="content.dropboxapi.com"?"/content":"")+u.pathname;
  const header=req.headers.get("Dropbox-API-Arg");
  const args=header?JSON.parse(header):await req.json();
  const data=header?Buffer.from(await req.arrayBuffer()):null;
  calls.push([route,req.method,req.headers.get("authorization"),args,data?.length]);
  const path=args?.path;
  const missing=()=>Response.json({error_summary:"path/not_found/..."},{status:409});
  switch(route){
    case "/2/users/get_current_account":return Response.json({name:{display_name:"Test User"},account_id:"owner",
      email:"user@example.org",email_verified:true,country:"BE",account_type:{".tag":"basic"}});
    case "/2/files/create_folder_v2":return Response.json({metadata:metadata(path)});
    case "/content/2/files/upload":
      files.set(path,data!);
      return Response.json(metadata(path));
    case "/2/files/get_metadata":
      if(!files.has(path))return missing();
      return Response.json(malformedPath?{...metadata(path),path_display:{toString:null}}:metadata(path));
    case "/2/files/list_folder":return Response.json({entries:[],cursor:"next",has_more:true});
    case "/2/files/list_folder/continue":return Response.json({entries:[...files.keys()].map(metadata),has_more:false});
    case "/2/files/search_v2":return Response.json({matches:[...files.keys()].map(key=>({metadata:{metadata:metadata(key)}}))});
    case "/2/files/copy_v2":
    case "/2/files/move_v2":
      if(!files.has(args.from_path))return missing();
      files.set(args.to_path,files.get(args.from_path)!);
      if(route.endsWith("move_v2"))files.delete(args.from_path);
      return Response.json({metadata:metadata(args.to_path)});
    case "/2/sharing/create_shared_link_with_settings":return Response.json({url:"https://example.org/shared"});
    case "/2/files/get_temporary_link":return Response.json({link:"https://example.org/temp",metadata:metadata(path)});
    case "/content/2/files/download":return files.has(path)?new Response(files.get(path)):missing();
    case "/2/files/delete_v2":{
      const entry=metadata(path);
      return files.delete(path)?Response.json({metadata:entry}):missing();
    }
    default:return new Response("Unexpected fixture request",{status:404});
  }
}});
const steps=[
  ["account"],["mkdir",folder],["put",input,"--path",file],["list",folder],["get",file],
  ["search","--query","notes"],["copy",file,copy],["move",copy,moved],["link",moved],
  ["link",moved,"--temporary"],["download",moved,"--output",output],["delete",moved,"--force"]
];
const commands=catalog.docs.commands.filter(c=>c.group==="service"&&c.command.startsWith("agentio dropbox "));
assert.deepEqual(new Set(steps.map(([op])=>"agentio dropbox "+op)),new Set(commands.map(c=>c.command)));

async function exercise(daemon:string[]|null,native:boolean){
  const dir=mkdtempSync(home+"/vault-"),vault=dir+"/vault.enc";
  writeFileSync(vault,seed,{mode:0o600});
  writeFileSync(dir+"/vault.path",vault);
  const owner={...process.env,HOME:dir,AGENTIO_HOME:dir,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  files.clear();
  rmSync(output,{force:true});
  async function run(base=""){
    const url=base?new URL(base).origin:"";
    let token="";
    if(daemon){
      const key=Bun.spawnSync([...daemon,"key","create","fixture","--url",url,"--profiles","dropbox/reader,dropbox/writer",
        "--requests-per-minute","unlimited"],{env:owner,stdin:"ignore",timeout:12000});
      assert.equal(key.exitCode,0,key.stderr.toString());
      token=key.stdout.toString().trim();
      assert(token);
    }
    const client=daemon?{...owner,HOME:dir+"/client",AGENTIO_HOME:dir+"/client",AGENTIO_TOKEN:token,AGENTIO_PASSPHRASE:""}:owner;
    const results=[];
    async function invoke(step:string[],profile:string,success=true,answer=""){
      const args=["dropbox",...step,"--profile",profile];
      const cmd=https?[...clients[Number(native)],...args]:native?[process.env.RUST_TEST_BIN!,"--exact","dropbox::comparison::signin_cli","--ignored","--nocapture"]:
        ["bun","--preload","./tests/dropbox-signin-preload.ts","../src/index.ts",...args];
      const child=Bun.spawn(cmd,{env:https?client:{...client,DROPBOX_ARGS:JSON.stringify(args),DROPBOX_FIXTURE:server.url.origin,
        DROPBOX_HUB_FIXTURE:url},stdout:"pipe",stderr:"pipe",stdin:answer?Buffer.from(answer):"ignore",timeout:12000});
      const [code,stdout,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
      const out=native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
      assert(![token,"fixture-reader","fixture-writer","fixture-renew"].some(v=>v&&(stdout+err).includes(v)));
      assert.equal(code===0,success,args.join(" ")+" "+out+err);
      for(const call of calls)assert.equal(call[2],"Bearer fixture-"+profile);
      results.push({step,profile,code,out,err,requests:calls.splice(0)});
      return results.at(-1)!.requests;
    }
    for(const step of steps){
      const write=["mkdir","put","copy","move","delete","link"].includes(step[0])&&!step.includes("--temporary");
      if(write)assert.deepEqual(await invoke(step,"reader",false),[]);
      const trace=await invoke(step,write?"writer":"reader");
      assert(trace.length);
      if(step[0]==="put")assert.deepEqual(files.get(file),payload);
      if(step[0]==="download")assert.deepEqual(readFileSync(output),payload);
    }
    assert.deepEqual([...files.keys()],[file]);
    assert.equal((await invoke(["download",moved,"--output",output],"reader",false)).length,1);
    assert.deepEqual(readFileSync(output),payload);
    malformedPath=true;
    try{
      const trace=await invoke(["delete",file],"writer",false,"yes\n");
      assert.deepEqual(trace.map(call=>call[0]),["/2/files/get_metadata"]);
      assert.deepEqual(files.get(file),payload);
    }finally{malformedPath=false}
    for(const answer of ["no\n"," YES \n"]){
      const trace=await invoke(["delete",file],"writer",true,answer);
      const accepted=answer.includes("YES");
      assert.equal(files.has(file),!accepted);
      assert.deepEqual(trace.map(call=>call[0]),accepted?
        ["/2/files/get_metadata","/2/files/delete_v2"]:["/2/files/get_metadata"]);
    }
    assert(!existsSync(dir+"/client/vault.path"));
    return results;
  }
  return daemon?withDashboard(daemon,run,owner):run();
}
try{
  writeFileSync(input,payload);
  for(const daemon of [null,...clients]){
    const reference=await exercise(daemon,false);
    const actual=await exercise(daemon,true);
    for(const [index,result] of actual.entries())assert.deepEqual(result,reference[index]);
  }
  console.log("Dropbox matched 72 successful operations, 12 prompted deletions or cancellations, 6 malformed path refusals, 36 read-only refusals and 6 missing downloads locally and across both hubs");
}finally{
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
