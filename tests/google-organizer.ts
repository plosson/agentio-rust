import assert from "node:assert/strict";
import {mkdtempSync,rmSync} from "node:fs";
import {compareGoogleProfiles,googleListener} from "./google-profiles";

const start="2026-03-26T14:30:00+01:00",end="2026-03-26T15:00:00+01:00";
const range=["--from",start,"--to",end];
const reads=[
  ["gtasks","lists","list"],["gtasks","list","work","--show-hidden"],["gtasks","get","work","abc"],
  ["gcal","calendars"],["gcal","events","primary",...range],["gcal","get","primary","abc"],
  ["gcal","search","room & café","--calendar","work@example.org",...range],
  ["gcal","freebusy","primary, team@example.org",...range]
];
const writes=[
  ["gtasks","lists","create","Work"],["gtasks","add","work","--title","Book room","--due","2026-03-26"],
  ["gtasks","update","work","abc","--title","Reserve café","--due",""],
  ["gtasks","move","work","abc","--previous","prev"],["gtasks","done","work","abc"],
  ["gtasks","undo","work","abc"],["gtasks","delete","work","abc"],["gtasks","clear","work"],
  ["gtasks","lists","delete","work"],
  ["gcal","create","primary","--summary","Planning",...range,"--timezone","Europe/Brussels","--rrule","RRULE:FREQ=WEEKLY"],
  ["gcal","update","primary","abc","--add-attendee","new@example.org","--summary","Planning 2"],
  ["gcal","respond","primary","abc","--status","AcCePtEd","--comment","See you there"],
  ["gcal","delete","primary","abc","--send-updates","externalOnly"]
];
const services=["gtasks","gcal"];
const home=mkdtempSync("/tmp/google-organizer-");
const calls:any[]=[];
const server=Bun.serve({...googleListener,async fetch(req){
  const u=new URL(req.url),path=decodeURIComponent(u.pathname);
  const text=await req.text(),body=text?JSON.parse(text):null;
  calls.push({host:u.hostname,path:u.pathname,method:req.method,query:Object.fromEntries(u.searchParams),body,auth:req.headers.get("authorization")});
  if(path.endsWith("/missing"))return Response.json({error:{code:404,message:"Not found"}},{status:404});
  if(req.method==="DELETE"||path.endsWith("/clear"))return new Response(null,{status:204});
  if(path.startsWith("/tasks/v1/")){
    const list={id:"work",title:"Work",updated:start};
    if(path.endsWith("/@me/lists"))return Response.json(body?list:{items:[list]});
    const task={id:"abc",title:"Book room",status:"needsAction",updated:start,notes:"Ask André",...body};
    return Response.json(path.endsWith("/tasks")&&req.method==="GET"?{items:[task]}:task);
  }
  if(path.endsWith("/calendarList"))return Response.json({items:[{id:"primary",summary:"Work",primary:true,timeZone:"Europe/Brussels"}]});
  if(path.endsWith("/freeBusy"))return Response.json({calendars:{primary:{busy:[{start,end}]},"team@example.org":{errors:[{reason:"notFound"}]}}});
  const event={id:"abc",summary:"Planning",start:{dateTime:start,timeZone:"Europe/Brussels"},end:{dateTime:end},
    attendees:[{email:"owner@example.org",organizer:true},{email:"writer@example.org",self:true,responseStatus:"tentative"}],
    htmlLink:"https://fixture.invalid/event",...body};
  if(path.endsWith("/events")&&req.method==="GET")return Response.json({items:[event]});
  if(path.endsWith("/events")||path.endsWith("/events/abc"))return Response.json(event);
  return new Response("Unexpected fixture request",{status:400});
}});
try{
  await compareGoogleProfiles({home,services,reads,writes,calls,origin:server.url.origin,
    missing:services.map(id=>[id,"get",id==="gcal"?"primary":"work","missing"]),
    input:step=>["add","update","create"].includes(step[1])?Buffer.from("Agenda 📝\nSecond line\n"):undefined,
    verify(step,requests,input){
      const last=requests.at(-1);
      if(input)assert.equal(last.body[step[0]==="gtasks"?"notes":"description"],input.toString().trim());
      if(step[0]==="gtasks"&&step[1]==="update")assert.equal(last.body.due,null);
      if(step[1]==="respond"){
        assert.deepEqual(requests.map(r=>r.method),["GET","PATCH"]);
        assert.deepEqual(last.body.attendees,[
          {email:"owner@example.org",organizer:true},
          {email:"writer@example.org",self:true,responseStatus:"accepted",comment:"See you there"}
        ]);
      }
    }
  });
  console.log("Google Tasks and Calendar matched 158 successful commands, 130 read-only denials and 12 missing items locally and through both hubs");
}finally{
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
