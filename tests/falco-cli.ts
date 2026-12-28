import {falcoProfiles} from "./falco-profiles";
import {falcoProvider} from "./falco-network";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,rmSync} from "node:fs";
import {https,providerCli} from "./provider-https";
const home=mkdtempSync("/tmp/falco-"),token="xoxp-synthetic-falco";
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PASSPHRASE:"synthetic falco fixture password",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
const init=Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:{...process.env}});
assert.equal(init.exitCode,0,init.stderr.toString());
const {updateVault}=await import("../../src/vault/vault");
await updateVault(v=>{
  v.config.profiles.falco=[{name:"demo"},{name:"reader",readOnly:true}];
  const creds={accessToken:token,organizationId:"org",expiryDate:4102444800000};
  v.credentials.falco={demo:creds,reader:creds};
});
const customer={Id:"11111111-2222-3333-4444-555555555555",Name:"Acme",LanguageCode:"nl",EmailAddress:"a@example.test",FiduciaryId:"fid",VatNumber:"BE1234567890",Address1:"Main 1",DueDateFormat:"1M",ExternalReferences:["r"],IsPeppolRecipient:true,Ignored:true};
const org={id:"org",name:"Vendor",defaultLanguageCode:"nl",invoiceEmail:{contentNL:"Hello"},email:" bills@example.test ",showCountry:true};
const rows=[{RowType:"Article",ArticleReference:"Work",ArticleDescription:"Tasks",Quantity:"1.50",UnitPriceWithVat:"121.00",UnitPriceWithoutVat:"100.00",VatRate:"0.2100",DiscountRate:"10"}];
let mode="",calls:any[]=[],sent=false,count=0,failures=0;
let started=Promise.withResolvers<void>(),release=Promise.withResolvers<void>(),waited=false;
const server=await falcoProvider(()=>mode,async req=>{
 const u=new URL(req.url),p=u.pathname.replace(/^\/api.billing\//,""),method=req.method;
 const body=req.body?await req.json():null;
 calls.push([method,u.pathname+u.search,body,req.headers.get("authorization")==="Bearer "+token,req.headers.get("accept"),req.headers.get("content-type")]);
 if(mode.startsWith("race-")){
   if(p!=="organizations/org/detail"&&!p.startsWith("customers/"))return new Response("unexpected write",{status:500});
   if((p==="organizations/org/detail")===(mode==="race-org")){
     await Promise.race([started.promise,Bun.sleep(1200)]);
     return new Response("first failure",{status:403});
   }
   started.resolve();
   if(!await Promise.race([release.promise.then(()=>true),Bun.sleep(1200).then(()=>false)]))waited=true;
   return new Response("slow failure",{status:500});
 }
 if(mode.startsWith("http"))return new Response("failure",{status:Number(mode.slice(4))});
 if(mode==="bad")return new Response("not JSON");
 if(mode==="empty")return new Response(null,{status:204});
 const json=Response.json;
 if(mode.startsWith("number:")&&p.startsWith("billing-documents/new-"))
   return new Response('{"NextNumber":'+mode.slice(7)+'}');
 if(mode.startsWith("receipt:")){
   const [,task,shape]=mode.split(":");
   const endpoint=p==="billing-documents"?"create":p==="billing-documents/send"?"send":
     p.startsWith("billing-documents/new-")?"number":method==="DELETE"?"delete":
     p.startsWith("customers/update/")?"update":
     p.endsWith("/details")&&!sent?"draft":p==="organizations/org/detail"?"org":
     p.startsWith("customers/customer/")?"recipient":"";
   if(endpoint===task){
     if(task==="send")sent=true;
     const fields=task==="create"?{Id:"doc"}:task==="number"?{NextNumber:123}:
       task==="draft"?{Id:"doc",Status:"Draft",Type:"Invoice",CreationDate:"2026-03-01",ReceiverEmailAddress:customer.EmailAddress,PaymentStatus:"Open"}:
       task==="org"?org:task==="recipient"?customer:
       task==="send"?{HasEmailError:true,HasPeppolError:false}:{};
     const extra=shape==="large"?'"'+"x".repeat(32*1024*1024)+'"':
       shape==="deep"?"[".repeat(620)+"1"+"]".repeat(620):
       shape==="split"?String.raw`"text\ud800"`:"1e400";
     const raw=JSON.stringify({...fields,metadata:null}).replace('"metadata":null','"metadata":'+extra);
     return new Response(shape==="truncated"?raw.slice(0,-1):raw);
   }
 }
 const overrides=mode.startsWith("billing:")?JSON.parse(mode.slice(8)):{};
 if(overrides.org&&p==="organizations/org/detail")return json({...org,...overrides.org});
 if(overrides.customer&&p.startsWith("customers/customer/"))return json({Id:customer.Id,...overrides.customer});
 if(mode.startsWith("terms:")){
   const [customerTerms,orgTerms]=JSON.parse(mode.slice(6));
   if(p==="organizations/org/detail")return json({...org,dueDateFormat:orgTerms});
   if(p==="customers/org/page"||p==="customers/search/")return json({Customers:[{...customer,DueDateFormat:customerTerms}]});
 }
 if(p==="organizations/org/detail"&&mode==="branding")return json({...org,logoId:"logo",logoSize:87.5,showPeriod:1,hideArticlePrice:1,email:"\ufeffa@example.org\ufeff"});
 if(p==="organizations/org/detail")return json(org);
 if(p==="customers/org/page"||p==="customers/search/")return json({Customers:mode==="pages"&&!body.Offset?Array(50).fill(customer):mode==="many"?[customer,{...customer,Id:"two",Name:"Acme NV"}]:[customer]});
 if(p==="customers/check-vat-number")return mode==="unknown"?new Response("No result provided for vat",{status:400}):json({...customer,VatNumber:null});
 if(p==="customers/org")return json(mode==="noid"?{}:{...body,Id:customer.Id});
 if(p.startsWith("customers/customer/"))return json({...customer,Id:decodeURIComponent(p.split("/")[2]),IsPeppolRecipient:mode==="recipient-number"?1:mode!=="unregistered"});
 if(p.startsWith("customers/update/")||method==="DELETE")return new Response(null,{status:204});
 if(p==="billing-documents")return json(mode==="noid"?{}:{Id:"doc"});
 if(p.endsWith("/details"))return json({Id:"doc",Status:sent||mode==="sent"?"Sent":"Draft",Type:mode==="estimate"?"Estimate":mode==="credit"?"CreditNote":"Invoice",CreationDate:mode.startsWith("created:")?JSON.parse(mode.slice(8)):"2026-03-01T00:00:00",CustomerId:customer.Id,CustomerName:customer.Name,FinalAmount:"121.00",PaymentStatus:"Open",ReceiverEmailAddress:mode==="noemail"?null:customer.EmailAddress,InvoiceRows:mode==="norows"?[]:mode==="copy"?[{...rows[0],ArticleReference:"  Original  ",Unit:"",ArticleDescription:""}]:mode==="badcopy"?[{...rows[0],VatRate:"bad"}]:rows,IsVatIncluded:mode==="no-vat-flag"?undefined:true,...overrides.document});
 if(p.startsWith("billing-documents/new-"))return json({NextNumber:mode==="missing"?null:mode==="overflow"?1e9:123,NoNumberLeft:mode.startsWith("limit:")?JSON.parse(mode.slice(6)):mode==="exhausted"});
 if(p==="billing-documents/send"){sent=true;if(mode==="delivery-flags")return json({HasError:1,HasEmailError:"yes",HasPeppolError:[]});return json({HasEmailError:mode==="delivery"})}
 return new Response("unexpected "+p,{status:500});
},()=>!mode.endsWith(":after")||sent);
async function run(args:string[],rust:boolean,input:string,remote:Record<string,string>={}){
 calls=[];sent=false;
 started=Promise.withResolvers<void>();release=Promise.withResolvers<void>();waited=false;
 const cmd=providerCli(rust,args,"falco::comparison::fixture","falco");
 const child=Bun.spawn(cmd,{env:https?{...process.env,...remote}:{...process.env,...remote,FALCO_FIXTURE:server.origin,FALCO_CASE:JSON.stringify(args)},stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:20000});
 const [status,text,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 release.resolve();
 const stdout=rust&&!https?text.split("BEGIN OUTPUT\n")[1]:text;
 assert(stdout!==undefined&&!stdout.includes(token)&&!err.includes(token));
 // The Bun client starts the organization and customer reads concurrently.
 if(args[2]==="create"&&args[1]==="invoices")calls.sort((a,b)=>Number(a[1].includes("organizations/"))-Number(b[1].includes("organizations/")));
 return {status,waited,stdout:args.includes("--json")&&stdout.trim()?JSON.parse(stdout):stdout,err,calls};
}
async function check(args:string[],scenario="",ok=true,profile="demo",input=""){
 mode=scenario;
 const cmd=["falco",...args,"--profile",profile];
 const expected=await run(cmd,false,input),actual=await run(cmd,true,input);
 try{
   assert(!expected.waited&&!actual.waited,"draft lookup waited on a stalled request");
   if(scenario===billing({IsVatIncluded:1})&&!args.includes("--dry-run")){
     const posted=actual.calls.filter(c=>c[1].endsWith("/billing-documents"));
     assert.equal(posted.length,1);
     assert.equal(posted[0][2].FinalAmount,"163.35","copied price already includes VAT");
   }
   if(scenario.startsWith("billing:")&&!ok){
     assert(!actual.calls.some(c=>c[1].endsWith("/billing-documents")),"invalid billing data must stop before draft submission");
   }
   if(scenario.startsWith("created:")&&!ok){
     assert.equal(actual.calls.length,1,"invalid creation dates must stop before number lookup or send");
   }
   if(scenario.startsWith("number:")){
     const writes=actual.calls.filter(c=>c[1].endsWith("/billing-documents/send"));
     assert.equal(writes.length,ok&&!args.includes("--dry-run")?1:0);
     if(writes.length)assert.equal(writes[0][2].DocumentNumber,Number(scenario.slice(7))||0);
   }
   if(scenario.startsWith("receipt:")){
     const task=scenario.split(":")[1];
     const writes=actual.calls.filter(([method,path])=>method==="DELETE"||method==="PUT"||
       (method==="POST"&&/\/billing-documents(\/send)?$/.test(path)));
     assert.equal(writes.length,["number","draft","org","recipient"].includes(task)&&scenario.endsWith("truncated")?0:1);
   }
   if(scenario.startsWith("limit:")){
     const posts=actual.calls.filter(c=>c[1].endsWith("/billing-documents/send"));
     assert.equal(posts.length,ok?1:0);
   }
   if(scenario.startsWith("race-")){
     assert.equal(actual.calls.length,2);
     assert(!actual.calls.some(c=>c[1].endsWith("/billing-documents")));
   }
   if(scenario.startsWith("cut:")){
     const path=scenario.endsWith(":after")?"/api.billing/billing-documents/send":scenario.split(":")[2];
     assert.equal(actual.calls.filter(c=>c[1].split("?")[0]===path).length,1);
     assert.match(JSON.stringify(expected),/ECONNRESET/);
   }
   assert.deepEqual(actual,expected);
   assert.equal(expected.status===0,ok,expected.err);
   assert(actual.calls.every(c=>c[3]));
 }catch(e){failures++;console.error(args.join(" "),mode,profile,(e as Error).message.slice(0,1000))}
 count++;
}
const c="customers",i="invoices",j="--json",draft=[i,"create","--date","2026-01-31"],line=["--line","Service|day|1.50|12.55|21"],create=[...draft,"--customer","Acme",...line],send=[i,"send","doc"],del=[i,"delete","doc"];
await falcoProfiles("billing",[
 [c,"list",j],[c,"search","--name","Ac",j],[c,"get","a/b",j],[c,"check-vat","BE 123",j],
 [i,"get","doc",j],[...create,"--dry-run",j],[...send,"--peppol","--dry-run",j]
],[
 [c,"create","--name","Acme",j],[c,"update","id","--email","b@x",j],
 [...create,j],[...create,"--credit-note",j],[...del,j],[...send,"--email","--peppol",j]
],(args,rust,remote)=>run(args,rust,"",remote));
if(https){
 server.stop();rmSync(home,{recursive:true,force:true});
 process.exit(0);
}
// A copied document must use the same VAT basis for the source unit
// price, computed totals and serialized flag.
const billing=(document={},org={},customer?:object)=>"billing:"+JSON.stringify({document,org,customer});
// Sending needs the current draft, delivery settings and optionally the
// customer's Peppol registration. A broken lookup must stop before writing.
for(const [task,args] of [["draft",del],["draft",[...send,"--email",j]],
  ["org",[...send,"--email",j]],["recipient",[...send,"--peppol",j]]] as const){
  for(const shape of ["deep","large","overflow","split","truncated"])
    await check([...args],"receipt:"+task+":"+shape,shape!=="truncated");
}
for(const receiver of [["a@example.test","b@example.test"],false,0,42,null,""]){
  const scenario=billing({ReceiverEmailAddress:receiver});
  await check([...send,"--dry-run",j],scenario);
  await check([...send,"--email","--dry-run"],scenario,!!receiver);
  await check([...send,"--email",j],scenario,!!receiver);
  await check([...send,"--email","--to","override@example.test",j],scenario);
}
for(const language of [1,["nl"],false,null,""]){
  const template={content1:"First",contentNL:"Dutch",contentFALSE:"Disabled",contentFR:"French",content:"Empty"};
  await check([...send,"--email",j],billing({Language:language},{invoiceEmail:template,email:["sender@example.test"]}));
  await check([...send,"--email",j],billing({Type:"CreditNote"},{defaultLanguageCode:language,creditNoteEmail:template}));
}
for(const Status of [null,1,false]){
  for(const args of [send,del])await check([...args,j],billing({Status}),false);
}
await check([...send,j],billing({Type:null}),false);
await check([...send,"--peppol",j],billing({CustomerId:123},{},{Id:123,IsPeppolRecipient:true}));
for(const CustomerId of [123,0,null]){
  await check([...send,"--peppol",j],billing({CustomerId}),!!CustomerId);
  await check([...send,"--peppol",j],billing({CustomerId,ReceiverPeppolIdentifier:123}));
}
for(const fields of [
  {FinalAmount:1e-7,CustomerName:null},
  {FinalAmount:0,CustomerName:null,ReceiverCompanyName:null,CurrencyCode:null},
  {CustomerName:42,CurrencyCode:978},
  {CustomerName:"",ReceiverCompanyName:"Fallback",CurrencyCode:""},
])await check([...send,"--dry-run"],billing(fields));
// Billing accepts whole numbers regardless of their JSON spelling.
for(const value of ["123.0","1.23e2","-0","999999999.0","-1.0","0.25","1e-7","1e25","1000000000.0"]){
  const valid=Number.isInteger(Number(value))&&Number(value)>=0&&Number(value)<1e9;
  for(const flags of [["--dry-run"],[j]])await check([...send,"--email",...flags],"number:"+value,valid);
}
// A receipt can contain unused data. Require a complete response before
// following up and compare every write and read with the reference.
for(const [task,args] of [["create",create],["number",[...send,"--email",j]],["send",[...send,"--email"]],
  ["delete",del],["update",[c,"update","id","--name","New"]]] as const){
  for(const shape of ["deep","large","overflow","split","truncated"])
    await check([...args],"receipt:"+task+":"+shape,task!=="send"&&shape!=="truncated");
}
for(const shape of ["overflow","split"])await check([...send,"--email",j],"receipt:send:"+shape);
const copy=[...draft,"--from","doc","--dry-run",j];
for(const value of [true,false,1,0,"true",null]){
  await check(copy,billing({IsVatIncluded:value}));
  await check([...copy,"--credit-note"],billing({IsVatIncluded:value}));
}
await check(copy,"no-vat-flag");
await check([...draft,"--from","doc",j],billing({IsVatIncluded:1}));
await check([...copy,"--line","New|1|10|21"],billing({IsVatIncluded:1}));
await check([...copy,"--lines",""],billing({IsVatIncluded:true}));
await check([...copy,"--vat-included"],billing({IsVatIncluded:false}));
for(const InvoiceRows of [[null],[...rows,null],{},false]){
  await check(copy,billing({InvoiceRows}),false);
}
await check([...draft,"--from","doc",j],billing({InvoiceRows:[...rows,null]}),false);
await check(copy,billing({InvoiceRows:[{RowType:"Title"},...rows,{RowType:"Comment"}]}));
await check([...create,"--lines","-","--dry-run",j],"",true,"demo",
  '[{"label":"Parts","quantity":1,"unitPrice":3,"vat":6,"extra":'+"[".repeat(150)+"0"+"]".repeat(150)+"}]");
const recipients=["a@example.test","b@example.test"];
await check([...send,"--email",j],billing({AdditionalEmails:recipients}));
await check([...send,"--email","--cc","",j],billing({AdditionalEmails:recipients}));
await check([...send,"--email","--cc","\ufeffa@example.test; ;\ufeffb@example.test\ufeff",j]);
await check([...send,"--email",j],billing({Language:"de",Type:"CreditNote"},{creditNoteEmail:{contentDE:"Gutschrift"}}));
await check([...create,"--dry-run",j],billing({},{invoiceFooter:{contentNL:"Bedankt"},additionalBankAccounts:[{iban:"example"}]}));
for(const key of ["email","replyToEmail"]){
  await check([...create,j],billing({},{[key]:123}),false);
}
await check([c,"update",customer.Id,"--memo","updated",j],billing({},{},{LanguageCode:"de"}));
await check([c,"create","--name","\ufeffAcme\ufeff","--country","\ufeffbe","--language","fr\ufeff","--vat-liable","\ufeffyes",j]);
await check([c,"update",customer.Id,"--cc","\ufeffa@example.test; \ufeff ;b@example.test","--memo","\u0085keep\u0085",j]);
await check([c,"search","--vat","BE\ufeff123.456.7890",j]);
// Pin both child clocks across local month and year boundaries. An
// undated draft uses the local month for its document number lookup.
const originalTZ=process.env.TZ;
try {
  for(const [zone,now] of [
    ["US/Pacific-New","2026-01-01T06:00:00Z"],
    ["Canada/East-Saskatchewan","2024-03-01T04:30:00Z"],
    ["europe/brussels","2026-03-31T22:30:00Z"]
  ]){
    process.env.TZ=zone;
    process.env.FALCO_TEST_NOW=now;
    await check([i,"create","--customer","Acme",...line,"--dry-run",j]);
    await check([...send,"--email","--dry-run",j],"created:null");
  }
} finally {
  delete process.env.FALCO_TEST_NOW;
  if(originalTZ===undefined)delete process.env.TZ;
  else process.env.TZ=originalTZ;
}
for(const value of [20260101,{},["2026-01-01"],"2026-02-29","not a date"]){
  await check([...send,"--email",j],"created:"+JSON.stringify(value),false);
}
for(const terms of [[30,"1M"],[0,30],["invalid",15],[null,"1Mf"],["30JF",7]]){
  await check([...create,"--dry-run",j],"terms:"+JSON.stringify(terms));
}
await check([...create,"--due-in","3J","--dry-run",j],"terms:[15,30]");
for(const flag of ["--date","--due"]){
  await check([...create,flag,"+10000-01-01","--dry-run",j],"",false);
}
for(const value of [1,"yes","false",{},[],0,"",false,null]){
  await check([...send,"--email",j],"limit:"+JSON.stringify(value),!value);
}
await check([...send,"--peppol","--dry-run"],"recipient-number");
await check([c,"get",customer.Id],"recipient-number");
await check([...send,"--email","--peppol"],"delivery-flags",false);
await check([...send,"--email","--peppol",j],"delivery-flags");
await check([...send,"--email"],"cut:200:/api.billing/billing-documents/doc/details:chunked:after",false);
for(const code of [200,403,503]){
  await check([c,"list"],"cut:"+code+":/api.billing/customers/org/page",false);
  await check([...create,j],"cut:"+code+":/api.billing/billing-documents",false);
  await check([...send,"--email"],"cut:"+code+":/api.billing/billing-documents/send:chunked",false);
}
for(const scenario of ["race-org","race-customer"])await check([...create,j],scenario,false);
await check([...create,"--dry-run",j],"branding");
for(const scenario of ["copy","badcopy"])await check([...draft,"--from","doc","--dry-run",j],scenario,scenario==="copy");
for(const included of [false,true]){
 const flags=included?["--vat-included"]:[];
 const large="12345678901234567890123456789012345678901234567890";
 await check([...draft,"--customer",customer.Id,"--line","Large|"+large+"|"+large+".01234567|21",...flags,"--dry-run",j]);
 await check([...draft,"--customer",customer.Id,"--line","Preview|"+large+".125|0.005|5.55",...flags,"--dry-run"]);
 const input=JSON.stringify([
  {label:"Large",quantity:"-2.125",unitPrice:large,vat:6,discount:"12.345"},
  {label:"Small",quantity:1,unitPrice:0.000001,vat:21},
  {label:"\ufeffCredit\ufeff",quantity:1,unitPrice:"0.015",vat:6}
 ]);
 await check([...draft,"--customer",customer.Id,"--lines","-",...flags,"--dry-run",j],"",true,"demo",input);
}
await check([...draft,"--customer",customer.Id,"--line","\ufeffWork\ufeff|\ufeff2|8|21","--due-in","\ufeff30J","--dry-run",j]);
for(const flags of [[],[j]]){
 for(const cmd of [[c,"list"],[c,"search","--name","Ac","--vat","BE 123.456-7890"],[c,"get","a/b"],[c,"check-vat","be 123"],[c,"create","--name"," Test "],[c,"update","id","--email","b@x"],[i,"get","doc"],del,create,[...create,"--dry-run"],[...send,"--dry-run"],[...send,"--email","--peppol"]])await check([...cmd,...flags]);
}
await check([c,"list","--filter","a",j],"pages");
await check([c,"create","--from-vat","be 0123","--name","B","--language","FR","--country","nl","--vat-liable","no","--cc","a,b; c","--peppol-id","x",j]);
await check([c,"update","id","--peppol-id","","--vat","be 123","--memo"," abc ",j]);
for(const mode of ["http401","http403","http404","http429","http500","bad","empty"])await check([c,"get","abc",j],mode,false);
for(const cmd of [[c,"check-vat","BE 123"],[c,"create","--from-vat","BE 123"]])await check([...cmd,j],"unknown",false);
for(const cmd of [[c,"search"],[c,"update","id"],...["name","language","country","vat-liable"].map(f=>[c,"create","--"+f,f==="name"?" ":"bad"]),...["--date","--due-in","--due"].map(f=>[i,"create",f,"bad"]),[...draft,"--due","2025-01-01"],[...draft,"--due","bad","--due-in","bad"]])await check([...cmd,j],"",false,"absent");
for(const cmd of [[c,"create","--name","X"],[c,"update","id","--name","X"],create,[...create,"--credit-note"],del,send])await check([...cmd,j],"",false,"reader");
for(const cmd of [[c,"create"],[i,"create"],[...draft,...line],[...draft,"--line","oops"],...[ "|1|2|3","x|a|2|3","x|0|4|5","x|1|0|101","x|1|1.123456789|0"].map(s=>[...draft,"--line",s]),[...draft,"--lines","missing"]])await check([...cmd,j],"",false);
for(const input of ["","bad","{}","[0]","[{}]",'[{"label":"A"}]','[{"label":"A","quantity":false}]','[{"label":"A","quantity":2,"unitPrice":3,"vat":6,"discount":105}]'])await check([...draft,"--lines","-",j],"",false,"demo",input);
await check([...create,"--lines","-","--vat-included","--due-in","30JF","--dry-run",j],"",true,"reader",'[{"label":"A","quantity":2,"unitPrice":3,"vat":6,"discount":10}]');
for(const name of ["Ac","Acme","BE 123.456.7890","Unknown",customer.Id])await check([...draft,"--customer",name,...line,"--dry-run",j],"many",!["Ac","BE 123.456.7890","Unknown"].includes(name));
for(const mode of ["","norows","estimate"])await check([...draft,"--from","doc","--credit-note",j],mode,!mode);
for(const mode of ["noid","empty"])await check([c,"create","--name","A","--language","nl",j],mode,false);
await check([...create,j],"noid",false);
for(const mode of ["empty","sent"])await check([...del,j],mode,false);
for(const mode of ["sent","estimate","noemail","unregistered","missing","overflow","exhausted"])await check([...send,"--email","--peppol",j],mode,false);
await check([...send,"--email","--peppol","--to","other@example.test","--cc","a,b","--message","txt",j],"credit");
await check([...send,"--email"],"delivery",false);
await check([...send,"--email",j],"delivery");
await check([...send,"--dry-run","--peppol",j],"",true,"reader");
const file=home+"/lines.json";
writeFileSync(file,JSON.stringify([{label:"Parts",quantity:2,unitPrice:"0.015",vat:21,discount:"0.001",unit:"",details:false}]));
await check([...draft,"--customer",customer.Id,"--lines",file,"--due","2026-03-01","--comment","test","--footer","footer","--po","ref","--dry-run",j]);
await check([...create,"--line","second|2|1.50|6","--credit-note","--dry-run",j]);
await check([...send,"--dry-run","--email"],"noemail",false);
await check([c,"get","missing"],"http401",false);
server.stop();rmSync(home,{recursive:true,force:true});
assert.equal(failures,0);
console.log("Matched "+count+" Falco customer and invoice CLI cases");
