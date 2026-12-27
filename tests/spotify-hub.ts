import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const phrase="temporary Spotify hub test";
const profiles=[{name:"reader",readOnly:true,description:"Read only"},{name:"writer",description:"Playback"}];
const grants=Object.fromEntries(profiles.map(p=>[p.name,{
  authorizedAt:"2020-01-01T00:00:00.000Z",expiryDate:1,scopes:["previous"],readOnly:!!p.readOnly,
  clientId:"app-"+p.name,accessToken:"old-access",refreshToken:"old-refresh",userId:"previous",extra:"keep"
}]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{spotify:profiles}},credentials:{spotify:grants}}),phrase);
const rust=process.env.RUST_TEST_BIN!;
const bun=["bun","--preload","./tests/spotify-auth-preload.ts","../src/index.ts"];

async function exercise(nativeHub:boolean,nativeClient:boolean){
  const home=mkdtempSync("/tmp/spotify-hub-"),file=home+"/vault.enc";
  writeFileSync(home+"/vault.path",file);
  writeFileSync(file,seed,{mode:0o600});
  let name="",reject=false,challenge="";
  // Exercise both the identity lookup and the first player command after
  // refresh with the same header encoding as the CLI's imported profiles.
  const access=(stage:string)=>stage+"-access"+(name==="writer"?"-éÿ":"");
  const calls:string[]=[];
  const provider=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
    const u=new URL(req.url);
    calls.push(req.method+" "+u.pathname+u.search);
    if(u.pathname==="/token"){
      const fields=new URLSearchParams(await req.text());
      assert.equal(fields.get("client_id"),"app-"+name);
      if(fields.get("grant_type")==="authorization_code"){
        assert.equal(fields.get("code"),"test-code");
        challenge=createHash("sha256").update(fields.get("code_verifier")!).digest("base64url");
        if(reject)return Response.json({error:"invalid_grant"},{status:400});
        // Short lifetime forces the daemon to refresh on the next command.
        return Response.json({access_token:access("initial"),refresh_token:name==="reader"?123:"first-refresh",
          expires_in:60,scope:"user-read-private user-read-playback-state"});
      }
      assert.equal(fields.get("grant_type"),"refresh_token");
      assert.equal(fields.get("refresh_token"),name==="reader"?"123":"first-refresh");
      return Response.json({access_token:access("fresh"),expires_in:3600,
        ...(name==="reader"?{}:{refresh_token:"second-refresh"})});
    }
    assert.equal(req.headers.get("authorization"),"Bearer "+access(u.pathname==="/me"?"initial":"fresh"));
    if(u.pathname==="/me")return Response.json({id:"next-"+name,display_name:"New account"});
    if(u.pathname==="/me/player/devices")return Response.json({devices:[{id:"studio",name:"Studio",type:"Computer",is_active:true}]});
    assert.equal(u.pathname,"/me/player/pause");
    return new Response(null,{status:204});
  }});
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:phrase,
    SPOTIFY_AUTH_FIXTURE:provider.url.origin,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  async function snapshot(){
    const data=JSON.parse(await decryptVault(readFileSync(file,"utf8"),phrase));
    assert.deepEqual(data.config.profiles.spotify,profiles);
    return data.credentials.spotify[name];
  }
  try{
    const daemon=nativeHub?[rust,"--exact","status::comparison::probe_cli","--ignored","--nocapture"]:bun;
    return await withDashboard(daemon,async(base)=>{
      const url=new URL(base).origin;
      const key=Bun.spawnSync([nativeHub?"./target/release/agentio":"bun",...(nativeHub?[]:["../src/index.ts"]),
        "key","create","fixture","--url",url,"--can-manage-profiles","--profiles","spotify/reader,spotify/writer",
        "--requests-per-minute","unlimited"],{env,stdin:"ignore",timeout:12000});
      assert.equal(key.exitCode,0,key.stderr.toString());
      const token=key.stdout.toString().trim();
      const client={...env,AGENTIO_TOKEN:token,AGENTIO_HOME:home+"/client",HOME:home+"/client",
        AGENTIO_PASSPHRASE:"",SPOTIFY_HUB_FIXTURE:url};
      const results=[];
      async function invoke(args:string[],ok:boolean){
        calls.length=0;
        challenge="";
        const cmd=nativeClient?[rust,"--exact","spotify::auth::tests::cli","--ignored","--nocapture"]:[...bun,...args];
        const child=Bun.spawn(cmd,{env:{...client,SPOTIFY_ARGS:JSON.stringify(args)},stdout:"pipe",stderr:"pipe",
          stdin:args[0]==="profile"?Buffer.from("test-code\n"):"ignore",timeout:12000});
        const [code,stdout,stderr]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
        assert(![token,"old-refresh","first-refresh","second-refresh","initial-access","fresh-access","test-code"].some(v=>(stdout+stderr).includes(v)));
        assert.equal(code===0,ok,args.join(" ")+" "+stderr);
        const link=stderr.match(/https:\/\/accounts\.spotify\.com\/authorize\?\S+/)?.[0];
        const params=link?new URL(link).searchParams:undefined;
        if(args[0]==="profile"){
          assert(params);
          assert.equal(params.get("code_challenge"),challenge);
          assert.equal(params.get("scope")!.includes("user-modify-playback-state"),name==="writer");
        }
        const err=(link?stderr.replace(link,"AUTH-URL"):stderr).replaceAll(url,"HUB");
        results.push({name,code,err,out:nativeClient?stdout.split("BEGIN OUTPUT\n")[1]:stdout,scope:params?.get("scope"),calls:[...calls]});
      }
      for(const profile of profiles){
        name=profile.name;
        const renew=["profile","reauth","spotify",name,"--no-browser"];
        reject=true;
        await invoke(renew,false);
        assert.deepEqual(calls,["POST /token"]);
        assert.deepEqual(await snapshot(),grants[name]);
        reject=false;
        const start=Date.now();
        await invoke(renew,true);
        assert.deepEqual(calls,["POST /token","GET /me"]);
        const renewed=await snapshot();
        assert(Date.parse(renewed.authorizedAt)>=start);
        assert.equal(renewed.userId,"next-"+name);
        assert.equal(renewed.accessToken,access("initial"));
        assert.equal(renewed.refreshToken,profile.readOnly?123:"first-refresh");
        assert.equal(renewed.extra,"keep");
        assert.equal(renewed.readOnly,!!profile.readOnly);
        await invoke(["spotify","player","devices","--profile",name,"--json"],true);
        assert.deepEqual(calls,["POST /token","GET /me/player/devices"]);
        const rotated=await snapshot();
        assert.equal(rotated.authorizedAt,renewed.authorizedAt);
        assert.deepEqual(rotated.scopes,renewed.scopes);
        assert.equal(rotated.refreshToken,profile.readOnly?123:"second-refresh");
        assert.equal(rotated.accessToken,access("fresh"));
        await invoke(["spotify","player","pause","--profile",name],!profile.readOnly);
        assert.deepEqual(calls.map(s=>s.split("?")[0]),profile.readOnly?[]:["GET /me/player/devices","PUT /me/player/pause"]);
        const response=await fetch(url+"/v1/profiles/spotify/"+name+"/credentials?refresh=false",
          {method:"POST",headers:{authorization:"Bearer "+token}});
        assert.equal(response.status,200);
        const row=await response.json();
        const {refreshToken,...visible}=rotated;
        assert.deepEqual(row.credentials,visible);
        assert.equal(row.readOnly,!!profile.readOnly);
      }
      assert(!existsSync(client.AGENTIO_HOME+"/vault.path"));
      return results;
    },env);
  }finally{provider.stop(true);rmSync(home,{recursive:true,force:true})}
}
const expected=await exercise(false,false);
for(const [hub,client] of [[false,true],[true,false],[true,true]])assert.deepEqual(await exercise(hub,client),expected);
console.log("32 Spotify renewal, hub refresh and playback operations matched across both clients and hubs");
