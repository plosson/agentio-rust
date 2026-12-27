import {metadataResponse} from "./nested-json";
import {mock,setSystemTime} from "bun:test";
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
const typed={id:42,summary:["Review",1],eventType:7,description:123,location:true,colorId:3,visibility:5,
  start:{dateTime:123,timeZone:7},end:{date:456},attendees:[{email:7,self:1,optional:"yes",responseStatus:true}],
  recurrence:["RRULE:FREQ=DAILY",null,123],reminders:{useDefault:1},hangoutLink:123,htmlLink:456};
const calls:unknown[]=[];
let setting:unknown={value:"America/New_York"};
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=decodeURIComponent(u.pathname);
  const text=await req.text();
  const body=text?JSON.parse(text):null;
  if(body?.conferenceData?.createRequest){
    assert.match(body.conferenceData.createRequest.requestId,/^agentio-[0-9]+$/);
    body.conferenceData.createRequest.requestId="normalized";
  }
  calls.push({path,encodedPath:u.pathname,method:req.method,query:Object.fromEntries(u.searchParams),body,auth:req.headers.get("authorization")});
  if(path.endsWith("/calendarList")){
    const max=u.searchParams.get("maxResults");
    if(max==="21")return Response.json({items:[{id:"owner",summary:"Work\udfff",description:"a".repeat(79)+"📅"}]});
    if(max==="20")return metadataResponse({items:[{id:"owner",summary:"Work",timeZone:"UTC",extra:"@extra@"}]});
    if(max==="18")return Response.json({items:[{id:"a",description:["a".repeat(90),"end"]},{id:"b",description:Array.from({length:81},(_,i)=>i)}]});
    if(max==="19")return Response.json({items:[{id:"a",description:{length:"81"}},{id:"b"}]});
    if(max==="17")return Response.json({items:[{id:42,summary:["Room",1],description:123,primary:1,accessRole:7,timeZone:8}]});
    if(max==="14")return Response.json({items:[event,null]});
    if(max==="15")return Response.json({items:{}});
    if(max==="16")return Response.json(null);
  }
  if(path.endsWith("/unicode/events")||path.endsWith("/unicodeevent")){
    const row={...event,summary:"Title\ud800",description:"a\udfff📫",location:"Room\ud800"};
    return Response.json(path.endsWith("/events")?{items:[row]}:row);
  }
  if(path.endsWith("/metadata/events")||path.endsWith("/rich")||body?.summary==="Metadata"){
    const rich={...event,start:{...event.start,extra:"@extra@"},
      attendees:event.attendees.map(a=>({...a,extra:"@extra@"})),
      reminders:{overrides:[{method:"popup",minutes:10,extra:"@extra@"}]},
      conferenceData:{entryPoints:[{entryPointType:"video",uri:"https://fixture.invalid/video",extra:"@extra@"}]}};
    if(req.method==="GET" && path.endsWith("/events"))return metadataResponse({items:[rich],nextPageToken:"after"});
    return metadataResponse(rich);
  }
  if(req.method==="GET" && path.endsWith("/widezone")){
    return new Response('{"timeZone":"America/Chicago","metadata":1e400}',{headers:{"Content-Type":"application/json"}});
  }
  if(req.method==="GET" && path.endsWith("/unicodeguest"))return Response.json({...event,attendees:[
    {email:"other@example.org",displayName:"Other\ud800",comment:"\\ud800",optional:true},
    {email:"me@example.org",displayName:"Me\udfff",self:true,comment:"keep\udfff",responseStatus:"tentative",
      settings:{nested:"name\ud800",value:"\0d800"}}
  ]});
  if(req.method==="GET" && path.endsWith("/seriesnote"))
    return Response.json({...event,recurrence:[...event.recurrence,"X-NOTE:team\ud800"]});
  if(req.method==="GET" && path.endsWith("/endzone"))
    return Response.json({...event,end:{...event.end,timeZone:"unused\udfff"}});
  if(req.method==="GET" && path.endsWith("/hugeguest")){
    const extra="[".repeat(540)+"0"+"]".repeat(540);
    const raw=JSON.stringify({...event,attendees:[{email:"old@example.org",self:true,extra:"oversized"}]});
    return new Response(raw.replace('"oversized"',extra),{headers:{"Content-Type":"application/json"}});
  }
  if(req.method==="GET" && (path.endsWith("/overflow")||path.endsWith("/extended"))){
    // Valid JSON in fields the edit does not touch must not hide attendees
    // or make a recurring event lose its original time zone.
    const extra=path.endsWith("/overflow")?"1e400":"[".repeat(540)+"0"+"]".repeat(540);
    return new Response('{"metadata":'+extra+','+JSON.stringify(event).slice(1),{headers:{"Content-Type":"application/json"}});
  }
  if(req.method==="GET" && path.endsWith("/guests"))return Response.json({...event,attendees:[
    {email:"Guest@example.org",optional:true,comment:"keep",responseStatus:"accepted",additionalGuests:2},
    {email:"owner@example.org",self:true,comment:"previous",responseStatus:"tentative",displayName:"Owner"},
    {email:"resource@example.org",resource:true,organizer:true}
  ]});
  if(path.endsWith("/typed/events")&&req.method==="GET")return Response.json({items:[typed],nextPageToken:42});
  if(path.endsWith("/typed")||body?.summary==="Typed")return Response.json(typed);
  if(path.endsWith("/badrules"))return Response.json({...event,recurrence:"RRULE:FREQ=DAILY"});
  if(path.endsWith("/freeBusy")){
    const id=body.items[0].id;
    if(id==="metadata")return metadataResponse({calendars:{work:{busy:[{start,end,extra:"@extra@"}]},
      "22":{},"3":{},home:{errors:[{reason:"notFound",extra:"@extra@"}]},away:{busy:[{start,end}]}}});
    if(id==="badmeta")return metadataResponse({calendars:{work:{busy:[{start,extra:"@extra@"}]}}});
    if(id==="arraycal")return Response.json({calendars:[{busy:[{start,end}]},{errors:[{reason:42}]}]});
    if(id==="orderedcal")return new Response('{"calendars":{"work":{},"22":{},"3":{"errors":[{"reason":true}]}}}',{headers:{"Content-Type":"application/json"}});
    if(id==="badcal")return Response.json({calendars:[{busy:[{end}]}]});
  }
  if(path.endsWith("/nullzone"))return Response.json(null);
  if(path.endsWith("/typedzone"))return Response.json({timeZone:7});
  if(req.method==="GET" && path.endsWith("/oldseries"))return Response.json({...event,recurrence:"RRULE:FREQ=WEEKLY"});
  if(req.method==="GET" && path.endsWith("/typedtime"))return Response.json({...event,start:{dateTime:123,timeZone:7},end:{dateTime:false}});
  if(path.endsWith("/bademail"))return Response.json({...event,attendees:[{email:7}]});
  if(path.endsWith("/stringattendee"))return Response.json({...event,attendees:"bad"});
  if(path.endsWith("/nullrow/events"))return Response.json({items:[event,null]});
  if(path.endsWith("/badpage/events"))return Response.json({items:"bad"});
  if(path.endsWith("/nullpage/events")||path.endsWith("/nullbody"))return Response.json(null);
  for(const [name,value] of [["null",[null]],["bad",{}]] as const){
    if(path.endsWith("/"+name+"attendee"))return Response.json({...event,attendees:value});
    if(path.endsWith("/"+name+"override"))return Response.json({...event,reminders:{overrides:value}});
    if(path.endsWith("/"+name+"point"))return Response.json({...event,conferenceData:{entryPoints:value}});
    if(path.endsWith("/freeBusy")){
      const id=body.items[0].id;
      if(id===name+"period")return Response.json({calendars:{first:{busy:value}}});
      if(id===name+"error")return Response.json({calendars:{first:{errors:value}}});
      if(id==="nullcalendar")return Response.json({calendars:{first:null}});
      if(id==="nullbody")return Response.json(null);
    }
  }
  if(path.endsWith("/noid") || (req.method==="POST" && body.summary==="No ID"))return Response.json({...event,id:null});
  if(path.endsWith("/badreminder"))return Response.json({...event,reminders:{overrides:[{minutes:null}]}});
  if(path.endsWith("/badtype"))return Response.json({...event,conferenceData:{entryPoints:[{uri:"video"}]}});
  if(path.endsWith("/baduri"))return Response.json({...event,conferenceData:{entryPoints:[{entryPointType:"phone"}]}});
  if(path.endsWith("/broken/events"))return Response.json({items:[event,{summary:"No ID"}]});
  if(path.endsWith("/calendarList") && u.searchParams.get("maxResults")==="13")return Response.json({items:[{id:"one"},{}]});
  if(path.endsWith("/freeBusy") && body.items[0].id==="no-start")return Response.json({calendars:{first:{busy:[{start,end}]},second:{busy:[{end}]}}});
  if(path.endsWith("/sparse"))return Response.json({
    id:"sparse",start:{dateTime:"",date:"2026-03-26"},end:{date:"2026-03-27"},
    attendees:[{displayName:"guest"}],reminders:{overrides:[{method:"popup"}]},
    conferenceData:{entryPoints:[{entryPointType:"video"}]}
  });
  if(path.endsWith("/unknown"))return Response.json({...event,attendees:[{email:"other@example.org"}]});
  if(path.endsWith("/all-day"))return Response.json({id:"all-day",start:{date:"2026-03-26"},end:{date:"2026-03-27"}});
  if(path.endsWith("/freeBusy") && body.items[0].id==="empty")return Response.json({});
  if(path.endsWith("/freeBusy") && body.items[0].id==="partial")return Response.json({calendars:{partial:{errors:[{}],busy:[{start}]}}});
  if(path.endsWith("/gateway"))return new Response("Temporarily unavailable",{status:503});
  if(path.endsWith("/multiple"))return Response.json({error:{errors:[{message:"first"},{message:"second"}]}},{status:400});
  if(path.endsWith("/expired"))return Response.json({error:"grant expired"},{status:401});
  if(path.endsWith("/opaque"))return Response.json({},{status:500});
  if(path.endsWith("/gone"))return Response.json({error:{code:404,message:"gone"}},{status:400});
  if(path.endsWith("/missing"))return Response.json({error:{message:"not found"}},{status:404});
  if(path.endsWith("/blocked"))return Response.json({error:{message:"Calendar inaccessible"}},{status:403});
  if(path.endsWith("/calendarList"))return Response.json({items:[{id:"owner",primary:true,summary:"Work",description:"📅".repeat(42),accessRole:"owner",timeZone:"UTC"},{id:"unnamed"}]});
  if(path.endsWith("/timezone"))return Response.json(setting);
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
const {isIanaTimeZone}=await import("../../src/plugins/google/gcal/timezone");
const zones=new Set([...process.env.GOOGLE_TEST_ZONES!.split(","),...Intl.supportedValuesOf("timeZone")]);
delete process.env.GOOGLE_TEST_ZONES;
const {registerGCalCommands}=await import("../../src/plugins/google/gcal/commands");
const cases=[
  ["calendars","--limit","100000000000000000000"],["calendars","--limit","\ufeff2items"],["calendars","--limit","500"],
  ["events","team","--query","one & two","--from",start,"--to",end,"--limit","500"],
  ["events","--days","0","--from",start],
  ["events","--tomorrow"],
  ["search","planning","--calendar","work@example.org","--from",start,"--to",end],
  ["get","primary","abc"],["get","primary","sparse"],
  ...["noid","badreminder","badtype","baduri"].map(id=>["get","primary",id]),
  ["calendars","--limit","13"],["events","broken","--from",start,"--to",end],
  ["search","planning","--calendar","broken","--from",start,"--to",end],
  ["create","--summary","No ID","--from",start,"--to",end],
  ["update","primary","baduri","--summary","Updated"],
  ["respond","primary","noid","--status","accepted"],
  ["freebusy","no-start","--from",start,"--to",end],
  ["get","work+one@example.org","event #1/2"],
  ["respond","primary","abc","--status","AcCePtEd","--comment","yes"],
  ["respond","primary","abc","--status","DECLINED"],
  ["respond","primary","unknown","--status","tentative"],
  ["freebusy","\ufeffpartial, , second","--from",start,"--to",end],
  ["freebusy","empty","--from",start,"--to",end],
  ["update","primary","all-day","--rrule","RRULE:FREQ=DAILY","--all-day"],
  ["update","primary","all-day","--from",start,"--to",end,"--rrule","RRULE:FREQ=WEEKLY"],
  ["update","primary","abc","--add-attendee","C@example.org","--add-attendee","c@example.org","--rrule","RRULE:FREQ=DAILY","--rrule","EXDATE:20260329"],
  ["update","primary","abc","--timezone","\ufeffEurope/Brussels\ufeff","--to","\ufeff"+end],
  ["create","--summary","Empty","--from","","--to",""],
  ["create","--summary","Reminder","--from",start,"--to",end,"--reminder","popup:1m","--reminder","email:invalid"],
  ["create","--summary","Offset","--from",start,"--to",end,"--timezone","europe/london"],
  ["get","primary","gateway"],["get","primary","multiple"],["get","primary","expired"],
  ["get","primary","opaque"],["get","primary","gone"],
  ["update","primary","multiple","--summary","Demo"],["respond","primary","gateway","--status","accepted"],
  ["create","gateway","--summary","Demo","--from",start,"--to",end,"--rrule","RRULE:FREQ=DAILY"],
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
let count=0;
async function check(args:string[],options={}){
  await compareGoogle(registerGCalCommands,["gcal",...args],url+"/calendar/v3",calls,options);
  count++;
}
try {
  for(const args of [
    ["freebusy","metadata","--from",start,"--to",end],["freebusy","badmeta","--from",start,"--to",end],
    ["calendars","--limit","21"],["events","unicode","--from",start,"--to",end],
    ["get","primary","unicodeevent"],
    ["calendars","--limit","20"],["events","metadata","--from",start,"--to",end],
    ["search","planning","--calendar","metadata","--from",start,"--to",end],
    ["get","primary","rich"],["get","primary","hugeguest"],["get","primary","extended"],
    ["create","--summary","Metadata","--from",start,"--to",end],["update","primary","abc","--summary","Metadata"]
  ])await check(args);
  for(const id of ["rich","seriesnote","endzone"]){
    await check(["update","primary",id,"--from",start]);
    assert.deepEqual((calls.at(-1) as any).body,{start:event.start,end:{dateTime:end,timeZone:"Europe/Brussels"}});
  }
  await check(["update","primary","rich","--timezone","UTC"]);
  assert.deepEqual((calls.at(-1) as any).body,{start:{dateTime:start,timeZone:"UTC"},end:{dateTime:end,timeZone:"UTC"}});
  await check(["create","widezone","--summary","Series","--from",start,"--to",end,"--rrule","RRULE:FREQ=WEEKLY"]);
  assert.equal((calls.at(-1) as any).body.start.timeZone,"America/Chicago");
  for(const id of ["overflow","extended"]){
    await check(["update","primary",id,"--add-attendee","new@example.org","--from",start]);
    const edit=(calls.at(-1) as any).body;
    assert.deepEqual(edit.attendees,[...event.attendees,{email:"new@example.org",responseStatus:"needsAction"}]);
    assert.deepEqual(edit.end,{dateTime:end,timeZone:"Europe/Brussels"});
    await check(["respond","primary",id,"--status","accepted"]);
    assert.deepEqual((calls.at(-1) as any).body.attendees,[{...event.attendees[0],responseStatus:"accepted"},event.attendees[1]]);
  }
  await check(["update","primary","hugeguest","--from",start,"--to",end]);
  assert.deepEqual((calls.at(-1) as any).body,{start:event.start,end:{dateTime:end,timeZone:"Europe/Brussels"}});
  // Calendar replaces the entire array. Compare all guest fields in
  // both the merge and RSVP requests, even for opaque nested metadata.
  for(const id of ["hugeguest","unicodeguest","rich"]){
    for(const args of [
      ["update","primary",id,"--add-attendee","new@example.org","--description","New notes"],
      ["respond","primary",id,"--status","accepted"],
      ["respond","primary",id,"--status","declined","--comment","Sorry, away 📅"]
    ]){
      await check(args);
      assert.deepEqual(calls.map((r:any)=>r.method),["GET","PATCH"]);
      const body=(calls[1] as any).body;
      if(args[0]==="update")assert.equal(body.attendees.at(-1).email,"new@example.org");
      if(id==="hugeguest"){
        let value=body.attendees[0].extra;
        for(let i=0;i<540;i++)value=value[0];
        assert.equal(value,0);
      }
      if(id==="unicodeguest"){
        assert.equal(body.attendees[0].displayName,"Other\ud800");
        assert.equal(body.attendees[1].settings.value,"\0d800");
      }
    }
  }
  for(const args of [
    ["calendars","--limit","18"],["calendars","--limit","19"],
    ["get","primary","badrules"],["update","primary","badrules","--summary","New"],
    ...["arraycal","orderedcal","badcal"].map(id=>["freebusy",id,"--from",start,"--to",end]),
  ])await check(args);
  for(const args of [
    ["calendars","--limit","17"],["events","typed","--from",start,"--to",end],
    ["create","--summary","Typed","--from",start,"--to",end],
    ["get","primary","typed"],["update","primary","typed","--summary","New"],["respond","primary","typed","--status","accepted"],
    ["update","","single","--rrule","RRULE:FREQ=DAILY"],
  ])await check(args);
  for(const [calendarId,eventId] of [["","abc"],["primary",""],["",""],["team+work@example.org","raw/a+b?c#d%2F"],["/team/雪","é !*'()~"],["  ","  "]]){
    for(const args of [
      ["get",calendarId,eventId],["update",calendarId,eventId,"--summary","Change"],
      ["update",calendarId,eventId,"--add-attendee","guest@example.org"],
      ["respond",calendarId,eventId,"--status","accepted"],["delete",calendarId,eventId]
    ])await check(args);
  }
  for(const args of [
    ["events","","--from",start,"--to",end],
    ["create","","--summary","New","--from",start,"--to",end],
    ["search","planning","--calendar","","--from",start,"--to",end],
    ["update","primary","guests","--add-attendee","guest@example.org","--add-attendee","new@example.org"],
    ["update","primary","guests","--add-attendee","owner@example.org","--send-updates","none"],
    ["update","primary","guests","--attendee","only@example.org","--from",start],
    ["respond","primary","guests","--status","ACCEPTED"],
    ["respond","primary","guests","--status","declined","--comment","new comment"],
    ["respond","primary","guests","--status","tentative","--comment",""],
  ])await check(args);
  for(const args of [
    ...["badattendee","nullattendee","bademail","stringattendee"].map(id=>["update","primary",id,"--add-attendee","guest@example.com"]),
    ...["nullbody","nullattendee","stringattendee","badpoint"].map(id=>["respond","primary",id,"--status","accepted"]),
    ...["14","15","16"].map(n=>["calendars","--limit",n]),
    ...["badpage","nullrow","nullpage"].map(id=>["events",id,"--from",start,"--to",end]),
    ...["nullbody","nullattendee","nullpoint","nulloverride","badattendee","badpoint","badoverride"].map(id=>["get","primary",id]),
    ...["nullperiod","nullerror","nullcalendar","nullbody","badperiod","baderror"].map(id=>["freebusy",id,"--from",start,"--to",end]),
  ])await check(args);
  for(const value of [null,{}, {value:""}, {value:"Europe/Paris"}]){
    setting=value;
    await check(["create","primary","--summary","Series","--from",start,"--to",end,"--rrule","RRULE:FREQ=DAILY"]);
    await check(["update","primary","single","--rrule","RRULE:FREQ=DAILY"]);
  }
  setting={value:"America/New_York"};
  for(const id of ["nullzone","typedzone"]){
    await check(["create",id,"--summary","Series","--from",start,"--to",end,"--rrule","RRULE:FREQ=DAILY"]);
    await check(["update",id,"single","--rrule","RRULE:FREQ=DAILY"]);
  }
  // Intl accepts retired links that no longer appear in the IANA database.
  for(const zone of ["US/Pacific-New","Canada/East-Saskatchewan"," us/pacific-new ","CANADA/EAST-SASKATCHEWAN"]){
    await check(["create","--summary","Series","--from",start,"--to",end,"--rrule","RRULE:FREQ=WEEKLY","--timezone",zone]);
    await check(["update","primary","abc","--from",start,"--timezone",zone]);
  }
  for(const id of ["oldseries","typedtime"]){
    await check(["update","primary",id,"--add-attendee","a@example.org","--add-attendee","new@example.org"]);
    await check(["update","primary",id,"--timezone","UTC"]);
    await check(["update","primary",id,"--from",start]);
  }
  for(const minutes of ["10","-20mins","  +005","3.5","bad","9007199254740993","100000000000000000000","9".repeat(400)]){
    await check(["create","--summary","Reminders","--from",start,"--to",end,"--reminder","popup:"+minutes,"--reminder","email:120"]);
  }
  for(const args of cases)await check(args);
  for(const args of [
    ["respond","primary","abc","--status","maybe"],
    ["update","primary","abc","--attendee","a","--add-attendee","b"],
    ["update","primary","abc","--timezone","Factory"],
    ...["Mars/Olympus","+01:00","Europe/Nowhere","CET+1","","Europe/","../etc","US/Pacific-New/","Canada/East-Saskatchewan2"]
      .map(zone=>["update","primary","abc","--timezone",zone]),
    ["freebusy","\ufeff, ,","--from",start,"--to",end],
    ["create","--summary","Demo","--from",start,"--to",end,"--reminder","popup:"],
  ])await check(args,{invalid:true});
  for(const args of [
    ["create","--summary","Demo","--from",start,"--to",end,"--description",""],
    ["create","--summary","Demo","--from",start,"--to",end,"--description","explicit"],
    ["update","primary","abc"],["update","primary","abc","--description",""],
  ])await check(args,{stdin:"\ufeff  Notes\nmore  \ufeff"});
  for(const args of [
    ["create","--summary","Demo","--from",start,"--to",end,"--rrule","RRULE:FREQ=WEEKLY"],
    ["update","primary","abc","--add-attendee","other@example.org"],
    ["respond","primary","abc","--status","Tentative"],["delete","primary","abc"]
  ])await check(args,{readOnly:true});
  // Pin both clocks, including windows that land in a skipped or repeated hour.
  for(const [zone,instant] of [
    ["US/Pacific-New","2026-03-07T10:30:00Z"],["Canada/East-Saskatchewan","2026-01-01T04:30:00Z"],
    ["Australia/Lord_Howe","2026-10-02T15:45:00Z"],["Australia/Lord_Howe","2026-04-03T14:45:00Z"],
    ["America/New_York","2026-11-01T06:30:00Z"],["Europe/Brussels","2026-10-25T01:30:00Z"],
    ["Asia/Beirut","2026-10-24T00:00:00Z"],["America/Nuuk","2026-10-24T00:00:00Z"],
    ["Europe/Brussels","2026-10-24T01:00:00Z"],["Europe/Brussels","2026-10-24T01:00:00.999Z"],
    ["Europe/Brussels","2026-03-28T01:00:00Z"],["Europe/Brussels","2026-03-28T02:00:00Z"],
    ["America/New_York","2026-10-31T06:00:00Z"],["America/New_York","2026-03-07T08:00:00Z"],
    ["Asia/Kathmandu","2026-02-28T18:14:59.999Z"],["Pacific/Chatham","2026-09-25T14:30:00Z"],
    ["Europe/Brussels","2026-03-28T01:30:00Z"],["Europe/Brussels","2026-10-24T00:30:00Z"],
    ["Europe/Brussels","2026-02-27T01:30:00Z"],["America/New_York","2026-03-07T07:30:00Z"],
    ["America/Santiago","2026-09-05T16:30:00Z"],["America/Santiago","2026-09-06T16:30:00Z"],
    ["Pacific/Apia","2011-12-29T22:30:00Z"],["UTC","2026-12-31T23:59:59.999Z"]
  ]){
    process.env.TZ=zone;
    process.env.GOOGLE_CALENDAR_NOW=instant;
    setSystemTime(new Date(instant));
    for(const args of [
      ["events","--days","1"],["events","--today","--tomorrow"],["events","--tomorrow"],
      ["events","--days","2days","--from",start],["search","holiday"],
      ["search","holiday","--to",end],["search","holiday","--from",start],
    ])await check(args);
  }
  process.env.TZ="UTC";
  process.env.GOOGLE_CALENDAR_NOW="2026-01-01T00:00:00Z";
  setSystemTime(new Date(process.env.GOOGLE_CALENDAR_NOW));
  for(const days of ["0","-1","1.5","2weeks","  +003","2900000","3000000","96000000","99000000","99979546","99979547","100000000","9".repeat(400)]){
    const until=new Date();
    const n=parseInt(days,10);
    until.setDate(until.getDate()+n);
    await check(["events","--days",days],{invalid:n>0&&Number.isNaN(until.getTime())});
  }
  console.log("Matched "+count+" Google Calendar requests and outputs against Bun");
  for(const zone of zones){
    await check(["update","primary","abc","--timezone",zone],{invalid:!isIanaTimeZone(zone)});
  }
  console.log("Matched "+zones.size+" embedded and Intl time zone names against Bun");
} finally {setSystemTime();server.stop(true);}
