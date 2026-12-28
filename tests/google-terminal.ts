import {strict as assert} from "node:assert";
import {readFileSync,writeFileSync} from "node:fs";
import {decryptVault} from "../../src/vault/crypto";

import {https} from "./provider-https";

export function googleCli(native:boolean,args:string[]){
  if(!native)return ["bun","--preload",https?"./tests/google-registration.ts":"./tests/google-oauth-preload.ts","../src/index.ts",...args];
  return https?["./target/release/agentio",...args]:
    [process.env.RUST_TEST_BIN!,"--exact","google::comparison::renewal_cli","--ignored","--nocapture"];
}

// Use the published redirect, including the state supplied by each CLI.
// Only the provider endpoints are simulated. The callback listener, profile
// selection and encrypted vault are the ones used by the command.
export async function terminalGoogle(id:string,env:Record<string,string>,vault:string,seed:string,
  code:string,begin:(renew:boolean)=>string[]){
  const name="replacement@example.org";
  const drive=id==="gdrive",chat=id==="gchat";
  async function flow(native:boolean,full:boolean){
    writeFileSync(vault,seed);
    const results=[];
    let priorScope="";
    for(const renew of [false,true]){
      const args=renew?["profile","reauth",id,name,"--no-browser"]:[id,"profile","add"];
      const cmd=googleCli(native,args).join(" ");
      const requests=begin(renew);
      const child=Bun.spawn(["script","-qec",cmd,"/dev/null"],{
        env:{...env,TERM:"xterm",GOOGLE_ARGS:JSON.stringify(args),GOOGLE_CHAT_SETUP:chat&&!renew?"1":"0"},
        stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:14000});
      let text="",selected=false,scope="",html="";
      try{
        for await(const part of child.stdout.pipeThrough(new TextDecoderStream())){
          text+=part;
          if(!renew&&!selected&&(drive||chat)&&text.includes(drive?"Access":"Profile type")){
            selected=true;
            await Bun.sleep(75);
            child.stdin.write(full?"\x1b[B\r":"\r");
            await child.stdin.flush();
          }
          if(!scope&&text.includes("Redirect URL (or code):")){
            const url=new URL(text.match(/https:\/\/accounts\.google\.com\/[^\s\x1b]+/)![0]);
            const params=url.searchParams;
            scope=params.get("scope")!;
            assert(scope.includes("https://www.googleapis.com/auth/userinfo.email"));
            if(drive)assert(scope.split(" ").includes("https://www.googleapis.com/auth/drive"+(full?"":".readonly")));
            if(renew)assert.equal(scope,priorScope,id);
            priorScope=scope;
            const redirect=new URL(params.get("redirect_uri")!);
            assert.match(redirect.href,/^http:\/\/localhost:30(0[0-9]|10)\/callback$/);
            if(params.has("state"))redirect.searchParams.set("state",params.get("state")!);
            redirect.searchParams.set("code",code);
            const response=await fetch(redirect,{signal:AbortSignal.timeout(3500)});
            assert.equal(response.status,200);
            html=await response.text();
            assert.match(html,/Authorization Successful/);
          }
        }
        assert(!["test-secret","new-refresh","new-access","renewed-access","renewed-refresh"].some(s=>text.includes(s)));
        assert.equal(await child.exited,0,id+" "+(renew?"renew":"add")+" "+text.slice(-260));
        assert.equal(selected,!renew&&(drive||chat));
        assert(html);
        assert.deepEqual(requests,["/token","/oauth2/v2/userinfo",...(chat&&!renew?["/v1/spaces"]:[])]);
        const data=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),env.AGENTIO_PASSPHRASE));
        const grant=data.credentials[id][name];
        assert.equal(grant.email,renew?"renewed@example.org":name);
        assert.equal(grant.refresh_token??grant.refreshToken,renew?"renewed-refresh":"new-refresh");
        if(drive)assert.equal(grant.accessLevel,full?"full":"readonly");
        if(chat)assert.equal(grant.type,"oauth");
        results.push({scope,html,profiles:data.config.profiles[id],grants:data.credentials[id]});
      }finally{
        child.kill();
        await child.exited;
      }
    }
    return results;
  }
  for(const full of drive?[false,true]:[false]){
    const expected=await flow(false,full);
    assert.deepEqual(await flow(true,full),expected,id+" terminal sign-in and renewal");
  }
  return drive?4:2;
}
