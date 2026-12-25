import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,rmSync,readdirSync,readFileSync} from "node:fs";
import {generateKeyPairSync,verify} from "node:crypto";
import {transaction,expense,cp,draft,link} from "./revolut-data";
assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
const home=mkdtempSync("/tmp/revolut-"),dir=home+"/receipts",pem=home+"/synthetic.pem";
const {privateKey,publicKey}=generateKeyPairSync("rsa",{modulusLength:2048});
writeFileSync(pem,privateKey.export({format:"pem",type:"pkcs8"}));
writeFileSync(home+"/invalid.pem","invalid");
const token="fixture-revolut-access",refresh="fixture-revolut-refresh",code="synthetic+code";
const accounts=[{id:"a",name:"Team",state:"active",balance:1.125,currency:"EUR"},{id:"b",balance:-1.125,state:"inactive",currency:"EUR"},{id:"c",balance:2,state:"active",currency:"USD"}];
let mode="",count=0,failures=0;
const calls:any[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const u=new URL(req.url),path=u.pathname.replace(/^\/(sandbox|production)\/api\/1\.0/,"");
 const raw=await req.text(),headers=req.headers;
 const call=[req.method,u.pathname+u.search,headers.get("accept"),headers.get("content-type")];
 if(path==="/auth/token"){
   const form=Object.fromEntries(new URLSearchParams(raw));
   const [header,payload,signature]=form.client_assertion.split(".");
   assert(verify("sha256",Buffer.from(header+"."+payload),publicKey,Buffer.from(signature,"base64url")));
   assert.deepEqual(JSON.parse(Buffer.from(header,"base64url").toString()),{alg:"RS256",typ:"JWT"});
   const claims=JSON.parse(Buffer.from(payload,"base64url").toString());
   assert.equal(claims.iss,"example.test");
   assert.equal(claims.sub,"demo client");
   assert.equal(claims.aud,"https://revolut.com");
   assert(Math.abs(claims.exp-Date.now()/1000-3600)<10);
   assert.equal(form.client_assertion_type,"urn:ietf:params:oauth:client-assertion-type:jwt-bearer");
   if(form.grant_type==="authorization_code")assert.equal(form.code,code);
   else assert.equal(form.refresh_token,refresh);
   delete form.client_assertion;
   calls.push([...call,form]);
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
 calls.push([...call,body]);
 if(mode==="echo-token")return new Response(token,{status:403});
 if(Number(mode))return new Response("denied",{status:Number(mode)});
 if(mode==="write-error"&&req.method!=="GET")return new Response("rejected",{status:422});
 if(req.method==="DELETE"||path.endsWith("/cancel"))return new Response(null,{status:204});
 const rows=(...values:any[])=>mode==="empty"?[]:values;
 if(path.startsWith("/expenses/exp/receipts/")){
   if(mode==="partial"&&path.includes("/pdf/"))return new Response("no access",{status:403});
   if(mode==="receipt-auth")return new Response("expired",{status:401});
   return new Response(new Uint8Array([0,5,255,path.includes("/pdf/")?1:2]),{headers:{
     "Content-Type":path.includes("/pdf/")?"application/pdf":"image/jpeg",
     ...mode==="fallback"?{}:{"Content-Disposition":"attachment; filename=backup; filename*=UTF-8''%2Ftmp%2FBill%201.pdf"}
   }});
 }
 const exp={...expense,receipt_ids:rows("pdf","image")};
 switch(path){
   case "/accounts":return Response.json(rows(...accounts));
   case "/transactions":return Response.json(rows(transaction));
   case "/transaction/tx":case "/transaction/t%2Fx":return Response.json(transaction);
   case "/expenses":return Response.json(mode==="bare"?[exp]:{expenses:rows(exp)});
   case "/expenses/exp":return Response.json(exp);
   case "/counterparties":return Response.json(rows(cp));
   case "/counterparty":case "/counterparty/cp":return Response.json(cp);
   case "/counterparty/missing":return new Response("unknown",{status:404});
   case "/payment-drafts":return Response.json(req.method==="POST"?{id:"draft"}:{payment_orders:rows({...draft,id:"draft",payments_count:2})});
   case "/payment-drafts/draft":return Response.json(draft);
   case "/payout-links":return Response.json(rows(link));
   case "/payout-links/link":return Response.json(link);
   case "/transfer":return Response.json({id:"t",state:"pending",created_at:"now",completed_at:"later"});
   default:throw Error(path);
 }
}});
const env=(rust:boolean)=>({...process.env,HOME:home,AGENTIO_HOME:home+(rust?"/rust":"/bun"),AGENTIO_PASSPHRASE:"synthetic revolut fixture password",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",REVOLUT_FIXTURE:server.url.origin});
for(const rust of [false,true]){
 const init=Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:env(rust)});
 assert.equal(init.exitCode,0,init.stderr.toString());
}
async function run(args:string[],input:string,rust:boolean){
 calls.length=0;
 rmSync(dir,{force:true,recursive:true});
 const cmd=rust?[process.env.RUST_TEST_BIN!,"--exact","revolut::comparison::fixture","--ignored","--nocapture"]:
 ["bun","--preload","./tests/revolut-preload.ts","../src/index.ts",...args];
 const child=Bun.spawn(cmd,{env:{...env(rust),REVOLUT_CASE:JSON.stringify(args)},stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
 const [status,text,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 const out=rust?text.split("BEGIN OUTPUT\n")[1]:text;
 assert(out!==undefined&&![token,refresh,code,"BEGIN PRIVATE KEY"].some(s=>out.includes(s)||err.includes(s)),err);
 return {status,out,err,calls:calls.slice(),saved:existsSync(dir)?readdirSync(dir).sort().map(p=>[p,readFileSync(dir+"/"+p,"hex")]):[]};
}
const commands:string[]=require("../catalog.json").docs.commands.map(c=>c.command).filter(c=>c.startsWith("agentio revolut "));
const covered=new Set<string>();
async function compare(args:string[],scenario="",ok=true,profile="demo",input=""){
 mode=scenario;
 const cmd=["revolut",...args,...profile?["--profile",profile]:[]];
 const expected=await run(cmd,input,false),actual=await run(cmd,input,true);
 try{
   assert.deepEqual(actual,expected);
   assert.equal(expected.status===0,ok,expected.err);
   if(args[0]==="pay"){
     const writes=actual.calls.filter(c=>c[0]==="POST");
     assert(writes.length<=1);
     if(!ok&&scenario!=="write-error"||["no\n","yes","no\ryes\n"].includes(input))assert.equal(writes.length,0);
     if(writes.length)assert(writes[0][1].endsWith(args[args.indexOf("--to")+1]==="cp"?"/payment-drafts":"/transfer"));
   }
   if(ok)covered.add(commands.find(c=>("agentio "+cmd.join(" ")+" ").startsWith(c+" "))!);
 }catch(e){failures++;console.error(cmd.slice(1,6).join(" "),mode,profile,(e as Error).message.slice(0,1250))}
 count++;
}
const setup=["profile","add","--environment","sandbox","--client-id","demo client","--private-key",pem,"--redirect-uri","https://example.test:8090/oauth/callback"];
await compare(setup,"",false,"incomplete",code);
await compare(setup,"",true,"cr",code+"\rignored\n");
await compare(setup,"",true,"demo","https://example.test/?code=synthetic%2Bcode\n");
await compare([...setup,"--read-only"],"",true,"reader",code+"\n");
await compare([...setup,"--environment","prod"],"",true,"prod",code+"\n");
for(const scenario of ["oauth-401","oauth-429","oauth-403","oauth-500","invalid-json","no-refresh","403"])
 await compare(setup,scenario,false,"error",code+"\n");
for(const flag of [["--private-key",home+"/invalid.pem"],["--private-key",home+"/missing.pem"],["--environment","x"],["--client-id"," "],["--redirect-uri","bad"]])
 await compare([...setup,...flag],"",false,"error");
for(const input of ["https://example.test/?error=denied","https://example.test/","https://"," "])await compare(setup,"",false,"error",input+"\n");
await compare(["accounts"]);
for(const scenario of ["","short","omitted","oauth-401","403"]){
 mode=scenario;
 const cmd=["profile","reauth","revolut","demo","--no-browser"];
 const expected=await run(cmd,code+"\n",false),actual=await run(cmd,code+"\n",true);
 try{assert.deepEqual(actual,expected);assert.equal(actual.status===0,["","short","omitted"].includes(scenario))}
 catch(e){failures++;console.error("reauth",scenario,(e as Error).message.slice(0,800))}
 count++;
}
// Even error responses from a misconfigured proxy must not expose credentials.
mode="echo-grant";
assert((await run(["revolut",...setup,"--profile","echo"],code+"\n",true)).err.includes("[redacted]"));
mode="echo-token";
assert((await run(["revolut","accounts","--profile","demo"],"",true)).err.includes("[redacted]"));
for(const rust of [false,true]){
 const edit=Bun.spawnSync(["bun","-e","import {updateVault} from '../src/vault/vault';await updateVault(v=>{v.credentials.revolut.demo.expiryDate=1})"],{env:env(rust)});
 assert.equal(edit.exitCode,0,edit.stderr.toString());
}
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
 await compare(args);
 await compare([...args,"--format","json"]);
 if(args.length===1||args[1]==="list")await compare(args,"empty");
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
for(const scenario of ["","fallback","empty","partial","receipt-auth"])await compare(receipt,scenario,!["partial","receipt-auth"].includes(scenario));
await compare([...receipt,"--receipt","image"]);
await compare([...receipt,"--receipt","missing"],"",false);
for(const scenario of ["","partial","fallback","empty"])await compare(["expenses","--format","csv","--receipts",dir],scenario);
const pay=["pay","--from","a","--amount","12.50","--currency","eur"];
const owned=[...pay,"--to","b","--request-id"," stable "];
const external=[...pay,"--to","cp","--reference","invoice"];
await compare([...owned,"--force"]);
await compare([...owned,"--force","--format","json","--reference","internal"]);
await compare([...pay,"--to","b","--force"],"uuid");
for(const answer of ["no\n","Y\n","yes\n","yes","no\ryes\n","yes\rno\n"])await compare(owned,"",true,"demo",answer);
for(const extra of [["--to-account","acc"],["--to-card","card"],["--on","2026-01-01"],["--title","Draft"],["--charge-bearer","shared"],["--reason-code","r"],["--currency","usd"]])
 await compare([...owned,...extra],"",false);
for(const extra of [["--amount","bad"],["--amount","0"],["--amount","-1"],["--amount","Infinity"],["--on","bad"],["--charge-bearer","wrong"]])await compare([...owned,...extra],"",false,"absent");
await compare([...pay,"--to","c"],"",false);
await compare([...pay,"--to","cp"],"",false);
await compare([...pay,"--to","missing","--reference","x"],"",false);
await compare([...owned,"--from","missing"],"",false);
await compare(external);
await compare([...external,"--format","json","--to-account","acc","--title","Demo","--reason-code","work","--on","2027-01-01","--charge-bearer"," Debtor "]);
await compare([...external,"--to-card","card","--charge-bearer","shared","--force","--request-id","ignored"]);
for(const args of [[...owned,"--force"],external]){
 await compare(args,"",false,"reader");
 await compare(args,"write-error",false);
}
const add=["counterparties","add","--bank-country","BE","--currency","EUR"];
const company=[...add,"--company-name","Example","--iban","synthetic","--bic","demo"];
await compare(company);
await compare([...add,"--first-name","Alice","--last-name","Example","--account-no","123","--sort-code","12","--routing-number","45","--phone","123","--email","a@example.org"]);
await compare(company,"",false,"reader");
for(const args of [add,[...add,"--first-name","Alice"],[...add,"--company-name","Example"]])await compare(args,"",false,"absent");
for(const args of [["counterparties","delete","cp"],["drafts","delete","draft"],["links","cancel","link"]]){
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
server.stop(true);
console.log("Matched",count,"Revolut cases across",covered.size,"commands");
