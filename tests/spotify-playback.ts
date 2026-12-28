import {https,listener} from "./provider-https";
import {spotifyCli,spotifyPath} from "./spotify-provider";
import {strict as assert} from "node:assert";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault,decryptVault} from "../../src/vault/crypto";

const home=mkdtempSync("/tmp/spotify-playback-"),phrase="temporary playback passphrase";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
  AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const devices=[
  {id:"desk + 1",name:"Café",type:"Computer",is_active:true},
  {id:"phone",name:"Café",type:"Smartphone"},
  {id:"other",name:"Office",type:"Speaker"}
];
const song="spotify:track:one",episode="spotify:episode:two";
let mode="",attempt=0;
const calls:{method:string,path:string,auth:string|null,body:string,type:string|null,accept:string|null}[]=[];
const server=Bun.serve({...listener,async fetch(req){
  const u=new URL(req.url);
  u.pathname=spotifyPath(req);
  const body=await req.text();
  calls.push({method:req.method,path:u.pathname+u.search,auth:req.headers.get("authorization"),body,
    type:req.headers.get("content-type"),accept:req.headers.get("accept")});
  if(mode==="redirect"&&u.pathname==="/me/player/play"){
    return Response.redirect(u.origin+(https?"/v1/moved":"/moved"),307);
  }
  if(mode.startsWith("denied:")&&u.pathname==="/me")return Response.json({id:"owner"});
  if(mode.startsWith("denied:"))return new Response(mode.slice(7),{status:403});
  if(mode.startsWith("error:"))return new Response(mode.slice(6),{status:400});
  if(mode.startsWith("bad-name:")){
    const name={normalize:JSON.parse(mode.slice(9))};
    return Response.json({devices:[{...devices[0],name}]});
  }
  if(mode==="imported"){
    const bearer=req.headers.get("authorization");
    if(bearer!=="Bearer 123456"&&bearer!=="Bearer legacy-token"&&bearer!=="Bearer fixture-éÿ"){
      return Response.json({error:{message:"Invalid access token"}},{status:401});
    }
    if(u.pathname==="/me")return Response.json({id:"owner",display_name:"Demo"});
  }
  if(u.pathname==="/token"&&mode==="expired")return Response.json({error:"invalid_grant"},{status:400});
  if(u.pathname==="/token")return Response.json({access_token:"fixture-new",refresh_token:"fixture-rotated",expires_in:3600});
  if(u.pathname==="/me/player/devices"){
    if(mode.startsWith("active:")){
      const first=JSON.stringify(devices[0]).replace('"is_active":true','"is_active":'+mode.slice(7));
      const fallback=JSON.stringify({...devices[1],is_active:true});
      return new Response('{"devices":['+first+','+fallback+']}',{headers:{"Content-Type":"application/json"}});
    }
    return Response.json({devices:mode==="lost"&&attempt>0?devices.slice(2):devices});
  }
  if(u.pathname==="/playlists/mix")return Response.json({id:"mix",name:"Road trip",uri:"spotify:playlist:mix"});
  if(u.pathname==="/playlists/mix/items"&&mode.startsWith("export:")){
    const track={name:"First",uri:song,artists:[{name:"Artist"}],duration_ms:3500};
    const field=mode.slice(7);
    return Response.json({items:[{track},{track:{...track,[field]:{toString:null}}},{track:{...track,name:"Last"}}]});
  }
  if(u.pathname==="/playlists/mix/items")return Response.json({snapshot_id:"changed"});
  attempt++;
  if(mode==="lost"&&attempt===2)return Response.json({error:{reason:"NO_ACTIVE_DEVICE"}},{status:404});
  if(mode==="premium")return Response.json({error:{reason:"PREMIUM_REQUIRED"}},{status:403});
  if(mode==="retry"&&attempt===1)return new Response("slow down",{status:429,headers:{"retry-after":"0.001"}});
  return new Response(null,{status:204});
}});
try{
  assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
  const vault=readFileSync(home+"/vault.path","utf8").trim();
  const common={authorizedAt:new Date().toISOString(),clientId:"test",expiryDate:Date.now()+3600000,scopes:[]};
  const credentials={demo:{...common,accessToken:"fixture-demo",readOnly:false},
    viewer:{...common,accessToken:"fixture-viewer",readOnly:true},
    stale:{...common,accessToken:"fixture-old",refreshToken:"fixture-refresh",expiryDate:1,readOnly:false}};
  const imported=[
    ["accent","fixture-éÿ",true],["wide","fixture-東京",false],
    ["numeric",123456,true],["single",["legacy-token"],true],
    ["missing",undefined,false],["null",null,false],["empty","",false],["disabled",false,false],
  ] as const;
  for(const [name,accessToken] of imported)Object.assign(credentials,{[name]:{...common,accessToken}});
  const profiles=Object.keys(credentials).map(name=>({name,readOnly:name==="viewer"}));
  const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{spotify:profiles}},credentials:{spotify:credentials}}),phrase);
  let count=0;
  async function check(command:string[],writes:number,scenario="",input=""){
    mode=scenario;
    const args=["spotify",...(["account","playlist"].includes(command[0])?[]:["player"]),...command];
    async function run(native:boolean){
      writeFileSync(vault,seed);
      calls.length=attempt=0;
      const cmd=spotifyCli(native,args);
      const child=Bun.spawn(cmd,{env:{...env,SPOTIFY_ARGS:JSON.stringify(args),SPOTIFY_AUTH_FIXTURE:server.url.origin},
        stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
      const [status,stdout,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
      const out=native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
      assert(!child.signalCode&&typeof out==="string");
      assert(!(out+err).includes("fixture-"));
      const saved=readFileSync(vault,"utf8");
      if(command.includes("stale")&&scenario!=="expired"){
        const data=JSON.parse(await decryptVault(saved,phrase)).credentials.spotify;
        assert.deepEqual(data.demo,credentials.demo);
        assert.deepEqual(data.viewer,credentials.viewer);
        assert.equal(data.stale.refreshToken,"fixture-rotated");
        assert.equal(data.stale.accessToken,"fixture-new");
        assert.equal(calls[0].path,"/token");
      }else assert.equal(saved,seed);
      return {out,err,status,calls:calls.slice()};
    }
    const expected=await run(false);
    assert.deepEqual(await run(true),expected,args.join(" ")+" "+scenario);
    if(mode==="imported"){
      const [,value,accepted]=imported.find(([name])=>command.includes(name))!;
      assert.equal(expected.status===0,accepted);
      if(command.includes("wide")){
        assert.deepEqual(expected.calls,[]);
        assert.equal(JSON.parse(expected.out).code,"NETWORK_ERROR");
        count++;
        return;
      }
      const target=command[0]==="account"?"/me":"/me/player/devices";
      assert.deepEqual(expected.calls.map(c=>c.path),[target]);
      assert.equal(expected.calls[0].auth,("Bearer "+String(value)).trim());
      if(!accepted)assert.equal(JSON.parse(expected.out).code,"AUTH_FAILED");
      count++;
      return;
    }
    const playback=expected.calls.filter(c=>c.path!=="/token");
    const sent=playback.filter(c=>c.method!=="GET");
    assert.equal(sent.length,writes);
    if(mode.startsWith("error:")||mode.startsWith("bad-name:")){
      assert.notEqual(expected.status,0);
      assert.deepEqual(playback.map(c=>c.path),["/me/player/devices"]);
      if(mode.startsWith("error:")&&command.includes("--json")){
        const event=JSON.parse(expected.out);
        assert.equal(event.code,"API_ERROR");
        assert(!("suggestion" in event));
      }
      count++;
      return;
    }
    if(mode.startsWith("denied:")){
      assert.notEqual(expected.status,0);
      const paths=command[1]==="list"?["/me","/me/playlists?limit=50&offset=0"]:
        ["/playlists/mix",command[1]==="get"?"/playlists/mix":"/playlists/mix/items?limit=100&offset=0"];
      assert.deepEqual(playback.map(c=>c.path),paths);
      if(command.includes("--json"))assert.equal(JSON.parse(expected.out).code,"PERMISSION_DENIED");
      count++;
      return;
    }
    if(mode.startsWith("export:")){
      assert.deepEqual(playback.map(c=>c.path),["/playlists/mix","/playlists/mix/items?limit=100&offset=0"]);
      const succeeds=command.includes("json")||(command.includes("m3u")&&mode==="export:uri");
      assert.equal(expected.status===0,succeeds);
      assert(expected.out.includes("First"));
      assert.equal(expected.out.includes("Last"),succeeds);
      if(!succeeds)assert.match(expected.err,/No default value/);
      count++;
      return;
    }
    if(command[0]==="playlist"){
      assert.equal(expected.status,0);
      assert.equal(playback[0].path,"/playlists/mix");
      assert.equal(playback.length,1+writes);
      if(!command.includes("--yes"))assert.match(expected.err,/Road trip.*\(y\/n\): /);
      if(writes){
        if(command[1]==="replace"){
          assert.equal(sent[0].method,"PUT");
          assert.deepEqual(JSON.parse(sent[0].body).uris,command.includes("-")?[song,episode]:[song]);
        }else assert.equal(sent[0].method,"DELETE");
      }
      count++;
      return;
    }
    if(command.includes("viewer")||command[0]==="volume"||(!writes&&command[0]==="queue")){
      assert.deepEqual(playback,[]);
    }
    if(mode==="expired")assert.deepEqual(expected.calls.map(c=>c.path),["/token"]);
    if(command[0]==="queue"&&writes){
      const params=sent.map(c=>new URL(c.path,server.url).searchParams);
      assert.deepEqual(params.map(p=>p.get("uri")),writes===1?[song]:[song,mode==="retry"?song:episode]);
      for(const p of params)assert.equal(p.get("device_id"),command.includes("Office")?"other":"desk + 1");
    }
    if(command[0]==="play"&&writes)assert.deepEqual(JSON.parse(sent[0].body),{uris:[song],position_ms:63000});
    if(mode==="redirect"){
      assert.equal(sent[1].path,"/moved");
      assert.deepEqual({...sent[0],path:"/moved"},sent[1]);
    }
    if(command[0]==="transfer"&&writes)assert.deepEqual(JSON.parse(sent[0].body),{device_ids:["phone"],play:true});
    const token=command.includes("stale")?"new":command.includes("viewer")?"viewer":command.includes("accent")?"éÿ":"demo";
    for(const request of playback)assert.equal(request.auth,"Bearer fixture-"+token);
    if(mode==="lost"){
      assert.match(expected.err,/Available devices:[\s\S]*Office/);
      assert(!expected.err.includes("Café"));
      assert.deepEqual(playback.map(c=>c.method),["GET","POST","POST","GET"]);
    }
    if(mode==="retry")assert.deepEqual(playback.at(-1),playback.at(-2));
    assert.equal(expected.status===0,writes>0&&!["lost","premium"].includes(mode),args.join(" ")+expected.err);
    count++;
  }
  const mix = "spotify:playlist:mix";
  for(const format of ["csv","m3u","json"]){
    for(const field of ["duration_ms","uri"]){
      await check(["playlist","export",mix,"--format",format,"--profile","demo"],0,"export:"+field);
    }
  }
  for(const normalize of [42,null,false,[],{},"test"]){
    await check(["pause","--device","cafe","--profile","demo"],0,"bad-name:"+JSON.stringify(normalize));
  }
  for(const flags of [[],["--json"]]){
    for(const message of ["first\nSuggestion: second","a\udfff",["a\udfff","b"],"a\ufffd"]){
      await check(["devices","--profile","demo",...flags],0,"error:"+JSON.stringify({error:{message}}));
    }
    await check(["playlist","list","--profile","demo",...flags],0,"denied:");
  }
  // The provider can supply a reason code without a human-readable message.
  for(const reason of [{reason:"ACCESS_DENIED",status:403},{message:["private",42]},
      {message:[]},{message:"Private playlist"},{message:403},{message:"Private\udfff"},null]){
    for(const flags of [[],["--json"]]){
      await check(["playlist","list","--profile","demo",...flags],0,"denied:"+JSON.stringify({error:reason}));
    }
  }
  // The metadata lookup can fall back to the URI. Report only the final error.
  for(const op of ["get","items"]){
    await check(["playlist",op,mix,"--profile","demo","--json"],0,'denied:{"error":{"reason":"ACCESS_DENIED"}}');
  }
  for(const action of [["replace",mix,song],["delete",mix]]){
    for(const [input,writes] of [["",0],["no\nyes\n",0],["yes",0],["y\n",1],[" YES \r\n",1]] as const){
      await check(["playlist",...action,"--profile","demo"],writes,"",input);
    }
  }
  for(const yes of [false,true]){
    await check(["playlist","replace",mix,"-","--profile","demo",...(yes?["--yes"]:[])],Number(yes),"",song+"\r\n"+episode+"\n");
  }
  for(const [name] of imported){
    for(const op of ["account","devices"])await check([op,"--profile",name,"--json"],0,"imported");
  }
  for(const name of ["demo","viewer","stale","accent"]){
    const profile=["--profile",name],allowed=name==="viewer"?0:1;
    await check(["queue",...profile,"add",song,episode],allowed*2);
    await check(["queue","add","-","--device","Office",...profile],allowed*2,"",song+"\r\n"+episode+"\n");
    await check(["play",song,"--position","1:03",...profile],allowed);
    await check(["transfer","phone","--play",...profile],allowed);
    await check(["volume","101",...profile],0);
    await check(["pause","--device","cafe",...profile],0);
  }
  const queue=["queue","add","--profile","demo"];
  await check(["play",song,"--position","1:03","--profile","accent"],2,"redirect");
  await check(["queue","add","--profile","accent",song],2,"retry");
  await check(["queue","add","--profile","accent",song,episode],2,"lost");
  await check(["playlist","replace",mix,song,"--yes","--profile","accent"],1);
  await check(["playlist","delete",mix,"--yes","--profile","accent"],1);
  for(const flag of ["1e400","-1e400","[".repeat(540)+"0"+"]".repeat(540)]){
    await check([...queue,song,episode],2,"active:"+flag);
  }
  await check([...queue,song,episode,song],2,"lost");
  await check([...queue,song],1,"premium");
  await check([...queue,song],2,"retry");
  await check([...queue,song,"spotify:album:bad"],0);
  await check(["queue","add",song],0);
  await check(["queue","add",song,"--profile","stale"],0,"expired");
  for(const [command,arg] of [["seek","bad"],["shuffle","invalid"],["repeat","album"]]){
    await check([command,arg,"--profile","demo"],0);
  }
  await check(["play",song,"--position","bad","--profile","demo"],0);
  console.log(count+" Spotify playback, playlist confirmation, profile routing and device failure comparisons passed");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
