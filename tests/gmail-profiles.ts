import assert from "node:assert/strict";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {compareGoogleProfiles,googleListener} from "./google-profiles";

const home=mkdtempSync("/tmp/gmail-profiles-"),pdf=home+"/invoice.pdf",dir=home+"/downloads",input=home+"/receipt.bin";
const data=Buffer.from([1,0,254,13,10,255]);
const headers=Object.entries({From:"Ada <ada@example.org>",To:"sales@example.org",Subject:"Receipt",Date:"1 Jun 2026",
  "Message-ID":"<receipt@example.org>","Reply-To":"team@example.org"}).map(([name,value])=>({name,value}));
const mail={id:"abc",threadId:"feed",snippet:"Receipt",labelIds:["INBOX"],payload:{headers,parts:[
  {mimeType:"text/plain",body:{data:Buffer.from("Invoice 123").toString("base64url")}},
  {filename:"receipt.bin",mimeType:"application/octet-stream",body:{attachmentId:"part",size:data.length}}
]}};
const rule={id:"rule",criteria:{from:"ada@example.org"},action:{addLabelIds:["L1"],removeLabelIds:["INBOX"]}};
const reads=[
  ["list","--limit","1"],["get","abc","--format","json"],["search","--query","from:ada","--ids-only","--limit","2"],
  ["labels","list"],["filters","list"],["filters","get","rule"],
  ["attachment","abc","--name","receipt.bin","--output",dir],["export","abc","--output",pdf]
];
const writes=[
  ["send","--reply-to","feed","--body","-","--attachment",input],
  ["draft","--to","ada@example.org","--subject","Résumé","--body","Hello"],["draft","delete","r-demo"],
  ["archive","abc","def"],["mark","abc","--read"],["labels","create","New"],["labels","delete","Urgent"],
  ["labels","rename","Urgent","Later"],["filters","create","--query","is:starred","--apply","Urgent","--remove","inbox"],
  ["filters","delete","rule"],["label","abc","--apply","urgent"]
];
let lookup="";
const calls:any[]=[];
const server=Bun.serve({...googleListener,async fetch(req){
  const u=new URL(req.url),path=u.pathname.replace(/^\/gmail\/v1\/users\/me/,"");
  const raw=await req.text(),body=raw?JSON.parse(raw):null;
  const envelope=body?.message??body;
  if(envelope?.raw){
    let mime=Buffer.from(envelope.raw,"base64url").toString();
    for(const [,token] of mime.matchAll(/multipart\/mixed; boundary="([^"]+)"/g))mime=mime.replaceAll(token,"boundary");
    envelope.raw=mime;
  }
  calls.push({host:u.hostname,path:u.pathname,method:req.method,query:[...u.searchParams].sort(),body,auth:req.headers.get("authorization")});
  if(req.method==="DELETE"||path==="/messages/batchModify")return new Response(null,{status:204});
  switch(path){
    case "/messages":return Response.json(u.searchParams.has("pageToken")?
      {messages:[{id:"def",threadId:"beef"}]}:{messages:[{id:"abc",threadId:"feed"}],nextPageToken:"more +/"});
    case "/messages/def":return Response.json({...mail,id:"def",threadId:"beef"});
    case "/messages/abc":case "/messages/abc/modify":return Response.json(mail);
    case "/messages/abc/attachments/part":return Response.json({data:data.toString("base64url")});
    case "/drafts/null-draft":return Response.json(null);
    case "/threads/denied":return Response.json({error:{code:403,message:"Thread denied"}},{status:403});
    case "/threads/feed":return Response.json({messages:[mail,{labelIds:["DRAFT"]}]});
    case "/profile":
      if(lookup==="Denied")return Response.json({error:{code:403,message:"Profile denied"}},{status:403});
      if(lookup==="Null")return Response.json(null);
      return Response.json({emailAddress:"owner@example.org"});
    case "/messages/send":return Response.json({id:"sent",threadId:"feed"});
    case "/drafts":return Response.json({id:"r-demo",message:{id:"saved",threadId:"beef"}});
    case "/labels":if(!body)return Response.json({labels:[{id:"L1",name:"Urgent",type:"user"},{id:"INBOX",name:"INBOX",type:"system"}]});
      return Response.json({id:"L2",...body});
    case "/labels/L1":return Response.json({id:"L1",...body});
    case "/settings/filters":return Response.json(body?{id:"new",...body}:{filter:[rule]});
    case "/settings/filters/rule":return Response.json(rule);
    default:return Response.json({error:{code:404,message:"Not found"}},{status:404});
  }
}});
try{
  writeFileSync(input,data);
  const gmail=(args:string[])=>["gmail",...args];
  await compareGoogleProfiles({home,services:["gmail"],reads:reads.map(gmail),writes:writes.map(gmail),
    failedLookup:[
      gmail(["draft","null-draft","--reply-to","feed","--body","Text"]),
      ...["send","draft"].flatMap(op=>[
        gmail([op,"--reply-to","denied","--body","Text"]),
        gmail([op,"--reply-to","missing","--body","Text"]),
        ...["Denied","Null"].map(subject=>gmail([op,"--to","ada@example.org","--subject",subject,"--body","Hello"])),
      ]),
    ],
    missing:[["gmail","get","missing"]],calls,origin:server.url.origin,
    input:([,op])=>op==="send"?Buffer.from("Review invoice\n"):undefined,
    before(step){
      const [,op]=step;
      lookup=step.includes("--subject")?step[step.indexOf("--subject")+1]:"";
      if(op==="attachment")rmSync(dir,{recursive:true,force:true});
      if(op==="export")rmSync(pdf,{force:true});
    },
    verify(step,requests){
      const [,op,id]=step;
      const paths=requests.map(r=>r.path);
      if(id==="null-draft"){
        assert.deepEqual(paths,["/gmail/v1/users/me/drafts/null-draft"]);
        return;
      }
      if(id==="--reply-to"&&step[3]!=="feed"){
        assert.deepEqual(paths,["/gmail/v1/users/me/profile","/gmail/v1/users/me/threads/"+step[3]]);
        return;
      }
      if(lookup==="Denied"||lookup==="Null"){
        assert.deepEqual(paths,["/gmail/v1/users/me/profile"]);
        return;
      }
      if(op==="attachment")assert.deepEqual(readFileSync(dir+"/receipt.bin"),data);
      if(op==="search")assert.equal(new Map(requests[1].query).get("pageToken"),"more +/");
      if(op==="send"){
        const {threadId,raw}=requests.at(-1).body;
        assert.equal(threadId,"feed");
        assert(raw.includes("team@example.org")&&raw.includes("In-Reply-To: <receipt@example.org>"));
        assert(raw.includes(data.toString("base64")));
      }
    },
    snapshot([,op]){
      if(op!=="export")return;
      const result=Bun.spawnSync(["pdftotext",pdf,"-"]);
      assert.equal(result.exitCode,0,result.stderr.toString());
      const text=result.stdout.toString();
      assert.match(text,/Invoice 123/);
      return text;
    }
  });
  console.log("Matched all 19 Gmail commands locally and through both vault hubs, including MIME replies, attachments and PDF text");
}finally{
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
