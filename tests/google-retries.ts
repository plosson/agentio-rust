import {strict as assert} from "node:assert";
import {mock} from "bun:test";
import {drive} from "@googleapis/drive";
import {sheets} from "@googleapis/sheets";
import {compareGoogle,redirect} from "./google";
import {interruptedProvider} from "./interrupted-provider";

const calls:{method:string,path:string,body:unknown}[]=[];
const cut={status:200,complete:false,chunked:false};
const refused={status:403,complete:false,chunked:true};
const success={status:200,complete:true,chunked:false};
const busy={...success,status:503};
let attempts:(typeof cut)[]=[];
const server=await interruptedProvider(async req=>{
  const raw=await req.text();
  calls.push({method:req.method,path:new URL(req.url).pathname,body:raw?JSON.parse(raw):null});
  // Even well-formed JSON must be discarded when its HTTP framing is incomplete.
  const reply=attempts[calls.length-1]??success;
  const complete=reply.complete;
  const data=reply.status===200
    ?{id:"file",name:complete?"complete":"partial",values:[[complete?"complete":"partial"]],updatedCells:1}
    :{error:{code:403,message:complete?"denied":"incomplete error"}};
  return {...reply,data};
});
const files=drive({version:"v3"}),books=sheets({version:"v4"});
redirect(server.origin,[files.files,files.permissions,books.spreadsheets.values]);
mock.module("@googleapis/drive",()=>({drive:()=>files}));
mock.module("@googleapis/sheets",()=>({sheets:()=>books}));
const {registerGDriveCommands}=await import("../../src/plugins/google/gdrive/commands");
const {registerGSheetsCommands}=await import("../../src/plugins/google/gsheets/commands");
let count=0;
try{
  for(const [method,service,...args] of [
    ["GET","gdrive","get","file"],
    ["DELETE","gdrive","unshare","file","--permission-id","perm"],
    ["PATCH","gdrive","rename","file","new"],
    ["POST","gdrive","copy","file"],
    ["GET","gsheets","get","sheet","A1"],
    ["PUT","gsheets","update","sheet","A1","new"],
    ["POST","gsheets","append","sheet","A1","new"],
  ]){
    const drive=service==="gdrive";
    const retry=["GET","PUT","DELETE"].includes(method);
    const cases=retry?[
      [cut,cut,cut],[refused,refused,refused],
      [{...cut,chunked:true},cut,success],[{...refused,chunked:false},refused,success],
    ]:[[cut],[refused]];
    if(method==="GET"&&drive){
      // HTTP and transport failures share a counter. Only a retryable
      // HTTP status on attempt three permits a fourth request.
      cases.push([busy,cut,cut],[cut,cut,busy,success],[cut,busy,cut],
        [cut,{...success,status:403}],[busy,busy,cut],[busy,busy,busy,cut]);
    }
    for(attempts of cases){
      await compareGoogle(drive?registerGDriveCommands:registerGSheetsCommands,[service,...args],
        server.origin+(drive?"/drive/v3":"/v4/spreadsheets"),calls);
      assert.equal(calls.length,attempts.length);
      assert.equal(calls[0].method,method);
      for(const call of calls)assert.deepEqual(call,calls[0]);
      count++;
    }
  }
  console.log("Matched",count,"Drive and Sheets interrupted JSON responses and retry sequences");
}finally{server.stop()}
