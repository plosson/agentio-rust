import {withDashboard} from "./with-dashboard";
import {nestedMetadata} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {truncateSync,appendFileSync,existsSync,mkdirSync,mkdtempSync,writeFileSync,rmSync,readFileSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/recommand-"),outPath=home+"/download/out.bin";
const key="key_synthetic_recommand",secret="secret_synthetic_recommand";
const auth="Basic "+Buffer.from(key+":"+secret).toString("base64");
let mode="",count=0,failures=0;
const calls:any[]=[];
const company={name:"Acme",id:"c_1",vatNumber:"BE0100",enterpriseNumber:"0100",isVerified:true,isSmpRecipient:false};
const customer={name:"Client",address:"Port 1",city:"Gent",postalCode:"9000",country:"BE",peppolAddresses:["0208:0100"],email:"a@b",phone:"123"};
async function reply(req:Request){
 const u=new URL(req.url),path=u.pathname.replace(/^\/base\/api\/(v1\/)?/,"");
 assert.equal(req.headers.get("authorization"),auth);
 const raw=await req.text();
 calls.push([req.method,u.pathname+u.search,req.headers.get("accept"),req.headers.get("content-type"),req.headers.get("idempotency-key"),raw]);
 const ok=(v={})=>Response.json({success:true,...v});
 if(mode==="package")return new Response(Bun.file(home+"/package.zip"));
 if(mode.startsWith("xml:"))return ok({document:{xml:JSON.parse(mode.slice(4))}});
 if(mode.startsWith("inbox:"))return ok({documents:JSON.parse(mode.slice(6))});
 if(mode==="nested-reply")return ok({result:{extra:nestedMetadata,secret:"private-webhook"}});
 if(mode==="nested-error")return Response.json({extra:nestedMetadata,errors:{root:["Bad document"]}},{status:422});
 if(mode==="decimals")return new Response('{"success":true,"amount":42.0,"rate":0.0000001,"zero":-0.0}');
 if(mode==="missing")return ok();
 if(mode==="nulls")return ok({documents:null,document:null,playground:null});
 if(mode==="missing-pages")return ok({documents:[]});
 if(mode==="redirect")return Response.redirect(server.url.origin+"/unwanted",302);
 if(mode==="long-error")return new Response("\ufeff  "+"💡".repeat(165),{status:502});
 if(mode==="reflected-auth")return new Response(encodeURIComponent(auth),{status:403});
 if(mode==="raw")return new Response(" bad gateway ",{status:502});
 if(mode==="bad")return new Response("not JSON");
 if(mode==="array")return Response.json([1,"two"]);
 if(mode==="empty")return new Response(null,{status:204});
 if(mode==="send-unknown"&&path.endsWith("/send"))return Response.json({outcomeUnknown:true},{status:500});
 if(mode==="unknown"||mode==="category")return Response.json({outcomeUnknown:mode==="unknown",deliveryFailure:{category:"offline",channel:"peppol"}},{status:500});
 if(/^\d/.test(mode)){
   const [status,code]=mode.split(":");
   return Response.json({code,errors:{root:["Refused"],"buyer.name":["missing","again",23]}},{status:Number(status),headers:code?{"retry-after":"4"}:{}});
 }
 if(path==="core/auth/verify")return ok();
 if(mode.startsWith("team:")&&path==="playgrounds/current")return ok({playground:JSON.parse(mode.slice(5))});
 if(mode==="typed-team"&&path==="playgrounds/current")return ok({playground:{name:"Équipe Test",id:"p_1",useTestNetwork:1}});
 if(mode.startsWith("rows:")&&path==="companies")return ok({companies:JSON.parse(mode.slice(5))});
 if(path==="playgrounds/current")return mode==="live"?new Response(null,{status:404}):ok({playground:{name:"Équipe Test",id:"p_1",useTestNetwork:mode==="test"}});
 if(path==="companies"&&req.method==="GET")return ok({companies:mode==="none"?[]:mode==="many"?[company,{id:"c_2",name:"Two"}]:[company]});
 if(path==="companies/c_1"&&mode.endsWith("-company"))return ok(mode==="no-company"?{}:{company:null});
 if(path==="companies/c_1")return ok({company});
 if(path==="customers/cu_1")return ok({customer});
 if(path==="documents"||path==="inbox"||path==="documents/d1"){
   const page=Number(u.searchParams.get("page")||1);
   const document={id:"d"+page,createdAt:page===1?"2025-01-03T00:00:00Z":"2025-01-01T10:00:00Z",direction:"outgoing",type:"invoice",
     receiverId:"0208:0100",deliveryStatus:"delivered",parsed:{invoiceNumber:mode==="letters"?"ABC":"INV-0099-A"},xml:mode==="no-xml"?null:"<invoice/>"};
   if(mode.startsWith("pages:")){
     const totalPages=JSON.parse(mode.slice(6));
     assert(page<=3);
     return ok({documents:[document],pagination:{page,totalPages,total:"2"}});
   }
   if(mode==="typed-document")Object.assign(document,{id:47,receiverId:23,deliveryStatus:false,readAt:1,createdAt:"2026-03-01T04:05:06Z"});
   if(mode==="null-first"&&page===1||mode==="null-last"&&page===2)return ok({documents:[null],pagination:{page,totalPages:2,total:2}});
   if(mode==="null-date")document.createdAt=null;
   if(mode==="no-date")delete document.createdAt;
   if(mode==="numeric-date")document.createdAt=2000;
   if(mode==="date-only")document.createdAt=page===1?"2025-01-02":"2025-01-03";
   if(mode==="month-only")document.createdAt=page===1?"2025-01":"2025-02";
   if(mode==="local-time")document.createdAt=page===1?"2025-03-30T01:15":"2025-03-30T03:45";
   if(mode==="calendar")document.createdAt=page===1?"March 14, 2026":"03/15/2026";
   if(mode==="fraction")document.createdAt="2025-01-03T00:00:00.000"+page+"Z";
   if(mode==="invalid-first"&&page===1)document.createdAt="invalid";
   if(mode==="sparse"){delete document.receiverId;delete document.deliveryStatus}
   if(path==="documents/d1")return ok({document});
   return ok({documents:mode==="none"?[]:[document],pagination:{page,totalPages:mode==="none"?1:2,total:mode==="none"?0:2}});
 }
 if(path.includes("/download-package")||path.includes("/render/"))return new Response(new Uint8Array([0,5,255,1,7]));
 if(path.endsWith("/generate"))return ok({xml:"<invoice/> \n"});
 if(path.endsWith("/send"))return ok({documentId:"d1"});
 if(path.endsWith("/identifiers"))return ok({identifiers:[{id:"id1"}]});
 return ok({result:{secret:"private-webhook",nested:[{secret:"private-webhook"}]}});
}
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch:reply});
const broken=await interruptedProvider(async req=>{
 const response=await reply(req);
 if(mode==="retry-headers" && new URL(req.url).pathname.endsWith("/send"))
   return {status:429,data:{},complete:true,retryAfter:[0,2]};
 const [,code,target,framing]=mode.split(":");
 if(!mode.startsWith("cut:")||!new URL(req.url).pathname.endsWith(target))
   return {status:response.status,data:response,complete:true};
 const status=Number(code);
 return {status,data:status===200?response:{code:"idempotency_conflict",errors:{root:["incomplete"]}},chunked:framing==="chunked"};
});
const base=server.url.origin+"/base";
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
async function savedFile(){
 if(!existsSync(outPath))return null;
 if(mode!=="package")return readFileSync(outPath,"hex");
 const hash=new Bun.CryptoHasher("sha256");
 for await(const chunk of Bun.file(outPath).stream())hash.update(chunk);
 return hash.digest("hex");
}
async function run(client:string[],args:string[],input="",side=client===rust?"rust":"bun",token=""){
 calls.length=0;
 rmSync(outPath,{force:true});
 if(mode.startsWith("cut:")&&args.includes(outPath)){
   mkdirSync(home+"/download",{recursive:true});
   writeFileSync(outPath,"previous");
 }
 const dir=home+"/"+side;
 const env={...process.env,HOME:token?dir:home,AGENTIO_HOME:dir,AGENTIO_TOKEN:token,
   AGENTIO_PASSPHRASE:token?"":"synthetic recommand passphrase",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
 const child=Bun.spawn([...client,...args],{env,stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
 const [code,bytes,err]=await Promise.all([child.exited,new Response(child.stdout).arrayBuffer(),new Response(child.stderr).text()]);
 const out=Buffer.from(bytes);
 for(const s of [key,secret,auth,"private-webhook"])assert(!out.includes(s)&&!err.includes(s),"credential exposed");
 return {code,out:args.includes("--out")?out.toString("hex"):out.toString(),err,calls:calls.splice(0),saved:await savedFile()};
}
for(const side of ["rust","bun"])assert.equal((await run(rust,["vault","init","--no-migrate"],"",side)).code,0);
const commands:string[]=require("../catalog.json").docs.commands.map(c=>c.command).filter(c=>c.startsWith("agentio recommand "));
const covered=new Set<string>();
type Result = Awaited<ReturnType<typeof run>>;
const hubCases=new Map<string,{cmd:string[],input:string,scenario:string,expected:Result}>();
async function compare(args:string[],scenario="",ok=true,profile="demo",input=""){
 mode=scenario;
 const cmd=["recommand",...args,...profile?["--profile",profile]:[]];
 const expected=await run(bun,cmd,input),actual=await run(rust,cmd,input);
 try{
   assert.deepEqual(actual,expected);
   assert.equal(expected.code===0,ok,expected.err);
   assert(actual.calls.filter(c=>c[1].endsWith("/send")).length<=1);
 }catch(e){failures++;console.error(args.slice(0,4).join(" "),mode,profile,(e as Error).message.slice(0,950))}
 if(actual.code===0){
   const name=commands.find(c=>("agentio "+cmd.join(" ")+" ").startsWith(c+" "));
   assert(name);
   covered.add(name);
   // Keep one successful provider call per command for the hub suite. Avoid
   // partial responses, oversized archives and previews of delivery commands.
   if(profile==="demo" && args[0]!=="profile" && !args.includes("--dry-run") &&
      (!scenario || scenario==="test") && !hubCases.has(name)){
     hubCases.set(name,{cmd,input,scenario,expected});
   }
 }
 count++;
 return actual;
}
const setup=["profile","add","--url",base+"///?ignored#anchor","--api-key",key,"--api-secret",secret];
await compare(setup);
for(const [i,team] of [{name:"No id"},{id:null,name:"Explicit null"},{name:""},{},{name:null},
    {name:42},{name:["A","B"]},{name:{toString:null}},true,false,[],null].entries()){
  const scenario="team:"+JSON.stringify(team);
  await compare(["whoami","--json"],scenario,team!==null);
  await compare(["playground","show","--json"],scenario,!!team);
  const accepted=team===false || (team!==null && typeof team==="object" && "name" in team && typeof team.name==="string");
  await compare(setup,scenario,accepted,"team"+i);
}
// Cross the old 256 MiB response limit without allocating the archive in the fixture.
const archive=home+"/package.zip";
writeFileSync(archive,"PK");
truncateSync(archive,256*1024*1024);
appendFileSync(archive,"end");
await compare(["documents","download","d1","--out",outPath],"package");
rmSync(archive);
for(const value of [false,0,{}, {secret:"private-webhook"}, "pending",null]){
 const payload=JSON.stringify(value);
 await compare(["companies","list","--json"],"rows:"+payload);
 await compare(["documents","inbox","--json"],"inbox:"+payload);
 await compare(["documents","get","d1","--xml"],"xml:"+payload,typeof value==="string");
}
for(const value of ["pending",{length:201},"🧾".repeat(101)]){
 const payload=JSON.stringify(value);
 await compare(["companies","list"],"rows:"+payload,typeof value==="string");
 await compare(["documents","inbox"],"inbox:"+payload,false);
 await compare(["documents","inbox","--json"],"inbox:"+payload);
}
for(const value of [true,42,[],["xml"]]){
 await compare(["documents","get","d1","--xml"],"xml:"+JSON.stringify(value),false);
}
// Check the raw request, idempotency header and masked replies through the real CLI.
const deepBody=JSON.stringify({id:"R-42",name:"Acme",extra:nestedMetadata});
await compare(["labels","create","--body",deepBody,"--json"]);
await compare(["labels","list","--json"],"nested-reply");
await compare(["labels","list"],"nested-error",false);
await compare(["companies","create","--body","-","--name","Override"],"",true,"demo",deepBody);
await compare(["send","document","--type","invoiceResponse","--body","-","--to","0208:0100"],"",true,"demo",deepBody);
await compare(["send","invoice","--number","INV-42","--customer","cu_1","--document","-","--line","name=Work,price=10,vat=21","--dry-run"],"",true,"demo",deepBody);
// Count the outer object toward the shared 512-container limit.
const withDepth=(depth:number)=>'{"name":"Deep","extra":'+"[".repeat(depth-1)+"0"+"]".repeat(depth-1)+"}";
await compare(["labels","create","--body","-"],"",true,"demo",withDepth(512));
const tooDeep=await run(rust,["recommand","labels","create","--body","-","--profile","demo"],withDepth(513));
assert.notEqual(tooDeep.code,0);
assert.match(tooDeep.err,/INVALID_PARAMS/);
assert.deepEqual(tooDeep.calls,[]);
await compare(["profile","add","--url",base,"--api-secret",secret],"",true,"prompted","  "+key+"  \n");
await compare(["profile","add","--url",base,"--api-secret",secret],"",false,"empty","  \n");
await compare(setup,"test",true,"");
await compare([...setup,"--url","ftp://invalid.example"],"",false,"bad-url");
await compare([...setup,"--api-secret"," "],"",false,"bad-secret");
await compare([...setup,"--api-key"," "],"",false,"bad-key");
await compare(setup,"live",true,"live");
await compare([...setup,"--company","c_1","--read-only"],"test",true,"reader");
await compare(setup,"many",true,"multi");
await compare(setup,"401",false,"invalid");
await compare([...setup,"--company"," "],"",false,"blank");
for(const mode of ["no-company","null-company"])await compare([...setup,"--company","c_1"],mode,false,mode);
await compare(setup,"rows:[null]",false,"null-row");
await compare(setup,"rows:[{}]",true,"unnamed");
await compare(setup,'rows:[{"id":7,"name":"Seven"}]',true,"numeric");
await compare(setup,"typed-team",true,"network");
// A broken default must not save a profile. Only the single-company case
// uses the company name during setup, even when --profile is supplied.
const companyCases=[
 [[{id:"c_bad",name:{toString:null}}],false],
 [[{id:"c_bad",name:["team",{toString:false}]}],false],
 [[company,{id:7,name:{toString:null}}],true],
 [false,true],[{},true],["🧾",true],[{length:1},false],
 [{length:1,0:{id:"c_2",name:"Second"}},true],[{length:null},true],
 [{length:{toString:false}},false],
] as const;
for(const [i,[rows,accepted]] of companyCases.entries()){
 await compare(setup,"rows:"+JSON.stringify(rows),accepted,"selection"+i);
}
function readProfiles(side:string){
 const result=Bun.spawnSync(["bun","-e",`
   import {loadVault} from "../src/vault/vault";
   const v=await loadVault();
   console.log(JSON.stringify({profiles:v.config.profiles.recommand,credentials:v.credentials.recommand}));
 `],{env:{...process.env,HOME:home,AGENTIO_HOME:home+"/"+side,AGENTIO_PASSPHRASE:"synthetic recommand passphrase",NODE_ENV:"test"}});
 assert.equal(result.exitCode,0,result.stderr.toString());
 return JSON.parse(result.stdout.toString());
}
const profiles=readProfiles("rust");
assert.deepEqual(profiles,readProfiles("bun"));
for(const [i,[,accepted]] of companyCases.entries()){
 assert.equal(!!profiles.credentials["selection"+i],accepted);
}
assert.equal(profiles.credentials.selection7.defaultCompanyId,"c_2");
assert(!("teamId" in profiles.credentials.team0));
assert.equal(profiles.credentials.team1.teamId,null);
assert.equal(profiles.credentials.team2.teamName,"");
for(const i of [3,4,5,6,7,8,10,11])assert.equal(profiles.credentials["team"+i],undefined);
assert.equal(profiles.credentials["equipe-test"].environment,"test-network");
assert.equal(profiles.credentials.demo.defaultCompanyId,"c_1");
assert.equal(profiles.credentials.multi.defaultCompanyId,undefined);
assert.equal(profiles.credentials.network.environment,"test-network");
assert.equal(profiles.credentials.numeric.defaultCompanyId,7);
assert.equal(profiles.credentials.unnamed.defaultCompanyId,undefined);
for(const pages of ["02",1.5,null,false,0,"",["2"]]){
  const mode="pages:"+JSON.stringify(pages);
  await compare(["documents","list","--all"],mode);
  await compare(["documents","next-number","--json"],mode);
}
for(const mode of ["typed-document","null-date","no-date","numeric-date","null-first","null-last"]){
  await compare(["documents","list","--all"],mode,mode==="typed-document");
  await compare(["documents","inbox","--json"],mode);
  await compare(["documents","last","--json"],mode,mode!=="null-last");
}
await compare(["whoami"]);
for(const mode of ["rows:[null]","rows:"+JSON.stringify([company,null]),"rows:{}"]){
 await compare(["whoami"],mode,false);
 await compare(["companies","list"],mode,mode==="rows:{}");
}

for(const mode of ["missing","nulls"]){
 await compare(["playground","show"],mode,false);
 await compare(["documents","get","d1"],mode);
 await compare(["documents","get","d1","--xml"],mode,false);
 await compare(["documents","list","--json"],mode);
 await compare(["documents","inbox"],mode);
}
for(const mode of ["missing","nulls","missing-pages"]){
 await compare(["documents","list"],mode,false);
 await compare(["documents","list","--all"],mode,false);
}
for(const args of [["documents","label","..","a"],["documents","mark-read",".."],["companies","identifiers","add","..","--body","{}"]]){
 for(const profile of ["demo","reader"])await compare(args,"",false,profile);
}
for(const group of ["documents","companies"])await compare([group,"delete",".."],"",false,"live");
const partial=await compare(["documents","mark-read","d1","..","d2"],"",false);
assert.deepEqual(partial.calls.map(c=>c[1]),["/base/api/v1/documents/d1/mark-as-read"]);
await compare(["companies","identifiers","get"," c_1 "," item / 1 "]);
await compare(["suppliers","label"," supplier "," label / 1 "]);
for(const mode of ["date-only","month-only","local-time","calendar","fraction","invalid-first","sparse"])await compare(["documents","next-number","--json"],mode);
for(const date of ["2026-02-29","2026-04-31"])await compare(["documents","list","--from",date]);
for(const date of ["2026-04-32","2026-12-00","2026-13-01","2026-4-10","2026-00-01"])await compare(["documents","list","--to",date],"",false);
await compare(["labels","list","--page","9007199254740993"]);
await compare(["labels","list"],"long-error",false);
mode="reflected-auth";
const denied=await run(rust,["recommand","labels","list","--profile","demo"]);
assert.notEqual(denied.code,0);
assert(denied.err.includes("[redacted]")&&!denied.err.includes(encodeURIComponent(auth)));
for(const flags of [[],["--json"]])await compare(["labels","list",...flags],"decimals");
await compare(["labels","get","\ufeffid\ufeff"]);
await compare(["labels","list","--limit","\ufeff5\ufeff"]);
await compare(["labels","create","--body",'{"value":2.0,"rate":1e-7,"n":-0.0}']);
await compare(["companies","update","c_1","--name","\ufeffTeam\ufeff","--country","\ufeffbe\ufeff"]);
await compare(["whoami","--json"],"live",true,"live");
await compare(["playground","show"],"test");
await compare(["playground","show"],"live",false,"live");
await compare(["playground","create","New","--test-network"]);
for(const mode of ["302","redirect","401","403","403:insufficient_permission","404","409:idempotency_in_progress","422","429","429:limited","500","raw","bad"])await compare(["labels","list","--search","two words"],mode,false);
for(const mode of ["array","empty"])await compare(["labels","list"],mode);
for(const args of [["peppol","search","two words"],["peppol","verify","0208:0100","--business-card","--endpoint-details"],["peppol","supports","0208:0100","abc","--process-id","abc"]])await compare(args);
await compare(["peppol","verify","bad"],"",false);
const invoice=["send","invoice","--number","INV 1","--customer","cu_1","--line","name=Design, December,price=420.00,vat=21,qty=3"];
const document=["send","document","--type","invoiceResponse","--body","-","--to","0208:0100"];
const xml=["send","document","--type","xml","--body","-","--to","0208:0100"];
for(const code of ["409:idempotency_conflict","409:idempotency_outcome_unknown","409:idempotency_in_progress","category","unknown","422"])
 await compare(document,code,false,"demo",'{"id":"RESP-1"}');
await compare(xml,"unknown",false,"demo","<doc/>");
await compare(xml,"",true,"demo","<doc/>");
await compare([...xml,"--dry-run"],"",false,"demo","<doc/>");
await compare([...xml,"--email-html-body-file","-"],"",false,"demo","<doc/>");
// No customer lookup or delivery can precede successful company selection.
for(const rows of [[company,null],[null,company],[company,{id:42}],[{name:false},{id:null,name:["Team","B"]}],
    [company,{id:{toString:null}}],[company,{name:[{toString:false}]}],{length:1},"pending",{length:2}]){
 for(const flags of [[],["--json"]]){
   const result=await compare([...invoice,"--dry-run",...flags],"rows:"+JSON.stringify(rows),false,"multi");
   assert.equal(result.calls.length,1);
   assert.equal(result.calls[0][0],"GET");
   assert(result.calls[0][1].endsWith("/companies"));
 }
}
// Company resolution must finish before the customer lookup or delivery.
for(const rows of [[company,null],[null,company],[company,{vatNumber:123}],[{vatNumber:false},company],[company,{vatNumber:{}}],{}]){
 const result=await compare([...invoice,"--company","be0100"],"rows:"+JSON.stringify(rows),false);
 assert.equal(result.calls.length,1);
}
await compare([...invoice,"--company","äß"],"rows:"+JSON.stringify([{...company,vatNumber:"ÄSS"}]));
await compare(["companies","list"],"rows:"+JSON.stringify([{...company,isVerified:1,isSmpRecipient:"yes"},{id:42}]));
await compare(["playground","show"],"typed-team");
await compare(["whoami","--json"],"typed-team");
for(const id of [undefined,null,7,""]){
 const mode="rows:"+JSON.stringify([{id,vatNumber:"BE0100"}]);
 await compare(["documents","next-number","--company","be0100","--json"],mode);
 for(const flags of [[],["--dry-run"]]){
  const result=await compare([...invoice,"--company","be0100",...flags],mode,false);
  assert(!result.calls.some(c=>c[0]==="POST"));
 }
}
await compare(invoice,"",false,"numeric");
await compare(["documents","next-number","--json"],"",true,"numeric");
const interruptedSetup=[...setup,"--url",broken.origin+"/base"];
await compare(interruptedSetup,"",true,"interrupted");
const limited=await compare(invoice,"retry-headers",false,"interrupted");
assert.match(limited.err,/Wait 0, 2 seconds, then try again/);
assert.equal(limited.calls.filter(c=>c[1].endsWith("/send")).length,1);
await compare(interruptedSetup,"cut:404:/playgrounds/current",true,"live-interrupted");
const blocked=await compare(invoice,"",false,"live-interrupted");
assert(!blocked.calls.some(c=>c[1].endsWith("/send")));

for(const status of [200,401,403,409,429,503]){
 for(const framing of ["","chunked"]){
   const result=await compare(invoice,"cut:"+status+":/send:"+framing,false,"interrupted");
   assert.equal(result.calls.filter(c=>c[1].endsWith("/send")).length,1);
   assert.equal(result.calls.at(-1)[4],'"agentio:c_1:invoice:INV_1"');
 }
}
for(const status of [200,403]){
 await compare(interruptedSetup,"cut:"+status+":/core/auth/verify",false,"interrupted-setup");
 await compare(invoice,"cut:"+status+":/customers/cu_1",false,"interrupted");
 const batch=await compare(["documents","mark-read","d1","d2","d3"],"cut:"+status+":/d2/mark-as-read:chunked",false,"interrupted");
 assert.equal(batch.calls.length,2);
 for(const [op,path] of [["download","/download-package"],["render","/render/pdf"]]){
   const file=await compare(["documents",op,"d1","--out",outPath],"cut:"+status+":"+path,false,"interrupted");
   assert.equal(file.saved,Buffer.from("previous").toString("hex"));
   const stream=await compare(["documents",op,"d1","--out","-"],"cut:"+status+":"+path+":chunked",false,"interrupted");
   assert.equal(stream.out,"");
 }
}
for(const side of ["rust","bun"]){
 const saved=readProfiles(side).credentials;
 assert.equal(saved["live-interrupted"].environment,"live");
 assert.equal(saved["interrupted-setup"],undefined);
}
const attempt=await compare(invoice,"send-unknown",false);
const retry=await compare(invoice);
const sent=attempt.calls.filter(c=>c[1].endsWith("/send"));
assert.equal(sent.length,1);
assert.equal(sent[0][4],'"agentio:c_1:invoice:INV_1"');
assert.deepEqual(retry.calls.filter(c=>c[1].endsWith("/send")),sent);
await compare([...invoice,"--number","\ufeffA\ufeff","--line","\ufeffname=New,price=10,vat=21\ufeff","--currency","\ufeffEUR\ufeff"]);
await compare([...invoice,"--to","\ufeff0208:0100\ufeff","--email-to","\ufeffa@b\ufeff"]);
await compare([...invoice,"--dry-run","--issue-date","\ufeff2026-03-01\ufeff"]);
await compare(document,"",true,"demo",'{"id":"","invoiceNumber":"","creditNoteNumber":"INV-1"}');
await compare(invoice,"",false,"live");
await compare(invoice,"",false,"reader");
await compare([...invoice,"--yes"],"",true,"live");
await compare([...invoice,"--dry-run"],"",true,"reader");
const pdf=home+"/Test.PDF",html=home+"/body.html",bodyFile=home+"/company.json";
writeFileSync(pdf,new Uint8Array([0,5,21,99,255]));
writeFileSync(html,"<p>Text</p>\r\n");
writeFileSync(bodyFile,'{"name":"old","isSmpRecipient":true}');
const bomFile=home+"/bom.json";
writeFileSync(bomFile,'\ufeff{"name":"from file"}');
await compare(["companies","create","--body",bomFile]);
await compare([...invoice,"--attach",pdf,"--attach",pdf,"--dry-run"]);
const withFiles=[...invoice,"--document","-","--attach",pdf];
const existingFile=JSON.stringify({attachments:[{id:"old",filename:"old.pdf",extra:nestedMetadata}]});
const firstDelivery=await compare(withFiles,"send-unknown",false,"demo",existingFile);
const nextDelivery=await compare(withFiles,"",true,"demo",existingFile);
const delivery=(result:typeof firstDelivery)=>result.calls.find(c=>c[1].endsWith("/send"));
assert.deepEqual(delivery(firstDelivery),delivery(nextDelivery));
assert.deepEqual(JSON.parse(delivery(nextDelivery)[5]).document.attachments.map((f:any)=>f.id),["old","attachment-1"]);
await compare([...invoice,"--document","-"],"",false,"demo",'{"invoiceNumber":{"id":1}}');
const credit=["send","credit-note","--number","CN-2026-03","--customer","cu_1","--invoice-ref","INV-1@2026-01-01","--invoice-ref","other",
 "--line","name=Refund,unit=C62,quantity=-1,price=10.10,vat=0,category=e,description=Manual,id=A,note=hey"];
await compare([...credit,"--attach",pdf,"--currency","eur","--buyer-country","fr","--issue-date","2026-03-01","--due-date","2026-04-01","--note"," notes ","--json"]);
await compare([...invoice,"--dry-run","--json","--email-to","one@example.org","--pdf","always"]);
await compare([...invoice,"--email-only","--email-to"," a@b ","--email-to","c@d","--email-reply-to","team@b","--email-subject","Subject","--email-html-body-file",html]);
await compare([...invoice,"--email-to","test@example.org","--email-html-body","test","--pdf","never","--idempotency-key","custom","--doctype-id","doc","--process-id","proc"]);
await compare([...invoice,"--document","-","--buyer-name","Override","--buyer-ref"," REF ","--po"," PO ","--attach",pdf],"",true,"demo",'{"buyer":{"city":"Mons"},"attachments":[{"id":"other"}]}');
await compare([...invoice,"--document","-"],"",false,"demo",'{"invoiceNumber":"INV-2"}');
await compare([...invoice,"--company","be0100"],"many",true,"multi");
await compare([...invoice,"--company","missing"],"",false);
await compare(invoice,"many",false,"multi");
await compare(invoice,"none",false,"multi");
await compare([...document,"--idempotency-key","override"],"",true,"demo",'{"invoiceNumber":"abc"}');
await compare(document,"",true,"demo",'{"id":"test 🔑/é"}');
for(const flags of [["--email-only"],["--email-only","--to","0208:0100"],["--email-to","bad"],["--email-to","a@b","--email-when","bad"],
 ["--email-subject","none"],["--email-html-body","x","--email-html-body-file",html],["--email-html-body-file","missing"],["--doctype-id","X"],
 ["--pdf","bad"],["--idempotency-key",'a"b'],["--to","bad"],["--attach","absent.pdf"],["--attach",html],["--currency","x"],["--buyer-country","F"],
 ["--issue-date","2026/01/01"],["--document","missing"],["--due-date","bad"]])await compare([...invoice,...flags],"",false);
for(const line of ["bad","unknown=x","name=one","name=one,price=2","price=2,vat=0","name=1,qty=1,quantity=2","name=X,price=1e2,vat=0","name=X,price=1,vat=20%"])
 await compare(["send","invoice","--number","1","--customer","cu_1","--line",line],"",false);
for(const flags of [[],["--customer","cu_1"],["--document","-","--email-html-body-file","-"]])await compare(["send","invoice","--number","1",...flags],"",false);
for(const arg of ["@","aa@bb@cc","aa@bad"])await compare([...credit,"--invoice-ref",arg],"",false);
for(const flags of [[],["--json"]]){
 for(const sub of [["list"],["inbox"],["last"],["next-number"],["last","--type","credit-note"],["get","d1"],["get","d1","--xml"],["list","--all","--unread"],
   ["list","--company","0100","--label","a b","--direction","incoming","--type","invoice","--from","2026-01-01","--to","2026-04-01","--search","two words","--delivery-status","delivered","--limit","11","--page","2"],
   ["label","d1","l1"],["unlabel","d1","l1"],["mark-read","d1","d2","--unread"],["delete","d1"]])await compare(["documents",...sub,...flags]);
 await compare(["documents","last",...flags],"none");
 await compare(["documents","next-number",...flags],"none",flags.length>0);
 await compare(["documents","next-number",...flags],"letters",flags.length>0);
 await compare(["companies","list","--vat","BE0100",...flags]);
 await compare(["companies","get","c_1",...flags]);
}
writeFileSync(home+"/blocked","not a directory");
for(const op of ["download","render"]){
  for(const dest of [home,home+"/blocked/sub",home+"/new/",home+"/blocked/sub/child",""]){
    await compare(["documents",op,"d1","--out",dest],"",false);
  }
}
for(const sub of [["download","d1","--pdf","when-missing"],["render","d1","--as","html"],["render","d1"]]){
 for(const dest of [outPath,"-"])await compare(["documents",...sub,"--out",dest]);
}
for(const sub of [["list","--limit","+1"],["list","--page","0"],["list","--direction","bad"],["list","--delivery-status","bad"],["list","--from","bad"],
 ["last","--type","bad"],["get",".."],["get"," "],["download","d1","--pdf","bad"],["render","d1","--as","bad"]])await compare(["documents",...sub],"",false);
await compare(["documents","get","d1","--xml"],"no-xml",false);
for(const group of ["companies","documents"]){
 await compare([group,"delete","id"],"",false,"live");
 await compare([group,"delete","id","--yes"],"",true,"live");
 await compare([group,"delete","id"],"",false,"reader");
}
for(const sub of [["list"],["get","c/1"],["create","--body",bodyFile,"--name","New","--country","be","--sends-only"],["update","c_1","--name"," Example ","--postal-code","1000"],["verify","c_1"],["delete","c_1"]])await compare(["companies",...sub]);
for(const sub of [["update","c_1"],["get",".."],["create","--country","BEL"],["create","--body","{}"]])await compare(["companies",...sub],"",false);
for(const sub of ["identifiers","document-types","notification-emails"]){
 for(const cmd of [["list","c_1"],["get","c_1","id1"],["add","c_1","--body",'{"value":1}'],["update","c_1","id1","--body","{}"],["delete","c_1","id1"]])
  await compare(["companies",sub,...cmd]);
}
for(const cmd of [["migrate","c_1","id1","--migration-key"," key "],["schemes","c_1"],["migrations","c_1","id1"]])await compare(["companies","identifiers",...cmd]);
for(const group of ["customers","labels","suppliers","webhooks"]){
 const create=["labels","webhooks"].includes(group)?"create":"upsert";
 for(const cmd of [["list","--search","foo bar","--limit","10","--page","2"],["get","id/1"],[create,"--body",'{"name":"ABC"}'],["delete","id1"]])
  await compare([group,...cmd,"--json"]);
 if(create==="create")await compare([group,"update","id1","--body","-"],"",true,"demo",'{"name":"New"}');
 await compare([group,"get",".."],"",false);
}
for(const op of ["label","unlabel"])await compare(["suppliers",op,"s1","l1"]);
await compare(["webhooks","create","--body","-"],"",false,"demo","\ufeff  ");
for(const input of ["","bad","[]","{"])await compare(["webhooks","create","--body","-"],"",false,"demo",input);
await compare(["documents","list","--direction","incoming","--direction","outgoing","--label","a","--label","b"]);
await compare([...invoice,"--email-to","a@b","--email-html-body-file","-"],"",true,"demo","<div>Hi</div>\n");
await compare([...invoice,"--email-to","a@b","--email-reply-to","invalid"],"",false);
await compare(invoice,"",true,"equipe-test");
for(const cmd of [["send","invoice"],["send","document","--type","bad","--body","missing"],["companies","update","id"],["labels","create","--body","missing"],["documents","render","doc","--as","bad"]])await compare(cmd,"",false,"unconfigured");
await compare(["profile","update","--description","Billing"],"",true,"multi");
await compare(["profile","rename","--to","other"],"",true,"multi");
await compare(["profile","remove"],"",true,"other");
await compare(["profile","list"],"",true,"");
assert.equal(failures,0);
assert.deepEqual(commands.filter(c=>!covered.has(c)),[]);
broken.stop();
console.log("Matched",count,"Recommand CLI cases across",covered.size,"commands including delivery errors, document bodies and downloads");

async function exerciseHub(daemon:string[],client:string[]){
 const dir=mkdtempSync(home+"/hub-");
 const env={...process.env,HOME:dir,AGENTIO_HOME:dir,AGENTIO_TOKEN:"",
   AGENTIO_PASSPHRASE:"temporary Recommand hub passphrase",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
 function local(...args:string[]){
   const child=Bun.spawnSync([...daemon,...args],{env,stdin:"ignore",timeout:12000});
   assert.equal(child.exitCode,0,child.stderr.toString());
   return child.stdout.toString().trim();
 }
 local("vault","init","--no-migrate");
 return withDashboard(daemon,async(base,cookie)=>{
   const url=new URL(base).origin;
   const grant=(name:string,...flags:string[])=>local("key","create",name,"--url",url,
     "--requests-per-minute","unlimited",...flags);
   const manager=grant("manager","--all","--can-manage-profiles");
   const side="client-"+dir.split("/").at(-1);
   mode="rows:"+JSON.stringify([{id:"c_bad",name:{toString:null}}]);
   const rejected=await run(client,["recommand",...setup,"--profile","demo"],"",side,manager);
   assert.notEqual(rejected.code,0);
   assert.match(rejected.err,/No default value/);
   const before=await fetch(base+"status?test=false",{headers:{cookie}});
   assert.equal(before.status,200);
   assert.equal((await before.json()).services.recommand?.length??0,0);
   mode="";
   const added=await run(client,["recommand",...setup,"--profile","demo"],"",side,manager);
   assert.equal(added.code,0,added.err);
   assert(added.err.includes("Stored on the vault hub at "+url));
   added.err=added.err.replace(url,"HUB");
   const status=await fetch(base+"profiles/recommand/demo/status",{headers:{cookie}});
   assert.equal(status.status,200);
   const report=await status.json();
   assert.equal(report.status,"ok",JSON.stringify(report));
   const reader=grant("reader","--profiles","recommand/demo","--read-only");
   const results=new Map<string,Result>();
   for(const [name,{cmd,input,scenario,expected}] of hubCases){
     mode=scenario;
     const writable=await run(client,cmd,input,side,manager);
     assert.deepEqual(writable,expected,name+" with manager key");
     const read=await run(client,cmd,input,side,reader);
     // Peppol directory queries use POST but do not modify provider data.
     if(cmd[1]!=="peppol" && expected.calls.some(([method])=>method!=="GET")){
       assert.notEqual(read.code,0,name);
       assert.match(read.err+read.out,/PERMISSION_DENIED/,name);
       assert.deepEqual(read.calls,[],name);
     }else assert.deepEqual(read,expected,name+" with reader key");
     results.set(name,read);
   }
   assert(!existsSync(home+"/"+side+"/vault.path"));
   console.log(client[0],"client against",daemon[0],"hub passed",results.size*2,"Recommand commands");
   return {added,report,results};
 },env);
}
try{
 assert.deepEqual(commands.filter(name=>!name.startsWith("agentio recommand profile ") && !hubCases.has(name)),[]);
 const reference=await exerciseHub(bun,bun);
 for(const [daemon,client] of [[rust,bun],[bun,rust],[rust,rust]]){
   const actual=await exerciseHub(daemon,client);
   assert.deepEqual(actual.added,reference.added);
   assert.deepEqual(actual.report,reference.report);
   for(const [name,result] of actual.results)assert.deepEqual(result,reference.results.get(name),name);
 }
}finally{
 server.stop(true);
 rmSync(home,{recursive:true,force:true});
}
