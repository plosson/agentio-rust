import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/event-pipes-"),config=home+"/config";
const env={...process.env,HOME:home,AGENTIO_HOME:config,NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",
  AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:"event pipe fixture passphrase"};
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const calls:string[]=[];
let phone=false,rotating=false;
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const {pathname,origin}=new URL(req.url);
  calls.push(req.method+" "+pathname);
  const challenge={userCode:"BCDF-2345",deviceCode:"private-device-code"};
  if(pathname==="/v1/device")return Response.json({...challenge,interval:0.25,expiresIn:5});
  if(pathname==="/v1/device/token")return Response.json({status:"denied"});
  if(pathname==="/api/auth/device")return Response.json({...challenge,verificationUrl:origin+"/verify",intervalSeconds:1,expiresInSeconds:5});
  if(pathname==="/api/auth/device/token")return Response.json({state:"denied"},{status:403});
  if(pathname.endsWith("/pair")){
    if(req.method!=="GET")return Response.json({ok:true});
    if(rotating&&calls.length===3)return Response.json({state:"waiting",qr:"private-next"});
    const challenge=phone?{code:"ABCD1234"}:{qr:"private-challenge"};
    return Response.json(calls.length===2?{state:"waiting",...challenge}:{state:"expired"});
  }
  return new Response(null,{status:404});
}});
const origin=server.url.origin,record=config+"/daemon.json";
async function closed(cli:string[],args:string[]){
  calls.length=0;
  phone=args.includes("--phone");
  rotating=args.includes("rotate");
  rmSync(record,{force:true});
  if(args[0]==="whatsapp")writeFileSync(record,JSON.stringify({url:origin,pid:process.pid,token:"fixture-daemon"}));
  // Close before the first event or after the first QR. Bound hung producers.
  const reader=rotating?"head -n1":"head -c0";
  const child=Bun.spawn(["bash","-o","pipefail","-c",'(sleep .05; exec timeout -k 1 7 "$@") | '+reader,"events",...cli,...args,"--json"],
    {env,stdin:"ignore",stdout:"pipe",stderr:"pipe"});
  const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  if(rotating)assert.deepEqual(JSON.parse(out),{v:1,event:"qr",qr:"private-challenge"});
  else assert.equal(out,"");
  assert(!err.includes("private-")&&!err.includes("fixture-daemon")&&!err.includes("panicked")&&!err.includes("ABCD-1234"));
  return {status,broken:err.includes("EPIPE"),calls:calls.slice(),record:existsSync(record)};
}
try{
  assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env}).exitCode,0);
  const vault=config+"/vault.enc",before=readFileSync(vault);
  for(const args of [["login",origin,"--no-browser"],["kite","profile","add","--url",origin,"--no-browser"],
      ["whatsapp","profile","add","--profile","demo"],
      ["whatsapp","profile","add","--profile","rotate"],
      ["whatsapp","profile","add","--profile","demo","--phone","+33612345678"],["daemon","start","--host","127.0.0.1","--port","0"]]){
    const expected=await closed(reference,args),actual=await closed(rust,args);
    assert.equal(expected.status,1);
    assert(expected.broken);
    assert.equal(expected.calls.length,{login:1,kite:1,whatsapp:rotating?3:2,daemon:0}[args[0]]);
    // Bun can leave its address file after EPIPE. Rust cleans up its
    // own daemon record and leaves the WhatsApp fixture's record alone.
    assert.deepEqual(actual,{...expected,record:args[0]==="whatsapp"},args.join(" "));
    assert(before.equals(readFileSync(vault)));
    assert(!existsSync(config+"/token"));
  }
  console.log("Closed JSON pipes stopped device login, Kite, WhatsApp QR and phone pairing, and daemon startup");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
