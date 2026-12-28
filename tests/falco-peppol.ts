import {falcoProfiles} from "./falco-profiles";
import {falcoProvider} from "./falco-network";
import {strict as assert} from "node:assert";
import {openSync,closeSync,readSync,existsSync,mkdtempSync,writeFileSync,rmSync,readFileSync,readdirSync,mkdirSync,statSync,chmodSync,linkSync} from "node:fs";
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
const doc={id:"p1",invoiceReference:"INV / 12",supplierName:"Été & Co",supplierVatNumber:"BE123",documentDate:"2026-03-01",amount:"12.30",currency:"EUR",importState:"NotImported",fiduciaryDocumentId:"fid",paymentReference:"ref",documentNumber:"num",paymentStatus:"NotPaid"};
const invoice={id:"r1",peppolInvoiceId:"p1",invoiceReference:"INV / 12",supplierName:"Été & Co",amount:"12.30",invoiceCurrency:"EUR",paymentStatus:"NotPaid"};
const bill={Id:"b1",Type:"Invoice",DocumentNumber:120,CustomerName:"Été & Co",CreationDate:"2026-01-02",FinalAmount:"12.30",CurrencyCode:"EUR"};
let mode="",calls:any[]=[],payment="",imported=false;
// Compare all bytes of a document above the old 128 MiB download cap
// without keeping two hexadecimal copies of the file in the test report.
const largeSize=128*1024*1024+53;
const block=Buffer.alloc(1024*1024,0x41);
for(let i=0;i<block.length;i+=257)block[i]=i%251;
function largeResponse(){
 let sent=0;
 return new Response(new ReadableStream({
   pull(controller){
     const n=Math.min(block.length,largeSize-sent);
     controller.enqueue(block.subarray(0,n));
     sent+=n;
     if(sent===largeSize)controller.close();
   }
 }),{headers:{"Content-Type":"application/octet-stream"}});
}
function snapshot(path:string,size:number){
 if(size<1024*1024)return readFileSync(path,"hex");
 if(mode==="large-embedded"){
   const bytes=readFileSync(path);
   if(path.endsWith(".pdf"))assert(bytes.equals(pdfChunk));
   return Bun.SHA256.hash(bytes,"hex");
 }
 assert.equal(size,largeSize);
 const fd=openSync(path,"r"),buf=Buffer.alloc(block.length);
 try{
   for(let pos=0;pos<size;pos+=buf.length){
     const n=Math.min(size-pos,buf.length);
     assert.equal(readSync(fd,buf,0,n,pos),n);
     assert(buf.subarray(0,n).equals(block.subarray(0,n)));
   }
 }finally{closeSync(fd)}
 return size;
}
let foreignCalls=0;
const foreign=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
 foreignCalls++;
 assert.equal(req.headers.get("authorization"),null);
 return new Response("%PDF-offsite",{headers:{"Content-Type":"application/pdf"}});
}});
const pdfCases=["unbound","letter-prefix","case-tag","partial-xml","trailing-bits","lone-sextet","extra-padding","punctuation","empty-first","blank-first","zero-byte","missing-mime","space-mime","later-pdf","large-embedded"];
const pdfChunk=Buffer.alloc(3*1024*1024+2,0x63);
Buffer.from("%PDF-1.6").copy(pdfChunk);
pdfChunk[pdfChunk.length-1]=0xff;
const server=await falcoProvider(()=>mode,async req=>{
 const u=new URL(req.url),p=u.pathname.replace(/^\/moved\//,"/"),last=u.searchParams.get("last"),method=req.method;
 const body=req.body?await req.json():null;
 calls.push([method,u.pathname+u.search,body,req.headers.get("authorization")==="Bearer "+token,req.headers.get("accept"),req.headers.get("content-type")]);
 const json=Response.json,fail=(status=500)=>new Response("try later",{status});
 const download=p.startsWith("/peppol/document/")||p.startsWith("/api.billing/billing-documents/src/");
 if(mode==="foreign-write"&&method!=="GET")return new Response(null,{status:307,headers:{location:foreign.url.origin+p}});
 if(mode.startsWith("move-")&&p===u.pathname)return new Response(null,{status:Number(mode.slice(5)),headers:{location:"/moved"+p+u.search}});
 if(download){
   if(mode==="split-text")return new Response(Buffer.concat([
     Buffer.from("\ufeff"),Buffer.alloc(32763,65),Buffer.from("📦 end"),Buffer.from([255,226,130])
   ]));
   if(mode==="large"&&!p.endsWith("b2"))return largeResponse();
   if(mode==="cdn")return new Response(null,{status:302,headers:{location:foreign.url.origin+p}});
   if(mode==="loop")return new Response(null,{status:307,headers:{location:p}});
   if(mode==="zero")return new Response(new Uint8Array(0));
   if(mode==="moved-error"){
     if(p===u.pathname)return new Response(null,{status:302,headers:{location:"/moved"+p}});
     return new Response("\ufeffnot available",{status:404});
   }
 }
 if(mode==="auth")return fail(401);
 if(mode==="malformed")return new Response("{no");
 if(mode==="read-error"&&(payment||imported))return fail(403);
 if(mode==="write-error"&&method!=="GET")return fail(429);
 const status=mode==="paid"?"Paid":mode==="stale"?"NotPaid":payment||"NotPaid";
 const row={...doc,paymentStatus:status};
 if(mode==="paid"&&payment)row.paymentStatus=payment;
 if(mode==="imported")row.importState="Imported";
 if(mode==="blocked")row.doNotImport=true;
 if(mode.startsWith("blocked:"))row.doNotImport=JSON.parse(mode.slice(8));
 if(mode==="state-number")row.importState=17;
 if(mode==="payment-number")row.paymentStatus=payment?2:1;
 if(p==="/peppol/documents/org"){
   if(mode==="long-error")return new Response("📦".repeat(150),{status:500});
   if(mode==="broken-page")return new Response("   ");
   if(mode==="pages-bom")return new Response("\ufeff"+JSON.stringify(last?[]:[row]));
   if(mode==="unicode")return json(last?[]:[{...row,invoiceReference:"📦".repeat(18)+"-123"},{...row,id:"p2",invoiceReference:"INV\ufeff012"}]);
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
   if(mode==="null-result")return json(null);
   if(mode==="state-number")return json({...row,importState:18});
   if(mode==="bad-result")return new Response("not JSON");
   if(mode==="no-result")return new Response(null,{status:204});
   return json({...row,importState:mode==="pending"?"Processing":"Imported"});
 }
 if(p==="/api.billing/billing-documents/period/org")return json({BillingDocuments:[bill,{...bill,Id:"b2",Type:"CreditNote"},{...bill,Id:"b3",Type:"Estimate",CustomerName:"Other"}]});
 if(mode==="partial"&&p.endsWith("2"))return fail(404);
 if(mode==="html-parameter")return new Response("<html>Unavailable</html>",{headers:{"Content-Type":'text/HTML; name="facturé.html"'}});
 if(mode==="html")return new Response("<html>",{headers:{"Content-Type":"text/HTML"}});
 if(p.startsWith("/api.billing/billing-documents/src/"))return new Response("%PDF-"+p.slice(-2),{headers:{"Content-Type":"application/pdf"}});
 if(p.startsWith("/peppol/document/")){
   const data=Buffer.from("%PDF-"+p.slice(-2)).toString("base64");
   let xml="<Invoice><EmbeddedDocumentBinaryObject mimeCode='text/plain'>YWJj</EmbeddedDocumentBinaryObject><EmbeddedDocumentBinaryObject mimeCode='application/pdf' filename='original.pdf'>"+data+"</EmbeddedDocumentBinaryObject></Invoice>";
   if(mode==="unbound")xml=xml.replaceAll("EmbeddedDocumentBinaryObject","cbc:EmbeddedDocumentBinaryObject");
   if(mode==="letter-prefix")xml=xml.replaceAll("EmbeddedDocumentBinaryObject","Custom:EmbeddedDocumentBinaryObject");
   if(mode==="case-tag")xml=xml.replaceAll("EmbeddedDocumentBinaryObject","EMBEDDEDDOCUMENTBINARYOBJECT");
   if(mode==="partial-xml")xml=xml.replace("</Invoice>","");
   if(mode==="trailing-bits")xml=xml.replace(data,"JVBERi0xLjZ=");
   if(mode==="lone-sextet")xml=xml.replace(data,"JVBERi0xLjYhA");
   if(mode==="extra-padding")xml=xml.replace(data,"JVBERi0xLjY===");
   if(mode==="punctuation")xml=xml.replace(data,"JVBE!Ri0xLjY=");
   if(mode==="empty-first")xml=xml.replace("YWJj","  ").replace("text/plain","application/pdf");
   if(mode==="blank-first")xml=xml.replace("YWJj","\ufeff\u00a0\r\n").replace("text/plain","application/pdf");
   if(mode==="zero-byte")xml=xml.replace(data,"A");
   if(mode==="missing-mime")xml=xml.replace("mimeCode='application/pdf' ","");
   if(mode==="space-mime")xml=xml.replace("mimeCode='application/pdf'","MimeCode   =  'Application/PDF; version=1.6'");
   if(mode==="later-pdf")xml=xml.replace("</Invoice>","<EmbeddedDocumentBinaryObject mimeCode='application/pdf'>bGF0ZXI=</EmbeddedDocumentBinaryObject></Invoice>");
   if(mode==="large-embedded")xml=xml.replace(data,pdfChunk.toString("base64").match(/.{1,76}/g)!.join("\r\n"));
   if(mode==="namespaced")xml=xml.replace("<Invoice>","<Invoice xmlns:cbc='urn:fixture'>").replaceAll("EmbeddedDocumentBinaryObject","cbc:EmbeddedDocumentBinaryObject");
   if(mode==="wrapped")xml=xml.replace(data,data.slice(0,4)+"\n  "+data.slice(4));
   if(mode==="unpadded")xml=xml.replace(data,data.replace(/=+$/,""));
   if(mode==="url-safe")xml=xml.replace(data,"JVBERi3__w==");
   if(mode==="mixed-case")xml=xml.replace("mimeCode='text/plain'","MIMECODE='text/plain'").replaceAll("filename=","FileName=");
   if(mode==="blank-mime")xml=xml.replace("application/pdf","").replace("original.pdf","");
   if(mode==="encoded")xml=xml.replace("original.pdf","one&amp;two.pdf");
   if(mode==="xml-bom")xml="\ufeff"+xml;
   if(mode==="double-bom")xml="\ufeff\ufeff"+xml;
   if(mode==="invalid-byte")return new Response(Buffer.concat([Buffer.from("<Invoice><Name>"),Buffer.from([255]),Buffer.from("</Name>"+xml.slice(9))]));
   return new Response(mode==="invalid"?"<other/>":xml,{headers:{"Content-Type":"application/xml"}});
 }
 return fail(404);
},()=>!mode.endsWith(":after")||!!payment||imported);
const root=home+"/work",out=root+"/sync";
let failures=0,count=0;
async function run(args:string[],rust:boolean,scenario:string,remote:Record<string,string>={}){
 calls=[];payment="";imported=false;mode=scenario;
 const cmd=providerCli(rust,args,"falco::comparison::fixture","falco");
 const child=Bun.spawn(cmd,{env:https?{...process.env,...remote}:{...process.env,...remote,FALCO_FIXTURE:server.origin,FALCO_CASE:JSON.stringify(args)},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:20000});
 const [status,text,err]=await Promise.all([child.exited,new Response(child.stdout).arrayBuffer().then(bytes=>Buffer.from(bytes).toString()),new Response(child.stderr).text()]);
 const stdout=rust&&!https?text.split("BEGIN OUTPUT\n")[1]:text;
 assert(stdout!==undefined&&!stdout.includes(token)&&!err.includes(token));
 const files={};
 for(const f of readdirSync(root,{recursive:true}).sort()){
   const path=root+"/"+f,stat=statSync(path);
   if(f.endsWith(".manifest.json")){
     const raw=readFileSync(path,"utf8"),m=JSON.parse(raw);
     assert.equal(stat.mode&0o777,0o600);
     assert.equal(new Date(m.updated_at).toISOString(),m.updated_at);
     files[f]=raw.replace(m.updated_at,"<timestamp>");
   }else files[f]=stat.isDirectory()?"dir":{mode:stat.mode&0o777,bytes:snapshot(path,stat.size)};
 }
 return {status,stdout:args.includes("json")&&stdout.trim()?JSON.parse(stdout):stdout,err,calls,files};
}
type Step=[string[],string?,boolean?,string?];
async function sequence(steps:Step[],seed=""){
 async function replay(rust:boolean){
   rmSync(root,{recursive:true,force:true});mkdirSync(root);
   if(seed==="overwrite"){
     for(const name of ["custom.XML","custom.pdf"]){
       writeFileSync(root+"/"+name,"previous content");
       chmodSync(root+"/"+name,0o604);
     }
     linkSync(root+"/custom.XML",root+"/alias");
   }else if(seed){
     mkdirSync(out);
     const entries=seed==="mixed"?{z:null,p1:"old",p8:"reserved"}:seed==="empty-name"?{p1:""}:seed==="reserved"?{z:"2026-03-01_ete-co_INV-12",old:"old",p8:"reserved"}:{p1:"old",b1:"old"};
     if(seed.startsWith("owner-")){
       const name="2026-03-01_ete-co_INV-12";
       writeFileSync(out+"/"+name+".xml","reserved for a filtered document");
       const version=seed==="owner-decimal"?"1.0":"1";
       const extra=seed==="owner-depth"?"[".repeat(540)+"0"+"]".repeat(540):seed==="owner-overflow"?"1e400":"0";
       const prefix=seed==="owner-bom"?"\ufeff":"";
       writeFileSync(out+"/.manifest.json",prefix+'{"version":'+version+',"extra":'+extra+',"entries":{"older":"'+name+'"}}');
     }else writeFileSync(out+"/.manifest.json",seed==="bad"?"{bad":JSON.stringify({version:1,entries}));
     if(seed==="rename")for(const ext of ["pdf","xml"])writeFileSync(out+"/old."+ext,"original");
   }
   const results=[];
   for(const [args,scenario="",,profile="demo"] of steps){
     if(args.includes("--force")&&existsSync(out)){
       for(const name of readdirSync(out))if(/\.(pdf|xml)$/.test(name))chmodSync(out+"/"+name,0o604);
     }
     results.push(await run(["falco",...args,"--profile",profile],rust,scenario));
   }
   return results;
 }
 const expected=await replay(false),actual=await replay(true);
 for(const [idx,[args,scenario,ok=true]] of steps.entries()){
   try{
    assert.deepEqual(actual[idx],expected[idx]);
    assert.equal(expected[idx].status===0,ok,expected[idx].err);
    assert(actual[idx].calls.every(c=>c[3]));
    const writes=actual[idx].calls.filter(c=>!c[1].startsWith("/moved/")&&(c[0]==="PUT"||c[1]==="/peppol/transfer-falco"));
    assert(writes.length<=1);
    if(scenario?.startsWith("blocked:"))assert.equal(writes.length,JSON.parse(scenario.slice(8))?0:1);
    if(scenario==="null-result")assert(actual[idx].calls.at(-1)[1]==="/peppol/transfer-falco");
    if(scenario?.endsWith(":after")){
      assert.equal(writes.length,1);
      assert.match(actual[idx].err,/ECONNRESET/);
      if(args[1]==="mark-paid")assert.match(actual[idx].err,/nothing needs redoing/);
    }
   }catch(e){failures++;console.error(args.join(" "),scenario,seed,(e as Error).message.slice(0,1100))}
   count++;
 }
}
const check=(...args:Step)=>sequence([args]);
const p="peppol",fmt=["--format","json"],list=[p,"list"],get=[p,"get","p1","--output"],sync=[p,"sync","--output",out],extract=[...sync,"--extract-pdf"],billing=["invoices","sync","--output",out],mark=[p,"mark-paid","p1"],imp=[p,"import","p1"];
// An HTML error returned with HTTP 200 must leave any previous invoice intact.
await sequence([[[...get,root+"/custom.XML"],"html-parameter",false]],"overwrite");
assert.equal(failures,0);
assert.equal(readFileSync(root+"/custom.XML","utf8"),"previous content");
await falcoProfiles("documents",[
 [...list,...fmt],[...get,root,"--extract-pdf"],extract,billing,[...imp,"--dry-run",...fmt]
],[[...mark,...fmt],[...imp,...fmt]],async(args,rust,remote)=>{
 rmSync(root,{recursive:true,force:true});
 mkdirSync(root);
 const result=await run(args,rust,"",remote);
 if(result.status===0&&args.includes("--output"))assert(Object.keys(result.files).some(path=>path.endsWith(".pdf")));
 return result;
});
if(https){
 foreign.stop(true);server.stop();rmSync(home,{recursive:true,force:true});
 process.exit(0);
}
for(const kind of pdfCases)await check([...get,root,"--extract-pdf"],kind);
for(const kind of ["unbound","trailing-bits","large-embedded"])await sequence([[sync,kind],[extract,kind]]);
for(const seed of ["owner-decimal","owner-depth","owner-overflow","owner-bom"]){
 await sequence([[sync],[[...sync,"--force"]]],seed);
}
await check([...get,root+"/big.xml"],"large");
await check([...get,"-"],"split-text");
await sequence([[sync],[[...sync,"--force"],"cut:200:/peppol/document/p1:chunked",false],[sync]]);
await sequence([[billing],[[...billing,"--force"],"cut:200:/api.billing/billing-documents/src/b1",false],[billing]]);
await sequence([[billing,"large"],[billing]]);
const mask=process.umask(0o027);
try{
  await check([...get,root,"--extract-pdf"]);
  await sequence([[[...get,root+"/custom.XML","--extract-pdf"]]],"overwrite");
  await check([...get,root+"/.xml","--extract-pdf"]);
  await check([p,"get","invoice #1","--output",root,"--extract-pdf"]);
  await sequence([[extract],[[...extract,"--force"]]]);
  await sequence([[billing],[[...billing,"--force"]]]);
}finally{process.umask(mask)}
for(const value of [1,"yes","false",{},[],0,"",false,null]){
  await check([...imp,...fmt],"blocked:"+JSON.stringify(value),!value);
}
for(const mode of ["null-result","state-number"])await check([...imp,...fmt],mode,false);
await check([...mark,...fmt],"payment-number",false);
await check(mark,"cut:200:/document/invoices:chunked:after",false);
await check(imp,"cut:200:/document/invoices:chunked:after");
for(const code of [200,403]){
  await check(list,"cut:"+code+":/peppol/documents/org",false);
  await check([...get,root],"cut:"+code+":/peppol/document/p1",false);
  await check(billing,"cut:"+code+":/api.billing/billing-documents/src/:chunked",false);
  await check(mark,"cut:"+code+":/document/invoices/status",code===200);
  await check(imp,"cut:"+code+":/peppol/transfer-falco",false);
}
for(const status of [301,302,303,307,308]){
  for(const args of [extract,billing])await check(args,"move-"+status);
}
for(const mode of ["namespaced","wrapped","unpadded","url-safe","mixed-case","blank-mime","encoded","xml-bom","invalid-byte"]){
  await check([...get,root,"--extract-pdf"],mode);
}
await check([...get,"-"],"double-bom");
await check([...get,"-"],"zero");
await check([...get,root],"loop",false);
await check([...list,...fmt],"pages-bom");
await check([...list,...fmt],"broken-page",false);
await check([...list,...fmt],"long-error",false);
for(const args of [mark,imp]){
  for(const status of [307,308])await check(args,"move-"+status);
  const blocked=await run(["falco",...args,"--profile","demo"],true,"foreign-write");
  assert.notEqual(blocked.status,0);
  assert.equal(blocked.calls.filter(c=>c[0]!=="GET").length,1);
}
await check(sync,"unicode");
for(const args of [sync,billing]){
  await sequence([[args,"moved-error",false],[args],[args]]);
}
await check(billing,"cdn");
await check(billing,"html");
await check([...billing,"--include","\ufeffInvoice, CreditNote\ufeff"]);
await check([...billing,"--include","\ufeff , "],"",false,"missing");
assert.equal(foreignCalls,4);
for(const args of [list,sync,billing])await check([...args,"--since","bad"],"",false,"missing");
await check([...billing,"--include"," , "],"",false,"missing");
for(const mode of ["","empty","duplicate","pages","auth","malformed"])await check([...list,...fmt],mode,!["auth","malformed"].includes(mode));
for(const flags of [[],["--since","2026-02-31"],["--sender","be12"],["--sender","none"]])await check([...list,...flags]);
for(const path of ["-",root,root+"/a/b.xml",root+"/custom"])await check([...get,path,...path==="-"?[]:["--extract-pdf"]]);
for(const mode of ["html","auth","invalid"])await check([...get,root,"--extract-pdf"],mode,false);
await sequence([[sync,"pages"],[extract,"pages"],[extract,"pages"],[[...extract,"--force"],"pages"]]);
for(const seed of ["bad","rename","missing","reserved","empty-name","mixed"])await sequence([[extract]],seed);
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
foreign.stop(true);server.stop();rmSync(home,{recursive:true,force:true});
assert.equal(failures,0);
console.log("Matched "+count+" Falco Peppol and billing sync CLI cases");
