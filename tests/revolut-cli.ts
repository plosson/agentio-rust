import {withDashboard} from "./with-dashboard";
import {metadataResponse} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {statSync,existsSync,mkdirSync,mkdtempSync,writeFileSync,rmSync,readdirSync,readFileSync} from "node:fs";
import {generateKeyPairSync,verify} from "node:crypto";
import {transaction,expense,cp,draft,link} from "./revolut-data";
import {https,listener,providerCli} from "./provider-https";
const home=mkdtempSync("/tmp/revolut-"),dir=home+"/receipts",pem=home+"/synthetic.pem";
const {privateKey,publicKey}=generateKeyPairSync("rsa",{modulusLength:2048});
writeFileSync(pem,privateKey.export({format:"pem",type:"pkcs8"}));
writeFileSync(home+"/invalid.pem","invalid");
writeFileSync(home+"/binary.pem",new Uint8Array([0xff,0x80,0]));
const token="fixture-revolut-access",refresh="fixture-revolut-refresh",code="synthetic+code";
const accounts=[{id:"a",name:"Team",state:"active",balance:1.125,currency:"EUR"},{id:"b",balance:-1.125,state:"inactive",currency:"EUR"},{id:"c",balance:2,state:"active",currency:"USD"}];
let mode="",count=0,failures=0;
const calls:any[]=[];
let foreignCalls=0;
const foreign=Bun.serve({...listener,port:0,async fetch(req){
 foreignCalls++;
 calls.push(["foreign",req.method,req.headers.get("authorization")!==null,await req.text()]);
 return new Response(new Uint8Array([0,5,255,1]),{headers:{"Content-Type":"application/pdf"}});
}});
let downgraded=0;
const downgrade=https?Bun.serve({hostname:"127.0.0.1",port:0,fetch(){
 downgraded++;
 return new Response("unexpected");
}}):undefined;
const server=Bun.serve({...listener,async fetch(req){
 const u=new URL(req.url);
 if(https)assert(["sandbox-b2b.revolut.com","b2b.revolut.com"].includes(u.hostname));
 const route=https?(u.hostname==="sandbox-b2b.revolut.com"?"/sandbox":"/production")+u.pathname:u.pathname;
 const path=route.replace(/^\/(sandbox|production)\/api\/1\.0/,"");
 const raw=await req.text(),headers=req.headers;
 const call=[req.method,route+u.search,headers.get("accept"),headers.get("content-type")];
 const redirect=()=>new Response(null,{status:307,headers:{location:u.pathname+"?next=1"}});
 const other=()=>new Response(null,{status:307,headers:{location:(https?foreign.url.origin:foreign.url.origin.replace("127.0.0.1","localhost"))+"/doc"}});
 if(path==="/auth/token"){
   const form=Object.fromEntries(new URLSearchParams(raw));
   const [header,payload,signature]=form.client_assertion.split(".");
   assert(verify("sha256",Buffer.from(header+"."+payload),publicKey,Buffer.from(signature,"base64url")));
   assert.deepEqual(JSON.parse(Buffer.from(header,"base64url").toString()),{alg:"RS256",typ:"JWT"});
   const claims=JSON.parse(Buffer.from(payload,"base64url").toString());
   assert.equal(claims.iss,mode==="custom-uri"?"":"example.test");
   assert.equal(claims.sub,"demo client");
   assert.equal(claims.aud,"https://revolut.com");
   assert(Math.abs(claims.exp-Date.now()/1000-3600)<10);
   assert.equal(form.client_assertion_type,"urn:ietf:params:oauth:client-assertion-type:jwt-bearer");
   if(form.grant_type==="authorization_code")assert.equal(form.code,code);
   else assert.equal(form.refresh_token,refresh);
   delete form.client_assertion;
   calls.push([...call,form]);
   if(mode==="grant-redirect"&&!u.search)return redirect();
   if(mode==="grant-foreign")return other();
   if(mode==="issued-error")return new Response(String.raw`{"access\u005ftoken":"${token}"}`,{status:400});
   if(mode==="extra-token-data")return metadataResponse({access_token:token,expires_in:3600,refresh_token:refresh,extra:"@extra@"});
   if(mode==="nested-grant")return Response.json({access_token:token,expires_in:3600,refresh_token:refresh,extra:JSON.parse("[".repeat(200)+"0"+"]".repeat(200))});
   if(mode==="grant-bom")return new Response("\ufeff"+JSON.stringify({access_token:token,expires_in:3600,refresh_token:refresh}));
   if(mode==="echo-encoded")return new Response(encodeURIComponent(form.code),{status:400});
   if(mode==="echo-grant")return new Response(form.code||form.refresh_token,{status:400});
   if(mode.startsWith("oauth-"))return new Response("denied",{status:Number(mode.slice(6))});
   if(mode==="invalid-json")return new Response("unexpected");
   return Response.json({access_token:token,expires_in:mode==="short"?"600.5":mode==="omitted"?undefined:3600,token_type:"bearer",...mode==="no-refresh"?{}:{refresh_token:form.grant_type==="refresh_token"?"ignored":refresh}});
 }
 assert.equal(headers.get("authorization"),"Bearer "+token);
 const body=raw?JSON.parse(raw):null;
 if(mode==="uuid"&&path==="/transfer"){
   assert.match(body.request_id,/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
   body.request_id="uuid";
 }
 calls.push([...call,mode==="uuid"?JSON.stringify(body):raw]);
 if(mode.startsWith("ack:")&&req.method!=="GET"){
   const reply=mode.slice(4);
   if(reply==="204")return new Response(null,{status:204});
   if(reply==="429"||reply==="503")return new Response("busy",{status:Number(reply),headers:{"retry-after":"0"}});
   return new Response(reply,{headers:{"content-type":"application/json"}});
 }
 if(mode.startsWith("payment:")){
   const {replies}=JSON.parse(mode.slice(8));
   if(Object.hasOwn(replies,path))return Response.json(replies[path]);
 }
 if(mode.startsWith("prompt:")&&req.method==="GET")return Response.json(JSON.parse(mode.slice(7)));
 if(mode==="moved"&&!u.searchParams.has("next"))return redirect();
 if(mode==="foreign-account"&&path==="/accounts")return other();
 if(mode==="foreign-write"&&req.method==="POST")return other();
 if(mode==="bom")return new Response("\ufeff"+JSON.stringify(accounts));
 if(mode==="decimal")return new Response('[{"id":"a","balance":1.0,"currency":"EUR","state":"active"},{"id":"b","balance":0.0000001,"currency":"USD","state":"active"}]');
 if(mode==="bad-metadata")return new Response('[{"id":"a","currency":"EUR"},{"id":"b","currency":"EUR","extra":[1,]}]');
 if(mode==="broken")return new Response("<html>outage</html>");
 if(mode==="blank")return new Response("");
 if(mode==="bad-text")return new Response(new Uint8Array([239,187,191,65,255,66]),{status:403});
 if(mode==="list-object")return Response.json({message:"unexpected"});
 if(mode==="null-row")return Response.json(path==="/payment-drafts"?{payment_orders:[null]}:[null]);
 if(mode==="no-body")return new Response(null,{status:204});
 if(mode==="write-null"&&req.method==="POST")return Response.json(null);
 if(mode==="array-null")return Response.json(null);
 if(mode==="loop")return redirect();
 if(mode==="echo-token")return new Response(token,{status:403});
 if(Number(mode))return new Response("denied",{status:Number(mode)});
 if(mode==="write-error"&&req.method!=="GET")return new Response("rejected",{status:422});
 if(req.method==="DELETE"||path.endsWith("/cancel")){
   if(mode==="record-metadata")return metadataResponse({extra:"@extra@"});
   return new Response(null,{status:204});
 }
 const rows=(...values:any[])=>mode==="empty"?[]:values;
 if(path.startsWith("/expenses/exp/receipts/")){
   if(mode==="signed")return other();
   if(mode==="downgrade")return Response.redirect("http://127.0.0.1:"+downgrade!.port+"/doc",307);
   if(mode==="multiline")return new Response("Line 1\nLine 2",{status:403});
   if(mode==="partial"&&path.includes("/pdf/"))return new Response("no access",{status:403});
   if(mode==="receipt-auth")return new Response("expired",{status:401});
   if(mode==="latin")return new Response("receipt",{headers:{"Content-Disposition":'attachment; filename="Reçu.pdf"'}});
   return new Response(new Uint8Array([0,5,255,path.includes("/pdf/")?1:2]),{headers:{
     "Content-Type":path.includes("/pdf/")?"application/pdf":"image/jpeg",
     ...["fallback","space-id"].includes(mode)?{}:mode==="spaced"?{"Content-Disposition":'attachment; filename="  Bill.pdf  "'}:mode==="broken-name"?{"Content-Disposition":"attachment; filename*=UTF-8''%xx; filename=backup.png"}:{"Content-Disposition":"attachment; filename=backup; filename*=UTF-8''%2Ftmp%2FBill%201.pdf"}
   }});
 }
 const exp={...expense,receipt_ids:mode==="typed-ids"?[101,"101",null,false]:mode==="space-id"?["scanned bill"]:rows("pdf","image")};
 // Put unused provider metadata on both envelopes and nested records.
 const reply=(data:unknown)=>{
   if(mode!=="record-metadata")return Response.json(data);
   const expanded=JSON.stringify(data,(_,v)=>v && typeof v==="object"&&!Array.isArray(v)?{...v,extra:"@extra@"}:v);
   return metadataResponse(JSON.parse(expanded));
 };
 switch(path){
   case "/accounts":return reply(rows(...accounts));
   case "/transactions":return reply(rows(transaction));
   case "/transaction/tx":case "/transaction/t%2Fx":return reply(transaction);
   case "/expenses":return reply(mode==="bare"?[exp]:{expenses:rows(exp)});
   case "/expenses/exp":return reply(exp);
   case "/counterparties":return reply(rows(cp));
   case "/counterparty":case "/counterparty/cp":return reply(cp);
   case "/counterparty/missing":return new Response("unknown",{status:404});
   case "/payment-drafts":return reply(req.method==="POST"?{id:"draft"}:{payment_orders:rows({...draft,id:"draft",payments_count:2})});
   case "/payment-drafts/draft":return reply(draft);
   case "/payout-links":return reply(rows(link));
   case "/payout-links/link":return reply(link);
   case "/transfer":return reply({id:"t",state:"pending",created_at:"now",completed_at:"later"});
   default:throw Error(path);
 }
}});
const broken=await interruptedProvider(async req=>{
 const path=new URL(req.url).pathname;
 if(mode.startsWith("cut:write:")){
   assert.equal(req.headers.get("authorization"),"Bearer "+token);
   calls.push([req.method,path,await req.text()]);
   if(req.method==="GET"){
     assert(path.endsWith("/accounts")||path.endsWith("/counterparty/cp"));
     return {status:200,data:path.endsWith("/accounts")?accounts:cp,complete:true};
   }
   if(mode==="cut:write:disconnect")return null;
   const status=Number(mode.split(":")[2]);
   return {status,data:status===200?{id:"saved",state:"completed"}:{error:"busy"},chunked:mode.endsWith(":chunked")};
 }
 calls.push([req.method,path,req.headers.get("authorization")!==null]);
 if(path.endsWith("/expenses/exp"))return {status:200,data:{...expense,receipt_ids:["pdf"]},complete:true};
 const status=Number(mode.split(":")[1]);
 return {status,data:status!==200?{error:"incomplete"}:path.endsWith("/token")?{access_token:token,refresh_token:refresh,expires_in:3600}:accounts,chunked:mode.endsWith(":chunked")};
});
const env=(rust:boolean)=>({...process.env,HOME:home,AGENTIO_HOME:home+(rust?"/rust":"/bun"),AGENTIO_PASSPHRASE:"synthetic revolut fixture password",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",REVOLUT_FIXTURE:https?undefined:mode.startsWith("cut:")?broken.origin:server.url.origin});
for(const rust of [false,true]){
 const init=Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:env(rust)});
 assert.equal(init.exitCode,0,init.stderr.toString());
}
async function run(args:string[],input:string,rust:boolean,remote:Record<string,string>={}){
 calls.length=0;
 rmSync(dir,{force:true,recursive:true});
 if(args[1]==="receipt" && mode.startsWith("cut:")){
   mkdirSync(dir);
   writeFileSync(dir+"/pdf.bin","previous");
 }
 if(mode==="repeat" || mode==="blocked"){
   mkdirSync(dir);
   if(mode==="blocked")writeFileSync(dir+"/file","original");
   else for(const prefix of ["","exp-"])for(const suffix of ["","-2","-3"])
     writeFileSync(dir+"/"+prefix+"Bill 1"+suffix+".pdf","prior",{mode:0o640});
 }
 const cmd=providerCli(rust,args,"revolut::comparison::fixture","revolut");
 const child=Bun.spawn(cmd,{env:{...env(rust),...remote,REVOLUT_CASE:https?undefined:JSON.stringify(args)},stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
 const [status,text,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 const out=rust&&!https?text.split("BEGIN OUTPUT\n")[1]:text;
 assert(out!==undefined&&![token,refresh,code,"BEGIN PRIVATE KEY"].some(s=>out.includes(s)||err.includes(s)),err);
 if(remote.AGENTIO_TOKEN)assert(!(out+err).includes(remote.AGENTIO_TOKEN));
 const names=existsSync(dir)?readdirSync(dir).sort():[];
 return {status,out,err,calls:calls.slice(),
   modes:names.map(p=>statSync(dir+"/"+p).mode&0o777),
   saved:names.map(p=>[p,readFileSync(dir+"/"+p,"hex")])};
}
const commands:string[]=require("../catalog.json").docs.commands.map(c=>c.command).filter(c=>c.startsWith("agentio revolut "));
const covered=new Set<string>();
async function compare(args:string[],scenario="",ok=true,profile="demo",input=""){
 mode=scenario;
 const cmd=["revolut",...args,...profile?["--profile",profile]:[]];
 const expected=await run(cmd,input,false),actual=await run(cmd,input,true);
 try{
   assert.deepEqual(actual,expected);
   if(scenario.startsWith("prompt:")){
     assert.deepEqual(actual.calls.map(c=>c[0]),ok?["GET",args[0]==="links"?"POST":"DELETE"]:["GET"]);
   }
   if(scenario==="latin")assert.deepEqual(actual.saved.map(([name])=>name),["Reçu-2.pdf","Reçu.pdf"]);
   const writeReply=scenario.startsWith("cut:write:")||scenario.startsWith("ack:");
   if(writeReply){
     const writes=actual.calls.filter(c=>c[0]!=="GET");
     assert.equal(writes.length,1);
     if(scenario.startsWith("cut:write:")){
       assert.match(expected.err,scenario.endsWith(":disconnect")?/NETWORK_ERROR/:/ECONNRESET/);
       if(writes[0][1].endsWith("/transfer"))assert.equal(JSON.parse(writes[0][2]).request_id,"stable");
     }
     if(!ok)assert.equal(actual.out,"");
   }else if(scenario.startsWith("cut:")){
     assert.equal(actual.calls.length,args[0]==="receipt"?2:1);
     assert.match(expected.err,/ECONNRESET/);
     if(args[0]==="receipt")assert.deepEqual(actual.saved,[["pdf.bin",Buffer.from("previous").toString("hex")]]);
   }
   if(scenario==="signed")assert.deepEqual(actual.calls.filter(c=>c[0]==="foreign"),[["foreign","GET",false,""],["foreign","GET",false,""]]);
   assert.equal(expected.status===0,ok,expected.err);
   if(args[0]==="pay"){
     const writes=actual.calls.filter(c=>c[0]==="POST");
     assert(writes.length<=1);
     if(writeReply)assert.equal(writes.length,1);
     else if(scenario.startsWith("payment:"))assert.equal(writes.length,JSON.parse(scenario.slice(8)).posts);
     else if(!ok&&!["write-error","write-null"].includes(scenario)||["no\n","yes","no\ryes\n"].includes(input))assert.equal(writes.length,0);
     if(writes.length)assert(writes[0][1].endsWith(args[args.indexOf("--to")+1]==="cp"?"/payment-drafts":"/transfer"));
   }
   if(ok)covered.add(commands.find(c=>("agentio "+cmd.join(" ")+" ").startsWith(c+" "))!);
 }catch(e){failures++;console.error(cmd.slice(1,6).join(" "),mode,profile,(e as Error).message.slice(0,1250))}
 count++;
}
const setup=["profile","add","--environment","sandbox","--client-id","demo client","--private-key",pem,"--redirect-uri","https://example.test:8090/oauth/callback"];
if(!https)for(const scenario of ["cut:200","cut:400","cut:200:chunked"])
 await compare(setup,scenario,false,"cut",code+"\n");
// Match the setup defaults and the first value of each OAuth callback parameter.
for(const flag of [["--private-key","~"],["--private-key","~/binary.pem"],["--private-key",pem+"/nested"],
    ["--private-key"," "+pem+" "],["--private-key"," "],["--environment","  "]])
 await compare([...setup,...flag],"",false,"error");
await compare([...setup,"--environment",""],"",true,"no-input");
for(const path of ["~/synthetic.pem","~//synthetic.pem"])
 await compare([...setup,"--private-key",path],"",true,"expanded",code+"\n");
await compare([...setup,"--redirect-uri","demo:callback"],"custom-uri",true,"custom",code+"\n");
for(const [query,ok] of [["code=&code=synthetic%2Bcode",false],["error=&error=denied&code=synthetic%2Bcode",true],
   ["code=synthetic%2Bcode&error=denied",false],["code=synthetic%2Bcode&code=ignored",true]] as const)
 await compare(setup,"",ok,"callback","https://example.test/?"+query+"\n");
await compare(setup,"",false,"incomplete",code);
await compare(setup,"",true,"cr",code+"\rignored\n");
await compare(setup,"record-metadata",true,"expanded-record",code+"\n");
await compare(setup,"",true,"demo","https://example.test/?code=synthetic%2Bcode\n");
await compare([...setup,"--read-only"],"",true,"reader",code+"\n");
await compare([...setup,"--environment","prod"],"",true,"prod",code+"\n");
for(const scenario of ["oauth-401","oauth-429","oauth-403","oauth-500","invalid-json","no-refresh","403"])
 await compare(setup,scenario,false,"error",code+"\n");
for(const flag of [["--private-key",home+"/invalid.pem"],["--private-key",home+"/missing.pem"],["--environment","x"],["--client-id"," "],["--redirect-uri","bad"]])
 await compare([...setup,...flag],"",false,"error");
for(const input of ["https://example.test/?error=denied","https://example.test/","https://"," "])await compare(setup,"",false,"error",input+"\n");
for(const args of [["expense","exp"],["expenses","--format","csv"],["receipt","exp","--output",dir],["expenses","--receipts",dir]])await compare(args,"typed-ids");
// --receipt compares IDs before coercion, even when two IDs print identically.
await compare(["receipt","exp","--receipt","101","--output",dir],"typed-ids");
for(const bulk of [false,true]){
 const command=(path:string)=>bulk?["expenses","--format","csv","--receipts",path]:["receipt","exp","--output",path];
 await compare(command(dir),"repeat");
 await compare(command(dir+"/file/subdir"),"blocked",bulk);
}
await compare(["accounts"]);
for(const scenario of ["grant-bom","grant-redirect"])await compare(setup,scenario,true,scenario,code+"\n");
for(const scenario of ["moved","bom","decimal"])await compare(["accounts","--format","json"],scenario);
for(const scenario of ["broken","blank","bad-text","list-object","array-null","loop"])await compare(["accounts"],scenario,false);
for(const args of [["transactions"],["counterparties","list"],["expenses"],["links","list"],["drafts","list"]]){
 await compare(args,"array-null",false);
 await compare(args,"null-row",false);
 if(!["expenses","drafts"].includes(args[0]))await compare(args,"list-object",false);
}
await compare(["transactions","--count","50"],"moved");
await compare(["drafts","delete","draft","--force"],"moved");
await compare(["links","cancel","link","--force"],"moved");
for(const scenario of ["moved","signed","spaced","broken-name","latin"])await compare(["receipt","exp","--output",dir],scenario);
await compare(["expenses","--format","csv","--receipts",dir],"multiline");
await compare(["receipt","exp","--output",dir+"/unused/.."],"space-id");
if(downgrade){
 mode="downgrade";
 const result=await run(["revolut","receipt","exp","--output",dir,"--profile","demo"],"",true);
 assert.equal(result.status,4);
 assert.match(result.err,/NETWORK_ERROR/);
 assert.equal(result.calls.length,2);
 assert.equal(downgraded,0);
 assert.deepEqual(result.saved,[]);
 downgrade.stop(true);
}
const beforeGrant=foreignCalls;
mode="grant-foreign";
assert.notEqual((await run(["revolut",...setup,"--profile","blocked"],code+"\n",true)).status,0);
assert.equal(foreignCalls,beforeGrant);
mode="echo-encoded";
assert((await run(["revolut",...setup,"--profile","echo"],code+"\n",true)).err.includes("[redacted]"));

for(const scenario of ["","extra-token-data","nested-grant","short","omitted","oauth-401","403"]){
 mode=scenario;
 const cmd=["profile","reauth","revolut","demo","--no-browser"];
 const expected=await run(cmd,code+"\n",false),actual=await run(cmd,code+"\n",true);
 try{assert.deepEqual(actual,expected);assert.equal(actual.status===0,["","extra-token-data","nested-grant","short","omitted"].includes(scenario))}
 catch(e){failures++;console.error("reauth",scenario,(e as Error).message.slice(0,800))}
 count++;
}
// Invalid imported configuration must fail before contacting the token endpoint.
for(const rust of [false,true]){
 const edit=Bun.spawnSync(["bun","-e",`
   import {updateVault} from '../src/vault/vault';
   await updateVault(v=>{
     for(const [name,fields] of Object.entries({baduri:{redirectUri:"bad"},nokey:{privateKey:null},badkey:{privateKey:"invalid"},nouri:{redirectUri:undefined}})){
       v.config.profiles.revolut.push({name});
       v.credentials.revolut[name]={...v.credentials.revolut.demo,...fields,expiryDate:1};
     }
   })`],{env:env(rust)});
 assert.equal(edit.exitCode,0,edit.stderr.toString());
}
for(const profile of ["baduri","nokey","badkey","nouri"]){
 await compare(["accounts","--format","json"],"",false,profile);
 const cmd=["profile","reauth","revolut",profile,"--no-browser"];
 const expected=await run(cmd,code+"\n",false),actual=await run(cmd,code+"\n",true);
 assert.notEqual(expected.status,0);
 assert.deepEqual(expected.calls,[]);
 try{assert.deepEqual(actual,expected)}
 catch(e){failures++;console.error("reauth",profile,(e as Error).message.slice(0,800))}
 count++;
}
// Even error responses from a misconfigured proxy must not expose credentials.
mode="issued-error";
assert((await run(["revolut",...setup,"--profile","echo"],code+"\n",true)).err.includes("[redacted]"));
mode="echo-grant";
assert((await run(["revolut",...setup,"--profile","echo"],code+"\n",true)).err.includes("[redacted]"));
mode="echo-token";
assert((await run(["revolut","accounts","--profile","demo"],"",true)).err.includes("[redacted]"));
for(const rust of [false,true]){
 const edit=Bun.spawnSync(["bun","-e","import {updateVault} from '../src/vault/vault';await updateVault(v=>{v.credentials.revolut.demo.expiryDate=1})"],{env:env(rust)});
 assert.equal(edit.exitCode,0,edit.stderr.toString());
}
if(!https)for(const scenario of ["cut:200","cut:403","cut:200:chunked"])await compare(["accounts"],scenario,false);
await compare(["accounts","--format","json"]);
assert.equal(calls.filter(c=>c[1].endsWith("/auth/token")).length,1);
for(const rust of [false,true]){
 const result=Bun.spawnSync(["bun","-e","import {loadVault} from '../src/vault/vault';const v=await loadVault(); console.log(JSON.stringify(v.credentials.revolut.demo))"],{env:env(rust)});
 assert.equal(result.exitCode,0,result.stderr.toString());
 const stored=JSON.parse(result.stdout.toString());
 assert.equal(stored.refreshToken,refresh);
 assert(stored.expiryDate>Date.now()+3500000);
}
const reads=[["accounts"],["transactions"],["transaction","tx"],["expenses"],["expense","exp"],["counterparties","list"],["counterparties","get","cp"],
 ["drafts","list"],["drafts","get","draft"],["links","list"],["links","get","link"]];
for(const args of reads){
 await compare([...args,"--format","json"],"record-metadata");
 await compare(args);
 await compare([...args,"--format","json"]);
 if(args.length===1||args[1]==="list")await compare(args,"empty");
 else await compare(args,"array-null",false);
 await compare(args,"no-body",false);
}
for(const status of ["400","401","403","404","429","502"])await compare(["accounts"],status,false);
await compare(["transaction","t/x"]);
await compare(["transactions","--count","1100","--format","csv","--from","2026-01-01","--to","2026-03-01","--type","card_payment","--account","a b","--counterparty","cp"]);
await compare(["expenses","--count","501","--format","csv","--from","2026-01-01","--to","2026-12-01"],"bare");
await compare(["links","list","--limit","1100","--created-before","2026-01-01T10:00:00+02:00"]);
for(const source of ["all","integration","email",""])await compare(["drafts","list","--source",source]);
for(const args of [["transactions","--count"],["expenses","--count"],["links","list","--limit"]]){
 for(const val of ["0","-1","bad"])await compare([...args,val],"",false,"absent");
 for(const val of ["1.5","+12","3items"])await compare([...args,val]);
}
const receipt=["receipt","exp","--output",dir];
if(!https)for(const scenario of ["cut:200","cut:403","cut:200:chunked"])await compare(receipt,scenario,false);
for(const scenario of ["","fallback","empty","partial","receipt-auth"])await compare(receipt,scenario,!["partial","receipt-auth"].includes(scenario));
await compare([...receipt,"--receipt","image"]);
await compare([...receipt,"--receipt","missing"],"",false);
for(const scenario of ["","partial","fallback","empty"])await compare(["expenses","--format","csv","--receipts",dir],scenario);
const pay=["pay","--from","a","--amount","12.50","--currency","eur"];
const owned=[...pay,"--to","b","--request-id"," stable "];
const external=[...pay,"--to","cp","--reference","invoice"];
// An invalid transfer summary stops the write even with --force. Draft
// summaries and receipt fields are consumed only after a successful POST.
const brokenLabel={toString:null};
const paymentCase=(args:string[],replies:Record<string,unknown>,posts:0|1,ok:boolean,input="")=>
 compare(args,"payment:"+JSON.stringify({replies,posts}),ok,"demo",input);
for(const side of [0,1]){
 const changed=(fields:object)=>({"/accounts":accounts.map((v,i)=>i===side?{...v,...fields}:v)});
 for(const name of [brokenLabel,["nested",brokenLabel]]){
   await paymentCase(owned,changed({name}),0,false,"yes\n");
   await paymentCase([...owned,"--force","--format","json"],changed({name}),0,false);
 }
 for(const name of [12,["Business","EUR"],false]){
   await paymentCase(owned,changed({name}),1,true,"yes\n");
 }
 for(const currency of [null,12,brokenLabel])await paymentCase([...owned,"--force"],changed({currency}),0,false);
}
for(const flags of [[],["--format","json"]]){
 const json=flags.length>0;
 const transfer=[...owned,"--force",...flags],draftArgs=[...external,...flags];
 const receipt={id:"t",state:"pending",created_at:"now",completed_at:"later"};
 for(const field of Object.keys(receipt)){
   await paymentCase(transfer,{"/transfer":{...receipt,[field]:brokenLabel}},1,json);
 }
 for(const result of [{},{id:null,state:false,created_at:0,completed_at:123},{id:17,state:["done"]}]){
   await paymentCase(transfer,{"/transfer":result},1,true);
   await paymentCase(draftArgs,{"/payment-drafts":result},1,true);
 }
 await paymentCase(draftArgs,{"/payment-drafts":{id:brokenLabel}},1,json);
 for(const name of [null,12,brokenLabel]){
   await paymentCase(draftArgs,{"/counterparty/cp":{...cp,name}},1,json||name!==brokenLabel);
 }
 await paymentCase(draftArgs,{"/accounts":[{...accounts[0],name:brokenLabel}]},1,json);
 await paymentCase(draftArgs,{"/counterparty/cp":{...cp,accounts:[null]}},0,false);
}
mode="foreign-write";
const previous=foreignCalls;
const refused=await run(["revolut",...owned,"--force","--profile","demo"],"",true);
assert.notEqual(refused.status,0);
assert.equal(foreignCalls,previous);
mode="foreign-account";
const blocked=await run(["revolut",...owned,"--force","--profile","demo"],"",true);
assert.notEqual(blocked.status,0);
assert.equal(foreignCalls,previous);
assert.equal(blocked.calls.length,1);
assert.equal(refused.calls.filter(c=>c[0]==="POST").length,1);
await compare([...owned,"--force","--currency","\ufeffeur\ufeff","--request-id","\ufeffid\ufeff"]);
await compare([...external,"--charge-bearer","\ufeffshared\ufeff"]);
await compare([...owned,"--force"]);
await compare([...owned,"--force"],"bad-metadata",false);
await compare(owned,"record-metadata",true,"demo","no\n");
await compare([...owned,"--force","--format","json"],"record-metadata");
await compare([...external,"--format","json"],"record-metadata");
await compare(["receipt","exp","--output",dir],"record-metadata");
await compare([...owned,"--force","--format","json","--reference","internal"]);
await compare([...pay,"--to","b","--force"],"uuid");
for(const answer of ["no\n","Y\n","yes\n","yes","no\ryes\n","yes\rno\n"])await compare(owned,"",true,"demo",answer);
for(const extra of [["--to-account","acc"],["--to-card","card"],["--on","2026-01-01"],["--title","Draft"],["--charge-bearer","shared"],["--reason-code","r"],["--currency","usd"]])
 await compare([...owned,...extra],"",false);
for(const extra of [["--amount","0x+1"],["--amount","0b+1"],["--amount","bad"],["--amount","0"],["--amount","-1"],["--amount","Infinity"],["--on","bad"],["--charge-bearer","wrong"]])await compare([...owned,...extra],"",false,"absent");
await compare([...pay,"--to","c"],"",false);
await compare([...pay,"--to","cp"],"",false);
await compare([...pay,"--to","missing","--reference","x"],"",false);
await compare([...owned,"--from","missing"],"",false);
await compare([...owned,"--force"],"no-body",false);
await compare(external);
await compare([...external,"--format","json","--to-account","acc","--title","Demo","--reason-code","work","--on","2027-01-01","--charge-bearer"," Debtor "]);
await compare([...external,"--to-card","card","--charge-bearer","shared","--force","--request-id","ignored"]);
for(const args of [[...owned,"--force"],external]){
 await compare(args,"",false,"reader");
 await compare(args,"write-error",false);
 await compare(args,"write-null",false);
}
const add=["counterparties","add","--bank-country","BE","--currency","EUR"];
const company=[...add,"--company-name","Example","--iban","synthetic","--bic","demo"];
await compare(company);
await compare(company,"record-metadata");
await compare(company,"write-null",false);
await compare([...add,"--first-name","Alice","--last-name","Example","--account-no","123","--sort-code","12","--routing-number","45","--phone","123","--email","a@example.org"]);
await compare(company,"",false,"reader");
for(const args of [add,[...add,"--first-name","Alice"],[...add,"--company-name","Example"]])await compare(args,"",false,"absent");
const removals=[["counterparties","delete","cp"],["drafts","delete","draft"],["links","cancel","link"]];
// Complete all lookups before interrupting the mutation response. Even
// syntactically valid JSON is unusable until HTTP framing is complete.
for(const args of [[...owned,"--force"],external,company,...removals.map(row=>[...row,"--force"])]){
 const discard=args[1]==="delete"||args[1]==="cancel";
 if(!https)for(const cut of ["disconnect","200","200:chunked","503","429:chunked"]){
   await compare(args,"cut:write:"+cut,false);
 }
 for(const reply of ["204","429","503","","null",'{"id":"saved"','{"id":"saved","extra":[1,]}','{"id":"saved"} trailing']){
   await compare(args,"ack:"+reply,discard&&["204","","null"].includes(reply));
 }
}
// A caller already has an explicit request ID. Rust additionally reports
// the generated ID if the connection closed before the response headers.
if(!https){
 mode="cut:write:disconnect";
 const result=await run(["revolut",...pay,"--to","b","--force","--profile","demo"],"",true);
 assert.equal(result.status,4);
 assert.deepEqual(result.calls.map(call=>call[0]),["GET","POST"]);
 const requestId=JSON.parse(result.calls[1][2]).request_id;
 assert.match(requestId,/^[0-9a-f]{8}-[0-9a-f-]{27}$/);
 assert(result.err.endsWith("Check the transaction status before retrying. Request ID "+requestId+"\n"));
}
// A malformed confirmation must stop before any removal even when a yes
// answer is already queued. Compare the exact data used by the prompt.
const unreadable={toString:null};
const payout={amount:12.5,currency:"EUR",counterparty_name:"Demo"};
for(const rows of [[null],{},false,"invalid"]){
 const broken={accounts:rows};
 await compare(["counterparties","get","cp"],"prompt:"+JSON.stringify(broken),false);
 await compare(["counterparties","list"],"prompt:"+JSON.stringify([cp,broken,null]),false);
 await compare(["drafts","get","draft"],"prompt:"+JSON.stringify({payments:rows}),false);
}
for(const [index,valid,invalid] of [
  [0,[{}, {name:null},{name:123}], [{name:unreadable},{name:[unreadable]},{accounts:[null]},{accounts:{}}]],
  [1,[{title:12},{title:null,payments:null}], [{title:unreadable},{payments:[null]},{payments:{}}]],
  [2,[{amount:2},{...payout,counterparty_name:12}], [{...payout,currency:unreadable},
    {...payout,counterparty_name:[unreadable]}, {...payout,amount:"12"}, {amount:null}, {}]]
] as const){
 for(const [ok,records] of [[true,valid],[false,invalid]] as const){
   for(const record of records)await compare(removals[index],"prompt:"+JSON.stringify(record),ok,"demo","yes\n");
 }
}
for(const args of removals){
 await compare(args,"record-metadata",true,"demo","y\n");
 for(const answer of ["y","n"])await compare(args,"",true,"demo",answer+"\n");
 await compare([...args,"--force"]);
 await compare([...args,"--force"],"",false,"reader");
}
await compare(["profile","list"],"",true,"");
await compare(["profile","update","--description","Example"],"",true,"prod");
await compare(["profile","rename","--to","other"],"",true,"prod");
await compare(["profile","remove"],"",true,"other");
assert.equal(failures,0);
assert.deepEqual(commands.filter(c=>!covered.has(c)),[]);
// Use the two vaults created above, each served by its own implementation.
mode="";
let remoteCount=0;
for(const native of [false,true]){
 const daemon=native?["./target/release/agentio"]:["bun","../src/index.ts"];
 const owner=env(native);
 await withDashboard(daemon,async(base)=>{
   const url=new URL(base).origin;
   function grant(label:string,...flags:string[]){
     const key=Bun.spawnSync([...daemon,"key","create",label,"--url",url,"--profiles","revolut/demo,revolut/reader",
       "--requests-per-minute","unlimited",...flags],{env:owner,stdin:"ignore",timeout:12000});
     assert.equal(key.exitCode,0,key.stderr.toString());
     return key.stdout.toString().trim();
   }
   const full=grant("full"),restricted=grant("restricted","--read-only");
   const matched=new Set<string>();
   async function check(step:string[],profile:string,action:"read"|"write"|"deny"|"hidden"|"bad-summary"|"bad-receipt",key=full){
     const args=["revolut",...step,"--profile",profile];
     const client=home+"/remote";
     const remote={AGENTIO_TOKEN:key,HOME:client,AGENTIO_HOME:client,AGENTIO_PASSPHRASE:"",REVOLUT_HUB_FIXTURE:url};
     const label=[daemon[0],...args,action].join(" ");
     const reference=await run(args,"",false,remote);
     const actual=await run(args,"",true,remote);
     assert.deepEqual(actual,reference,label);
     assert.equal(actual.status===0,action==="read"||action==="write",label+" "+actual.err);
     const mutations=actual.calls.filter(c=>c[0]!=="GET");
     assert.equal(mutations.length,action==="write"||action==="bad-receipt"?1:0,label);
     if(action==="bad-summary"||action==="bad-receipt"){
       assert.match(actual.err,/No default value/);
       assert.equal(actual.calls[0][0],"GET");
       if(action==="bad-receipt")assert.match(actual.out,/ID: t\n/);
     }
     if(action==="hidden")assert.equal(actual.calls.length,0,label);
     if(action==="deny")assert.match(actual.out+actual.err,/read.only/i);
     if(actual.status===0){
       assert(actual.calls.length>0&&actual.calls.every(c=>c[1].startsWith("/sandbox/api/1.0/")),label);
       if(step[0]==="pay")assert(mutations[0][1].endsWith(step.includes("cp")?"/payment-drafts":"/transfer"));
       if(step[0]==="receipt"||step.includes("--receipts"))assert.equal(actual.saved.length,2,label);
       matched.add(commands.find(c=>("agentio "+args.join(" ")+" ").startsWith(c+" "))!);
     }
     remoteCount++;
   }
   for(const step of [...reads,receipt,["expenses","--format","csv","--receipts",dir]]){
     await check(step,"reader","read");
     await check(step,"demo","read",restricted);
   }
   for(const step of [[...owned,"--force"],external,company,...removals.map(row=>[...row,"--force"])]){
     await check(step,"demo","write");
     await check(step,"reader","deny");
     await check(step,"demo","deny",restricted);
   }
   await check(["accounts"],"expanded","hidden");
   mode="payment:"+JSON.stringify({replies:{"/accounts":[accounts[0],{...accounts[1],name:brokenLabel}]}});
   await check([...owned,"--force"],"demo","bad-summary");
   mode="payment:"+JSON.stringify({replies:{"/transfer":{id:"t",state:brokenLabel}}});
   await check([...owned,"--force"],"demo","bad-receipt");
   mode="";
   assert.deepEqual(commands.filter(c=>!c.includes(" profile ")&&!matched.has(c)),[]);
   assert(!existsSync(home+"/remote/vault.path"));
 },owner);
}
console.log("Matched",remoteCount,"Revolut comparisons across both clients and hubs");
broken.stop();foreign.stop(true);server.stop(true);
rmSync(home,{recursive:true,force:true});
console.log("Matched",count,"Revolut cases across",covered.size,"commands");
