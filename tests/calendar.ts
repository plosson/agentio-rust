import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {redirect,compareGoogle} from "./google";
import {calendar} from "@googleapis/calendar";

if(!await Bun.file("/.dockerenv").exists()) throw Error("Docker only");
const sdk = calendar({version:"v3"});
const start="2026-03-26T14:30:00+01:00", end="2026-03-26T15:00:00+01:00";
const event={
  id:"abc",summary:"Planning",description:"Agenda",location:"Room 3",colorId:"4",
  start:{dateTime:start,timeZone:"Europe/Brussels"},end:{dateTime:end},
  transparency:"transparent",visibility:"private",eventType:"focusTime",
  attendees:[{email:"a@example.org",self:true,responseStatus:"tentative"},{email:"b@example.org",organizer:true,optional:true}],
  recurrence:["RRULE:FREQ=WEEKLY"],reminders:{useDefault:false,overrides:[{method:"popup",minutes:10}]},
  conferenceData:{entryPoints:[{entryPointType:"video",uri:"https://fixture.invalid/video"}]},
  htmlLink:"https://fixture.invalid/event",hangoutLink:"https://fixture.invalid/meet"
};
const calls:unknown[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=decodeURIComponent(u.pathname);
  const text=await req.text();
  const body=text?JSON.parse(text):null;
  if(body?.conferenceData?.createRequest){
    assert.match(body.conferenceData.createRequest.requestId,/^agentio-[0-9]+$/);
    body.conferenceData.createRequest.requestId="normalized";
  }
  calls.push({path,method:req.method,query:Object.fromEntries(u.searchParams),body,auth:req.headers.get("authorization")});
  if(path.endsWith("/missing"))return Response.json({error:{message:"not found"}},{status:404});
  if(path.endsWith("/blocked"))return Response.json({error:{message:"Calendar inaccessible"}},{status:403});
  if(path.endsWith("/calendarList"))return Response.json({items:[{id:"owner",primary:true,summary:"Work",description:"📅".repeat(42),accessRole:"owner",timeZone:"UTC"},{id:"unnamed"}]});
  if(path.endsWith("/timezone"))return Response.json({value:"America/New_York"});
  if(path.endsWith("/team"))return Response.json({timeZone:"Europe/London"});
  if(path.endsWith("/primary"))return Response.json({});
  if(path.endsWith("/events") && req.method==="GET")return Response.json({items:[event,{id:"day",start:{date:"2026-01-01"},end:{date:"2026-01-02"}}],nextPageToken:"more"});
  if(path.endsWith("/freeBusy"))return Response.json({calendars:{first:{busy:[{start,end}]},second:{errors:[{reason:"notFound"}]}}});
  if(req.method==="DELETE") return new Response(null,{status:204});
  if(path.endsWith("/single"))return Response.json({id:"single",start:{dateTime:start},end:{dateTime:end}});
  if(path.endsWith("/solo"))return Response.json({...event,attendees:[]});
  if(path.endsWith("/organizer"))return Response.json({...event,attendees:[{self:true,organizer:true}]});
  return Response.json(event);
}});
const url=server.url.origin;
redirect(url,[sdk.calendarList,sdk.events,sdk.calendars,sdk.settings,sdk.freebusy]);
mock.module("@googleapis/calendar",()=>({calendar:()=>sdk}));
const {registerGCalCommands}=await import("../../src/plugins/google/gcal/commands");
const cases=[
  ["calendars","--limit","100000000000000000000"],["calendars","--limit","\ufeff2items"],["calendars","--limit","500"],
  ["events","team","--query","one & two","--from",start,"--to",end,"--limit","500"],
  ["events","--days","0","--from",start],
  ["events","--tomorrow"],
  ["search","planning","--calendar","work@example.org","--from",start,"--to",end],
  ["get","primary","abc"],
  ["get","primary","missing"],["get","primary","blocked"],
  ["create","--summary","Once","--from",start,"--to",end],
  ["create","--summary","Explicit","--from",start,"--to",end,"--rrule","RRULE:FREQ=DAILY","--timezone","Etc/GMT+1"],
  ["update","team","single","--rrule","RRULE:FREQ=WEEKLY"],
  ["update","primary","single","--from",start,"--to",end],
  ["update","primary","single","--summary","Renamed"],
  ["update","primary","single","--timezone","America/Argentina/Buenos_Aires"],
  ["create","team","--summary","Timed","--from"," "+start,"--to",end,"--rrule","RRULE:FREQ=WEEKLY","--description","line","--with-meet","--reminder","popup:10","--reminder","email:120","--attendee","c@example.org","--show-as","free","--visibility","private","--color","8"],
  ["create","--summary","Fallback","--from",start,"--to",end,"--rrule","RRULE:FREQ=WEEKLY"],
  ["create","--summary","Day","--from","2026-04-04","--to","2026-04-05","--rrule","RRULE:FREQ=MONTHLY"],
  ["create","--summary","Day","--from",start,"--to",end,"--all-day","--timezone","UTC"],
  ["update","primary","abc","--rrule","RRULE:FREQ=DAILY","--from",start],
  ["update","primary","abc","--add-attendee","A@example.org","--add-attendee","c@example.org"],
  ["update","primary","abc","--attendee","only@example.org","--location","office","--show-as","busy"],
  ["update","primary","abc","--timezone"," Europe/Brussels ","--from",start,"--to",end],
  ["update","primary","abc","--timezone","Europe/London"],
  ["update","primary","abc","--from","2026-03-27","--all-day","--send-updates","none"],
  ["create","missing","--summary","Unknown","--from",start,"--to",end,"--rrule","RRULE:FREQ=DAILY"],
  ["create","blocked","--summary","Denied","--from",start,"--to",end,"--rrule","RRULE:FREQ=DAILY"],
  ["update","primary","missing","--summary","Missing"],
  ["update","primary","blocked","--location","Blocked"],
  ["update","primary","abc","--from",start,"--to",end,"--summary","Moved"],
  ["update","primary","abc","--rrule","RRULE:FREQ=WEEKLY","--timezone","UTC","--from",start,"--to",end],
  ["update","primary","abc","--description","","--location","","--color",""],
  ["delete","primary","missing"],
  ["respond","primary","missing","--status","accepted"],
  ["delete","primary","abc","--send-updates","externalOnly"],
  ["respond","primary","abc","--status","accepted","--comment","yes"],
  ["respond","primary","solo","--status","tentative"],
  ["respond","primary","organizer","--status","declined"],
  ["freebusy","first, second","--from",start,"--to",end],
];
try {
  for(const args of cases){
    await compareGoogle(registerGCalCommands,["gcal",...args],url+"/calendar/v3",calls);
  }
  console.log("Matched "+cases.length+" Google Calendar requests and outputs against Bun");
} finally {server.stop(true);}
