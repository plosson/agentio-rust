import assert from "node:assert/strict";
import {https,listener} from "./provider-https";

assert(https);
const runtime=process.env.TEST_RUNTIME_REGISTRATIONS==="1";
const cli="/dist/agentio-linux-"+process.arch;
const env:Record<string,string|undefined>={...process.env,AGENTIO_PASSPHRASE:"temporary desktop OAuth vault"};
const services=["gmail","gcal","gtasks","gchat","gdrive","gdocs","gsheets","gslides","gscript","github","jira","confluence"];
const provider=(id:string):keyof typeof endpoints=>id==="github"?"GITHUB":["jira","confluence"].includes(id)?"ATLASSIAN":"GOOGLE";
const endpoints={
  GOOGLE:"oauth2.googleapis.com/token",
  GITHUB:"github.com/login/oauth/access_token",
  ATLASSIAN:"auth.atlassian.com/oauth/token",
};
const email="reader@example.org";
let current="",registration="",redirect="",round=0,reject=false;
const grants:string[]=[],probes:string[]=[];
const server=Bun.serve({...listener,async fetch(req){
  const u=new URL(req.url);
  const route=u.host+u.pathname;
  if(req.method==="POST"){
    const app=provider(current);
    assert.equal(route,endpoints[app]);
    const body=app==="GOOGLE"?Object.fromEntries(new URLSearchParams(await req.text())):await req.json();
    assert.equal(body.client_id,registration+"-id");
    assert.equal(body.client_secret,registration+"-secret");
    assert.equal(body.code,"grant+"+current);
    assert.equal(body.redirect_uri,redirect);
    grants.push(current);
    if(reject)return Response.json({error:"invalid_grant"},{status:400});
    return Response.json({access_token:"access-"+round+"-"+current,refresh_token:"refresh-"+current,expires_in:3600});
  }
  assert.equal(req.method,"GET");
  const auth=req.headers.get("authorization");
  const id=services.find(s=>auth==="Bearer access-"+round+"-"+s);
  assert(id,"Expected a grant from the current round");
  if(current)assert.equal(id,current);
  else probes.push(id);
  if(route==="api.github.com/user"){
    assert.equal(id,"github");
    return Response.json({login:"reader",id:12});
  }
  if(route==="api.atlassian.com/oauth/token/accessible-resources")
    return Response.json([{id:"team",url:"https://team.example.org",name:"Team"}]);
  if(route==="api.atlassian.com/ex/jira/team/rest/api/3/myself")return Response.json({displayName:"Reader"});
  if(route==="api.atlassian.com/ex/confluence/team/wiki/api/v2/spaces")return Response.json({results:[]});
  if(route==="www.googleapis.com/oauth2/v2/userinfo")return Response.json({email});
  assert.equal(route,({
    gmail:"gmail.googleapis.com/gmail/v1/users/me/profile",
    gtasks:"tasks.googleapis.com/tasks/v1/users/@me/lists",
    gchat:"chat.googleapis.com/v1/spaces",
    gcal:"www.googleapis.com/calendar/v3/users/me/calendarList/primary",
  } as Record<string,string>)[id]??"www.googleapis.com/drive/v3/files");
  return Response.json({emailAddress:email,id:email,files:[],spaces:[],items:[]});
}});

async function run(args:string[]){
  const child=Bun.spawn([cli,...args],{env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:15000});
  const stdout=new Response(child.stdout).text();
  const decoder=new TextDecoder();
  let log="";
  try{
    for await(const part of child.stderr){
      log+=decoder.decode(part,{stream:true});
      if(!current||redirect||!log.includes("Redirect URL (or code)"))continue;
      const auth=new URL(log.match(/https:\/\/[^\s]+\?[^\s]*client_id=[^\s]+/)![0]);
      assert.equal(auth.searchParams.get("client_id"),registration+"-id");
      redirect=auth.searchParams.get("redirect_uri")!;
      const callback=new URL(redirect);
      assert.equal(callback.hostname,"localhost");
      assert.equal(callback.pathname,"/callback");
      const state=auth.searchParams.get("state");
      assert(state);
      callback.searchParams.set("state",state);
      callback.searchParams.set("code","grant+"+current);
      const response=await fetch(callback,{signal:AbortSignal.timeout(3500)});
      assert.equal(response.status,200);
      assert.match(await response.text(),/Authorization Successful/);
    }
    const out=await stdout;
    assert.doesNotMatch(log+out,/-secret|access-[12]-|refresh-/);
    const status=await child.exited;
    if(reject&&current)assert(status!==0&&status<128,log);
    else assert.equal(status,0,log);
    return out;
  }finally{
    if(child.exitCode===null)child.kill();
    await child.exited;
  }
}
try{
  await run(["vault","init","--no-migrate"]);
  // Reject the last renewal and check that all twelve previously saved
  // grants still work in a separate process, including their profile names.
  for(const phase of [runtime?"runtime registrations":"bundled registrations","runtime overrides","rejected renewals"]){
    reject=phase==="rejected renewals";
    if(!reject)round++;
    for(current of services){
      const app=provider(current);
      registration=(round===1?"fixture-":"override-")+app;
      if(runtime||round===2){
        env["AGENTIO_"+app+"_CLIENT_ID"]=registration+"-id";
        env["AGENTIO_"+app+"_CLIENT_SECRET"]=registration+"-secret";
      }
      redirect="";
      const args=round===1?["add",current,"--profile","demo"]:["reauth",current,"demo"];
      const vault=env.AGENTIO_HOME+"/vault.enc";
      const before=reject?await Bun.file(vault).bytes():null;
      await run(["profile",...args,"--no-browser"]);
      if(before)assert(Buffer.from(before).equals(await Bun.file(vault).bytes()),"Rejected renewal changed the vault for "+current);
      assert(redirect,current);
    }
    assert.deepEqual(grants.splice(0),services);
    current="";
    const rows=JSON.parse(await run(["status","--json"])).services;
    for(const id of services){
      assert.equal(rows[id].length,1,id);
      assert.equal(rows[id][0].profile,"demo");
      assert.equal(rows[id][0].status,"ok",JSON.stringify(rows[id]));
    }
    assert.deepEqual(probes.splice(0).sort(),[...services].sort());
    console.log("Packaged CLI verified 12 callbacks, grant exchanges and saved profiles with "+phase);
  }
}finally{server.stop(true)}
