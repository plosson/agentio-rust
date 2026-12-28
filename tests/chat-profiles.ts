import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {mkdtempSync,readFileSync,rmSync,statSync,writeFileSync} from "node:fs";
import {compareGoogleProfiles,googleListener} from "./google-profiles";
import {driveBody} from "./drive-wire";

const home=mkdtempSync("/tmp/chat-profiles-"),dir=home+"/export",output=home+"/file",input=home+"/agenda.bin";
const data=Buffer.from([0,254,1,13,10,9,0]),document=Buffer.from([80,75,3,4,0,255,1,13]);
const room={name:"spaces/team",displayName:"Équipe",spaceType:"SPACE"};
const person={resourceName:"people/1",names:[{displayName:"Ana"}],emailAddresses:[{value:"ana@example.org"}]};
const attachment={name:"spaces/team/messages/m1/attachments/one",contentName:"agenda.bin",
  contentType:"application/octet-stream",attachmentDataRef:{resourceName:"media/file"}};
const message={name:"spaces/team/messages/m1",text:"Agenda 📅",createTime:"2026-03-10T12:00:00Z",
  sender:{name:"users/1",type:"HUMAN"},thread:{name:"spaces/team/threads/t"},attachment:[
    attachment,{name:"spaces/team/messages/m1/attachments/two",contentName:"Minutes",source:"DRIVE_FILE",
      contentType:"application/vnd.google-apps.document",driveDataRef:{driveFileId:"doc"}}
  ]};
const reads=[
  ["gchat","directory","refresh"],["gchat","spaces"],["gchat","members","--space","team"],
  ["gchat","user","1"],["gchat","get","m1","--space","team","--format","json"],
  ["gchat","list","--space","team","--thread","t","--since","2026-03-01"],
  ["gchat","download",attachment.name,"--out",output],
  ["gchat","attachments","--space","team","--format","json","--out",dir]
];
const writes=[["gchat","send","--space","Équipe","--thread","t","--attachment",input]];
const calls:any[]=[];
const server=Bun.serve({...googleListener,async fetch(req){
  const u=new URL(req.url),path=decodeURIComponent(u.pathname);
  const bytes=Buffer.from(await req.arrayBuffer());
  const body=driveBody(bytes,(req.headers.get("content-type")||"").replaceAll('"',""));
  calls.push({host:u.hostname,path:u.pathname,method:req.method,query:Object.fromEntries(u.searchParams),body,auth:req.headers.get("authorization")});
  switch(path){
    case "/v1/people:listDirectoryPeople":return Response.json(u.searchParams.has("pageToken")?
      {people:[{resourceName:"people/2",names:[{displayName:"Jay"}]}],nextSyncToken:"stored"}:
      {people:[person],nextPageToken:"more +/"});
    case "/v1/people/1":return Response.json(person);
    case "/v1/spaces":return Response.json({spaces:[room]});
    case "/v1/spaces/team":return Response.json(room);
    case "/v1/spaces/team/members":return Response.json({memberships:[{role:"ROLE_MANAGER",member:message.sender,state:"JOINED"}]});
    case "/v1/spaces/team/messages/m1":return Response.json(message);
    case "/v1/spaces/team/messages":return Response.json(req.method==="POST"?{name:"spaces/team/messages/sent"}:{messages:[message]});
    case "/v1/spaces/team/messages/m1/attachments/one":return Response.json(attachment);
    case "/v1/media/media/file":return new Response(data);
    case "/drive/v3/files/doc/export":return new Response(document);
    case "/upload/v1/spaces/team/attachments:upload":return Response.json({attachmentDataRef:{attachmentUploadToken:"upload-ref"}});
    default:return Response.json({error:{code:404,message:"Not found"}},{status:404});
  }
}});
try{
  writeFileSync(input,data);
  await compareGoogleProfiles({home,services:["gchat"],reads,writes,calls,origin:server.url.origin,
    missing:[["gchat","get","missing","--space","team"]],
    input:([,op])=>op==="send"?Buffer.from("Review 📅\n"):undefined,
    before([,op]){
      if(op==="download")rmSync(output,{force:true});
      if(op==="attachments")rmSync(dir,{recursive:true,force:true});
    },
    verify([,op],requests){
      if(op==="directory")assert.equal(requests[1].query.pageToken,"more +/");
      if(op==="download")assert.deepEqual(readFileSync(output),data);
      if(op==="send"){
        const [upload,send]=requests.slice(-2);
        assert.equal(upload.body.meta.filename,"agenda.bin");
        assert.deepEqual(Buffer.from(upload.body.data,"base64"),data);
        assert.equal(send.path,"/v1/spaces/team/messages");
        assert.equal(send.query.messageReplyOption,"REPLY_MESSAGE_OR_FAIL");
        assert.deepEqual(send.body,{text:"Review 📅",thread:{name:"spaces/team/threads/t"},
          attachment:[{attachmentDataRef:{attachmentUploadToken:"upload-ref"}}]});
      }
    },
    snapshot([,op],out,profile){
      if(op==="directory"){
        const path=out.match(/^Path: (.+)$/m)?.[1];
        const hash=createHash("sha256").update(profile+"@example.org").digest("hex").slice(0,24);
        assert(path?.startsWith(home+"/")&&path.endsWith("/cache/gchat/"+hash+"/directory.json"));
        assert.equal(statSync(path).mode&0o777,0o600);
        const {fetchedAt,...cache}=JSON.parse(readFileSync(path,"utf8"));
        assert(Number.isFinite(Date.parse(fetchedAt))&&out.includes("Fetched at: "+fetchedAt));
        assert.equal(cache.syncToken,"stored");
        assert.equal(cache.users["users/1"].displayName,"Ana");
        return cache;
      }
      if(op==="attachments"){
        const json=readFileSync(dir+"/manifest.json","utf8");
        const rows=JSON.parse(json);
        assert.deepEqual(rows.map(row=>row.status),["saved","saved"]);
        assert.deepEqual(readFileSync(rows[0].savedPath),data);
        assert(rows[1].savedPath.endsWith(".docx"));
        assert.deepEqual(readFileSync(rows[1].savedPath),document);
        return {json,csv:readFileSync(dir+"/manifest.csv","utf8")};
      }
    }
  });
  console.log("Matched all nine Chat commands locally and through both vault hubs, including directory caches, media bytes and attachment manifests");
}finally{
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
