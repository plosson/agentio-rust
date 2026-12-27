import {strict as assert} from "node:assert";
import {existsSync,mkdirSync,mkdtempSync,rmSync,statSync,symlinkSync} from "node:fs";
import {resolve} from "node:path";
import {mock} from "bun:test";
import {gmail} from "@googleapis/gmail";
import {compareGoogle,redirect} from "./google";

// The reference and Rust test executable run as root only inside this
// offline browser container. No real Google profile or browser data is used.
assert(existsSync("/.dockerenv") && process.env.RUST_TEST_BIN);
const dir=mkdtempSync("/tmp/gmail-pdf-");
process.chdir(dir);
Object.assign(process.env,{HOME:dir,AGENTIO_HOME:dir+"/config",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"});
mkdirSync("other/sub",{recursive:true});
symlinkSync("other/sub","link");
const spawn=Bun.spawnSync;
Bun.spawnSync=((args:string[],...rest:any[])=>{
  if(Array.isArray(args)&&args[0]==="/usr/bin/chromium")
    return spawn([args[0],"--no-sandbox","--user-data-dir="+dir+"/profile",...args.slice(1)]);
  return spawn(args,...rest);
}) as typeof spawn;
const calls:unknown[]=[];
let payload:unknown;
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const u=new URL(req.url);
  calls.push([req.method,u.pathname,u.search,req.headers.get("authorization")]);
  return Response.json({id:"demo",threadId:"thread",payload});
}});
try{
  const api=gmail({version:"v1"}).users;
  redirect(server.url.origin,[api.messages]);
  mock.module("@googleapis/gmail",()=>({gmail:()=>({users:api})}));
  const {registerGmailCommands}=await import("../../src/plugins/google/gmail/commands");
  const part=(mimeType:string,text:string)=>({mimeType,body:{data:Buffer.from(text).toString("base64url")}});
  const headers=Object.entries({Subject:"Orders & Billing",From:"Ada <ada@example.org>",To:"a@b.test,c@d.test",Date:"1 Jun 2026"})
    .map(([name,value])=>({name,value}));
  const plain=part("text/plain","Plain receipt");
  const cases=[
    ["message.pdf",{headers,...plain},"Plain receipt"],
    ["Résumé.pdf",{headers,parts:[plain,part("text/html","<strong>HTML receipt</strong>")]},"HTML receipt"],
    ["./link/../Invoice 42.pdf",{headers,...part("text/html","<HTML><BODY>Saved invoice</BODY></HTML>")},"Saved invoice"],
    ["report.pdf",{headers,...part("text/html","\ufeff<!doctype html><html><body>Monthly report</body></html>")},"Monthly report"],
  ] as const;
  for(const [file,message,body] of cases){
    payload=message;
    const path=resolve(file);
    const read=()=>{
      const result=spawn(["pdftotext","-layout",path,"-"]);
      assert.equal(result.exitCode,0,result.stderr.toString());
      const text=result.stdout.toString();
      assert(text.includes(body)&&text.includes("Orders & Billing"),text);
      return text;
    };
    const args=["gmail","export","demo",...(file==="message.pdf"?[]:["--output",file])];
    await compareGoogle(registerGmailCommands,args,server.url.origin+"/gmail/v1/users/me",calls,{renderedOutput:{path,read}});
    assert.equal(statSync(path).mode&0o777,0o600);
    assert(!existsSync("other/Invoice 42.pdf"));
  }
  console.log(cases.length,"Gmail PDF destinations, text layouts, API requests and command outputs matched Bun in Chromium");
}finally{
  Bun.spawnSync=spawn;
  server.stop(true);
  process.chdir("/tmp");
  rmSync(dir,{recursive:true,force:true});
}
