import {listener} from "./provider-https";
import {spotifyCli,spotifyPath} from "./spotify-provider";
import {strict as assert} from "node:assert";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/spotify-dashboard-"),vault=home+"/vault.enc",phrase="disposable dashboard fixture";
const now=Date.now(),day=86400000;
const names=["fresh","soon","inSevenMinutes","missing","stale","retry","twice","denied",
  "rejected","warning","expired","expiredStale","badDate","badName","badId","unusedId","badStamp","badStampStale","noRefresh","unavailable","noLifetime"];
const grants=Object.fromEntries(names.map(name=>[name,{
  clientId:name,readOnly:true,extra:"preserved",scopes:["previous"],userId:"previous",
  authorizedAt:name.startsWith("badStamp")?{toString:null}:name==="badDate"?"invalid":new Date(now-day*(name==="warning"?175:name.startsWith("expired")?190:1)).toISOString(),
  accessToken:"private-"+name+"-0",refreshToken:name==="noRefresh"?undefined:"rotate-"+name+"-0",
  expiryDate:name==="missing"?undefined:name==="soon"?now+120000:name==="inSevenMinutes"?now+420000:
    ["stale","twice","denied","expiredStale","badStampStale","noLifetime"].includes(name)?1:now+3600000
}]));
const profiles=names.map(name=>({name,readOnly:true,description:"Account "+name}));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{spotify:profiles}},credentials:{spotify:grants}}),phrase);
writeFileSync(home+"/vault.path",vault);
const calls:string[]=[];
let failure=0;
const provider=Bun.serve({...listener,async fetch(req){
  if(spotifyPath(req)==="/token"){
    assert.equal(req.method,"POST");
    const fields=new URLSearchParams(await req.text());
    assert.equal(fields.get("grant_type"),"refresh_token");
    const name=fields.get("client_id")!,token=fields.get("refresh_token")!;
    assert(names.includes(name)&&token.startsWith("rotate-"+name+"-"));
    calls.push(token);
    if(failure)return Response.json({error:"temporarily_unavailable",error_description:"Retry later"},{status:failure});
    if(["denied","rejected"].includes(name))return Response.json({error:"invalid_grant"},{status:400});
    const next=name+"-"+(Number(token.split("-")[2])+1);
    return Response.json({access_token:"private-"+next,expires_in:name==="noLifetime"?undefined:3600,
      ...(name==="missing"?{}:{refresh_token:"rotate-"+next,scope:"user-read-private user-top-read"})});
  }
  assert.equal(spotifyPath(req),"/me");
  assert.equal(req.method,"GET");
  const header=req.headers.get("authorization")!;
  assert(header.startsWith("Bearer private-"));
  const [name,version]=header.slice("Bearer private-".length).split("-");
  calls.push("me-"+name+"-"+version);
  if(name==="unavailable")return Response.json({error:{message:"Unavailable\nSuggestion: try again"}},{status:503});
  if(name==="rejected"||name==="noRefresh"||(name==="retry"&&version==="0")||(name==="twice"&&version==="1"))
    return Response.json({error:{message:"Grant refused"}},{status:401});
  if(name==="badName")return Response.json({id:name,display_name:{toString:null}});
  if(name==="badId"||name==="unusedId")return Response.json({id:["owner",{toString:false}],display_name:name==="unusedId"?"Listener":""});
  return Response.json({id:name,display_name:"Listener "+name});
}});
async function exercise(native:boolean){
  writeFileSync(vault,seed,{mode:0o600});
  calls.length=0;
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
    NODE_ENV:"test",SPOTIFY_AUTH_FIXTURE:provider.url.origin,AGENTIO_NO_AUTO_UPDATE:"1"};
  const cmd=spotifyCli(native);
  return withDashboard(cmd,async(base,cookie)=>{
    async function report(route:string){
      const response=await fetch(base+route,{headers:{cookie},signal:AbortSignal.timeout(20000)});
      const text=await response.text();
      assert.equal(response.status,200,route+" "+text);
      assert(!/private-|rotate-/.test(text));
      return JSON.parse(text);
    }
    async function snapshot(){
      const data=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
      assert.deepEqual(data.config.profiles.spotify,profiles);
      const saved=data.credentials.spotify;
      for(const name of names){
        assert.deepEqual(saved[name].authorizedAt,grants[name].authorizedAt);
        if(name==="noLifetime")assert.equal(saved[name].expiryDate,null);
        else if(saved[name].accessToken!==grants[name].accessToken){
          assert(saved[name].expiryDate>=now+3600000&&saved[name].expiryDate<=Date.now()+3600000);
          saved[name].expiryDate="renewed";
        }
      }
      return saved;
    }
    const skipped=await report("status?test=false");
    assert.equal(calls.length,0);
    assert.equal(readFileSync(vault,"utf8"),seed);
    const checked=await report("status"),first=await snapshot(),requests=calls.splice(0);
    assert.equal(checked.services.spotify.length,names.length);
    assert(!requests.some(call=>call.includes("badStamp")));
    for(const name of ["badName","badId"]){
      assert.equal(checked.services.spotify.find(row=>row.profile===name).error,"No default value");
    }
    assert.equal(checked.services.spotify.find(row=>row.profile==="unusedId").info,"Listener");
    assert.match(checked.services.spotify.find(row=>row.profile==="warning").info,/sign-in expires/);
    for(const name of ["fresh","inSevenMinutes","warning","denied","rejected","expired","expiredStale","noRefresh"]){
      assert.deepEqual(first[name],JSON.parse(JSON.stringify(grants[name])),name);
    }
    for(const name of ["soon","stale","retry","twice","missing","noLifetime"]){
      assert.equal(first[name].accessToken,"private-"+name+(name==="twice"?"-2":"-1"));
      assert.equal(first[name].refreshToken,"rotate-"+name+(name==="twice"?"-2":name==="missing"?"-0":"-1"));
    }
    assert.deepEqual(requests.filter(call=>call.includes("twice")),
      ["rotate-twice-0","me-twice-1","rotate-twice-1","me-twice-2"]);
    const individual=[];
    for(const name of names)individual.push(await report("profiles/spotify/"+name+"/status"));
    const second=await snapshot(),retries=calls.splice(0);
    const repeated=await report("status");
    const last=await snapshot(),repeatCalls=calls.splice(0),errors=[];
    const before=readFileSync(vault,"utf8");
    for(failure of [400,401,403,429,500]){
      const res=await fetch(base+"profiles/spotify/denied/status",{headers:{cookie},signal:AbortSignal.timeout(10000)});
      const body=await res.json();
      assert.equal(res.status,200);
      assert.equal(body.status,"invalid");
      assert.equal(body.error,"refresh token rejected, re-authenticate");
      assert.deepEqual(calls.splice(0),["rotate-denied-0"]);
      errors.push(body);
      assert.equal(readFileSync(vault,"utf8"),before);
    }
    failure=0;
    return {skipped,checked,first,requests,individual,second,retries,repeated,last,repeatCalls,errors};
  },env);
}
try{
  const expected=await exercise(false),actual=await exercise(true);
  for(const key of Object.keys(expected))assert.deepEqual(actual[key],expected[key],key);
  console.log(names.length+" Spotify profiles matched dashboard reports, refresh requests and stored grants across four checks and five token endpoint errors");
}finally{provider.stop(true);rmSync(home,{recursive:true,force:true})}
