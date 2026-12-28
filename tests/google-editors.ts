import assert from "node:assert/strict";
import {mkdtempSync,readFileSync,rmSync} from "node:fs";
import {compareGoogleProfiles,googleListener} from "./google-profiles";

const home=mkdtempSync("/tmp/google-editors-"),project=home+"/project",output=home+"/report.pdf";
const services=["gdocs","gsheets","gslides","gscript"];
const markdown="# Review\n\nCafé 📈";
const pdf=Buffer.from([37,80,68,70,0,254,10]);
const files=[{name:"Code",type:"SERVER_JS",source:"function main() {}\n"},
  {name:"View",type:"HTML",source:"<p>Preview</p>"},{name:"appsscript",type:"JSON",source:"{}"}];
const reads=[
  ...services.map(id=>[id,"list"]),
  ["gdocs","get","work"],["gdocs","structure","work","--all-tabs"],["gdocs","tabs","work"],
  ["gsheets","get","work","First!A1:B2"],["gslides","get","work"],
  ...["gsheets","gslides"].map(id=>[id,"export","work","--format","pdf","--output",output]),
  ...["gsheets","gslides","gscript"].map(id=>[id,"metadata","work"]),
  ["gscript","get","work","Code.gs"],["gscript","pull","work",project]
];
const writes=[
  ["gdocs","create","--title","Review","--content",markdown],["gdocs","update","work","--force","--content",markdown],
  ["gdocs","batch","work","--requests-json",'[{"insertText":{"location":{"index":1},"text":"Intro"}}]'],
  ["gsheets","create","Report","--sheets","First,Second"],["gslides","create","Report"],
  ...["gsheets","gslides"].map(id=>[id,"copy","work","Duplicate"]),
  ["gsheets","batch","work","--requests-json",'[{"addSheet":{"properties":{"title":"Totals"}}}]'],
  ["gslides","batch","work","--requests-json",'[{"createSlide":{"objectId":"overview"}}]'],
  ["gsheets","update","work","A1","--values-json",'[[true,42,null]]',"--input","RAW"],
  ["gsheets","append","work","A:B","Alice|5,Bob|2"],["gsheets","clear","work","A:B"],
  ["gsheets","resize","work","First!A:B","--size","42"],["gsheets","format","work","First!A1:B2","--bold"],
  ["gscript","create","--title","Utility"],["gscript","put","work","Code.gs","--source","function changed() {}"],
  ["gscript","push",project],["gscript","delete","work","--force"]
];
const calls:any[]=[];
const server=Bun.serve({...googleListener,async fetch(req){
  const u=new URL(req.url),path=decodeURIComponent(u.pathname);
  const raw=await req.text(),type=req.headers.get("content-type")||"";
  let body;
  if(type.startsWith("multipart/related")){
    const boundary=type.split("boundary=")[1];
    const parts=raw.split("--"+boundary).slice(1,3).map(p=>p.slice(p.indexOf("\r\n\r\n")+4,-2));
    body={meta:JSON.parse(parts[0]),markdown:parts[1]};
  }else if(type.startsWith("text/markdown"))body={markdown:raw};
  else body=raw?JSON.parse(raw):null;
  calls.push({host:u.hostname,path:u.pathname,method:req.method,query:Object.fromEntries(u.searchParams),body,auth:req.headers.get("authorization")});
  if(path.includes("/missing"))return Response.json({error:{code:404,message:"Not found"}},{status:404});
  if(req.method==="DELETE")return new Response(null,{status:204});
  if(path.startsWith("/upload/"))return Response.json({id:"work",name:"Review"});
  if(path==="/drive/v3/files/work"&&req.method==="PATCH")return Response.json({id:"work"});
  if(path.endsWith("/files"))return Response.json({files:[{id:"work",name:"Review",modifiedTime:"2026-03-26"}]});
  if(path.endsWith("/export"))return u.searchParams.get("mimeType")==="application/pdf"?
    new Response(pdf,{headers:{"content-type":"application/pdf"}}):new Response(markdown,{headers:{"content-type":"text/markdown"}});
  if(path.endsWith("/copy"))return Response.json({id:"copy",name:"Duplicate"});
  if(path.endsWith(":batchUpdate"))return Response.json({replies:[{}]});
  if(path.endsWith("/documents/work"))return Response.json({documentId:"work",title:"Review",tabs:[
    {tabProperties:{tabId:"main",title:"Work"},documentTab:{body:{content:[]}}}
  ]});
  if(path.startsWith("/v1/presentations"))return Response.json({presentationId:"work",title:"Report",slides:[
    {objectId:"first",pageElements:[{shape:{placeholder:{type:"TITLE"},text:{textElements:[{textRun:{content:"Results\n"}}]}}}]}
  ]});
  if(path.includes("/values/")){
    const updates={updatedRange:"First!A1:B2",updatedCells:4,updatedRows:2,updatedColumns:2};
    if(path.endsWith(":clear"))return Response.json({clearedRange:"First!A:B"});
    if(path.endsWith(":append"))return Response.json({updates});
    return Response.json(req.method==="PUT"?updates:{range:"First!A1:B2",values:[["Name","Total"],["North",22]]});
  }
  if(path.startsWith("/v4/spreadsheets"))return Response.json({spreadsheetId:"work",properties:{title:"Report"},
    sheets:[{properties:{title:"First",sheetId:7,gridProperties:{rowCount:25,columnCount:4}}}]});
  if(path.endsWith("/content"))return Response.json(body??{files});
  if(path.startsWith("/v1/projects"))return Response.json({scriptId:"work",title:"Utility"});
  return new Response("Unexpected fixture request",{status:400});
}});
try{
  await compareGoogleProfiles({home,services,reads,writes,calls,origin:server.url.origin,
    missing:services.map(id=>[id,id==="gdocs"?"tabs":"metadata","missing"]),
    before([,op]){
      if(op==="export")rmSync(output,{force:true});
      if(op==="pull")rmSync(project,{recursive:true,force:true});
    },
    verify([id,op],requests){
      const last=requests.at(-1);
      if(op==="export")assert.deepEqual(readFileSync(output),pdf);
      if(id==="gdocs"&&["create","update"].includes(op))assert.equal(last.body.markdown,markdown);
      if(id==="gdocs"&&op==="update"){
        assert.deepEqual(requests.map(r=>[r.method,r.path]),[
          ["PATCH","/drive/v3/files/work"],["PATCH","/upload/drive/v3/files/work"]
        ]);
        assert.deepEqual(requests[0].body,{});
      }
      if(id==="gsheets"&&op==="update")assert.deepEqual(last.body.values,[[true,42,null]]);
      if(id==="gsheets"&&["resize","format"].includes(op)){
        assert.equal(requests[0].method,"GET");
        assert.equal(last.path,"/v4/spreadsheets/work:batchUpdate");
        assert.equal(last.body.requests.length,1);
      }
      if(op==="pull"){
        assert.equal(JSON.parse(readFileSync(project+"/.clasp.json","utf8")).scriptId,"work");
        for(const [i,name] of ["Code.gs","View.html","appsscript.json"].entries())
          assert.equal(readFileSync(project+"/"+name,"utf8"),files[i].source);
      }
      if(op==="push"||op==="put"){
        const expected=files.map(f=>op==="put"&&f.name==="Code"?{...f,source:"function changed() {}"}:f);
        assert.deepEqual([...last.body.files].sort((a,b)=>a.name.localeCompare(b.name)),[...expected].sort((a,b)=>a.name.localeCompare(b.name)));
      }
    }
  });
  console.log("Matched all 34 Docs, Sheets, Slides and Apps Script commands locally and through both hubs");
}finally{
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
