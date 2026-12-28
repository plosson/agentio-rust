import assert from "node:assert/strict";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {compareGoogleProfiles,googleListener} from "./google-profiles";
import {batchParts,driveBody} from "./drive-wire";

const home=mkdtempSync("/tmp/drive-profiles-"),input=home+"/input.bin",output=home+"/output.bin";
const data=Buffer.from([0,10,255,1,13,9,10,194,0]);
const entry={id:"doc",name:"Budget",mimeType:"application/octet-stream",size:String(data.length),
  parents:["old"],owners:[{emailAddress:"owner@example.org"}],modifiedTime:"2026-03-26T14:30:00Z"};
const folder={id:"dest",name:"Finance",mimeType:"application/vnd.google-apps.folder",capabilities:{canAddChildren:true}};
const permission={id:"perm",type:"user",role:"commenter",emailAddress:"reviewer@example.org"};
const calls:any[]=[];
const server=Bun.serve({...googleListener,async fetch(req){
  const u=new URL(req.url),path=u.pathname,type=req.headers.get("content-type")||"";
  const bytes=Buffer.from(await req.arrayBuffer());
  const info={host:u.hostname,path,method:req.method,query:Object.fromEntries(u.searchParams),auth:req.headers.get("authorization")};
  if(path==="/batch/drive/v3"){
    const parts=batchParts(bytes.toString(),type,u);
    calls.push({...info,parts});
    const replies=parts.map(({method,path,query,data},i)=>{
      const id=path.split("/").at(-1);
      const retry=method==="PATCH"&&id==="busy"&&calls.filter(r=>r.parts.some(p=>p.method==="PATCH"&&p.path===path)).length===1;
      const status=id==="denied"?403:retry?503:200;
      const body=status!==200?{error:{message:retry?"Busy":"Denied"}}:method==="POST"?{id:"shortcut",name:data.name}:
        method==="PATCH"?{id,name:entry.name,parents:[query.addParents]}:
        query.q?{files:[]}:id==="dest"?folder:{...entry,id};
      return "--reply\r\nContent-Type: application/http\r\nContent-ID: <response-item-"+i+">\r\n\r\nHTTP/1.1 "+status+" Test\r\nContent-Type: application/json\r\n\r\n"+JSON.stringify(body)+"\r\n";
    });
    const contentType=parts.some(p=>p.method==="POST")
      ? 'multipart/mixed; name="création.mime"; boundary=reply'
      : "multipart/mixed; boundary=reply";
    return new Response(replies.reverse().join("")+"--reply--\r\n",{headers:{"content-type":contentType}});
  }
  const body=driveBody(bytes,type);
  calls.push({...info,body});
  if(path.endsWith("/missing"))return Response.json({error:{code:404,message:"Not found"}},{status:404});
  if(path==="/upload/drive/v3/files")return Response.json({...entry,...body.meta});
  if(path==="/drive/v3/files"){
    if(req.method==="POST")return Response.json({...folder,...body});
    if(info.query.pageToken)return Response.json({files:[folder]});
    return Response.json({files:[info.query.q?.includes(folder.mimeType)?folder:entry],nextPageToken:"more +/"});
  }
  if(path.endsWith("/permissions/perm")&&req.method==="DELETE")return new Response(null,{status:204});
  if(path.endsWith("/permissions"))return Response.json(body?{...permission,...body}:{permissions:[permission]});
  if(path.endsWith("/copy"))return Response.json({...entry,...body,id:"copy"});
  if(path.endsWith("/doc")&&info.query.alt==="media")return new Response(data);
  if(path.endsWith("/doc"))return Response.json({...entry,...body});
  return new Response("Unexpected fixture request",{status:400});
}});
const reads=[
  ["gdrive","list","--json"],["gdrive","folders","--parent","root"],["gdrive","search","--query","Café's budget"],
  ["gdrive","get","doc"],["gdrive","permissions","doc"],["gdrive","download","doc","--output",output]
];
const limitedWrites=[
  ["gdrive","put",input,"--name","Budget.bin"],["gdrive","copy","doc","--name","Backup","--folder","dest"],
  ["gdrive","mkdir","Finance","--parent","root"],["gdrive","rename","doc","Budget 2"],
  ["gdrive","move","doc","other","--to","dest"],["gdrive","shortcut","doc","--parent","dest","--name","Link"]
];
const writes=[...limitedWrites,["gdrive","share","doc","--user",permission.emailAddress,"--role","commenter"],
  ["gdrive","unshare","doc","--permission-id","perm"],["gdrive","trash","doc"]];
const previews=limitedWrites.filter(([,op])=>op==="move"||op==="shortcut").map(step=>[...step,"--dry-run"]);
try{
  writeFileSync(input,data);
  await compareGoogleProfiles({home,services:["gdrive"],calls,origin:server.url.origin,reads,writes,limitedWrites,previews,
    partial:[["gdrive","move","--batch","-"]],
    input:step=>step.includes("--batch")?Buffer.from("doc,dest\ndenied,dest\nbusy,dest\n"):undefined,
    missing:[["gdrive","get","missing"]],
    before([,op]){if(op==="download")rmSync(output,{force:true})},
    verify(step,requests){
      const op=step[1],last=requests.at(-1);
      if(op==="put")assert.deepEqual(Buffer.from(last.body.data,"base64"),data);
      if(op==="download")assert.deepEqual(readFileSync(output),data);
      if(op==="share")assert.equal(last.body.emailAddress,permission.emailAddress);
      if(op==="trash")assert.deepEqual(last.body,{trashed:true});
      if(op==="move"||op==="shortcut"){
        const parts=requests.flatMap(r=>r.parts);
        assert(parts.some(r=>r.method==="GET"));
        const edits=parts.filter(r=>r.method!=="GET");
        if(step.includes("--dry-run"))assert.deepEqual(edits,[]);
        else if(step.includes("--batch")){
          assert.deepEqual(edits.map(r=>[r.method,r.path.split("/").at(-1)]),[
            ["PATCH","doc"],["PATCH","busy"],["PATCH","busy"]
          ]);
          assert.equal(requests.length,3);
          assert.equal(requests[2].parts.length,1);
          assert.deepEqual(requests[2].parts[0],edits[1]);
        }else if(op==="move"){
          assert.deepEqual(edits.map(r=>r.path.split("/").at(-1)).sort(),["doc","other"]);
          assert(edits.every(r=>r.method==="PATCH"&&r.query.addParents==="dest"&&r.query.removeParents==="old"));
        }else{
          assert.equal(edits.length,1);
          assert.equal(edits[0].method,"POST");
          assert.equal(edits[0].data.shortcutDetails.targetId,"doc");
        }
      }
    }
  });
  console.log("Matched all 15 Drive commands, batch previews, profile and key permissions and read-only OAuth grants locally and through both hubs");
}finally{
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
