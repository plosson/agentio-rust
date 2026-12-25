import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,rmSync,readFileSync,readdirSync,mkdirSync,statSync} from "node:fs";
assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
const home=mkdtempSync("/tmp/falco-"),token="xoxp-synthetic-falco";
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PASSPHRASE:"synthetic falco fixture password",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
const init=Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:{...process.env}});
assert.equal(init.exitCode,0,init.stderr.toString());
const {updateVault}=await import("../../src/vault/vault");
await updateVault(v=>{
  v.config.profiles.falco=[{name:"demo"},{name:"reader",readOnly:true}];
  const creds={accessToken:token,organizationId:"org"};
  v.credentials.falco={demo:creds,reader:creds};
});
const doc={id:"p1",invoiceReference:"INV / 12",supplierName:"Été & Co",supplierVatNumber:"BE123",documentDate:"2026-03-01",amount:"12.30",currency:"EUR",importState:"NotImported",fiduciaryDocumentId:"fid",paymentReference:"ref",documentNumber:"num",paymentStatus:"NotPaid"};
const invoice={id:"r1",peppolInvoiceId:"p1",invoiceReference:"INV / 12",supplierName:"Été & Co",amount:"12.30",invoiceCurrency:"EUR",paymentStatus:"NotPaid"};
const bill={Id:"b1",Type:"Invoice",DocumentNumber:120,CustomerName:"Été & Co",CreationDate:"2026-01-02",FinalAmount:"12.30",CurrencyCode:"EUR"};
let mode="",calls:any[]=[],payment="",imported=false;
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const u=new URL(req.url),p=u.pathname,last=u.searchParams.get("last"),method=req.method;
 const body=req.body?await req.json():null;
 calls.push([method,p+u.search,body,req.headers.get("authorization")==="Bearer "+token,req.headers.get("accept"),req.headers.get("content-type")]);
 const json=Response.json,fail=(status=500)=>new Response("try later",{status});
 if(mode==="auth")return fail(401);
 if(mode==="malformed")return new Response("{no");
 if(mode==="read-error"&&(payment||imported))return fail(403);
 if(mode==="write-error"&&method!=="GET")return fail(429);
 const status=mode==="paid"?"Paid":mode==="stale"?"NotPaid":payment||"NotPaid";
 const row={...doc,paymentStatus:status};
 if(mode==="paid"&&payment)row.paymentStatus=payment;
 if(mode==="imported")row.importState="Imported";
 if(mode==="blocked")row.doNotImport=true;
 if(p==="/peppol/documents/org"){
   if(mode==="empty")return json([]);
   if(mode==="pages")return json(last?[{...row,id:"p2"},{...row,id:"p3",supplierName:null,documentDate:null,invoiceReference:null}]:[row,{...row,id:"p2"}]);
   if(last)return json([]);
   if(mode==="duplicate")return json([row,row]);
   if(mode==="many"||mode==="partial")return json([row,{...row,id:"p2"}]);
   return json([row]);
 }
 if(p==="/document/invoices"){
   if(last||mode==="hidden"||mode==="empty"||mode==="inbox")return json([]);
   const item={...invoice,paymentStatus:row.paymentStatus};
   return json(mode==="many"?[item,{...item,id:"r2"}]:[item]);
 }
 if(method==="PUT"){payment=body.Status??body.PaymentStatus;return new Response(null,{status:204})}
 if(p==="/peppol/transfer-falco"){
   imported=true;
   if(mode==="already")return new Response("already_imported",{status:400});
   if(mode==="bad-result")return new Response("not JSON");
   if(mode==="no-result")return new Response(null,{status:204});
   return json({...row,importState:mode==="pending"?"Processing":"Imported"});
 }
 if(p==="/api.billing/billing-documents/period/org")return json({BillingDocuments:[bill,{...bill,Id:"b2",Type:"CreditNote"},{...bill,Id:"b3",Type:"Estimate",CustomerName:"Other"}]});
 if(mode==="partial"&&p.endsWith("2"))return fail(404);
 if(mode==="html")return new Response("<html>",{headers:{"Content-Type":"text/HTML"}});
 if(p.startsWith("/api.billing/billing-documents/src/"))return new Response("%PDF-"+p.slice(-2),{headers:{"Content-Type":"application/pdf"}});
 if(p.startsWith("/peppol/document/")){
   const data=Buffer.from("%PDF-"+p.slice(-2)).toString("base64");
   const xml="<Invoice><EmbeddedDocumentBinaryObject mimeCode='text/plain'>YWJj</EmbeddedDocumentBinaryObject><EmbeddedDocumentBinaryObject mimeCode='application/pdf' filename='original.pdf'>"+data+"</EmbeddedDocumentBinaryObject></Invoice>";
   return new Response(mode==="invalid"?"<other/>":xml,{headers:{"Content-Type":"application/xml"}});
 }
 return fail(404);
}});
process.env.FALCO_FIXTURE=server.url.origin;
const root=home+"/work",out=root+"/sync";
let failures=0,count=0;
async function run(args:string[],rust:boolean,scenario:string){
 calls=[];payment="";imported=false;mode=scenario;
 const cmd=rust?[process.env.RUST_TEST_BIN!,"--exact","falco::comparison::fixture","--ignored","--nocapture"]:
 ["bun","--preload","./tests/falco-preload.ts","../src/index.ts",...args];
 const child=Bun.spawn(cmd,{env:{...process.env,FALCO_CASE:JSON.stringify(args)},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:20000});
 const [status,text,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 const stdout=rust?text.split("BEGIN OUTPUT\n")[1]:text;
 assert(stdout!==undefined&&!stdout.includes(token)&&!err.includes(token));
 const files={};
 for(const f of readdirSync(root,{recursive:true}).sort()){
   const path=root+"/"+f,stat=statSync(path);
   if(f.endsWith(".manifest.json")){
     const m=JSON.parse(readFileSync(path,"utf8"));
     assert.equal(stat.mode&0o777,0o600);
     assert.equal(new Date(m.updated_at).toISOString(),m.updated_at);
     delete m.updated_at;
     files[f]=m;
   }else files[f]=stat.isDirectory()?"dir":readFileSync(path,"hex");
 }
 return {status,stdout:args.includes("json")&&stdout.trim()?JSON.parse(stdout):stdout,err,calls,files};
}
type Step=[string[],string?,boolean?,string?];
async function sequence(steps:Step[],seed=""){
 async function replay(rust:boolean){
   rmSync(root,{recursive:true,force:true});mkdirSync(root);
   if(seed){
     mkdirSync(out);
     writeFileSync(out+"/.manifest.json",seed==="bad"?"{bad":JSON.stringify({version:1,entries:{p1:"old",b1:"old"}}));
     if(seed==="rename")for(const ext of ["pdf","xml"])writeFileSync(out+"/old."+ext,"original");
   }
   const results=[];
   for(const [args,scenario="",,profile="demo"] of steps)results.push(await run(["falco",...args,"--profile",profile],rust,scenario));
   return results;
 }
 const expected=await replay(false),actual=await replay(true);
 for(const [idx,[args,scenario,ok=true]] of steps.entries()){
   try{
    assert.deepEqual(actual[idx],expected[idx]);
    assert.equal(expected[idx].status===0,ok,expected[idx].err);
    assert(actual[idx].calls.every(c=>c[3]));
    assert(actual[idx].calls.filter(c=>c[0]==="PUT"||c[1]==="/peppol/transfer-falco").length<=1);
   }catch(e){failures++;console.error(args.join(" "),scenario,seed,(e as Error).message.slice(0,1100))}
   count++;
 }
}
const check=(...args:Step)=>sequence([args]);
const p="peppol",fmt=["--format","json"],list=[p,"list"],get=[p,"get","p1","--output"],sync=[p,"sync","--output",out],extract=[...sync,"--extract-pdf"],billing=["invoices","sync","--output",out],mark=[p,"mark-paid","p1"],imp=[p,"import","p1"];
for(const args of [list,sync,billing])await check([...args,"--since","bad"],"",false,"missing");
await check([...billing,"--include"," , "],"",false,"missing");
for(const mode of ["","empty","duplicate","pages","auth","malformed"])await check([...list,...fmt],mode,!["auth","malformed"].includes(mode));
for(const flags of [[],["--since","2026-02-31"],["--sender","be12"],["--sender","none"]])await check([...list,...flags]);
for(const path of ["-",root,root+"/a/b.xml",root+"/custom"])await check([...get,path,...path==="-"?[]:["--extract-pdf"]]);
for(const mode of ["html","auth","invalid"])await check([...get,root,"--extract-pdf"],mode,false);
await sequence([[sync,"pages"],[extract,"pages"],[extract,"pages"],[[...extract,"--force"],"pages"]]);
for(const seed of ["bad","rename","missing"])await sequence([[extract]],seed);
await sequence([[extract,"partial",false],[extract,"many"]]);
for(const mode of ["empty","invalid","html","auth"])await check(extract,mode,mode==="empty");
await check([...sync,"--sender","none"]);
await sequence([[billing],[billing],[[...billing,"--force"]]]);
await sequence([[billing,"partial",false],[billing]]);
for(const flags of [["--include","Estimate,Proforma"],["--customer","other"],["--since","2027-01-01"],["--include","CreditNote","--customer","été"]])await check([...billing,...flags]);
for(const args of [mark,imp])await check(args,"",false,"reader");
await check([...imp,"--dry-run",...fmt],"",true,"reader");
for(const mode of ["","imported","already","blocked","many","empty","pending","hidden","read-error","write-error","bad-result","no-result"])await check([p,"import",mode==="many"?"ref":"p1",...fmt],mode,["","hidden","read-error"].includes(mode));
for(const mode of ["","paid","many","empty","stale","inbox","write-error","read-error"])await check([...mark,...fmt],mode,["","paid","inbox"].includes(mode));
for(const ref of ["fid","ref","num","INV / 12","r1"])await check([p,"mark-paid",ref]);
await check([p,"mark-paid","fid"],"write-error",false);
await check([p,"mark-paid","fid"],"many",false);
await check([...mark,"--unpaid"],"paid");
await check([...mark,"--status","NotPaid",...fmt],"paid");
await check([...mark,"--status","bad","--unpaid"],"",false,"missing");
server.stop(true);rmSync(home,{recursive:true,force:true});
assert.equal(failures,0);
console.log("Matched "+count+" Falco Peppol and billing sync CLI cases");
