import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv") && process.env.RUST_TEST_BIN);
const home=mkdtempSync("/tmp/google-commands-"),phrase="temporary command fixture";
const calls:string[]=[];
let scenario="";
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  if(u.pathname==="/token"){
    const form=new URLSearchParams(await req.text());
    calls.push("refresh "+form.get("refresh_token"));
    return Response.json({access_token:"fixture-new",expires_in:3600});
  }
  const access=req.headers.get("authorization");
  calls.push([req.method,u.pathname,access,await req.text()].join(" "));
  if(access==="Bearer fixture-old" || scenario==="twice"){
    const status=scenario==="forbidden"?403:scenario==="bad"?400:401;
    return Response.json({error:{code:status,message:"Denied"}},{status});
  }
  return Response.json({id:"created",title:"Example",items:[],files:[]});
}});
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"test-secret",GOOGLE_FIXTURE:server.url.origin,
  NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
try{
  assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
  const vault=readFileSync(home+"/vault.path","utf8").trim();
  let count=0;
  for(const args of [["gtasks","lists"],["gtasks","lists","create","Example"],["gdrive","list"]]){
    const id=args[0],snake=id==="gtasks";
    for(scenario of ["legacy","forbidden","missing","fresh","bad","twice"]){
      const credentials={[id]:{demo:{email:"owner@example.org",accessLevel:"full",
        [snake?"access_token":"accessToken"]:scenario==="missing"?undefined:"fixture-old",
        [snake?"refresh_token":"refreshToken"]:"fixture-refresh",
        [snake?"expiry_date":"expiryDate"]:scenario==="fresh"?Date.now()+3600000:undefined}}};
      const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{[id]:[{name:"demo",readOnly:false}]}},credentials}),phrase);
      async function run(native:boolean){
        calls.length=0;
        writeFileSync(vault,seed);
        const cmd=native?[process.env.RUST_TEST_BIN!,"--exact","google::comparison::renewal_cli","--ignored","--nocapture"]:
          ["bun","--preload","./tests/google-dashboard-preload.ts","../src/index.ts",...args];
        const child=Bun.spawn(cmd,{env:{...env,GOOGLE_ARGS:JSON.stringify(args)},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:30000});
        const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
        assert(!/fixture-(old|new|refresh)/.test(out+err));
        const saved=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
        assert.deepEqual(saved.credentials,JSON.parse(JSON.stringify(credentials)));
        return {code,out:native?out.split("BEGIN OUTPUT\n")[1]:out,err,calls:[...calls]};
      }
      const expected=await run(false);
      assert.equal(expected.calls.length,scenario==="missing"?2:["fresh","bad"].includes(scenario)?1:3,JSON.stringify({args,scenario,expected}));
      assert.equal(expected.code===0,["legacy","forbidden","missing"].includes(scenario),JSON.stringify(expected));
      assert.deepEqual(await run(true),expected,args.join(" ")+" "+scenario);
      count++;
    }
  }
  console.log(count+" Google command renewal, retry and vault comparisons passed");
}finally{
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
