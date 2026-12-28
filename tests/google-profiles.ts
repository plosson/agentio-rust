import assert from "node:assert/strict";
import {existsSync,mkdtempSync,writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";
import catalog from "../catalog.json";

const https=process.argv.includes("--https");
assert(existsSync("/.dockerenv")&&(https||process.env.RUST_TEST_BIN));
export const googleListener=https?{
  hostname:"127.0.0.1",port:443,
  tls:{key:Bun.file(process.env.HOME+"/server.key"),cert:Bun.file(process.env.HOME+"/server.pem")}
}:{hostname:"127.0.0.1",port:0};
type Suite={
  home:string,services:string[],reads:string[][],writes:string[][],missing:string[][],
  previews?:string[][],limitedWrites?:string[][],partial?:string[][],failedLookup?:string[][],
  calls:any[],origin:string,input?:(step:string[])=>Buffer|undefined,
  snapshot?:(step:string[],out:string,profile:string)=>unknown,
  before?:(step:string[])=>void,verify?:(step:string[],requests:any[],input?:Buffer)=>void
};
export async function compareGoogleProfiles(suite:Suite){
  const {home,services,reads,writes,missing,calls,origin}=suite;
  const names=catalog.docs.commands.filter(c=>c.group==="service"&&services.includes(c.command.split(" ")[1])).map(c=>c.command).sort((a,b)=>b.length-a.length);
  assert.deepEqual([...reads,...writes].map(args=>names.find(n=>("agentio "+args.join(" ")+" ").startsWith(n+" "))).sort(),names.sort());
  const phrase="temporary Google fixture";
  const profiles=Object.fromEntries(services.map(service=>[service,[{name:"reader",readOnly:true},{name:"writer",readOnly:false}]]));
  if(suite.limitedWrites)profiles.gdrive.push({name:"limited",readOnly:false});
  const credentials=Object.fromEntries(services.map(service=>[service,Object.fromEntries(profiles[service].map(({name})=>[name,{
    ...(service==="gchat"?{type:"oauth",scope:"https://www.googleapis.com/auth/drive.readonly https://www.googleapis.com/auth/chat.messages"}:{}),
    ...(service==="gdrive"?{accessLevel:name==="limited"?"readonly":"full"}:{}),
    email:name+"@example.org",...(["gtasks","gcal","gmail"].includes(service)?
      {access_token:"fixture-"+service+"-"+name,expiry_date:Date.now()+3600000}:
      {accessToken:"fixture-"+service+"-"+name,expiryDate:Date.now()+3600000})
  }]))]));
  const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
  async function exercise(daemon:string[]|null){
    const dir=mkdtempSync(home+"/vault-"),vault=dir+"/vault.enc";
    writeFileSync(vault,seed,{mode:0o600});
    writeFileSync(dir+"/vault.path",vault);
    const owner={...process.env,HOME:dir,AGENTIO_HOME:dir,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
      AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"test-secret",
      ...(https?{}:{GOOGLE_FIXTURE:origin}),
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
      async function check(step:string[],profile:string,expect:"ok"|"denied"|"missing"|"partial"|"failedLookup",key=token){
        const args=[...step,"--profile",profile];
        const input=suite.input?.(step);
        async function invoke(native:boolean){
          suite.before?.(step);
          const direct=native?["./target/release/agentio"]:["bun","../src/index.ts"];
          const cmd=https?[...direct,...args]:
            native?[process.env.RUST_TEST_BIN!,"--exact","google::comparison::renewal_cli","--ignored","--nocapture"]:
            ["bun","--preload","./tests/google-dashboard-preload.ts","../src/index.ts",...args];
          const child=Bun.spawn(cmd,{env:{...env,AGENTIO_TOKEN:key,...(https?{}:{GOOGLE_ARGS:JSON.stringify(args)})},stdin:input??"ignore",stdout:"pipe",stderr:"pipe",timeout:15000});
          const [code,stdout,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
          const out=native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
          assert(!/fixture-g[a-z]+-|test-secret/.test(stdout+err)&&!(key&&(stdout+err).includes(key)));
          assert.equal(code===0,expect==="ok",cmd[0]+" "+args.join(" ")+" "+out+err);
          const requests=calls.splice(0);
          if(expect==="denied"){
            assert.match(err,/read-only/);
            assert.deepEqual(requests,[]);
          }else{
            assert(requests.length>0,args.join(" ")+" made no provider request");
            for(const r of requests)assert.equal(r.auth,"Bearer fixture-"+step[0]+"-"+profile);
            if(expect==="failedLookup"){
              assert(requests.every(r=>r.method==="GET"),args.join(" ")+" wrote after failed lookup");
              suite.verify?.(step,requests,input);
            }
            if(expect==="missing")assert.match(err,/not found/i);
            if(writes.includes(step)){
              if(step.slice(0,3).join(" ")==="gmail filters create"){
                // Resolve both labels, create the filter, then look up names for display.
                assert.deepEqual(requests.map(r=>r.method),["GET","GET","POST","GET"]);
                assert.equal(requests[2].path,"/gmail/v1/users/me/settings/filters");
                assert.equal(requests[3].path,"/gmail/v1/users/me/labels");
              }else assert.notEqual(requests.at(-1).method,"GET",args.join(" "));
            }
            if(expect==="partial"){
              assert.equal(code,5);
              const rows=out.trim().split("\n").map(line=>JSON.parse(line));
              assert.equal(rows.at(-1).summary.error,1);
              assert.equal(rows.at(-1).summary.ok,2);
            }
            if(expect==="ok"||expect==="partial")suite.verify?.(step,requests,input);
          }
          const snapshot=expect==="ok"?suite.snapshot?.(step,out,profile):undefined;
          if(step[0]==="gmail"&&["archive","label"].includes(step[1])){
            return {code,out,err:err.replace(/ok in [0-9]+ms/g,"ok in <time>"),requests,snapshot};
          }
          // Gmail reads label names and filter definitions concurrently.
          if(step[0]==="gmail"&&step[1]==="filters"&&["list","get"].includes(step[2]))requests.sort((a,b)=>a.path.localeCompare(b.path));
          if(step[0]==="gchat"&&step[1]==="directory"){
            return {code,out:out.replace(/Fetched at: .+Z/,"Fetched at: <time>"),err,requests,snapshot};
          }
          if(step[0]==="gchat"&&step[1]==="attachments"){
            // Downloads can complete in either order. The manifest retains message order.
            requests.sort((a,b)=>a.path.localeCompare(b.path));
            return {code,out,err:err.split("\n").sort(),requests,snapshot};
          }
          return {code,out,err,requests,snapshot};
        }
        const reference=await invoke(false);
        assert.deepEqual(await invoke(true),reference,args.join(" "));
      }
      const readable=[...reads,...(suite.previews??[])];
      for(const step of readable)await check(step,"reader","ok");
      for(const step of suite.limitedWrites??[])await check(step,"limited","denied");
      for(const step of writes){
        await check(step,"reader","denied");
        await check(step,"writer","ok");
      }
      if(restricted){
        for(const step of readable)await check(step,"writer","ok",restricted);
        for(const step of writes)await check(step,"writer","denied",restricted);
      }
      for(const step of suite.failedLookup??[])await check(step,"writer","failedLookup");
      for(const step of suite.partial??[])await check(step,"writer","partial");
      for(const step of missing)await check(step,"reader","missing");
      assert(!existsSync(dir+"/client/vault.path"));
    }
    return daemon?withDashboard(daemon,run,owner):run();
  }
  for(const daemon of [null,["bun","../src/index.ts"],["./target/release/agentio"]])await exercise(daemon);
}
