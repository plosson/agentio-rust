import {metadataResponse,nestedMetadata} from "./nested-json";
import {messageDates,invalidMessageDates} from "./message-dates";
import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {mkdtempSync,existsSync,readFileSync,writeFileSync,unlinkSync,mkdirSync,statSync,readdirSync} from "node:fs";
import {dirname} from "node:path";
import {chat} from "@googleapis/chat";
import {interruptedProvider} from "./interrupted-provider";
import {redirect,compareGoogle,serviceError,serviceErrorIds} from "./google";

process.env.AGENTIO_HOME=mkdtempSync("/tmp/chat-");
const api=chat({version:"v1"});
const calls:unknown[]=[];
const room={name:"spaces/team",displayName:"Engineering",spaceDetails:{description:"Project room"}};
const stamp="2026-03-10T12:00:00Z";
const msg={name:"spaces/team/messages/m1",createTime:stamp,lastUpdateTime:stamp,text:"Hello 📫".repeat(20),
  thread:{name:"spaces/team/threads/t",threadKey:"ignored"},sender:{name:"users/1",type:"HUMAN",displayName:"Original"},
  attachment:[
    {name:"spaces/team/messages/m1/attachments/one",contentName:"Plan",contentType:"application/pdf",source:"DRIVE_FILE",driveDataRef:{driveFileId:"doc",ignored:true}},
    {name:"spaces/team/messages/m1/attachments/two",attachmentDataRef:{resourceName:"media/file",attachmentUploadToken:"private"},downloadUri:"fixture",thumbnailUri:"thumb"}
  ],cardsV2:[{cardId:"one"},{cardId:"two"}],annotations:[{type:"USER_MENTION"}],attachedGifs:[{uri:"gif"}]};
const richAttachment={...msg.attachment[1],extra:"@extra@",attachmentDataRef:{resourceName:"media/file",extra:"@extra@"}};
const richMessage={...msg,thread:{...msg.thread,extra:"@extra@"},sender:{...msg.sender,extra:"@extra@"},
  attachment:[richAttachment,{...msg.attachment[0],driveDataRef:{driveFileId:"doc",extra:"@extra@"}}],
  annotations:[{type:"USER_MENTION",index:"@extra@"}],cardsV2:[{cardId:"sample",details:"@extra@"}],extra:"@extra@"};
const sendResponses:Record<string,unknown>={
  deepresult:{name:"spaces/team/messages/sent",extra:nestedMetadata},
  nullresult:null,missingname:{},emptyname:{name:""},nullname:{name:null},
  zeroname:{name:0},badresult:{name:42},objectname:{name:{}},arrayname:{name:["item"]},
  bareid:{name:"123"},endingslash:{name:"spaces/team/messages/"},
};
const messageCases:Record<string,unknown>={
  typedmsg:{name:42,createTime:1234,lastUpdateTime:true,text:17,thread:{name:[1,2]},sender:{name:"users/unavailable",displayName:42}},
  richmsg:{name:"rich",createTime:stamp,text:["first","second"],cardsV2:"📫",annotations:{length:2},attachedGifs:{length:"3"}},
  emptymsg:{name:0,createTime:stamp,lastUpdateTime:0,text:false,thread:{name:false},sender:{name:0},cardsV2:{length:0}},
  longmsg:{name:"long",createTime:stamp,text:{length:101}},
  cutmsg:{name:"cut",createTime:stamp,text:"a".repeat(99)+"📫xyz"},
  badmarker:{name:"marker",createTime:stamp,text:"before marker",attachment:[{name:42}]},
  cachename:{name:"cached",createTime:stamp,sender:{name:"users/1",displayName:"original"}},
  lookupmsg:{name:"person",createTime:stamp,sender:{name:"users/typedperson",displayName:"Original"}},
  mixedmsg:{...msg,name:"mixed",text:"A short note",lastUpdateTime:"2026-03-10T12:05:00Z"},
  typeduser:{name:"typed",createTime:stamp,sender:{name:77,displayName:"original"}},
};
const second={name:"spaces/team/messages/m2",createTime:stamp,sender:{name:"users/2"},text:"",cardsV2:[{cardId:"sample"}],attachment:[]};
const person=(id:string,name:string)=>({resourceName:"people/"+id,names:[{displayName:name}],emailAddresses:[{value:name.toLowerCase()+"@example.org"}]});
const directoryPages:Record<string,unknown>={
  nullPage:null, nullRow:{people:[person("1","Partial"),null]}, invalidList:{people:{}},
  numericList:{people:5},booleanList:{people:false},invalidId:{people:[{resourceName:42}]},
  numberPage:{people:[person("1","Last")]},absent:{},empty:{people:null},text:{people:"abc"},
  deletions:{people:[{resourceName:"people/1",metadata:{deleted:1}},person("1","Updated")]},
  contacts:{people:[
    {resourceName:"people/4",names:[{displayName:"Name"}],emailAddresses:[{value:""}]},
    {resourceName:"people/5",names:[{displayName:"Name"}],emailAddresses:[{value:null}]},
    {resourceName:"people/6",names:[{displayName:42}]},
    {resourceName:"people/7",emailAddresses:[{value:42}]},
  ],nextSyncToken:42},
};
let directoryCase="",breakFull=false;
let spacesPage:unknown;
const peopleCases:Record<string,unknown>={
  richprofile:{names:[{displayName:42}],emailAddresses:[{value:["a","b"]}],phoneNumbers:[{value:123},{value:"456"},{value:0}],photos:[{url:true}],locations:[{value:12}],organizations:[{title:5,department:["A","B"],name:"Acme"},{}]},
  badphones:{names:[{displayName:"bad"}],phoneNumbers:{}},
  badorgs:{organizations:[null]},badlocation:{locations:"No"},
  nullphone:{phoneNumbers:[null]},nullarea:{locations:[null]},
  emptyperson:{names:[],phoneNumbers:[{value:"123"}],organizations:[]},
};
const memberCases:Record<string,unknown[]>={
  baduser:[{member:{name:"users/2"}},{member:{name:42}}],
  mixeduser:[{member:{name:42}},null],
  typedmembers:[{member:{name:"other",displayName:3},state:42},{member:{name:"users/richprofile",type:"BOT"},state:["A","B"]}],
  badprofile:[{member:{name:"users/badphones",displayName:"fallback"}}],
};
const pageCases:Record<string,unknown>={
  nullpage:null,stringpage:"ab",numericpage:42,emptyrows:false,
};
const malformed={
  nullpage:null,stringpage:{messages:"ab",nextPageToken:"broken"},
  badpage:{messages:{}},
  nullrow:{messages:[null]},
  badfiles:{messages:[{createTime:stamp,attachment:"invalid"}]},
  badtitle:{messages:[{createTime:stamp,attachment:[{name:"fallback",contentName:42,attachmentDataRef:{resourceName:"media/file"}}]}]},
  badname:{messages:[{createTime:stamp,attachment:[{name:42,attachmentDataRef:{resourceName:"media/file"}}]}]},
  badlabel:{messages:[{createTime:stamp,attachment:[{name:"files/doc",contentName:{toString:42}}]}]},
  emptytype:{messages:[{createTime:stamp,attachment:[{name:"files/doc",contentType:[]}]}]},
  nullfile:{messages:[{createTime:stamp,attachment:[null]}]},
  badcsv:{messages:[{name:"messages/one",createTime:stamp,attachment:[
    {name:"files/doc",contentName:"doc.txt",contentType:[{toString:false}],attachmentDataRef:{resourceName:"ok"}}
  ]}]},
};
const references={
  numericName:{name:42,contentName:"label",attachmentDataRef:{resourceName:"media/file"}},
  typed:{name:"typed",contentType:42,source:["A","B"],attachmentDataRef:{resourceName:"media/file"},thumbnailUri:{"2":"two","1":"one"},downloadUri:true},
  invalidResource:{name:"invalidResource",attachmentDataRef:{resourceName:42}},
  invalidType:{name:"invalidType",contentType:42,driveDataRef:{driveFileId:"doc"}},
  numericDrive:{name:"numericDrive",driveDataRef:{driveFileId:42},attachmentDataRef:{resourceName:"other"}},
  nonTextError:{name:"nonTextError",attachmentDataRef:{resourceName:"object-error"}},
  empty:{name:"empty",contentType:false,attachmentDataRef:{resourceName:"media/file"}},
};
const broken=await interruptedProvider(async req=>{
  const path=new URL(req.url).pathname;
  calls.push({path,method:req.method});
  const status=path==="/missing"?404:path==="/denied"?403:200;
  return {status,data:status===200?{name:"spaces/partial",people:[person("1","Partial")]}:{error:{message:"incomplete"}},chunked:path==="/chunked"};
});
const interrupt=(id:string)=>Response.redirect(broken.origin+"/"+id,302);
const driveCases=["deep-meta","cut","chunked","empty-meta","null-meta","bad-meta","wrong-mime","forbidden","spreadsheet","presentation","drawing","script"];
// Hold the first two responses until the third request arrives. A serial
// implementation still finishes, but fails the overlap assertion.
let gate=Promise.withResolvers<void>(),pending=0,peak=0;
function verifyOverlap(){
  assert.equal(peak,3,"People lookups should overlap");
  assert.equal(pending,0);
  peak=0;
  gate=Promise.withResolvers<void>();
}
// Both implementations must make progress past a stalled transfer.
let nextDownload=Promise.withResolvers<void>(),lastUpload=Promise.withResolvers<void>();
let slowStarted=Promise.withResolvers<void>(),finishSlow=Promise.withResolvers<void>();
let slowTimedOut=false,activeDownloads=0,maxDownloads=0;
function verifyEarlyFailure(){
  assert(!slowTimedOut,"send waited for an unrelated slow upload");
  finishSlow.resolve();
  slowStarted=Promise.withResolvers<void>();
  finishSlow=Promise.withResolvers<void>();
}
function verifyDownloads(){
  assert.equal(activeDownloads,0);
  assert.equal(maxDownloads,4,"download concurrency should span both pages and stay capped at four");
  maxDownloads=0;
  nextDownload=Promise.withResolvers<void>();
}
async function released(gate:Promise<void>){
  return Promise.race([gate.then(()=>true),Bun.sleep(1500).then(()=>false)]);
}
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url),path=decodeURIComponent(u.pathname),q=u.searchParams;
  const raw=Buffer.from(await req.arrayBuffer()).toString("latin1");
  let body;
  if(path.startsWith("/upload/")){
    const boundary=req.headers.get("content-type")!.split("boundary=")[1].replaceAll('"',"");
    const parts=raw.split("--"+boundary).slice(1,3);
    const [meta,data]=parts.map(p=>p.slice(p.indexOf("\r\n\r\n")+4,-2));
    const mime=parts[1].match(/content-type: ([^\r]+)/i)![1];
    body={...JSON.parse(Buffer.from(meta,"latin1").toString()),mime,data};
  }else body=raw?JSON.parse(Buffer.from(raw,"latin1").toString()):null;
  const wire=req.method==="POST" && path.endsWith("/messages")?Buffer.from(raw,"latin1").toString():undefined;
  calls.push({path,method:req.method,wire,query:[...q].sort(),body,auth:req.headers.get("authorization")});
  const failure=serviceError(body?.filename??path);
  if(failure)return failure;
  const fail=(status:number)=>Response.json({error:{message:"Fixture failure"}},{status});
  if(path.startsWith("/upload/")){
    if(body.filename==="start.bin" && !await released(lastUpload.promise))return fail(403);
    if(body.filename==="end.bin")lastUpload.resolve();
    if(body.filename==="slow.bin"){
      slowStarted.resolve();
      if(!await released(finishSlow.promise))slowTimedOut=true;
      return fail(403);
    }
    if(body.filename==="fast.bin"){
      await released(slowStarted.promise);
      return fail(404);
    }
    if(body.filename==="plain-ref")return new Response(JSON.stringify({attachmentDataRef:{attachmentUploadToken:"plain"}}));
    if(body.filename==="null-data")return Response.json(null);
    if(body.filename==="string-ref")return Response.json({attachmentDataRef:"opaque"});
    if(body.filename==="false-ref")return Response.json({attachmentDataRef:false});
    if(body.filename==="bom-ref")return new Response("\ufeff"+JSON.stringify({attachmentDataRef:{attachmentUploadToken:"bom"}}),{headers:{"content-type":"application/json"}});
    if(body.filename==="no-ref")return Response.json({});
    if(body.filename==="refused")return fail(403);
    return Response.json({attachmentDataRef:{attachmentUploadToken:"upload-"+body.filename}});
  }
  if(path.includes("/attachments/")){
    const id=path.split("/").pop()!;
    if(id==="rich")return metadataResponse(richAttachment);
    if(id==="badcsv")return Response.json(malformed.badcsv.messages[0].attachment[0]);
    if(Object.hasOwn(references,id))return Response.json(references[id]);
    if(driveCases.includes(id))return Response.json({contentName:id,driveDataRef:{driveFileId:id}});
    if(path.endsWith("/one"))return Response.json(msg.attachment[0]);
    if(path.endsWith("/two"))return Response.json(msg.attachment[1]);
    if(path.endsWith("/none"))return Response.json({name:"none"});
    if(path.endsWith("/restricted"))return Response.json({driveDataRef:{driveFileId:"blocked"}});
    if(path.endsWith("/native"))return Response.json({contentType:"application/vnd.google-apps.document",driveDataRef:{driveFileId:"native"}});
    return fail(404);
  }
  if(path.includes("/drive/v3/files/")){
    if(path.endsWith("/blocked"))return fail(403);
    if(q.has("fields")){
      const id=path.split("/").pop()!;
      if(id==="cut"||id==="chunked")return interrupt(id);
      if(id==="deep-meta")return Response.json({mimeType:"application/pdf",extra:nestedMetadata});
      if(id==="empty-meta")return Response.json({});
      if(id==="null-meta")return Response.json(null);
      if(id==="bad-meta")return new Response("not JSON");
      if(id==="wrong-mime")return Response.json({mimeType:42});
      if(id==="forbidden")return new Response('{ "error": { "code": 403 } }',{status:403});
      if(driveCases.includes(id))return Response.json({mimeType:"application/vnd.google-apps."+id});
    }
    if(q.has("fields"))return Response.json({mimeType:"application/vnd.google-apps.document"});
    return new Response(Uint8Array.from([0,2,255,1,13,9,10]));
  }
  if(path.endsWith("/cut")||path.endsWith("/chunked"))return interrupt(path.split("/").pop()!);
  if(path.endsWith("/forward"))return new Response(null,{status:307,headers:{location:"/v1/media/direct?alt=media"}});
  if(path.includes("/media/transfer-")){
    maxDownloads=Math.max(maxDownloads,++activeDownloads);
    if(activeDownloads===4)nextDownload.resolve();
    try{
      if(!await released(nextDownload.promise))return fail(403);
      await Bun.sleep(path.endsWith("-0")?90:20);
      return new Response(path);
    }finally{activeDownloads--}
  }
  if(path.endsWith("/unavailable"))return fail(503);
  if(path.endsWith("/object-error"))return Response.json({error:{message:["not","found"]}},{status:404});
  if(path.includes("/media/"))return path.endsWith("/bad")?fail(404):new Response(Uint8Array.from([0,3,7,9]));
  if(path.endsWith("/people:listDirectoryPeople")){
    if(directoryCase==="rich")return metadataResponse(q.has("pageToken")?
      {people:[person("3","Bob")],nextSyncToken:"stored",extra:"@extra@"}:
      {people:[{...person("1","Ada"),names:[{displayName:"Ada",extra:"@extra@"}],extra:"@extra@"}],nextPageToken:"next"});
    if(directoryCase==="advancing"){
      const i=calls.filter((r:any)=>r.path===path).length;
      return Response.json({people:[person(String(i),"User "+i)],...(i<3?{nextPageToken:"same"}:{nextSyncToken:"final"})});
    }
    if(directoryCase==="invalid")return new Response("broken json");
    if(["cut","chunked","denied"].includes(directoryCase))return interrupt(directoryCase);
    if(directoryCase==="outage")return fail(503);
    if(directoryCase==="recover" && calls.filter((r:any)=>r.path===path).length<=2)return fail(503);
    if(directoryCase==="numberPage" && !q.has("pageToken"))return Response.json({people:[],nextPageToken:99});
    if(Object.hasOwn(directoryPages,directoryCase) && q.has("pageToken") && (q.has("syncToken")||breakFull)){
      return Response.json(directoryPages[directoryCase]);
    }
    if(q.get("syncToken")==="unavailable")return fail(503);
    if(q.get("syncToken")==="expired" && q.has("pageToken"))return fail(410);
    if(q.has("syncToken")){
      if(!q.has("pageToken"))return Response.json({people:[{resourceName:"people/9",metadata:{deleted:true}},person("8","New")],nextPageToken:"updates"});
      return Response.json({people:[person("1","Revised")],nextSyncToken:"next"});
    }
    if(!q.has("pageToken"))return Response.json({people:[person("1","Ada"),{}],nextPageToken:"more"});
    return Response.json({people:[{resourceName:"people/3",emailAddresses:[{value:"bob@example.org"}]}],nextSyncToken:"current"});
  }
  if(/\/(parallel|profiles|badmembers|nullmember)$/.test(path))return Response.json(room);
  if(path.endsWith("/badmembers/members"))return Response.json({memberships:{}});
  if(path.endsWith("/nullmember/members"))return Response.json({memberships:[null]});
  if(path.endsWith("/profiles/members"))return Response.json({memberships:[
    {member:{name:"users/email",displayName:"Old name"}},
    {member:{name:"users/gone",displayName:"Fallback",email:"stale@example.org"}},
    {member:{displayName:"Missing resource name"}},
    {member:{name:"users/email",displayName:"Duplicate"}}
  ]});
  if(path.endsWith("/parallel/members")){
    const members=["31","32","33"].map(id=>({member:{name:"users/"+id},state:"JOINED"}));
    return Response.json(q.has("pageToken")?{memberships:members.slice(1)}:{memberships:members.slice(0,1),nextPageToken:"more"});
  }
  if(path.endsWith("/parallel/messages")){
    return Response.json({messages:["31","32","33","31"].map((id,i)=>({
      ...second,attachment:[msg.attachment[1]],name:"spaces/parallel/messages/m"+i,sender:{name:"users/"+id}
    }))});
  }
  if(path.includes("/people/")){
    const id=path.split("/").pop()!;
    if(id==="rich")return metadataResponse({...person("rich","Rich"),extra:"@extra@",
      organizations:[{name:"Company",department:"Team",extra:"@extra@"}],photos:[{url:"photo",extra:"@extra@"}]});
    if(id==="91")return interrupt("denied");
    if(["31","32","33"].includes(id)){
      peak=Math.max(peak,++pending);
      if(pending===3)gate.resolve();
      await Promise.race([gate.promise,Bun.sleep(600)]);
      if(id==="31")await Bun.sleep(35);
      pending--;
      return id==="32"?fail(404):Response.json(person(id,"User"+id));
    }
    if(Object.hasOwn(peopleCases,id))return Response.json(peopleCases[id]);
    if(id==="typedperson")return Response.json({names:[{displayName:42}],emailAddresses:[{value:null}]});
    if(id==="broken")return new Response("bad json");
    if(id==="email")return Response.json({emailAddresses:[{value:"user@example.org"}]});
    if(path.endsWith("/1"))return Response.json({});
    if(!path.endsWith("/2"))return fail(404);
    return Response.json({...person("2","Joe"),phoneNumbers:[{value:"123"}],photos:[{url:"avatar"}],locations:[{value:"London"}],organizations:[{title:"Designer",department:"Team",name:"Co"}]});
  }
  if(path.endsWith("/spaces:findDirectMessage") && q.get("name")==="users/91")return interrupt("missing");
  if(path.endsWith("/spaces:findDirectMessage") && q.get("name")==="users/92")return interrupt("denied");
  if(path.endsWith("/spaces:findDirectMessage") && q.get("name")==="users/93")return interrupt("cut");
  if(path.endsWith("/spaces:findDirectMessage") && q.get("name")==="users/94")return new Response("bad json");
  if(path.endsWith("/spaces:findDirectMessage") && q.get("name")==="users/96")return Response.json(null);
  if(path.endsWith("/spaces:findDirectMessage") && q.get("name")==="users/95")return Response.json("bad");
  if(path.endsWith("/spaces:findDirectMessage") && q.get("name")==="users/98")return fail(503);
  if(path.endsWith("/spaces:findDirectMessage") && q.get("name")==="users/97")return Response.json({error:{code:404,message:"Refused"}},{status:403});
  if(path.endsWith("/spaces:findDirectMessage")&&q.get("name")==="users/777")return metadataResponse({name:"spaces/rich",displayName:"Rich",extra:"@extra@"});
  if(path.endsWith("/rich/messages/cards"))return Response.json({...second,cardsV2:Array.from({length:50},(_,i)=>({
    cardId:String(i),card:{sections:[{widgets:Array(100).fill({textParagraph:{text:"field value"}})}]}
  }))});
  if(path.endsWith("/spaces/rich"))return metadataResponse({...room,extra:"@extra@"});
  if(path.endsWith("/rich/members"))return metadataResponse({memberships:[{
    member:{name:"users/rich",type:"BOT",extra:"@extra@"},role:"ROLE_MANAGER",state:"JOINED",extra:"@extra@"}]});
  if(path.endsWith("/rich/messages/rich"))return metadataResponse(richMessage);
  if(path.endsWith("/rich/messages")){
    if(req.method==="POST")return metadataResponse({name:"spaces/rich/messages/saved",extra:"@extra@"});
    return metadataResponse(q.has("pageToken")?{messages:[second],extra:"@extra@"}:{messages:[richMessage],nextPageToken:"more"});
  }
  if(path.endsWith("/spaces")&&spacesPage==="rich")return metadataResponse({spaces:[
    {...room,name:"spaces/rich",spaceDetails:{description:"Details",extra:"@extra@"},extra:"@extra@"}]});
  if(path.endsWith("/spaces:findDirectMessage"))return q.get("name")==="users/99"?fail(404):Response.json({name:"spaces/dm"});
  if(path.endsWith("/advancing"))return Response.json(room);
  if(path.includes("/advancing/")||path.endsWith("/spaces")&&spacesPage==="advancing"){
    const i=calls.filter((r:any)=>r.path===path).length;
    const nextPageToken=i<4?"same +/=":null;
    if(path.endsWith("/spaces"))return Response.json({spaces:[{...room,name:"spaces/"+i}],nextPageToken});
    if(path.endsWith("/members"))return Response.json({memberships:[{name:"members/"+i,role:"R"+i}],nextPageToken});
    const row={...second,name:"spaces/advancing/messages/"+i,attachment:[{contentName:"photo"+i+".png",attachmentDataRef:{resourceName:"photo"}}]};
    return Response.json({messages:[row],nextPageToken});
  }
  if(path.endsWith("/spaces") && spacesPage!==undefined){
    if(q.has("pageToken"))return Response.json({spaces:[room]});
    return Response.json(spacesPage);
  }
  if(path.endsWith("/spaces"))return Response.json(q.has("pageToken")?{spaces:[room]}:{spaces:[{name:"spaces/dm",spaceType:"DIRECT_MESSAGE",type:"ROOM"}],nextPageToken:"next"});
  if(Object.hasOwn(messageCases,path.split("/").pop()!) && !path.includes("/messages/"))return Response.json(room);
  if(Object.hasOwn(memberCases,path.split("/").pop()!))return Response.json(room);
  if(path.endsWith("/typedspace"))return Response.json({name:123});
  if(path.endsWith("/tokenpage")||path.endsWith("/samepage")||Object.hasOwn(pageCases,path.split("/").pop()!))return Response.json(room);
  if(path.endsWith("/members")){
    const key=path.split("/").at(-2)!;
    if(Object.hasOwn(memberCases,key))return Response.json({memberships:memberCases[key]});
    if(key==="tokenpage" && !q.has("pageToken"))return Response.json({nextPageToken:43});
    if(Object.hasOwn(pageCases,key))return Response.json(pageCases[key]===null?null:{memberships:pageCases[key]});
  }
  if(path.endsWith("/members"))return Response.json({memberships:[{role:"ROLE_MANAGER",member:{name:"users/2"},state:"JOINED"},{member:{name:"users/1",type:"BOT"},state:"INVITED"},{}]});
  if(path.endsWith("/pipeline"))return Response.json(room);
  if(path.endsWith("/pipeline/messages")){
    const last=q.has("pageToken"),id=last?"second":"first";
    const row={...second,name:"spaces/pipeline/messages/"+id,attachment:[0,1,2].map(i=>({
      name:"files/"+id+i,contentName:"same.bin",attachmentDataRef:{resourceName:"transfer-"+id+"-"+i}
    }))};
    return Response.json({messages:[row],nextPageToken:last?undefined:"next"});
  }
  if(path.endsWith("/references"))return Response.json(room);
  if(path.endsWith("/repeat")||path.endsWith("/sparse")||(path.split("/").at(-2)==="spaces" && Object.hasOwn(malformed,path.split("/").pop()!)))return Response.json(room);
  if(path.endsWith("/many")||path.endsWith("/paged")||path.endsWith("/late"))return Response.json(room);
  if(path.endsWith("/partial")||path.endsWith("/team")||path.endsWith("/empty")||path.endsWith("/denied"))return Response.json(room);
  if(path.endsWith("/messages")){
    const space=path.split("/").at(-2)!;
    if(Object.hasOwn(messageCases,space))return Response.json({messages:[messageCases[space]]});
    if(space==="stringpage" && q.has("pageToken"))return Response.json(null);
    if(Object.hasOwn(malformed,space))return Response.json(malformed[space]);
    if(space==="tokenpage")return Response.json(q.has("pageToken")?{messages:[second]}:{nextPageToken:42});
    if(space==="samepage")return Response.json({messages:[second],nextPageToken:q.get("pageSize")==="1"?undefined:"same"});
    if(space==="references")return Response.json({messages:[{...second,attachment:Object.values(references)}]});
    if(space==="many")return Response.json({messages:Array(10).fill(msg),nextPageToken:"more"});
    if(space==="repeat"){
      const row={...second,attachment:[{contentName:"photo.png",attachmentDataRef:{resourceName:"photo"}}]};
      return Response.json(q.has("pageToken")?{messages:[row]}:{messages:[row],nextPageToken:"more"});
    }
    if(path.includes("/sparse/"))return Response.json({messages:[{createTime:"2024-02-31T12:00Z",attachment:[
      {contentName:"Budget.XLSX",driveDataRef:{driveFileId:"spreadsheet"}},
      {contentName:"Budget",driveDataRef:{driveFileId:"spreadsheet"}},
      {source:"DRIVE_FILE",driveDataRef:{},attachmentDataRef:{resourceName:"skip"}},
      {name:"files/raw",driveDataRef:{driveFileId:"empty-meta"}},
      {name:"files/unavailable",driveDataRef:{driveFileId:"forbidden"}}
    ]}]});
    if(path.includes("/paged/")||path.includes("/late/")){
      const token=q.get("pageToken");
      if(!token)return Response.json({messages:[],nextPageToken:"empty /+?"});
      if(token==="empty /+?")return Response.json({messages:[msg],nextPageToken:"last"});
      if(path.includes("/late/"))return fail(403);
      return Response.json({messages:[second]});
    }
    if(path.includes("/partial/"))return Response.json({messages:[{...msg,attachment:[
      {name:"a",contentName:"a,b.pdf",attachmentDataRef:{resourceName:"bad"}},
      {name:"b",contentName:"no ref"},
      {name:"c",contentName:"ok",attachmentDataRef:{resourceName:"ok"}},
      {name:"d",contentName:"OK",attachmentDataRef:{resourceName:"ok"}},
      {name:"f",contentName:"team\ufeffnotes.txt",attachmentDataRef:{resourceName:"ok"}},
      {name:"g",contentName:"TEAM notes.txt",attachmentDataRef:{resourceName:"ok"}},
      {name:"h",contentName:"one\u0085two.txt",attachmentDataRef:{resourceName:"ok"}},
      {name:"e",contentName:"no export",contentType:"application/vnd.google-apps.form",driveDataRef:{driveFileId:"abc"}}
    ]}]});
    if(path.includes("/denied/"))return fail(403);
    if(req.method==="POST" && Object.hasOwn(sendResponses,body?.text))return Response.json(sendResponses[body.text]);
    if(req.method==="POST")return Response.json({name:"spaces/team/messages/sent"});
    if(path.includes("/empty/"))return Response.json({});
    return Response.json(q.has("pageToken")?{messages:[second]}:{messages:[msg],nextPageToken:"next"});
  }
  if(path.endsWith("/missingbody")||path.endsWith("/falsebody"))return Response.json(path.endsWith("/falsebody")?false:null);
  if(path.includes("/messages/") && Object.hasOwn(messageCases,path.split("/").pop()!))return Response.json(messageCases[path.split("/").pop()!]);
  if(path.endsWith("/typed-files"))return Response.json({...second,attachment:Object.values(references)});
  if(path.endsWith("/badfiles"))return Response.json(malformed.badfiles.messages[0]);
  if(path.endsWith("/nullfile"))return Response.json(malformed.nullfile.messages[0]);
  if(path.endsWith("/m1"))return Response.json(msg);
  if(path.endsWith("/m2"))return Response.json(second);
  if(path.endsWith("/limited"))return fail(429);
  if(path.endsWith("/expired"))return fail(401);
  return fail(404);
}});
const url=server.url.origin;
redirect(url,[api.media,api.spaces,api.spaces.members,api.spaces.messages,api.spaces.messages.attachments]);
mock.module("@googleapis/chat",()=>({chat:()=>api}));
const originalFetch=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  const path=String(input).replace(/^https:\/\/(people|chat|www)\.googleapis\.com/,url);
  return originalFetch(path,init);
}) as typeof fetch;
const {registerGChatCommands}=await import("../../src/plugins/google/gchat/commands");
const {directoryPath}=await import("../../src/plugins/google/gchat/directory");
const cache=directoryPath("test@example.org");
mkdirSync(dirname(cache),{recursive:true});
let count=0;
const readCache=()=>existsSync(cache)?JSON.parse(readFileSync(cache,"utf8")):null;
function reset(seed:any){
  if(seed)writeFileSync(cache,JSON.stringify(seed),{mode:0o600});
  else if(existsSync(cache))unlinkSync(cache);
}
async function check(args:string[],options:any={},seed:any=null){
  reset(seed);
  let expected;
  await compareGoogle(registerGChatCommands,["gchat",...args],url+"/v1",calls,{...options,resetFiles(){
    options.resetFiles?.();
    expected=readCache();
    reset(seed);
  }});
  const actual=readCache();
  if(actual){
    assert.equal(statSync(cache).mode&0o777,0o600);
    if(expected.fetchedAt!==seed?.fetchedAt){
      assert.ok(Date.parse(actual.fetchedAt));
      assert.notEqual(actual.fetchedAt,seed?.fetchedAt);
      actual.fetchedAt=expected.fetchedAt;
    }
  }
  assert.deepEqual(actual,expected);
  count++;
}
try{
  spacesPage="rich";
  await check(["spaces"]);
  await check(["send","--space","Engineering","hello"]);
  spacesPage=undefined;
  await check(["list","--space","\ufeff"],{invalid:true});
  await check(["get","\ufeff","--space","team"],{invalid:true});
  directoryCase="rich";
  await check(["get","cards","--space","rich"]);
  await check(["directory","refresh"]);
  await check(["spaces","--with","777"]);
  await check(["user","rich"]);
  await check(["members","--space","rich"]);
  for(const format of ["text","json"]){
    await check(["get","rich","--space","rich","--format",format]);
    await check(["list","--space","rich","--format",format]);
    await check(["list","--space","rich","--format",format,"--limit","1"]);
    await check(["attachments","--space","rich","--dry-run","--format",format,"--out",mkdtempSync("/tmp/rich-")]);
  }
  directoryCase="";
  await check(["download","spaces/team/messages/m1/attachments/rich","--out",mkdtempSync("/tmp/rich-")+"/out"]);
  const target=mkdtempSync("/tmp/chat-existing-")+"/out";
  writeFileSync(target,"previous",{mode:0o640});
  const original=statSync(target);
  for(const id of ["cut","chunked"]){
    await check(["download","spaces/team/messages/m1/attachments/"+id,"--out",target]);
    assert.equal(readFileSync(target,"utf8"),"previous");
  }
  for(const id of ["cut","chunked","media/direct"]){
    await check(["download",id,"--out",target],{resetFiles(){
      assert.equal(statSync(target).ino,original.ino);
      assert.equal(statSync(target).mode,original.mode);
      writeFileSync(target,"previous");
    }});
    assert.equal(statSync(target).ino,original.ino);
    assert.equal(statSync(target).mode,original.mode);
    // Keep an existing file intact even when Bun streamed a partial body.
    if(id!=="media/direct")assert.equal(readFileSync(target,"utf8"),"previous");
    else assert.deepEqual([...readFileSync(target)],[0,3,7,9]);
  }
  for(const key of Object.keys(peopleCases))await check(["user",key]);
  for(const key of Object.keys(memberCases))await check(["members","--space",key]);
  await check(["list","--space","typedspace"]);
  for(const space of [
    {name:"team",displayName:"Project Team"},
    {name:"spaces/team",displayName:42,spaceDetails:{description:12}},
    {name:42,displayName:"Project Team"},
    {name:"spaces/team",displayName:"Project Team",spaceDetails:{description:["Project","Team"]}},
    {name:"spaces/team",displayName:"Project Team",spaceType:"GROUP_CHAT"},
  ]){
    spacesPage={spaces:[space]};
    await check(["spaces"]);
    await check(["spaces","--filter","project"]);
    await check(["list","--space","Project Team"]);
    await check(["send","--space","Project Team","hello"]);
  }
  // The first display-name match wins, even with conflicting later entries.
  spacesPage={spaces:[
    {name:"spaces/team",displayName:"Équipe Produit"},
    {name:"spaces/other",displayName:"équipe produit"},
    {name:"spaces/invalid",displayName:42},
  ]};
  await check(["send","--space"," ÉQUIPE PRODUIT ","--thread","spaces/team/threads/abc","hello"]);
  await check(["members","--space","équipe produit"]);
  await check(["get","spaces/team/messages/m1","--space","Équipe Produit"]);
  spacesPage=undefined;
  for(const key of ["missingbody","falsebody"])await check(["get",key,"--space","team"]);
  for(const key of Object.keys(messageCases)){
    for(const args of [["get",key,"--space","team"],["list","--space",key]]){
      const seed=key==="cachename"?{fetchedAt:new Date().toISOString(),users:{"users/1":{displayName:42,email:""}}}:null;
      for(const format of [[],["--format","json"]])await check([...args,...format],{},seed);
    }
  }
  spacesPage="advancing";
  await check(["spaces"]);
  spacesPage=undefined;
  await check(["members","--space","advancing"]);
  await check(["list","--space","advancing","--limit","1005"]);
  await check(["attachments","--space","advancing","--dry-run","--out",mkdtempSync("/tmp/chat-pages-")]);
  directoryCase="advancing";
  await check(["directory","refresh"]);
  assert.equal(readCache().syncToken,"final");
  directoryCase="";
  for(spacesPage of [null,{spaces:{}},{spaces:[null]},{spaces:"ab"},{nextPageToken:42}]){
    await check(["spaces"]);
  }
  spacesPage=undefined;
  for(const key of [...Object.keys(pageCases),"tokenpage"])await check(["members","--space",key]);
  for(const key of ["samepage","tokenpage"]){
    await check(["list","--space",key,"--limit","3"]);
  }
  await check(["attachments","--space","tokenpage","--dry-run","--out",mkdtempSync("/tmp/chat-pages-")]);
  // A failed later page must never commit the preceding additions or deletions.
  const stale={fetchedAt:"2020-01-01T00:00:00Z",syncToken:"old",users:{
    "users/1":{displayName:"Cached",email:"cached@example.org"},"users/9":{displayName:"Stale"}
  }};
  for(directoryCase of Object.keys(directoryPages)){
    breakFull=false;
    await check(["get","m1","--space","team"],{},stale);
    breakFull=true;
    await check(["get","m1","--space","team"],{},stale);
    await check(["directory","refresh"],{},stale);
  }
  for(directoryCase of ["cut","chunked","denied","invalid"]){
    await check(["directory","refresh"],{},stale);
    assert.deepEqual(readCache(),stale);
  }
  directoryCase="outage";
  for(const args of [
    ["get","m1","--space","team"],["spaces","--with","1"],["spaces","--with","users/1"],
    ["spaces","--with","cached@example.org"],["directory","refresh"]
  ]){
    await check(args,{},stale);
    assert.deepEqual(readCache(),stale);
  }
  directoryCase="recover";
  breakFull=false;
  await check(["spaces","--with","revised@example.org"],{},stale);
  directoryCase="";
  await check(["user","91"],{},{fetchedAt:new Date().toISOString(),users:{"users/91":{displayName:"Cached"}}});
  for(const id of ["91","92","93","94","95","96"])await check(["spaces","--with",id]);
  for(const email of ["Ö@example.org",42])await check(["spaces","--with","ö@example.org"],{invalid:email===42},{
    fetchedAt:new Date().toISOString(),users:{"users/1":{displayName:"Contact",email}}
  });
  for(const id of serviceErrorIds)await check(["get",id,"--space","team"]);
  for(const format of ["text","json"]){
    for(const space of ["references","badtitle","badname"])await check(["list","--space",space,"--format",format]);
    await check(["get","typed-files","--space","team","--format",format]);
  }
  for(const limit of ["0","bad","-0","10more"])
    await check(["list","--space","many","--limit",limit]);
  for(const limit of ["-1","-2abc","-123456789012345678901","0","NaN","2.5","", "+2"])
    await check(["list","--space","team","--limit",limit]);
  await check(["list","--space","denied","--limit","-3"]);
  for(const since of ["-000001-01-01","-270000-01-02","+270000-01-02"]){
    await check(["list","--space","team","--since",since,"--until","+010000-01-01"]);
    await check(["attachments","--space","team","--since",since,"--dry-run"]);
  }
  for(const since of [...messageDates,...invalidMessageDates]){
    await check(["list","--space","team","--since",since,"--until","Jan 3, 2024 12:00 AM EST"]);
    await check(["attachments","--space","team","--since",since,"--dry-run"],{invalid:invalidMessageDates.includes(since)});
  }
  for(const space of ["nullmember","badmembers","profiles"])await check(["members","--space",space]);
  for(const op of ["members","list","attachments"]){
    await check([op,"--space","parallel",...(op==="attachments"?["--dry-run","--out",mkdtempSync("/tmp/chat-parallel-")]:[])],{resetFiles:verifyOverlap},{
      fetchedAt:new Date().toISOString(),users:op==="members"?{"users/32":{displayName:"Directory entry"}}:{}
    });
    verifyOverlap();
  }
  for(const args of [
    ["spaces"],["spaces","--filter","ENG"],["spaces","--filter","no"],["spaces","--with","1"],["spaces","--with","users/2"],["spaces","--with","ADA@example.org"],["spaces","--with","98"],["spaces","--with","97"],["spaces","--with","99"],["spaces","--with","none@example.org"],["spaces","--with","foo"],
    ["members","--space","team"],["user","1"],["user","users/2"],["user","unavailable"],["user","none"],["user","broken"],["directory","refresh"],
    ["get","m1","--space","team"],["get","m2","--space","team"],["get","spaces/team/messages/m1","--space","spaces/team/","--format","json"],
    ["get","missing","--space","team"],["get","limited","--space","team"],["get","expired","--space","team"],
    ["get","spaces/other/messages/x","--space","team"],["get","spaces/team/threads/t","--space","team"],
    ["list","--space","paged","--limit","1"],["list","--space","paged","--limit","2"],
    ["list","--space","late","--limit","1"],["list","--space","late","--limit","2"],
    ["list","--space","\ufeffteam","--limit","\ufeff1"],["list","--space","paged","--limit","100000000000000000000"],
    ["list","--space","engineering"],["list","--space","team","--limit","1"],["list","--space","team","--limit","1001","--format","json"],
    ["list","--space","empty"],["list","--space","absent"],["list","--space","denied"],
    ["list","--space","team","--since","2026-01-01","--until","2026-02-01","--thread","spaces/team/threads/abc"],
    ["list","--space","team","--thread","spaces/other/threads/abc"],
    ["send","--space","team","Hi\\!"],["send","--space","team","--thread","t","Hey"],["send","--space","denied","Hello"],
    ["send","--space","team","--attachment","absent"],["send","--space","team","--thread","spaces/wrong/threads/t","--attachment","absent"]
  ])await check(args);
  await check(["send","--space","team"],{stdin:new Uint8Array([65,255,66])});
  await check(["send","--space","team"],{stdin:"\ufeff hello \ufeff"});
  await check(["send","--space","team","--json"],{stdin:'\ufeff{"text":"hi"}'});
  await check(["send","--space","team"],{stdin:"  Hello\n"});
  await check(["send","--space","team","--json"],{stdin:JSON.stringify({cardsV2:[{cardId:"demo"}]})});
  await check(["send","--space","team","test"],{readOnly:true});
  for(const args of [["list","--space","spaces/x/messages/y"],["send"],["send","Hi"],["send","--json"],["send","Hi","--json"],["send","--json","absent"],["get","m1","--space","x","--format","csv"],["attachments","--space","x","--since","bad"]])await check(args,{invalid:true});
  for(const args of [["spaces"],["user","1"],["members","--space","team"],["directory","refresh"],["list","--space","team"],["get","m1","--space","team"],["send","test","--thread","t"],["send","--attachment","absent"],["download","abc"]])await check(args,{invalid:true,webhook:true});
  for(const fetchedAt of [Date.now(),new Date().toString(),new Date().toUTCString(),"invalid"]){
    await check(["get","m1","--space","team"],{},{
      fetchedAt,syncToken:"current",users:{"users/1":{displayName:"Cached"}}
    });
  }
  for(const syncToken of ["current","expired","fresh","unavailable",42,true,0]){
    await check(["get","m1","--space","team"],{},{
      fetchedAt:syncToken==="fresh"?new Date().toISOString():"2020-01-01T00:00:00Z",syncToken,
      users:{"users/9":{displayName:"Stale"},"users/1":{displayName:"Cached"}}
    });
  }
  for(const space of Object.keys(malformed))await check(["list","--space",space]);
  for(const id of ["badfiles","nullfile"])await check(["get",id,"--space","team"]);
  for(const args of [
    ...["2024-01-01T00:00","2024-01-01T02:00:00+0200","2023-02-29","2023-12-31T24:00Z","2023-10-29T02:30:00","2023-03-26T02:30:00","2023-12","2023"].map(since=>["attachments","--space","team","--since",since,"--until","2024-01-03","--dry-run"]),
    ...Object.keys(malformed).map(space=>["attachments","--space",space,"--dry-run"]),
    ["attachments","--space","references","--dry-run"],["attachments","--space","references"],
    ["attachments","--space","pipeline"],["attachments","--space","repeat"],["attachments","--space","repeat","--dry-run"],
    ["attachments","--space","sparse"],["attachments","--space","sparse","--dry-run"],
    ["attachments","--space","team","--dry-run"],["attachments","--space","team","--format","json"],
    ["attachments","--space","empty"],["attachments","--space","partial"],["attachments","--space","partial","--format","json"],
    ["download","unavailable"],["download","media/direct"],["download","forward"],["download","bad"],
    ...[...Object.keys(references),...driveCases,"one","two","native","none","restricted","missing","badcsv"].map(id=>["download","spaces/team/messages/m1/attachments/"+id])
  ]){
    const dir=mkdtempSync("/tmp/chat-files-");
    const snapshot=()=>readdirSync(dir).sort().map(f=>[
      f,(statSync(dir+"/"+f).mode&0o777).toString(8),readFileSync(dir+"/"+f).toString("base64")
    ]);
    let expected:string[][]=[];
    const dest=args[0]==="download"?dir+"/file":dir+"/../"+dir.split("/").pop()+"/";
    await check([...args,"--out",dest],{resetFiles(){
      if(args.includes("pipeline"))verifyDownloads();
      expected=snapshot();
      for(const [name] of expected)unlinkSync(dir+"/"+name);
    }});
    if(args.includes("pipeline"))verifyDownloads();
    assert.deepEqual(snapshot(),expected,args.join(" "));
  }
  for(const separator of ["\ufeff","\u0085"]){
    const dir=mkdtempSync("/tmp/chat-grant-");
    await check(["download","spaces/team/messages/m1/attachments/one","--out",dir+"/file"],
      {scope:"https://www.googleapis.com/auth/chat.messages.readonly"+separator+"https://www.googleapis.com/auth/drive.readonly"});
  }
  const uploads=mkdtempSync("/tmp/chat-uploads-");
  const sample=uploads+"/sample.txt";
  writeFileSync(sample,"Hello");
  for(const key of Object.keys(sendResponses)){
    await check(["send","--space","team",key]);
    await check(["send","--space","team","--thread","t","--attachment",sample,"--json"],{stdin:JSON.stringify({text:key})});
  }
  for(const thread of ["spaces/team/threads/abc///","spaces/other/threads/bad","spaces/team/messages/m1","  ","topics/xyz","équipe"]){
    await check(["send","--space","team","--thread",thread,"--attachment",sample,"--json"],{stdin:JSON.stringify({text:"Hi",thread:{threadKey:"existing"},attachment:[{name:"prior"}]})});
  }
  for(const stdin of ['{"text":"new","10":"ten","2":"two"}','{"thread":{"name":"existing"},"text":"Hi"}','{"text":"Hello","attachment":false}','{"text":"test","cardsV2":[{"value":100000000000000000000}]}']){
    await check(["send","--space","team","--thread","t","--attachment",sample,"--json"],{stdin});
  }
  const singleUploads=[...serviceErrorIds,"demo.MD","Résumé 2026.PDF",".png","noext",...["png","jpg","jpeg","webp","svg","csv","json","zip","mp4","mov","mp3","wav","docx","xlsx","pptx"].map(ext=>"upload."+ext),"no-ref","refused","plain-ref","null-data","string-ref","false-ref","bom-ref"];
  for(const name of [...singleUploads,"media.gif"])writeFileSync(uploads+"/"+name,Buffer.from([0,2,255,1,13,9,10]));
  for(const name of singleUploads)await check(["send","--space","team","--attachment",uploads+"/"+name]);
  const many=["start.bin",...Array.from({length:8},(_,i)=>i+".bin"),"end.bin"];
  const failures=["slow.bin","fast.bin"];
  for(const name of [...many,...failures])writeFileSync(uploads+"/"+name,name);
  const sendFiles=(names:string[])=>["send","--space","team",...names.flatMap(n=>["--attachment",uploads+"/"+n])];
  await check(sendFiles(many),{resetFiles(){lastUpload=Promise.withResolvers<void>()}});
  await check(sendFiles(failures),{resetFiles:verifyEarlyFailure});
  verifyEarlyFailure();
  await check(["send","--space","team","--thread","","--attachment",uploads+"/demo.MD"]);
  for(const payload of ["null","false","true","0","42",'""','"abc"','[{"text":"card"}]', '{"attachment":123}']){
    await check(["send","--space","team","--attachment",uploads+"/demo.MD","--json"],{stdin:payload});
  }
  for(const stdin of ['{"text":"card","cardsV2":[{"n":1e309,"label":"1e309"}]}',"1e309","-1e309","1e-500"])
    await check(["send","--space","team","--json"],{stdin});
  const payload=uploads+"/rich.json";
  writeFileSync(payload,JSON.stringify({text:"Hi",attachment:[{name:"existing"}]}));
  await check(["send","--space","team","--json",payload,"--thread","t","--attachment",uploads+"/media.gif","--attachment",uploads+"/demo.MD"]);
  await check(["download","spaces/team/messages/m1/attachments/one","--out",uploads+"/blocked"],{scope:"https://www.googleapis.com/auth/chat.messages.readonly"});
  assert(!existsSync(uploads+"/blocked"));
  console.log("Matched "+count+" Chat cases against Bun");
} finally{broken.stop();server.stop(true);}
