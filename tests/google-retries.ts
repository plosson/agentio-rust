import {strict as assert} from "node:assert";
import {mock} from "bun:test";
import {drive} from "@googleapis/drive";
import {sheets} from "@googleapis/sheets";
import {calendar} from "@googleapis/calendar";
import {chat} from "@googleapis/chat";
import {docs} from "@googleapis/docs";
import {gmail} from "@googleapis/gmail";
import {script} from "@googleapis/script";
import {slides} from "@googleapis/slides";
import {tasks} from "@googleapis/tasks";
import {compareGoogle,redirect} from "./google";
import {interruptedProvider} from "./interrupted-provider";

const calls:{method:string,path:string,body:unknown}[]=[];
const cut={status:200,complete:false,chunked:false};
const refused={status:403,complete:false,chunked:true};
const success={status:200,complete:true,chunked:false};
const busy={...success,status:503};
const disconnected={...cut,status:0};
let interruptProfile=false;
let attempts:(typeof cut)[]=[];
const server=await interruptedProvider(async req=>{
  const raw=await req.text();
  calls.push({method:req.method,path:new URL(req.url).pathname,body:raw?JSON.parse(raw):null});
  // Complete the account or space lookup before interrupting the write.
  const path=new URL(req.url).pathname;
  if(!interruptProfile&&path.endsWith("/profile"))return {...success,data:{emailAddress:"sender@example.org"}};
  if(path.endsWith("/spaces/team"))return {...success,data:{name:"spaces/team"}};
  // Even well-formed JSON must be discarded when its HTTP framing is incomplete.
  const reply=attempts[calls.filter(c=>c.method===req.method).length-1]??success;
  if(!reply.status)return null;
  const complete=reply.complete;
  const data=reply.status===200
    ?{id:"file",name:complete?"complete":"partial",values:[[complete?"complete":"partial"]],updatedCells:1}
    :{error:{code:403,message:complete?"denied":"incomplete error"}};
  return {...reply,data};
});
const files=drive({version:"v3"}),books=sheets({version:"v4"});
const cal=calendar({version:"v3"});
redirect(server.origin,[cal.events]);
mock.module("@googleapis/calendar",()=>({calendar:()=>cal}));
const chatApi=chat({version:"v1"});
redirect(server.origin,[chatApi.spaces,chatApi.spaces.messages]);
mock.module("@googleapis/chat",()=>({chat:()=>chatApi}));
const docsApi=docs({version:"v1"});
redirect(server.origin,[docsApi.documents]);
mock.module("@googleapis/docs",()=>({docs:()=>docsApi}));
const mail=gmail({version:"v1"});
redirect(server.origin,[mail.users,mail.users.messages]);
mock.module("@googleapis/gmail",()=>({gmail:()=>mail}));
const scriptApi=script({version:"v1"});
redirect(server.origin,[scriptApi.projects]);
mock.module("@googleapis/script",()=>({script:()=>scriptApi}));
const slidesApi=slides({version:"v1"});
redirect(server.origin,[slidesApi.presentations]);
mock.module("@googleapis/slides",()=>({slides:()=>slidesApi}));
const taskApi=tasks({version:"v1"});
redirect(server.origin,[taskApi.tasks]);
mock.module("@googleapis/tasks",()=>({tasks:()=>taskApi}));
redirect(server.origin,[files.files,files.permissions,books.spreadsheets.values]);
mock.module("@googleapis/drive",()=>({drive:()=>files}));
mock.module("@googleapis/sheets",()=>({sheets:()=>books}));
const {registerGDriveCommands}=await import("../../src/plugins/google/gdrive/commands");
const {registerGSheetsCommands}=await import("../../src/plugins/google/gsheets/commands");
const clients = {
  gdrive:[registerGDriveCommands,"/drive/v3"],
  gsheets:[registerGSheetsCommands,"/v4/spreadsheets"],
  gcal:[(await import("../../src/plugins/google/gcal/commands")).registerGCalCommands,"/calendar/v3"],
  gchat:[(await import("../../src/plugins/google/gchat/commands")).registerGChatCommands,"/v1"],
  gdocs:[(await import("../../src/plugins/google/gdocs/commands")).registerGDocsCommands,"/v1/documents"],
  gmail:[(await import("../../src/plugins/google/gmail/commands")).registerGmailCommands,"/gmail/v1/users/me"],
  gscript:[(await import("../../src/plugins/google/gscript/commands")).registerGScriptCommands,"/v1/projects"],
  gslides:[(await import("../../src/plugins/google/gslides/commands")).registerGSlidesCommands,"/v1/presentations"],
  gtasks:[(await import("../../src/plugins/google/gtasks/commands")).registerGTasksCommands,"/tasks/v1"],
} as const;
let count=0;
try{
  for(const [method,service,...args] of [
    ["POST","gcal","create","--summary","Review","--from","2026-03-26T14:00:00Z","--to","2026-03-26T15:00:00Z"],
    ["POST","gchat","send","--space","team","Hello"],
    ["POST","gdocs","batch","work","--requests-json","[{}]"],
    ["POST","gmail","send","--to","a@example.org","--subject","Hi","--body","Body"],
    ["POST","gscript","create","--title","Demo"],
    ["POST","gslides","create","Demo"],
    ["POST","gtasks","add","work","--title","Demo"],
    ["GET","gdrive","get","file"],
    ["DELETE","gdrive","unshare","file","--permission-id","perm"],
    ["PATCH","gdrive","rename","file","new"],
    ["POST","gdrive","copy","file"],
    ["GET","gsheets","get","sheet","A1"],
    ["PUT","gsheets","update","sheet","A1","new"],
    ["POST","gsheets","append","sheet","A1","new"],
  ]){
    const [register,path]=clients[service as keyof typeof clients];
    const retry=["GET","PUT","DELETE"].includes(method);
    const cases=retry?[
      [disconnected,disconnected,disconnected],[disconnected,success],
      [cut,cut,cut],[refused,refused,refused],
      [{...cut,chunked:true},cut,success],[{...refused,chunked:false},refused,success],
    ]:[[disconnected],[cut],[refused],[busy],[{...success,status:429}]];
    if(method==="GET"&&service==="gdrive"){
      // HTTP and transport failures share a counter. Only a retryable
      // HTTP status on attempt three permits a fourth request.
      cases.push([busy,cut,cut],[cut,cut,busy,success],[cut,busy,cut],
        [cut,{...success,status:403}],[busy,busy,cut],[busy,busy,busy,cut]);
    }
    for(attempts of cases){
      await compareGoogle(register,[service,...args],server.origin+path,calls,{
        omitResetUrl:attempts[0]===disconnected,
      });
      const requests=calls.filter(call=>call.method===method);
      assert.equal(requests.length,attempts.length);
      for(const call of requests)assert.deepEqual(call,requests[0]);
      count++;
    }
  }
  // Sender lookup is a GET, separate from the single-attempt send.
  // Exhausting its retries must never result in a POST.
  interruptProfile=true;
  const [register,path]=clients.gmail;
  for(const failure of [disconnected,cut,refused]){
    attempts=[failure,failure,failure];
    await compareGoogle(register,["gmail","send","--to","a@example.org","--subject","Hi","--body","Body"],
      server.origin+path,calls,{omitResetUrl:failure===disconnected});
    assert.equal(calls.length,3);
    assert(calls.every(call=>call.method==="GET"&&call.path.endsWith("/profile")));
    count++;
  }
  console.log("Matched",count,"Google interrupted responses and retry sequences across nine services");
}finally{server.stop()}
