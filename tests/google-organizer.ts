import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";
import catalog from "../catalog.json";

assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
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
const names=catalog.docs.commands.filter(c=>c.group==="service"&&services.includes(c.command.split(" ")[1])).map(c=>c.command);
assert.deepEqual([...reads,...writes].map(args=>names.find(n=>("agentio "+args.join(" ")+" ").startsWith(n+" "))).sort(),names.sort());
const phrase="temporary organizer fixture";
const profiles=Object.fromEntries(services.map(service=>[service,[{name:"reader",readOnly:true},{name:"writer",readOnly:false}]]));
const credentials=Object.fromEntries(services.map(service=>[service,Object.fromEntries(["reader","writer"].map(name=>[name,{
  email:name+"@example.org",access_token:"fixture-"+service+"-"+name,expiry_date:Date.now()+3600000
}]))]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
const home=mkdtempSync("/tmp/google-organizer-");
const calls:any[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url),path=decodeURIComponent(u.pathname);
  const text=await req.text(),body=text?JSON.parse(text):null;
  calls.push({path:u.pathname,method:req.method,query:Object.fromEntries(u.searchParams),body,auth:req.headers.get("authorization")});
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
async function exercise(daemon:string[]|null){
  const dir=mkdtempSync(home+"/vault-"),vault=dir+"/vault.enc";
  writeFileSync(vault,seed,{mode:0o600});
  writeFileSync(dir+"/vault.path",vault);
  const owner={...process.env,HOME:dir,AGENTIO_HOME:dir,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
    AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"test-secret",GOOGLE_FIXTURE:server.url.origin,
    NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",TZ:"UTC"};
  async function run(base=""){
    let token="",restricted="";
    const url=base?new URL(base).origin:"";
    if(daemon){
      const scope=services.flatMap(id=>profiles[id].map(p=>id+"/"+p.name)).join(",");
      const grant=(name:string,...flags:string[])=>{
        const key=Bun.spawnSync([...daemon,"key","create",name,"--url",url,"--profiles",scope,
          "--requests-per-minute","unlimited",...flags],{env:owner,stdin:"ignore",timeout:12000});
        assert.equal(key.exitCode,0,key.stderr.toString());
        const value=key.stdout.toString().trim();
        assert(value);
        return value;
      };
      token=grant("fixture");
      restricted=grant("restricted","--read-only");
    }
    const env=daemon?{...owner,HOME:dir+"/client",AGENTIO_HOME:dir+"/client",AGENTIO_TOKEN:token,AGENTIO_PASSPHRASE:""}:owner;
    async function check(step:string[],profile:string,expect:"ok"|"denied"|"missing",key=token){
      const args=[...step,"--profile",profile];
      const input=["add","update","create"].includes(step[1])?Buffer.from("Agenda 📝\nSecond line\n"):undefined;
      async function invoke(native:boolean){
        const cmd=native?[process.env.RUST_TEST_BIN!,"--exact","google::comparison::renewal_cli","--ignored","--nocapture"]:
          ["bun","--preload","./tests/google-dashboard-preload.ts","../src/index.ts",...args];
        const child=Bun.spawn(cmd,{env:{...env,AGENTIO_TOKEN:key,GOOGLE_ARGS:JSON.stringify(args)},stdin:input??"ignore",stdout:"pipe",stderr:"pipe",timeout:15000});
        const [code,stdout,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
        const out=native?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
        assert(!/fixture-(gcal|gtasks)-|test-secret/.test(stdout+err)&&!(key&&(stdout+err).includes(key)));
        assert.equal(code===0,expect==="ok",cmd[0]+" "+args.join(" ")+" "+out+err);
        const requests=calls.splice(0);
        if(expect==="denied"){
          assert.match(err,/read-only/);
          assert.deepEqual(requests,[]);
        }else{
          assert(requests.length>0);
          for(const r of requests)assert.equal(r.auth,"Bearer fixture-"+step[0]+"-"+profile);
          if(expect==="missing")assert.match(err,/not found/i);
          if(writes.includes(step)){
            const last=requests.at(-1);
            assert.notEqual(last.method,"GET");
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
        }
        return {code,out,err,requests};
      }
      const reference=await invoke(false);
      assert.deepEqual(await invoke(true),reference);
    }
    for(const step of reads)await check(step,"reader","ok");
    for(const step of writes){
      await check(step,"reader","denied");
      await check(step,"writer","ok");
    }
    if(restricted){
      for(const step of reads)await check(step,"writer","ok",restricted);
      for(const step of writes)await check(step,"writer","denied",restricted);
    }
    for(const id of services)await check([id,"get",id==="gcal"?"primary":"work","missing"],"reader","missing");
    assert(!existsSync(dir+"/client/vault.path"));
  }
  return daemon?withDashboard(daemon,run,owner):run();
}
try{
  for(const daemon of [null,["bun","../src/index.ts"],["./target/release/agentio"]])await exercise(daemon);
  console.log("Google Tasks and Calendar matched 158 successful commands, 130 read-only denials and 12 missing items locally and through both hubs");
}finally{
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
