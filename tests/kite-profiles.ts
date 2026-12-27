import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const phrase="temporary Kite approval fixture";
const profiles=[{name:"reader",readOnly:true,description:"View"},{name:"writer",description:"Edit"}];
import catalog from "../catalog.json";

const reads=[
  "get art_a --out FILE","versions list art_a","versions get art_a 1 --out FILE",
  "canvas get art_b --out FILE","canvas outline art_b","canvas image art_b --out FILE",
  "canvas versions list art_b","canvas versions get art_b 1 --out FILE",
  "views","list","organize","workspaces list","share show art_a","comments list art_a"
];
const writes=[
  "publish SOURCE --title Hello --description Sample --summary Hello","canvas create - --description Board",
  'canvas ops art_b --base-version 4 --ops [{"op":"delete","id":"n"}]',"canvas add art_b --text Hello",
  "canvas update art_b n --text Edited","canvas move art_b n 12 13","canvas resize art_b n 320 140",
  "canvas delete art_b n","canvas connect art_b n m --label next","canvas theme art_b --from -",
  "canvas disconnect art_b edge1","canvas restore art_b 1","delete art_a --confirm",
  "describe art_a --title New","move art_a team","workspaces create Team --description Notes",
  "share add art_a a@example.test","share remove art_a a@example.test","share public art_a",
  "share private art_a","share expiry art_a 12h","comments add art_a --body Hello",
  "comments reply thr_1 --body Hello","comments resolve thr_1","comments reopen thr_1"
];
const names=catalog.docs.commands.filter(c=>c.group==="service"&&c.command.startsWith("agentio kite "))
  .map(c=>c.command).sort((a,b)=>b.length-a.length);
assert.deepEqual(new Set([...reads,...writes].map(step=>names.find(n=>("agentio kite "+step+" ").startsWith(n+" ")))),new Set(names));

const calls:{method:string,path:string,body:unknown,auth:string|null}[]=[];
const board={nodes:[],edges:[]};
let count=0;
const comment={id:"co_1",author:{email:"reader@example.test"},body:"Hello",createdAt:"now",mentions:["someone"]};
const thread={id:"thr_1",comments:[comment],anchor:null,status:"open",mentions:comment.mentions};
const sharing={artifactId:"art_a",people:[{email:"a@example.test",pending:false}],domains:[{domain:"docs.test"}],isPublic:false};
const workspace={id:"ws_1",name:"Team",description:"Shared notes",count:2};
const document={id:"art_a",type:"markdown",version:2,title:"Title",url:"https://example.test/a/key",updatedAt:"today",content:"hello"};
const provider=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const {pathname:path,search}=new URL(req.url);
  const method=req.method;
  calls.push({method,path:path+search,body:req.body?await req.json():null,auth:req.headers.get("authorization")});
  const doc=path.includes("/art_b")?{...document,id:"art_b",type:"canvas",version:4,content:JSON.stringify(board)}:document;
  if(path==="/api/workspaces")return Response.json(method==="GET"?{workspaces:[workspace]}:workspace);
  if(path==="/api/artifacts"&&method==="GET")return Response.json({artifacts:[doc]});
  if(path==="/api/views")return Response.json({retentionDays:30,totals:{documents:1,views:2},artifacts:[doc]});
  if(path.endsWith("/versions"))return Response.json({artifactId:doc.id,currentVersion:doc.version,
    versions:[{version:1,type:doc.type,isCurrent:false,views:{views:1}}]});
  if(path.endsWith("/versions/1"))return Response.json({...doc,currentVersion:doc.version,version:1,isCurrent:false});
  if(path.endsWith("/canvas/image"))return new Response(new Uint8Array([0,255,42]),{
    headers:{"content-type":"image/png","x-artifact-version":"4","x-canvas-origin":"-3.25, 16"}});
  if(path.endsWith("/canvas"))return Response.json({...board,kite:{version:4,theme:{grid:"dots"}}});
  if(path.endsWith("/canvas/outline"))return Response.json({docId:doc.id,version:4,tree:[]});
  if(path.endsWith("/canvas/ops"))return Response.json({version:5,touched:["node"]});
  if(path.includes("/sharing"))return Response.json(sharing);
  if(path.endsWith("/comments"))return Response.json(method==="GET"?{threads:[thread]}:thread);
  if(path.endsWith("/replies"))return Response.json(comment);
  if(path.endsWith("/status"))return Response.json(thread);
  if(path.startsWith("/api/artifacts"))return Response.json(doc);
  return new Response(null,{status:404});
}});
const grants=Object.fromEntries(profiles.map(p=>[p.name,{baseUrl:provider.url.origin,token:"private-"+p.name,email:p.name+"@example.org"}]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{kite:profiles}},credentials:{kite:grants}}),phrase);

async function exercise(daemon:string[]){
  const home=mkdtempSync("/tmp/kite-hub-"),file=home+"/vault.enc";
  writeFileSync(home+"/vault.path",file);
  writeFileSync(file,seed,{mode:0o600});
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  try{
    return await withDashboard(daemon,async(base)=>{
      const url=new URL(base).origin;
      function grant(label:string,...flags:string[]){
        const key=Bun.spawnSync([...daemon,"key","create",label,"--url",url,"--profiles","kite/reader,kite/writer",
          "--requests-per-minute","unlimited",...flags],{env,stdin:"ignore",timeout:12000});
        assert.equal(key.exitCode,0,key.stderr.toString());
        return key.stdout.toString().trim();
      }
      const full=grant("full"),restricted=grant("restricted","--read-only");
      writeFileSync(home+"/sample.md","Hello");
      async function check(step:string,profile:string,action:"read"|"write"|"deny",key=full){
        const file=home+"/result"+(step.startsWith("canvas image")?".png":step.startsWith("canvas")?".canvas":".md");
        const args=["kite",...step.replace("SOURCE",home+"/sample.md").replace("FILE",file).split(" "),"--profile",profile,"--json"];
        const input=step.startsWith("canvas create")?JSON.stringify(board):step.startsWith("canvas theme")?'{"grid":"dots"}':"Hello";
        const remote={...env,AGENTIO_PASSPHRASE:"",AGENTIO_TOKEN:key,HOME:home+"/client",AGENTIO_HOME:home+"/client"};
        const label=[daemon[0],step,profile,action].join(" ");
        async function invoke(client:string[]){
          rmSync(file,{force:true});
          const child=Bun.spawn([...client,...args],{env:remote,stdin:args.includes("-")?Buffer.from(input):"ignore",
            stdout:"pipe",stderr:"pipe",timeout:12000});
          const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
          assert(!child.signalCode&&!(out+err).includes(key)&&!(out+err).includes("private-"));
          assert.equal(code===0,action!=="deny",label+" "+out+err);
          const requests=calls.splice(0);
          for(const row of requests)assert.equal(row.auth,"Bearer private-"+profile);
          if(action==="deny")assert.match(out+err,/read.only/i);
          else assert(requests.length>0,label);
          const mutations=requests.filter(r=>r.method!=="GET");
          assert.equal(mutations.length,action==="write"?1:0,label);
          if(mutations[0]?.path.endsWith("/canvas/ops"))assert.equal((mutations[0].body as {baseVersion:number}).baseVersion,4);
          if(step==="organize")requests.sort((a,b)=>a.path.localeCompare(b.path));
          const saved=step.includes("--out")?readFileSync(file,"hex"):undefined;
          if(step.startsWith("canvas image"))assert.equal(saved,"00ff2a");
          return {code,out,err,requests,saved};
        }
        const reference=await invoke(bun);
        assert.deepEqual(await invoke(rust),reference,label);
        count++;
      }
      for(const row of reads){
        await check(row,"reader","read");
        await check(row,"writer","read",restricted);
      }
      for(const row of writes){
        await check(row,"writer","write");
        await check(row,"reader","deny");
        await check(row,"writer","deny",restricted);
      }
      assert(!existsSync(home+"/client/vault.path"));
    },env);
  }finally{rmSync(home,{recursive:true,force:true})}
}
try{
  for(const daemon of [bun,rust])await exercise(daemon);
  console.log("Matched",count,"Kite comparisons covering",names.length,"commands through both vault hubs");
}finally{provider.stop(true)}
