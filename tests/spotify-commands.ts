import {interruptedProvider,refusedOrigin} from "./interrupted-provider";
import {brotliCompressSync,deflateSync,gzipSync} from "node:zlib";
import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {existsSync,writeFileSync,mkdtempSync,readFileSync,rmSync} from "node:fs";
import {Command} from "commander";
import {logThroughStdout} from "../../src/utils/output";
assert(existsSync("/.dockerenv"));

let mode="", stdin="", readOnly=false, diagnostics="";
const credentials=()=>({accessToken:"fixture-bearer",userId:"owner",readOnly,authorizedAt:"2026-01-01T00:00:00.000Z",scopes:[]});
mock.module("../../src/utils/client-factory",()=>({createClientGetter:({createClient})=>async()=>({client:createClient(credentials()),profile:"demo"})}));
mock.module("../../src/utils/stdin",()=>({readStdin:async()=>stdin.trim()||null,confirm:async(question:string)=>{
  diagnostics+=question+" (y/n): "+(stdin?"":"\n");
  return ["y","yes"].includes(stdin.trim().toLowerCase());
}}));
mock.module("../../src/utils/profile-commands",()=>({createProfileCommands:cmd=>cmd.command("profile")}));
mock.module("../../src/plugins/profile-host",()=>({addProfileWithSetup:()=>{throw Error("unexpected profile setup")}}));
mock.module("../../src/utils/command-tree",()=>({addExamples:cmd=>cmd,getExamples:()=>undefined}));
const errors=await import("../../src/utils/errors");
mock.module("../../src/utils/errors",()=>({...errors,handleError:e=>{throw e}}));
const {registerSpotifyCommands}=await import("../../src/plugins/spotify/commands");

const calls:any[]=[];
const coverBytes=Buffer.from([255,216,0,254,128,255,217]);
const codecs={gzip:gzipSync,br:brotliCompressSync,deflate:deflateSync,zstd:Bun.zstdCompressSync};
const images=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const u=new URL(req.url);
  calls.push({path:u.pathname,query:u.search,method:req.method,auth:req.headers.get("authorization")});
  if(u.pathname.startsWith("/compressed/")){
    const [, ,codec,variant]=u.pathname.split("/");
    const encode=codecs[codec as keyof typeof codecs];
    const data=variant==="broken"?Buffer.from("broken payload"):
      variant==="padded"?Buffer.concat([encode(coverBytes),Buffer.alloc(32)]):
      variant==="tail"?Buffer.concat([encode(coverBytes),Buffer.from("tail")]):
      variant==="empty"?Buffer.alloc(0):variant==="joined"?
      Buffer.concat([encode(coverBytes.subarray(0,3)),encode(coverBytes.subarray(3))]):encode(coverBytes);
    return new Response(data,{headers:{"Content-Type":"image/jpeg","Content-Encoding":variant==="upper"?codec.toUpperCase():codec}});
  }
  if(u.pathname==="/anonymous")return Response.json({id:"owner",display_name:"Anonymous"});
  if(u.pathname==="/cover-loop")return new Response(null,{status:302,headers:{location:"/cover-loop"}});
  if(u.pathname==="/cover-cross")return new Response(null,{status:302,headers:{location:server.url.origin+"/v1/art-raw"}});
  if(u.pathname==="/cover-chain")return new Response(null,{status:307,headers:{location:"/redirect"}});
  if(u.pathname==="/redirect")return new Response(null,{status:302,headers:{location:"/cover?size=large"}});
  if(u.pathname==="/expired")return new Response("Expired",{status:403});
  return new Response(coverBytes,{headers:{"Content-Type":"image/jpeg"}});
}});
const devices=[
  {id:"speaker",name:"Café",type:"Speaker",is_active:true,volume_percent:36},
  {id:"other",name:"Office",type:"Computer",is_restricted:true},
  {id:"phone1",name:"Phone",type:"Smartphone"},
  {id:"phone2",name:"Phone",type:"Smartphone"},
  {id:null,name:"Unknown",type:"TV"}
];
const item=(type:string,id:string)=>({type,id,name:"Test "+id,uri:"spotify:"+type+":"+id});
const track={...item("track","song"),artists:[item("artist","artist")],album:item("album","album"),duration_ms:230001,explicit:true,track_number:4,disc_number:1,is_local:false};
const episode={...item("episode","pod"),show:item("show","show"),description:"Test",duration_ms:720000,release_date:"2026-01-01",resume_point:{fully_played:false,resume_position_ms:12345}};
const context={type:"album",uri:"spotify:album:album"};
const playlist={...item("playlist","mix"),name:"Été",owner:{id:"owner",display_name:"User"},items:{total:4},snapshot_id:"s1",description:"Road trip",public:true,collaborative:false,images:[]};
const catalog:any={track,episode,playlist,album:{...track.album,release_date:"2025",artists:track.artists,images:[],total_tracks:9,album_type:"album"},
  artist:{...track.artists[0],genres:["pop"],images:[]},show:{...episode.show,description:"Show",publisher:"Pub",total_episodes:2,images:[]},
  audiobook:{...item("audiobook","book"),authors:[{name:"A"}],narrators:[{name:"N"}],description:"Book",total_chapters:2},
  chapter:{...item("chapter","chapter"),chapter_number:2,duration_ms:320000,description:"Chapter"}};
const pagePorts:number[]=[];
const https=process.argv.includes("--https");
const server=Bun.serve({hostname:"127.0.0.1",port:https?443:0,
  tls:https?{key:Bun.file(process.env.HOME+"/server.key"),cert:Bun.file(process.env.HOME+"/server.pem")}:undefined,
  async fetch(req,listener){
  const u=new URL(req.url);
  const path=u.pathname.slice(3);
  const raw=await req.text();
  calls.push({path,raw,rawQuery:u.search,query:Object.fromEntries(u.searchParams),method:req.method,body:raw?(req.headers.get("content-type")==="image/jpeg"?raw:JSON.parse(raw)):null,auth:req.headers.get("authorization")});
  if(path==="/art-raw")return new Response(coverBytes);
  const fail=(status:number,reason:string)=>Response.json({error:{message:"Simulated failure",reason}},{status,headers:{"retry-after":"0"}});
  if(mode.startsWith("player-flags:")){
    if(req.method!=="GET")return new Response(null,{status:204});
    const flag=mode.slice("player-flags:".length);
    const device='{"id":"desk","name":"Desk","type":"Speaker","is_active":'+flag+',"is_restricted":'+flag+'}';
    const data=path==="/me/player/devices"?'{"devices":['+device+','+JSON.stringify(devices[0])+']}':
      '{"device":'+device+',"is_playing":'+flag+',"shuffle_state":'+flag+'}';
    return new Response(data,{headers:{"Content-Type":"application/json"}});
  }
  if(mode.startsWith("library-scan:")){
    const bad={toString:null};
    const value=mode.slice("library-scan:".length);
    if(path==="/me")return Response.json({id:"owner"});
    if(path==="/me/playlists")return Response.json({items:[
      {...playlist,id:value==="id"?bad:"first",name:value==="name"?bad:42},
      {...playlist,id:"second",name:["Later","list"]}
    ]});
    if(path==="/playlists/first/items"){
      const broken=value==="artist"?{artists:[{name:bad}]}:value==="album"?{album:{name:bad}}:{name:bad};
      return Response.json({items:[{track},{track:{...track,...broken}},{track:{...track,name:"Test skipped"}}]});
    }
    if(path==="/playlists/second/items")return Response.json({items:[{track:{...track,name:"Test later"}}]});
    throw Error("Unexpected library request "+path);
  }
  if(mode==="split-playlist"||mode==="split-receipt"){
    const meta={...playlist,name:"Mix\ud800",uri:"spotify:playlist:mix\udfff",owner:{id:"owner",display_name:"Demo\0d800"}};
    if(req.method!=="GET")return Response.json({...meta,snapshot_id:"rev\ud800\0dfff"});
    if(path==="/me/playlists")return Response.json({items:[{...meta,name:"Mix"},meta]});
    if(path.endsWith("/images"))return Response.json([{width:512,height:512,url:"https://site.test/art\ud800"}]);
    if(path.endsWith("/items")){
      const uris=["a\ud800","a�","a\0d800","a\ud800","a\0d800"].map(id=>"spotify:track:"+id);
      return Response.json({items:uris.map(uri=>({track:{...track,uri,name:'Title"\ud800',artists:[{name:"A\udfff"}],album:{name:"🌿\0!"}}}))});
    }
    return Response.json(mode==="split-playlist"?meta:playlist);
  }
  if(mode.startsWith("utf16:")){
    const device={...devices[0],name:mode==="utf16:id"?"Blue":"Desk\udfff",type:"TV\0d800",id:mode==="utf16:id"?"blue\ud800":"desk"};
    const song={...track,name:"Split\ud800",artists:[{...track.artists[0],name:"Ada\udfff"}],uri:"spotify:track:💬"};
    if(mode==="utf16:catalog"){
      if(path==="/me")return Response.json({id:"owner\udfff"});
      if(path==="/me/tracks")return Response.json({items:[{track:song},{track:{...track,name:"Split�"}}]});
      if(path==="/me/playlists")return Response.json({items:[{...playlist,name:"Mix\ud800",owner:{id:"owner\udfff"}},{...playlist,name:"Mix�",owner:{id:"owner�"}}]});
      if(path==="/playlists/mix/items")return Response.json({items:[{track:song}]});
    }
    if(path==="/me/player/devices")return Response.json({devices:[device,devices[1],{...devices[2],name:"Desk�"}]});
    if(req.method!=="GET")return mode==="utf16:inactive"?fail(404,"NO_ACTIVE_DEVICE"):new Response(null,{status:204});
    if(path==="/me/player")return Response.json({device,is_playing:true,item:song,context});
    if(path==="/me/player/queue")return Response.json({currently_playing:song,queue:[song,{...episode,name:"Talk\udfff"}]});
    if(path==="/me/player/recently-played")return Response.json({items:[{track:song,played_at:"2026-01-02T03:04:05Z"}]});
  }
  if(mode.startsWith("extra:")){
    const extra=mode.endsWith("split")?'"\\ud800"':"[".repeat(620)+"1"+"]".repeat(620);
    const meta='"extra":'+extra;
    if(req.method!=="GET"&&mode==="extra:large")return Response.json({extra:"x".repeat(32*1024*1024),name:"Demo",uri:"spotify:playlist:mix"});
    if(req.method!=="GET")return new Response('{"name":"Demo","uri":"spotify:playlist:mix","snapshot_id":"changed",'+meta+'}',{headers:{"content-type":"application/json"}});
    if(mode.startsWith("extra:failure"))return new Response('{"error":{"message":"Unavailable",'+meta+'},'+meta+'}',{status:400});
    if(path==="/me/player/devices")return new Response('{"devices":[{"id":"desk","name":"Desk","type":"Speaker","is_active":true,'+meta+'}],'+meta+'}',{headers:{"content-type":"application/json"}});
    if(path==="/me")return new Response('{"id":"owner","display_name":"Demo","external_urls":{"spotify":"https://example.test",'+meta+'},'+meta+'}',{headers:{"content-type":mode.includes("text")?"text/plain":"application/json"}});
  }
  if(mode==="message-number")return new Response('{"error":{"message":[1e400,-1e999,"refresh"]}}',{status:400});
  if(mode==="message-split")return new Response('{"error":{"message":"First\\udfff last"}}',{status:400});
  if(mode==="large-nested"){
    const metadata="x".repeat(32*1024*1024);
    if(path==="/playlists/mix")return Response.json({...playlist,tracks:{total:42,items:[{metadata}]}});
    return Response.json({items:[{...track,album:{...track.album,metadata}}],total:1});
  }
  if(mode==="large-catalog"){
    const details=path==="/playlists/mix"?playlist:{items:[track],total:1};
    return Response.json({extra:"x".repeat(32*1024*1024),...details});
  }
  if(mode.startsWith("playlist-pages")){
    pagePorts.push(listener.requestIP(req)!.port);
    if(path==="/playlists/mix")return Response.json(playlist);
    if(req.method!=="GET")return Response.json({snapshot_id:"changed"});
    const offset=Number(u.searchParams.get("offset"));
    const items=offset?[{track}]:Array.from({length:100},(_,i)=>({track:i?{...track,uri:"spotify:track:s"+i}:track}));
    const metadata="[".repeat(620)+"1"+"]".repeat(620);
    const headers=new Headers({"content-type":"application/json"});
    if(!offset && mode==="playlist-pages-close")headers.set("connection","close");
    return new Response('{"metadata":'+metadata+',"total":101,"items":'+JSON.stringify(items)+'}',{headers});
  }
  if(path==="/me" && mode.startsWith("identity:")){
    const field=mode.slice(9);
    const large="x".repeat(32*1024*1024);
    const data={id:"owner",display_name:"Demo",uri:"spotify:user:owner",external_urls:{spotify:"https://site.test/user"}};
    return Response.json({...data,[field]:field==="external_urls"?{spotify:large}:large});
  }
  if(mode==="large-details"){
    const details=path==="/me"?{id:"owner",display_name:"Demo",uri:"spotify:user:owner",external_urls:{spotify:"https://open.spotify.com/user/owner"}}:{devices};
    return Response.json({extra:"x".repeat(32*1024*1024),...details});
  }
  if(mode==="transfer-name" && path==="/me/player/devices")
    return Response.json({devices:[{...devices[0],name:{toString:null}}]});
  if(mode==="invalid-recheck"){
    if(path==="/me/player/devices")return Response.json({devices:calls.length===1?devices:[{...devices[0],name:{toString:null}}]});
    return fail(404,"NO_ACTIVE_DEVICE");
  }
  if(mode.startsWith("device-id:") && path==="/me/player/devices")
    return Response.json({devices:[{...devices[0],id:JSON.parse(mode.slice(10))}]});
  if(mode==="numeric-uris"){
    if(req.method!=="GET")return Response.json({snapshot_id:"changed"});
    if(!path.endsWith("/items"))return Response.json(playlist);
    const rows=["1","1.0","1e0",'"1"',"9007199254740992","9007199254740993"];
    return new Response('{"items":['+rows.map(uri=>'{"track":{"type":"track","uri":'+uri+'}}').join(",")+']}',{headers:{"content-type":"application/json"}});
  }
  if(mode.startsWith("playlist-data:")){
    const metadata=JSON.parse(mode.slice(14));
    if(req.method!=="GET")return Response.json({snapshot_id:"changed"});
    if(path.endsWith("/items")){
      const offset=Number(u.searchParams.get("offset")),limit=Number(u.searchParams.get("limit"));
      const uris=metadata.uris.slice(offset,offset+limit);
      return Response.json({items:uris.map((uri:any)=>({track:{...track,uri}})),total:metadata.uris.length});
    }
    return Response.json({id:"mix",name:"Mix",...metadata});
  }
  if(mode.startsWith("batch:") && req.method!=="GET" && calls.length===3){
    if(mode==="batch:deep"||mode==="batch:malformed"){
      const extra="[".repeat(620)+"1"+"]".repeat(620);
      return new Response('{"snapshot_id":"stale","extra":'+extra+',"snapshot_id":"changed"}'+(mode==="batch:malformed"?"!":""),{headers:{"content-type":"application/json"}});
    }
    if(mode==="batch:large")return Response.json({extra:"x".repeat(32*1024*1024),snapshot_id:"changed"});
    if(mode==="batch:empty")return new Response(null,{status:204});
    if(mode==="batch:failed")return fail(409,"snapshot changed");
    return Response.json({snapshot_id:"changed"});
  }
  if(mode.startsWith("write:") && req.method!=="GET"){
    return Response.json(JSON.parse(mode.slice(6)));
  }
  if(mode==="same-cursor"){
    return Response.json({artists:{items:[item("artist","page"+calls.length)],cursors:{after:calls.length<3?"same":null}}});
  }
  if(mode==="numeric-cursor"){
    const next=u.searchParams.has("after");
    return Response.json({artists:{items:[catalog.artist],cursors:{after:next?null:42}}});
  }
  if(mode==="string-total"||mode==="changed-total"){
    const offset=Number(u.searchParams.get("offset"));
    return Response.json({items:Array(offset<100?50:0).fill(track),total:offset===0?"100":mode==="changed-total"?0:null});
  }
  if(mode==="late-invalid"){
    if(path==="/playlists/mix")return Response.json(playlist);
    if(u.searchParams.get("offset")==="0")return Response.json({items:Array(100).fill({track}),total:101});
    return Response.json({items:[null]});
  }
  if(mode==="split-pages"){
    const first=!Number(u.searchParams.get("offset"));
    const items=Array.from({length:first?10:1},()=>({...track,name:first?"A\0d800":"B\ud800"}));
    return Response.json({tracks:{items}});
  }
  if(mode.startsWith("diagnostic:")){
    const {status,body}=JSON.parse(mode.slice(11));
    return Response.json(body,{status});
  }
  if(mode.startsWith("payload:") && path==="/playlists/pagefixture")return Response.json({...playlist,id:"pagefixture"});
  if(mode.startsWith("payload:"))return Response.json(JSON.parse(mode.slice(8)));
  if(mode.startsWith("move-")){
    calls.at(-1).mime=req.headers.get("content-type");
    calls.at(-1).accept=req.headers.get("accept");
    if(mode==="move-loop")return new Response(null,{status:302,headers:{location:"/v1/me"}});
    if(mode==="move-cross")return new Response(null,{status:302,headers:{location:images.url.origin+"/anonymous"}});
    if(path==="/moved"){
      if(mode==="move-retry" && calls.length===2)return fail(429,"throttle");
      if(mode==="move-failed")return fail(401,"expired");
      return Response.json({id:"owner",display_name:"Redirected",snapshot_id:"changed"});
    }
    if(path==="/me"||req.method!=="GET")return new Response(null,{
      status:Number(mode.slice(5))||307,headers:{location:"/v1/moved?from=api"}});
  }
  if(mode==="playlist-fallback"){
    if(path.endsWith("/items"))return Response.json({items:[{track}]});
    return fail(404,"Unavailable");
  }
  if(mode.startsWith("deep-") || mode.startsWith("overflow-meta-")){
    const extra="[".repeat(511)+(mode.startsWith("deep-")?"null":"1e400")+"]".repeat(511);
    const failed=mode.endsWith("-error");
    const body=failed?'{"error":{"message":"Rejected after parsing"}':'{"id":"owner","display_name":"Demo"';
    return new Response(body+',"extra":'+extra+'}',{status:failed?403:200,
      headers:{"content-type":mode.endsWith("-text")?"text/plain":"application/json"}});
  }
  if(mode==="large-error")return Response.json({extra:"x".repeat(70000),error:{message:"Failure after metadata"}},{status:400});
  if(mode==="large-quota" || (mode==="large-throttle" && calls.length===1)){
    const marker=mode==="large-quota"?"qUoTa_ExCeEdEd":"slow down";
    return fail(429,"x".repeat(32*1024*1024)+marker);
  }
  if(mode==="invalid-utf8")return new Response(Buffer.concat([Buffer.from('{"id":"owner","display_name":"A'),Buffer.from([255]),Buffer.from('B"}')]),{headers:{"Content-Type":"application/json"}});
  if(path.endsWith("/images")){
    calls.at(-1).mime=req.headers.get("content-type");
    calls.at(-1).accept=req.headers.get("accept");
    if(req.method==="PUT")return new Response(null,{status:202});
    if(mode.startsWith("compressed/"))return Response.json([{url:images.url.origin+"/"+mode+(mode.endsWith("/broken")?"?signature=fixture-only":"")}]);
    if(mode==="cover-large"||mode==="cover-deep"){
      const extra=mode==="cover-large"?'"'+"x".repeat(32*1024*1024)+'"':"[".repeat(600)+"0"+"]".repeat(600);
      const url=JSON.stringify(images.url.origin+"/cover");
      return new Response('[{"extra":'+extra+',"url":'+url+',"width":64,"height":48},{"url":"smaller","width":1e400}]',
        {headers:{"Content-Type":"application/json"}});
    }
    if(mode.startsWith("art:"))return Response.json(JSON.parse(mode.slice(4)));
    if(mode.startsWith("cover-cut"))return Response.json([{url:broken.origin+"/art"}]);
    if(mode==="cover-reset")return Response.json([{url:"http://127.0.0.1:"+reset.port+"/art"}]);
    if(mode==="cover-refused")return Response.json([{url:refusedOrigin+"/art"}]);
    if(mode==="indexed-cover")return Response.json({0:{url:images.url.origin+"/cover"},1:{url:images.url.origin+"/smaller"}});
    if(mode==="no-cover")return Response.json([]);
    if(["cover","redirect","cover-cross","cover-chain","cover-loop","expired","missing-parent"].includes(mode))return Response.json([{url:images.url.origin+"/"+mode},{url:images.url.origin+"/smaller"}]);
  }
  if(path==="/me/player/devices"){
    if(mode==="active-device")return Response.json({devices:[{id:"room",name:"Desk",type:"Computer",is_active:1}]});
    if(mode==="legacy-device")return Response.json({devices:[{name:"Desk",is_active:1,is_restricted:0},{id:"tv",type:"TV"}]});
    if(mode==="device-failure" || (mode==="failed-recheck" && calls.length>1))return fail(401,"expired");
    return Response.json({devices:mode==="none"?[]:devices});
  }
  if(mode==="escaped-premium")return new Response(String.raw`{"error":{"reason":"PREMIUM\u005fREQUIRED"}}`,{status:403});
  if(mode==="oversized-premium-detail"||mode==="oversized-device-detail"){
    // A gateway can put the reason in a secondary diagnostic. Split it
    // across the retained prefix and the rest of the response.
    const premium=mode==="oversized-premium-detail";
    const prefix='{"error":{"message":"Playback refused"},"details":"';
    const reason=premium?"Premium_Required":"No_Active_Device";
    return new Response(prefix+"x".repeat(32*1024*1024-prefix.length-4)+reason+'"}',
      {status:premium?403:404,headers:{"Content-Type":"application/json"}});
  }
  if(mode==="oversized-premium")return Response.json({error:{metadata:"x".repeat(32*1024*1024),reason:"PREMIUM_REQUIRED"}},{status:403});
  if(mode==="oversized-device")return Response.json({metadata:"x".repeat(32*1024*1024),error:{reason:"NO_ACTIVE_DEVICE"}},{status:404});
  if(mode==="oversized-denial")return Response.json({error:{metadata:"x".repeat(32*1024*1024)},error_description:"User not registered"},{status:403});
  if(mode==="escaped-device")return new Response(String.raw`{"error":"NO_ACTIVE\u005fDEVICE"}`,{status:404});
  if(mode==="bom-error")return new Response('\ufeff{"error":{"message":"Denied"}}',{status:400});
  if(mode==="numeric")return Response.json({error:{message:45}},{status:400});
  if(mode==="list-error")return Response.json({error:["Denied",null,"Unavailable"]},{status:403});
  if(mode==="fallback")return Response.json({error:{message:0},error_description:"Denied"},{status:403});
  if(mode.startsWith("json:") && path==="/playlists/pagefixture")return Response.json({...playlist,id:"pagefixture"});
  if(mode==="named-json")return new Response("{",{headers:{"content-type":'application/json; name="café.json"'}});
  if(mode==="reset-json")return new Response(null,{status:205,headers:{"content-type":"application/json"}});
  if(mode.startsWith("json:"))return new Response(mode.slice(5),{headers:{"content-type":"application/json"}});
  if(mode==="bad-query")return fail(400,"bad request");
  if(mode==="allowlist")return Response.json({error:{message:"User not registered"}},{status:403});
  if(mode==="reason-only")return Response.json({error:{reason:"other"}},{status:500});
  if(mode==="unsupported")return new Response("Unsupported region",{status:451});
  if(mode==="accepted-text")return new Response("OK");
  if(mode==="nested"){
    if(path==="/me")return Response.json({id:123});
    if(path==="/me/playlists")return Response.json({items:[
      {id:"owned",owner:{id:123},name:"Été"},
      {id:42,owner:{id:123},name:"Numeric"},
      {id:"other",owner:{id:"123"},name:"Other"},
      {id:"blocked",collaborative:true,name:"Blocked"},
      {id:"shared",collaborative:true}
    ]});
    if(path==="/playlists/blocked/items")return fail(403,"denied");
    if(path.endsWith("/items"))return Response.json({items:[{track}]});
  }
  if(mode==="blank-name" && path==="/me")return Response.json({id:"owner",display_name:""});
  if(mode==="sparse" && path==="/me")return Response.json({id:"owner"});
  if(mode==="sparse" && path==="/me/tracks")return Response.json({items:[{track}]});
  if(mode==="sparse" && path==="/me/player/recently-played")return Response.json({items:[{track,context:{uri:null}}]});
  if(mode==="sparse" && path.endsWith("/items"))return Response.json({items:[{item:track,added_at:null}]});
  if(mode==="premium")return fail(403,"PREMIUM_REQUIRED");
  if(mode==="quota")return fail(429,"QUOTA_EXCEEDED");
  if(mode==="overflow-retry" && calls.length===2)
    return new Response("throttle",{status:429,headers:{"retry-after":"1e30"}});
  if(mode==="throttle" || (mode==="retry" && calls.length<4))return fail(429,"throttle");
  if(mode==="forbidden")return fail(403,"denied");
  if(mode==="inactive"||mode==="none"||mode==="failed-recheck")return fail(404,"NO_ACTIVE_DEVICE");
  if(mode==="empty")return new Response(null,{status:204});
  if(path==="/me")return Response.json({id:"owner",display_name:"User",uri:"spotify:user:owner",external_urls:{spotify:"https://open.spotify.com/user/owner"}});
  if(path==="/search"){
    const types=u.searchParams.get("type")!.split(",");
    if(types.includes("invalid"))return fail(400,"bad type");
    const count=mode==="pages"?Number(u.searchParams.get("limit")):1;
    return Response.json(Object.fromEntries(types.map(k=>[k+"s",{items:catalog[k]?Array(count).fill(catalog[k]):[]}])));
  }
  if(path==="/me/library/contains"){
    if(mode==="fail-later" && calls.length===2)return fail(500,"late failure");
    return Response.json(u.searchParams.get("uris")!.split(",").map((_,i)=>i%2===0));
  }
  if(path==="/me/library")return new Response(null,{status:204});
  if(path==="/me/following"){
    if(mode==="artist-cap"){
      const after=String(Number(u.searchParams.get("after"))+1);
      return Response.json({artists:{items:Array(50).fill(catalog.artist),cursors:{after}}});
    }
    if(mode==="overfull")return Response.json({artists:{items:[catalog.artist,catalog.artist]}});
    const next=u.searchParams.has("after");
    return Response.json({artists:{items:[next?item("artist","extra"):catalog.artist],cursors:next?{}:{after:"cursor"}}});
  }
  if(path==="/me/playlists"){
    if(mode==="overfull")return Response.json({items:[playlist,playlist]});
    if(req.method==="POST")return Response.json({...playlist,...JSON.parse(raw)});
    return Response.json({items:[playlist,{...playlist,id:"other",name:"Shared",uri:"spotify:playlist:other",collaborative:true,owner:{id:"other"}}],total:2});
  }
  if(path.startsWith("/playlists/")){
    if(path.endsWith("/items")){
      if(mode==="no-items")return fail(403,"not owner");
      if(req.method!=="GET")return Response.json({snapshot_id:"snapshot"+calls.length});
      return Response.json({items:[track,episode,null,track].map(track=>({track,added_at:"2026",added_by:{id:"owner"}})),total:4});
    }
    if(path.endsWith("/images"))return Response.json([{width:64,height:64,url:"https://example.org/cover"}]);
    if(path.endsWith("/missing"))return fail(404,"missing");
    if(req.method==="PUT" && mode==="updated")return new Response(null,{status:204});
    return Response.json(playlist);
  }
  const parts=path.split("/");
  if(parts.length===3 && parts[1]!=="me" && catalog[parts[1].slice(0,-1)])return Response.json(catalog[parts[1].slice(0,-1)]);
  const typeName=parts.at(-1)!.slice(0,-1);
  if(catalog[typeName]){
    const data=catalog[typeName];
    const row=parts.length===3 && parts[1]==="me"?{added_at:"2026",[typeName]:data}:data;
    return Response.json({items:[row],total:4});
  }
  if(path==="/me/player" && req.method==="GET"){
    if(mode==="ad")return Response.json({currently_playing_type:"ad",item:null});
    return Response.json({is_playing:true,device:devices[0],shuffle_state:true,repeat_state:"track",progress_ms:3000,context,item:mode==="episode"?episode:track,currently_playing_type:mode||"track"});
  }
  if(path==="/me/player/queue" && req.method==="GET")return Response.json({currently_playing:episode,queue:[track,null,episode]});
  if(path==="/me/player/recently-played")return Response.json({items:[{track,context,played_at:"2026-01-01T00:00:00Z"}]});
  return new Response(null,{status:204});
}});
const reset=Bun.listen({hostname:"127.0.0.1",port:0,socket:{data(socket){socket.end()}}});
const retryTimes:number[]=[];
const broken=await interruptedProvider(async req=>{
  const u=new URL(req.url);
  const path=u.pathname;
  calls.push({path,method:req.method,query:u.search,body:await req.text(),auth:req.headers.get("authorization")});
  if(mode.startsWith("queue-wire:")){
    const failure=mode.slice(11);
    if(path==="/v1/me/player/devices"){
      if(calls.length===1)return {status:200,data:{devices},complete:true};
      if(failure==="lost-cut")return {status:200,data:{devices},chunked:true};
      if(failure==="lost-empty")return {status:200,data:{devices:[]},complete:true};
      return {status:200,data:{devices:devices.slice(1,2)},complete:true};
    }
    if(calls.length===3){
      if(failure==="closed")return null;
      if(failure==="retry")return {status:429,data:{error:"busy"},complete:true};
      if(failure==="quota")return {status:429,data:{error:"QUOTA_EXCEEDED"},complete:true};
      if(failure==="busy")return {status:503,data:{error:"busy"},complete:true};
      if(failure==="invalid")return {status:200,data:new Response('{"ok":',{headers:{"Content-Type":"application/json"}}),complete:true};
      if(failure.startsWith("lost"))return {status:404,data:{error:{reason:"NO_ACTIVE_DEVICE"}},complete:true};
      return {status:failure==="cut429"?429:200,data:{ok:true},chunked:failure==="chunked"};
    }
    return {status:204,data:new Response(null),complete:true};
  }
  if(mode.startsWith("batch-wire:")){
    if(path==="/v1/playlists/mix")return {status:200,data:playlist,complete:true};
    const part=calls.filter(r=>r.path===path).length;
    const data=path.endsWith("/contains")?Array(40).fill(true):{snapshot_id:"s"+part};
    if(part===2){
      if(mode==="batch-wire:closed")return null;
      if(mode==="batch-wire:retry")return {status:429,data:{error:"busy"},retryAfter:[0],complete:true};
      if(mode==="batch-wire:quota")return {status:429,data:{error:"QUOTA_EXCEEDED"},complete:true};
      return {status:mode==="batch-wire:cut429"?429:200,data,chunked:mode==="batch-wire:chunked"};
    }
    return {status:200,data,complete:true};
  }
  if(mode==="retry-headers"){
    retryTimes.push(performance.now());
    return calls.length===1
      ? {status:429,data:{error:"slow down"},complete:true,retryAfter:[0,2]}
      : {status:200,data:{id:"owner"},complete:true};
  }
  if(path==="/v1/me/player/devices")return {status:200,data:{devices},complete:true};
  if(mode.startsWith("cover-cut:")){
    const codec=mode.split(":")[1] as keyof typeof codecs;
    const bytes=Buffer.concat([codecs[codec](coverBytes),Buffer.alloc(32)]);
    return {status:200,data:new Response(bytes,{headers:{"Content-Encoding":codec}}),chunked:mode.endsWith(":chunked")};
  }
  const status=Number(mode.split(":")[1]||200);
  return {status,data:status===200?{id:"owner",snapshot_id:"changed"}:{error:{message:"incomplete"}},chunked:mode.endsWith(":chunked")};
});
const origin=()=>mode.startsWith("queue-wire:")||mode.startsWith("batch-wire:")||mode==="retry-headers"||mode.startsWith("cut:")?broken.origin:mode==="refused"?refusedOrigin:mode==="reset"?"http://127.0.0.1:"+reset.port:server.url.origin;
if(process.argv.includes("--profiles")){
  const {compareSpotifyProfiles}=await import("./spotify-profiles");
  try{
    await compareSpotifyProfiles(server.url.origin,calls,https,scenario=>{mode=scenario});
  }finally{
    broken.stop();
    images.stop(true);
    reset.stop(true);
    server.stop(true);
  }
  process.exit(0);
}
const originalFetch=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  // Let Bun's fetch validate malformed cover metadata before URL construction.
  if(mode.startsWith("art:") && calls.at(-1)?.path.endsWith("/images"))return originalFetch(input,init);
  const u=new URL(String(input));
  if(u.origin===broken.origin||u.origin===images.url.origin||u.origin==="http://127.0.0.1:"+reset.port||u.origin===refusedOrigin)return originalFetch(input,init);
  assert.equal(u.origin,"https://api.spotify.com");
  return originalFetch(origin()+u.pathname+u.search,init);
}) as typeof fetch;
let count=0, failures=0;
async function check(argv:string[],scenario="",input="",ro=false){
  mode=scenario; stdin=input; readOnly=ro;
  const args=["spotify",...argv];
  const program=new Command();
  const output=argv.includes("--output")?argv[argv.indexOf("--output")+1]:undefined;
  const previous=Buffer.from("old, longer cover bytes");
  const corrupt=scenario.startsWith("compressed/")&&scenario.endsWith("/broken");
  const preserve=corrupt||(!!output&&scenario.startsWith("art:"))||scenario.startsWith("cover-cut")||["cover-reset","cover-loop","cover-refused","no-cover"].includes(scenario);
  const seed=()=>{if(output && (scenario==="redirect"||scenario.startsWith("compressed/")||preserve))writeFileSync(output,previous)};
  seed();
  registerSpotifyCommands(program);
  const log=console.log,info=console.info,error=console.error,write=process.stdout.write;
  let expected=""; diagnostics="";
  logThroughStdout({write(text){expected+=text}});
  console.error=(s="")=>{diagnostics+=s+"\n"};
  process.stdout.write=((s)=>{expected+=s;return true}) as typeof write;
  try{await program.parseAsync(args,{from:"user"})}
  catch(e){
    const badJson=(scenario==="queue-wire:invalid"||malformedJson.includes(scenario)||scenario==="batch:malformed") && e instanceof SyntaxError;
    const badShape=(scenario.startsWith("diagnostic:") || scenario.startsWith("library-scan:") || scenario.startsWith("write:") || scenario==="transfer-name" || scenario.startsWith("art:") || scenario.startsWith("payload:") || scenario==="late-invalid") && e instanceof TypeError;
    if(!e.code && !corrupt && !badJson && !badShape && !(scenario==="utf16:id" && e instanceof URIError))throw e;
    diagnostics+=(e instanceof errors.CliError?e.code:"UNKNOWN_ERROR")+": "+e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")+"\n";
  }
  finally{console.log=log;console.info=info;console.error=error;process.stdout.write=write}
  const reference=calls.splice(0);
  const referencePorts=pagePorts.splice(0);
  const downloaded=output&&existsSync(output)?readFileSync(output):undefined;
  if(downloaded)rmSync(output!);
  seed();
  const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","spotify::comparison::fixture","--ignored","--nocapture"],{
    env:{...process.env,SPOTIFY_CASE:JSON.stringify(args),SPOTIFY_FIXTURE:origin()+"/v1",...(ro?{SPOTIFY_READ_ONLY:"1"}:{})},
    stdout:"pipe",stderr:"pipe",stdin:input?Buffer.from(input):"ignore"
  });
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  const actual=out.split("BEGIN OUTPUT\n")[1]?.split("END OUTPUT")[0];
  try{
    assert.equal(code,0,err);
    const requests=calls.splice(0);
    assert.deepEqual(requests,reference);
    if(scenario.startsWith("player-flags:")&&argv[1]==="queue"){
      const active=!!JSON.parse(scenario.slice("player-flags:".length));
      assert.equal(requests.length,2);
      assert.equal(requests[1].query.device_id,active?"desk":"speaker");
    }
    if(scenario.startsWith("queue-wire:")){
      const writes=requests.filter(r=>r.method==="POST");
      const retry=scenario==="queue-wire:retry",lost=scenario.startsWith("queue-wire:lost");
      const [first,second,third]=queueItems;
      assert.deepEqual(writes.map(r=>new URLSearchParams(r.query).get("uri")),
        retry?[first,second,second,third]:[first,second]);
      assert(writes.every(r=>new URLSearchParams(r.query).get("device_id")===(input?"other":"speaker")));
      assert.deepEqual(requests.map(r=>r.method),["GET",...writes.map(()=>"POST"),...(lost?["GET"]:[])]);
      assert.equal(diagnostics.includes("Queued 3 item(s)"),retry);
      if(lost)assert.equal(diagnostics.includes("Available devices:"),scenario!=="queue-wire:lost-cut");
    }
    if(scenario==="retry-headers"){
      assert.equal(requests.length,2);
      assert.deepEqual(requests[0],requests[1]);
      assert.equal(retryTimes.length,4);
      // Fetch combines the two values into "0, 2", triggering the one-second fallback.
      for(const i of [0,2])assert(retryTimes[i+1]-retryTimes[i]>=900,
        (i===0?"Bun":"Rust")+" retried too early after conflicting Retry-After headers");
    }
    if(scenario==="utf16:read" && argv.includes("Desk�"))assert.equal(requests.at(-1).query.device_id,"phone1");
    if(scenario==="utf16:id"){
      if(["pause","next","previous"].includes(argv[1]))assert.equal(requests.length,1);
      else if(argv[1]==="transfer")assert.deepEqual(requests.at(-1).body.device_ids,["blue\ud800"]);
      else if(argv[1]!=="devices")assert.equal(requests.at(-1).query.device_id,"blue�");
    }
    if(scenario.startsWith("payload:") || scenario==="late-invalid")assert(requests.every(r=>r.method==="GET"), "Unexpected write after malformed response");
    if(scenario==="split-playlist" && argv[1]==="dedupe" && !argv.includes("--dry-run")){
      assert.deepEqual(requests.at(-1).body.tracks,[{uri:"spotify:track:a\ud800"},{uri:"spotify:track:a\0d800"}]);
    }
    if(scenario==="split-receipt" && argv[1]==="remove"){
      assert.equal(requests.filter(r=>r.method==="DELETE").length,2);
      assert.equal(requests.at(-1).body.snapshot_id,"rev\ud800\0dfff");
    }
    if(scenario.startsWith("playlist-pages")){
      // Metadata, two pages and one delete. A close after page one
      // should open a second connection without replaying any requests.
      for(const ports of [referencePorts,pagePorts.splice(0)]){
        const sockets=ports.map(port=>ports.indexOf(port));
        assert.deepEqual(sockets,scenario==="playlist-pages-close"?[0,0,2,2]:[0,0,0,0]);
      }
      assert.deepEqual(requests.map(r=>r.query.offset),[undefined,"0","100",undefined]);
      assert.equal(requests[3].method,"DELETE");
      assert.deepEqual(requests[3].body.tracks,[{uri:track.uri}]);
    }
    if(scenario==="late-invalid")assert.deepEqual(requests.map(r=>r.query.offset),[undefined,"0","100"]);
    if(/^move-\d+$/.test(scenario)){
      assert.equal(requests.at(-1).path,"/moved");
      assert.equal(requests.at(-1).auth,"Bearer fixture-bearer");
    }
    if(scenario==="move-cross")assert.equal(requests.at(-1).auth,null);
    if(scenario==="cover-deep"||scenario==="cover-large"){
      assert.equal(requests.filter(r=>r.path.endsWith("/images")).length,1);
      if(!output)assert.equal(actual,"64x48  "+images.url.origin+"/cover\nInfinityx?  smaller\n");
    }
    if(scenario==="cover-cross")assert.equal(requests.at(-1).path,"/art-raw");
    if(scenario==="move-loop")assert.equal(requests.length,127);
    if(scenario==="move-retry")assert.equal(requests.length,4);
    if(scenario.startsWith("batch-wire:")){
      const batches=requests.filter(r=>r.path!=="/v1/playlists/mix");
      if(scenario==="batch-wire:retry"){
        assert.equal(batches.length,4);
        assert.deepEqual(batches[1],batches[2]);
        if(argv[0]==="playlist"&&argv[1]==="remove"){
          assert.equal(JSON.parse(batches[1].body).snapshot_id,"s1");
          assert.equal(JSON.parse(batches[3].body).snapshot_id,"s3");
        }
      }else{
        assert.equal(batches.length,2);
        assert.equal(actual,"");
        assert.match(diagnostics,scenario==="batch-wire:quota"?/QUOTA_EXCEEDED/:/ECONNRESET/);
      }
    }
    if(scenario.startsWith("batch:")){
      assert.equal(requests.length,["batch:success","batch:deep","batch:large"].includes(scenario)?4:3);
      if(argv[1]==="remove"){
        assert.equal(requests[2].body.snapshot_id,"snapshot2");
        if(requests.length===4)assert.equal(requests[3].body.snapshot_id,"changed");
      }
    }
    if(scenario.startsWith("playlist-data:") && argv[1]==="dedupe"){
      const uris=JSON.parse(scenario.slice(14)).uris;
      const writes=requests.filter(r=>r.method==="DELETE");
      if(argv.includes("--dry-run"))assert.equal(writes.length,0);
      else if(uris.length===202){
        assert.deepEqual(requests.slice(1,4).map(r=>r.query.offset),["0","100","200"]);
        assert.deepEqual(writes.map(r=>r.body.tracks.length),[100,1]);
        assert.equal(writes[1].body.snapshot_id,"changed");
      }
    }
    if(scenario.startsWith("cut:")||scenario.startsWith("cover-cut")){
      assert.match(diagnostics,/ECONNRESET/);
      assert.equal(requests.filter(r=>r.path!=="/v1/me/player/devices"&&!r.path.startsWith("/playlists/")).length,1);
    }
    if(malformedJson.includes(scenario)){
      assert.match(diagnostics,scenario==="reset-json"?/^UNKNOWN_ERROR: Unexpected end of JSON input/:/^UNKNOWN_ERROR: JSON Parse error:/);
      assert.deepEqual(requests.map(r=>r.method),argv[0]==="player"?["GET","PUT"]:["GET"]);
    }
    if(scenario==="overflow-retry"){
      assert.equal(requests.length,3);
      assert.deepEqual(requests[2],requests[1]);
    }
    if(scenario==="large-quota")assert.equal(requests.length,1);
    if(scenario.startsWith("oversized-"))assert.equal(requests.filter(r=>r.method!=="GET").length,1);
    if(scenario==="oversized-device-detail"||scenario==="oversized-premium-detail"){
      const inactive=scenario==="oversized-device-detail";
      assert.deepEqual(requests.map(r=>r.path),["/me/player/devices","/me/player/pause",...inactive?["/me/player/devices"]:[]]);
      assert(diagnostics.startsWith(inactive?"NO_ACTIVE_DEVICE:":"PREMIUM_REQUIRED:"));
    }
    if(scenario==="large-throttle"){
      assert.equal(requests.length,2);
      assert.deepEqual(requests[0],requests[1]);
    }
    if(output){
      assert.deepEqual(existsSync(output)?readFileSync(output):undefined,downloaded);
      const expectedBytes=preserve?previous:
        scenario.startsWith("compressed/")?(scenario.endsWith("/empty")?Buffer.alloc(0):coverBytes):
        scenario==="expired"?Buffer.from("Expired"):["cover","indexed-cover","cover-deep","cover-large","redirect","cover-cross","cover-chain"].includes(scenario)?coverBytes:undefined;
      assert.deepEqual(downloaded,expectedBytes);
      assert(requests.filter(r=>!r.path.startsWith("/playlists/")).every(r=>r.auth===null));
      if(downloaded)rmSync(output);
    }
    if(corrupt){
      // Bun includes the full signed URL and a Bun-specific fetch debugging hint.
      // Compare the diagnosis while ensuring the Rust error keeps the URL private.
      assert.match(diagnostics,/^UNKNOWN_ERROR: (ZlibError|BrotliDecompressionError|ZstdDecompressionError) fetching ".*signature=fixture-only"/);
      diagnostics=diagnostics.split(" fetching ")[0]+" while decoding the response body\n";
      assert(!err.includes("fixture-only")&&!err.includes(images.url.origin));
    }
    // The test intercepts console output before Bun encodes both streams as UTF-8.
    assert.equal(err,Buffer.from(diagnostics).toString());
    assert.equal(actual,Buffer.from(expected).toString());
  }catch(e){
    failures++;
    console.error("FAILED",args.join(" ").slice(0,84),scenario.slice(0,100),e.message.slice(0,375));
  }
  count++;
}
// Exercise response.json() failures through both account validation and
// commands. The provider may mark a truncated body as a successful response.
const malformedJson=[
  "\ufeff", " ", "\n",
  String.raw`{"id":"\u12G4"}`,String.raw`{"id":"\u123`,String.raw`{"id":"\u12💬"}`,
  '{"id":1.}', '{"id":1e+}', '{"id":01}', '[1e', '[true,false,]', '[true]!', '{}<!--', '\u00a0<html>', '502 Bad Gateway'
].map(raw=>"json:"+raw).concat("reset-json","named-json");
async function checkValidation(){
  const {SpotifyClient}=await import("../../src/plugins/spotify/client");
  const now=new Date().toISOString(),warn=new Date(Date.now()-175*86400000).toISOString();
  for(const [authorizedAt,scenario] of [[now,""],[now,'payload:{"id":"owner","uri":"\\ud800"}'],[now,"large-details"],[now,"extra:deep"],[now,"extra:split"],[now,"extra:failure:deep"],[now,"payload:{}"],[now,'payload:{"id":42}'],[warn,"sparse"],[warn,"blank-name"],[now,"forbidden"],
    ["03/14/2020, 9:17:12 AM",""],["01-Jan-2020",""],["2020/01/01 04:30:00+0100",""],
    ["-270000-01-02",""],["+270000-01-02",""],["+275760-09-13T00:00:00.000Z",""],["+275760-09-13T00:00:00.000Z","forbidden"],
    ["2020-01-01",""],["2020-02-01T04:30:12",""],["2020-02-01T04:30:12+0230",""],
    ...malformedJson.map(mode=>[now,mode]),
    [now,"identity:uri"],[warn,"identity:external_urls"],
    [now,'json:{"id":1e400}'],[warn,'json:{"id":"owner","display_name":[1e400,-1e400]}'],
    [now,"refused"],[now,"reset"],[now,"json:"],[now,"json:{"],[now,"json:bad"],[now,"json:<html>"],["invalid",""],["invalid","forbidden"],["",""]]){
    mode=scenario;
    const expected=await new SpotifyClient({...credentials(),authorizedAt}).validate();
    const reference=calls.splice(0);
    const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","spotify::comparison::fixture","--ignored","--nocapture"],{
      env:{...process.env,SPOTIFY_CASE:'["spotify","account"]',SPOTIFY_FIXTURE:origin()+"/v1",SPOTIFY_SIGNED_IN:authorizedAt},
      stdin:"ignore",stdout:"pipe",stderr:"pipe"
    });
    const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
    assert.equal(code,0,err);
    assert.deepEqual(calls.splice(0),reference);
    assert.deepEqual(JSON.parse(out.match(/VALIDATION (.*)/)![1]),expected);
    count++;
  }
}
const queueItems=["spotify:track:first","spotify:episode:second","spotify:track:third"];
try{
  // After the second enqueue, a lost response must not replay the first
  // item or advance the queue. Only a complete, retryable 429 can resume it.
  for(const failure of ["closed","short","chunked","cut429","retry","quota","busy","invalid","lost","lost-cut","lost-empty"]){
    await check(["player","queue","add",...queueItems],"queue-wire:"+failure);
    await check(["player","queue","add","-","--device","Office"],"queue-wire:"+failure,queueItems.join("\r\n"));
  }
  // Check which device is selected, even if a flag is not a JSON boolean.
  for(const flag of ["1e400","-1e400","1e-400","0","false","null",'""','"false"', "[]","{}", "[".repeat(540)+"0"+"]".repeat(540)]){
    for(const action of [["devices","--json"],["status","--json"],["status"],["queue","add",queueItems[0]]])
      await check(["player",...action],"player-flags:"+flag);
  }
  // Stop at the failed batch. Only a complete, retryable 429 can
  // repeat a write, and the next batch must use the acknowledged snapshot.
  const songs=Array.from({length:201},(_,i)=>"spotify:track:batch"+i);
  for(const failure of ["closed","short","chunked","cut429","quota","retry"]){
    for(const op of ["add","remove","replace"]){
      const flags=op==="replace"?["--yes"]:op==="add"?["--position","8"]:["--snapshot","s0"];
      await check(["playlist",op,"spotify:playlist:mix",...songs,...flags],"batch-wire:"+failure);
    }
    for(const op of ["contains","save","remove"])
      await check(["library",op,...songs.slice(0,81)],"batch-wire:"+failure);
  }
  for(const raw of [
    '[1e400,-1e400,1e-400,0]', '["\\ud800",false,true,""]', '"\\udfff🌱"',
    '[true,{"extra":'+"[".repeat(540)+"0"+"]".repeat(540)+'},false,null]',
    '[[],{},null,"no"]','[false,"\\u0000d800",true,0]'
  ])await check(["library","contains",...songs.slice(0,4)],"json:"+raw);
  // Text mode converts each field as it prints it. JSON preserves objects,
  // and URI-only account output never needs to convert these fields.
  for(const bad of [{toString:null},["nested",{toString:false}]]){
    const base={display_name:"Listener",id:"owner",uri:"spotify:user:owner"};
    for(const user of [{...base,display_name:bad},{...base,id:bad},{id:bad,display_name:""},
      {...base,uri:bad},{...base,external_urls:{spotify:bad}}]){
      for(const flags of [[],["--json"],["--uris-only"]]){
        await check(["account",...flags],"payload:"+JSON.stringify(user));
      }
    }
  }
  // Bun converts the provider code only for 403 and 404. The displayed
  // message is converted later, after the Premium and device checks.
  for(const bad of [{toString:null},["nested",{toString:false}]]){
    for(const status of [400,403,404,500]){
      for(const body of [
        {error:bad},
        {error:{message:bad}},
        {error:{message:"denied",reason:bad}},
        {error:{message:"PREMIUM_REQUIRED NO_ACTIVE_DEVICE",reason:bad}},
        {error_description:bad},
        {error:{message:"denied",toString:null}},
        {error:{message:bad,reason:"PREMIUM_REQUIRED"}},
        {error:{message:bad,reason:"NO_ACTIVE_DEVICE"}},
        {error:{message:"denied",reason:"other"},error_description:bad}
      ]){
        await check(["account"],"diagnostic:"+JSON.stringify({status,body}));
      }
    }
  }
  // Projecting a large response must retain the fallback object's toString.
  await check(["account"],"diagnostic:"+JSON.stringify({
    status:403,body:{extra:JSON.parse("[".repeat(540)+"0"+"]".repeat(540)),error:{message:"denied",toString:null}}
  }));
  // Only coerce a cursor or total when the client needs another page.
  // Text output also uses the total for the remaining-item hint.
  for(const bad of [{toString:null},["nested",{toString:false}]]){
    for(const flags of [[],["--json"],["--uris-only"]]){
      for(const limit of ["1","2"]){
        await check(["library","list","--type","artists","--limit",limit,...flags],
          "payload:"+JSON.stringify({artists:{items:[catalog.artist],cursors:{after:bad}}}));
        await check(["top","tracks","--limit",limit,...flags],
          "payload:"+JSON.stringify({items:[track],total:bad}));
      }
      await check(["top","tracks","--limit","51",...flags],
        "payload:"+JSON.stringify({items:Array(50).fill(track),total:bad}));
      await check(["playlist","items","spotify:playlist:pagefixture",...flags],
        "payload:"+JSON.stringify({items:[{track}],total:bad}));
    }
  }
  // Ownership checks need only the account ID, even when /me also returns links.
  for(const field of ["uri","external_urls","display_name"]){
    await check(["playlist","list","--owned","--json"],"identity:"+field);
    await check(["library","search","song","--type","tracks","--in-playlists","--json"],"identity:"+field);
  }
  // Check playlist identity, export formatting and the exact request
  // bodies sent back to the provider when a snapshot spans batches.
  {
    const mix="spotify:playlist:mix",song="spotify:track:song";
    for(const flags of [[],["--json"],["--uris-only"]]){
      for(const op of ["get","items"])for(const ref of [mix,"Mix"])
        await check(["playlist",op,ref,...flags],"split-playlist");
    }
    for(const fmt of ["json","csv","m3u"])await check(["playlist","export",mix,"--format",fmt],"split-playlist");
    for(const args of [["dedupe",mix],["dedupe",mix,"--dry-run"],["add",mix,"spotify:track:a�",song,"--skip-duplicates"],
        ["cover",mix],["update",mix,"--name","New"],["delete",mix,"--yes"]])
      await check(["playlist",...args],"split-playlist");
    for(const args of [["delete",mix],["replace",mix,song]])await check(["playlist",...args],"split-playlist","no\n");
    const songs=Array.from({length:101},(_,i)=>"spotify:track:t"+i);
    // Piped URIs may contain real NULs before a later receipt introduces
    // isolated UTF-16 units. The second batch must retain the original URI.
    await check(["playlist","remove",mix,"-"],"split-receipt",[...songs,"spotify:track:a\0d800"].join("\n"));
    await check(["playlist","add",mix,"-","--skip-duplicates"],"split-playlist","spotify:track:a\0d800\nspotify:track:b\0d800");
    for(const args of [["create","Mix"],["reorder",mix,"--from","1","--to","2"],["add",mix,...songs],
        ["replace",mix,...songs,"--yes"],["remove",mix,...songs]])await check(["playlist",...args],"split-receipt");
  }
  // Keep isolated code units distinct from replacement characters,
  // escaped text and literal NULs across provider pages.
  for(const flags of [[],["--json"],["--uris-only"]]){
    const split=(args:string[],row:unknown)=>check([...args,...flags],"payload:"+JSON.stringify(row));
    await split(["account"],{id:"owner\udfff",display_name:"Test\ud800",uri:"spotify:user:a\0d800",external_urls:{spotify:"https://site.test/💬"}});
    await split(["account"],{id:"fallback\ud800",display_name:""});
    for(const entry of Object.values(catalog) as any[]){
      const row={...entry,name:"Name\ud800",uri:entry.uri+"\udfff",id:"raw\0!\0d800",description:"\\ud800 🌼"};
      await split(["get",entry.uri],row);
      await split(["search","name","--type",entry.type],{[entry.type+"s"]:{items:[row]}});
    }
    for(const cmd of [["playlist","list","--owned"],["playlist","find","Mix"],["playlist","find","d800"],["playlist","find","�"],
      ["library","search","Split","--type","tracks","--in-playlists"],["library","search","�","--type","tracks"],["library","search","d800","--type","tracks"]])
      await check([...cmd,...flags],"utf16:catalog");
    await check(["search","two pages","--limit","11",...flags],"split-pages");
    const song={...track,name:"Title\ud800",artists:[{name:"Artist\udfff"}],uri:"spotify:track:abc\ud800"};
    await split(["top","tracks","--offset","3"],{items:[song]});
    await split(["album","tracks",track.album.uri],{items:[song]});
    await split(["library","list"],{items:[{track:song}]});
    await split(["library","list","--type","artists"],{artists:{items:[{...catalog.artist,name:"Name\ud800"}]}});
  }
  for(const flags of [[],["--json"],["--uris-only"]]){
    for(const cmd of [["player","devices"],["player","status"],["player","queue"],["history"]])
      await check([...cmd,...flags],"utf16:read");
    await check(["player","devices",...flags],"utf16:id");
  }
  for(const cmd of [["pause"],["transfer","desk"],["play","--device","office"],["play","--device","Desk�"]])
    await check(["player",...cmd],"utf16:read");
  await check(["player","pause"],"utf16:inactive");
  for(const cmd of [["pause"],["next"],["previous"],["play"],["seek","500"],["queue","add","spotify:track:song"],["volume","25"],["shuffle","on"],["repeat","track"],["transfer","Blue","--play"]])
    await check(["player",...cmd],"utf16:id");
  await check(["get",playlist.uri,"--json"],"large-nested");
  await check(["top","tracks","--json"],"large-nested");
  await check(["get",playlist.uri,"--json"],"large-catalog");
  await check(["top","tracks","--json"],"large-catalog");
  await check(["playlist","dedupe",playlist.uri],"playlist-pages");
  await check(["playlist","dedupe",playlist.uri],"playlist-pages-close");
  // Opaque provider metadata may occur on the page, on an item, or
  // on a nested artist, owner, album, device or playback context.
  for(const extra of ["[".repeat(620)+"1"+"]".repeat(620),'"\\udfff"']){
    const inspect=(args:string[],body:unknown)=>check([...args,"--json"],"json:"+
      JSON.stringify(body).replace(/\{"(?!name")/g,'{"metadata":'+extra+',"'));
    const kinds=Object.keys(catalog).filter(k=>k!=="chapter");
    for(const k of kinds){
      await inspect(["get",catalog[k].uri],catalog[k]);
      const row=k==="playlist"?playlist:{added_at:"2026",[k]:catalog[k]};
      const page={items:[k==="artist"?catalog.artist:row],total:1};
      await inspect(["library","list","--type",k+"s"],k==="artist"?{artists:page}:page);
    }
    await inspect(["search","song","--type",kinds.join(",")],
      Object.fromEntries(kinds.map(k=>[k+"s",{items:[catalog[k]]}])));
    for(const [group,child,k] of [["album","tracks","track"],["artist","albums","album"],
      ["show","episodes","episode"],["audiobook","chapters","chapter"]])
      await inspect([group,child,catalog[group].uri],{items:[catalog[k]],total:12});
    await inspect(["top","tracks"],{items:[track],total:1});
    await inspect(["top","artists"],{items:[catalog.artist],total:1});
    await inspect(["player","queue"],{currently_playing:episode,queue:[track,null,episode]});
    await inspect(["player","status"],{device:devices[0],item:track,is_playing:true,context,progress_ms:30});
    await inspect(["playlist","items","spotify:playlist:pagefixture"],{items:[{track,added_at:"2026",added_by:{id:"owner"}},{track:episode}],total:2});
    await inspect(["history"],{items:[{track,context,played_at:"2026-01-01T00:00:00Z"}]});
  }
  for(const suffix of ["deep","split"]){
    for(const flags of [[],["--json"]]){
      await check(["account",...flags],"extra:"+suffix);
      await check(["account",...flags],"extra:text:"+suffix);
      await check(["player","devices",...flags],"extra:"+suffix);
    }
    for(const args of [["player","pause","--device","Desk"],["library","save","spotify:track:song"],
      ["playlist","create","Demo"],["playlist","add","spotify:playlist:mix","spotify:track:song"],
      ["playlist","update","spotify:playlist:mix","--name","Demo"]])await check(args,"extra:"+suffix);
    await check(["account"],"extra:failure:"+suffix);
  }
  for(const args of [["playlist","create","Demo"],["library","save","spotify:track:song"],["player","pause"]])
    await check(args,"extra:large");
  for(const mode of ["message-number","message-split"])await check(["account"],mode);
  for(const action of [["pause"],["play","spotify:track:song"],["queue","add","spotify:episode:pod"]])
    await check(["player",...action],"overflow-retry");
  for(const ref of ["spotify:playlist:mix","spotify:local:mix","https://open.spotify.com/playlist/mix"])
    await check(["playlist","export",ref],"playlist-fallback");
  for(const mode of ["deep-error","deep-json","deep-text","overflow-meta-error","overflow-meta-json","overflow-meta-text"]){
    for(const flags of [[],["--json"]])await check(["account",...flags],mode);
  }
  await check(["account","--json"],"retry-headers");
  for(const mode of ["cut:200","cut:403","cut:429","cut:503","cut:200:chunked","cut:429:chunked"]){
    for(const args of [["account"],["library","save","spotify:track:song"],["player","pause"],
      ["player","queue","add","spotify:track:song","spotify:track:another"]])await check(args,mode);
  }
  for(const flags of [[],["--json"]]){
    for(const total of ["17","0",false,true,-1,3.5,"unknown",[5],{}]){
      await check(["top","tracks","--offset","1",...flags],"payload:"+JSON.stringify({total,items:[track]}));
    }
    await check(["library","list","--type","artists",...flags],"numeric-cursor");
    for(const scenario of ["string-total","changed-total"])await check(["top","tracks","--all",...flags],scenario);
  }
  await check(["library","list","--type","artists","--limit","4","--json"],"same-cursor");
  for(const kind of ["artists","tracks"])await check(["top",kind,"--range","bad","--limit","-1"]);
  await check(["history","--after","9".repeat(320)+"w"]);
  for(const large of ["9007199254740993","18446744073709551615","1"+"0".repeat(24),"9".repeat(320)]){
    await check(["top","tracks","--offset",large]);
    await check(["playlist","list","--limit",large,"--json"]);
    await check(["history","--limit",large]);
    await check(["search","q","--limit",large]);
    await check(["search","q","--offset",large]);
    await check(["player","volume",large]);
    await check(["player","seek",large]);
    await check(["player","play","--position",large]);
    await check(["player","play","--offset",large]);
    await check(["player","seek",large+":09"]);
    await check(["playlist","reorder","spotify:playlist:mix","--from",large,"--to","1"]);
  }
  await check(["account","--json"],"large-details");
  await check(["player","devices","--json"],"large-details");
  await checkValidation();
  for(const mode of malformedJson){
    await check(["account","--json"],mode);
    await check(["library","contains","spotify:track:song"],mode);
    await check(["player","pause"],mode);
  }
  for(const flags of [[],["--json"],["--uris-only"]]){
    for(const mode of ["","episode","ad","empty"])await check(["player","status",...flags],mode);
    for(const mode of ["","none"])await check(["player","devices",...flags],mode);
    await check(["player","queue",...flags]);
    await check(["history","--limit","55","--after","2025-01-01","--before","2026-01-01T00:00:00Z",...flags]);
  }
  await check(["library","list","--type","artists","--limit","10001","--uris-only"],"artist-cap");
  for(const type of ["artists","playlists"]){
    await check(["library","list","--type",type,"--limit","1","--json"],"overfull");
  }
  await check(["playlist","get","\uFEFFÉté"]);
  await check(["search","song","--type","\uFEFFtrack,\uFEFFalbum","--limit","\uFEFF2"]);
  await check(["history","--before","\uFEFF2025-01-01"]);
  for(const date of ["2024-01-02","2024-1-2","2024/01/02","01/02/2024","29 Feb 2024",
    "Thu, 01 Jan 1970","Dec 17 1995"]){
    await check(["history","--after",date+"-07:00"]);
    await check(["history","--before",date+",07:30+02:00","--json"]);
  }
  await check(["library","save","-"],"","\uFEFFspotify:track:song\r\n\uFEFFspotify:track:another\n");
  const actions=[
    ["seek","\uFEFF1:02"],["pause","--device","\uFEFFCafé"],["volume","\u008525"],
    ["play","\uFEFFspotify:track:song"],
    ["play"],["pause"],["next"],["previous"],["volume","0"],["volume","100"],["volume","25.5"],
    ["seek","1:3"],["seek","75000"],["shuffle","on"],["shuffle","off"],["repeat","track"],["repeat","context"],["repeat","off"],
    ["play","spotify:track:song","https://open.spotify.com/intl-fr/episode/pod?si=demo","--position","0:42"],
    ["play","--context","spotify:playlist:list","--offset","3","--device","cafe"],
    ["play","--context","spotify:album:demo","--offset","spotify:track:song"],
    ["queue","--profile","demo","add","spotify:track:demo","--device","phone1"],
    ["queue","--json","add","--profile=demo","spotify:episode:demo"],
    ["queue","add","spotify:episode:demo","spotify:track:demo","--device","phone1"],
    ["transfer","Office"],["transfer","other","--play"]
  ];
  for(const action of actions){
    await check(["player",...action]);
    await check(["player",...action],"","",true);
  }
  for(const name of ["Phone","Unknown","absent"," café ","speaker",""]){
    for(const op of ["pause","play"])await check(["player",op,"--device",name]);
    await check(["player","transfer",name]);
  }
  for(const scenario of ["premium","escaped-premium","escaped-device","inactive","none","failed-recheck","forbidden","device-failure","throttle","quota","retry"])await check(["player","pause"],scenario);
  for(const action of [["play","--position","bad"],["play","--offset","0"],["play","bad","--device","absent"],["play","--context","spotify:track:id"],
    ["queue","add","bad"],["queue","add","spotify:album:abc"],["seek","bad"],["volume","101"],["shuffle","yes"],["repeat","all"]])await check(["player",...action]);
  for(const input of ["","spotify:track:abc\n\nspotify:episode:xyz\n"]){
    await check(["player","queue","add","-"],"",input);
    await check(["player","play","-"],"",input);
  }
  const list="spotify:playlist:mix",song="spotify:track:song";
  for(const metadata of [{id:"mix"},{id:"mix",name:null},{id:"mix",name:42}]){
    for(const op of [["delete",list],["replace",list,song]])await check(["playlist",...op],"payload:"+JSON.stringify(metadata),"no\n");
  }
  for(const answer of ["","no\n"," YES \n","y\n"]){
    for(const op of [["delete",list],["replace",list,song]])await check(["playlist",...op],"",answer);
  }
  for(const flags of [[],["--json"],["--uris-only"]]){
    await check(["playlist","list","--owned",...flags],"nested");
    await check(["library","search","Test","--type","tracks","--in-playlists",...flags],"nested");
    await check(["account",...flags]);
    for(const k of Object.keys(catalog))await check(["get",catalog[k].uri,...flags]);
    // A detail response can contain its own items without being a result page.
    for(const kind of ["chapter","chapters","tracks"]){
      for(const row of [{...catalog.chapter,items:[track]}, {uri:["first","second"]},
          {uri:{type:"track"}}, {uri:false}, null]){
        await check(["get","0123456789abcd","--type",kind,...flags],"payload:"+JSON.stringify(row));
      }
    }
    // Bare IDs with plural resource names return the original provider item.
    for(const [kind,item] of Object.entries(catalog)){
      await check(["get"," 0123456789abcd ","--type",kind+"s",...flags],"payload:"+JSON.stringify(item));
    }
    const user={id:"0123456789abcd",uri:"spotify:user:0123456789abcd",display_name:"Test",followers:{total:42}};
    for(const kind of ["user","users","audio-features","Track"]){
      await check(["get",user.id,"--type",kind,...flags],"payload:"+JSON.stringify(user));
    }
    await check(["get",user.id,"--type","local",...flags]);
    await check(["get",user.uri,"--type","user",...flags]);
    await check(["get",user.id,"--type","user",...flags],"forbidden");
    await check(["get",song,"--type","tracks",...flags]);
    await check(["get","short","--type","tracks",...flags]);
    for(const k of ["tracks","albums","shows","episodes","artists","playlists","audiobooks"])await check(["library","list","--type",k,...flags]);
    for(const args of [
      ["search","Song name","--type","track,album,playlist,artist,episode,show,audiobook","--market","BE"],
      ["album","tracks",catalog.album.uri],["artist","albums",catalog.artist.uri,"--include","album,single"],
      ["show","episodes",catalog.show.uri],["audiobook","chapters",catalog.audiobook.uri],
      ["top","tracks","--range","short"],["top","artists","--range","LONG_TERM","--offset","1"],
      ["playlist","list"],["playlist","list","--owned"],["playlist","find","trip"],["playlist","get","ete"],
      ["playlist","items",list],["library","search","Test"],["library","search","song","--in-playlists"]
    ])await check([...args,...flags]);
  }
  for(const args of [
    ["search","Demo","--type","invalid"],["search","Music","--type","track, ,album","--json"],
    ["search","test","--type","track,track","--json"],["search","test","--limit","1x","--offset","0.1"],
    ["playlist","get"," spotify:playlist:mix "],["playlist","get"," https://open.spotify.com/playlist/missing "],
    ["playlist","get"," spotify:track:id "],["playlist","get","absent"],["playlist","get","spotify:track:id"],["playlist","get","spotify:playlist:missing"],
    ["playlist","export",list],["playlist","export",list,"--format","csv"],["playlist","export",list,"--format","m3u"],
    ["playlist","cover",list],["playlist","list","--collaborative"],["playlist","list","--limit","0"],
    ["library","list","--all","--limit","0"],["library","list","--offset","2x"]
  ])await check(args);
  // Compare the actual errors from Bun when a provider returns a malformed
  // collection. A playlist edit or device command must fail before writing.
  const payload=(args:string[],body:unknown)=>check(args,"payload:"+JSON.stringify(body));
  for(const flags of [[],["--json"],["--uris-only"]]){
    // Rendering a later result can fail after a heading and earlier rows
    // have already been printed. JSON and URI-only views skip text formatting.
    for(const genres of ["rock",{length:1},[""],[null,"pop"],[],null]){
      const artist={...catalog.artist,genres};
      await payload(["get",artist.uri,...flags],artist);
      await payload(["search","artist","--type","artist",...flags],{artists:{items:[catalog.artist,artist]}});
      await payload(["library","list","--type","artists",...flags],{artists:{items:[catalog.artist,artist]}});
    }
    for(const authors of ["writer",{},[null],[{name:"A"},null],[],null]){
      const book={...catalog.audiobook,authors};
      await payload(["search","book","--type","audiobook",...flags],{audiobooks:{items:[catalog.audiobook,book]}});
      await payload(["library","list","--type","audiobooks",...flags],{items:[catalog.audiobook,book]});
    }
    for(const user of [{},{id:"owner",uri:null,display_name:null},{display_name:"Name"},{id:17,display_name:42}]){
      await payload(["account",...flags],user);
    }
    for(const kind of Object.keys(catalog)){
      await payload(["get",catalog[kind].uri,...flags],{});
      await payload(["get",catalog[kind].uri,...flags],{name:null,uri:null,duration_ms:61500.5});
    }
    await payload(["player","queue",...flags],{currently_playing:{name:"No URI"},queue:[{}, {uri:""}, {uri:null}]});
    await payload(["player","devices",...flags],{devices:[{id:12,name:2,volume_percent:"20"}]});
    await payload(["get",song,...flags],{album:"album",artists:[{name:12},{name:null}]});
    await payload(["get","spotify:episode:pod",...flags],{show:1,resume_point:true});
    await payload(["search","song",...flags],{tracks:{items:[{name:"Local",uri:""}]}});
    await payload(["search","song",...flags],{tracks:{items:[{}, {name:"Local",uri:null,duration_ms:62500.5}]}});
    await payload(["library","list",...flags],{items:[{track:{}},{added_at:null,track:{name:"Two",uri:null}}]});
    await payload(["history",...flags],{items:[{track:{}},{played_at:null,track:{name:"Two",uri:null}}]});
    await payload(["playlist","items",list,...flags],{items:[{track:{}},{track:{name:"Two",uri:null}}]});
    await payload(["playlist","list","--collaborative",...flags],{items:[{name:"A",collaborative:1,uri:"spotify:playlist:a"}]});
    await payload(["playlist","find","abc",...flags],{items:[{}]});
    await payload(["library","search","song","--type","artists",...flags],{artists:{items:[{}]}});
    await payload(["library","search","test","--type","tracks",...flags],{items:[{track:{name:"test"}}]});
  }
  for(const flags of [[],["--json"],["--uris-only"]]){
    for(const changes of [{artists:[{name:12},{name:null}]},{album:{name:12}}]){
      const row={...track,...changes};
      await payload(["library","search","12","--type","tracks",...flags],{items:[{track:row}]});
      await payload(["get",song,...flags],row);
    }
    for(const description of [42,false,["text"],"Road"]){
      const page={items:[{...playlist,description}]};
      await payload(["library","search","road","--type","playlists",...flags],page);
      await payload(["playlist","find","road",...flags],page);
    }
    const metadata={...playlist,owner:{id:123},snapshot_id:12,items:{total:"7"}};
    await payload(["get",list,...flags],metadata);
    await payload(["playlist","list",...flags],{items:[metadata]});
    await payload(["get",catalog.album.uri,...flags],{...catalog.album,total_tracks:"9",release_date:2025});
    await payload(["get",catalog.artist.uri,...flags],{...catalog.artist,genres:["jazz",null,42]});
    await payload(["get",catalog.show.uri,...flags],{...catalog.show,publisher:23});
    await payload(["show","episodes",catalog.show.uri,...flags],{items:[0,-1,12500.5,"1000"].map(ms=>({...episode,resume_point:{resume_position_ms:ms}}))});
    for(const state of [
      {device:"legacy",context:true,item:track},
      {device:[],context:[],item:{uri:12,name:"Numeric"},progress_ms:1},
      {device:{id:0},context:{uri:123},item:{uri:false}},
      {item:{uri:null},context:{uri:false}},
    ])await payload(["player","status",...flags],state);
  }
  // Scan failures skip the rest of the affected playlist, preserving earlier hits.
  const unprintable={toString:null};
  for(const flags of [[],["--json"],["--uris-only"]]){
    // Text conversion can fail after earlier lines were printed. Structured
    // and URI-only views bypass the human-readable formatter.
    for(const field of [{name:unprintable},{artists:[{name:[unprintable]}]},{uri:unprintable}]){
      const bad={...track,...field};
      await payload(["player","status",...flags],{item:bad,progress_ms:1200});
      await payload(["player","queue",...flags],{currently_playing:bad,queue:[track]});
      await payload(["player","queue",...flags],{currently_playing:episode,queue:[track,bad]});
      await payload(["history",...flags],{items:[{track},{track:bad}]});
      await payload(["library","list",...flags],{items:[{track},{track:bad}]});
      await payload(["playlist","items","spotify:playlist:pagefixture",...flags],
        {items:[{track},{track:bad}],total:2});
    }
    for(const field of [{name:unprintable},{owner:{display_name:unprintable}},{uri:unprintable}]){
      await payload(["playlist","items",list,...flags],{...playlist,...field,items:[{track}]});
    }
    for(const field of [{repeat_state:unprintable},{context:{uri:[unprintable]}}]){
      await payload(["player","status",...flags],{item:episode,progress_ms:1200,...field});
    }
    await payload(["history",...flags],{items:[{track},{track,played_at:unprintable}]});
    await payload(["library","list",...flags],{items:[{track},{track,added_at:unprintable}]});
    const metadata:Record<string,object[]>={
      track:[{album:{name:unprintable}},{artists:[{name:unprintable}]}],
      album:[{release_date:unprintable},{total_tracks:unprintable}],
      artist:[{genres:["a",unprintable]},{genres:["a","b","c",unprintable]}],
      playlist:[{owner:{display_name:unprintable}},{items:{total:unprintable}},
        {snapshot_id:unprintable},{description:unprintable}],
      show:[{publisher:unprintable}],episode:[],audiobook:[{authors:[{name:unprintable}]}]
    };
    for(const [kind,fields] of Object.entries(metadata)){
      const good=catalog[kind];
      for(const field of [{name:unprintable},{uri:unprintable},...fields]){
        const bad={...good,...field};
        await payload(["get",good.uri,...flags],bad);
        await payload(["search","test","--type",kind,...flags],{[kind+"s"]:{items:[good,bad]}});
      }
    }
    for(const field of ["track","artist","album","name","id"]){
      await check(["library","search","Test","--type","","--in-playlists",...flags],"library-scan:"+field);
    }
    for(const type of ["track","album"]){
      for(const field of [{name:unprintable},{artists:[{name:unprintable}]},{album:{name:unprintable}}]){
        await payload(["library","search","Test","--type",type+"s",...flags],{items:[{[type]:{...catalog[type],...field}}]});
      }
    }
    for(const uri of [unprintable,["one","two"],null,undefined]){
      await payload(["library","search","Test","--type","tracks",...flags],{items:[{track:{...track,uri}}]});
    }
  }
  for(const uri of [unprintable,["one","two"],false,0,null,undefined]){
    const song={...track,uri};
    await payload(["top","tracks","--uris-only"],{items:[song]});
    await payload(["player","devices","--uris-only"],{devices:[{...devices[0],id:uri}]});
    await payload(["player","queue","--uris-only"],{currently_playing:song,queue:[song]});
    await payload(["history","--uris-only"],{items:[{track:song}]});
  }
  // A failed conversion of the target ID must stop before any playback request.
  for(const id of [unprintable,["desk",[unprintable]]]){
    const target={...devices[0],id};
    for(const action of [["play"],["play","--device","Café"],["pause"],["next"],["previous"],
      ["seek","20"],["volume","25"],["repeat","track"],["shuffle","on"],["queue","add",song,song]]){
      await payload(["player",...action],{devices:[target]});
    }
    await payload(["player","pause","--device","cafe"],{devices:[target,{name:"Cafe",id:"next"}]});
    await payload(["player","play","--position","bad"],{devices:[target]});
    // Transfer uses a JSON body. There is no query string conversion.
    await check(["player","transfer","Café"],"device-id:"+JSON.stringify(id));
  }
  for(const flags of [[],["--json"],["--uris-only"]]){
    for(const key of ["id","name","type","volume_percent"]){
      const target={...devices[0],[key]:unprintable};
      await payload(["player","devices",...flags],{devices:[devices[1],target]});
      await payload(["player","status",...flags],{device:target,item:track});
    }
  }
  await check(["player","pause"],"invalid-recheck");
  await check(["player","transfer","speaker"],"transfer-name");
  // A playlist ID is interpolated into a path, except for unfollow,
  // which sends the playlist URI in a query parameter.
  for(const id of [unprintable,[unprintable]]){
    for(const action of [["get",list],["items",list],["update",list,"--name","New"],
        ["add",list,song],["remove",list,song],["reorder",list,"--from","1","--to","2"],
        ["replace",list,song,"--yes"],["dedupe",list],["cover",list],["export",list]]){
      await payload(["playlist",...action],{...playlist,id});
    }
    await payload(["playlist","delete",list,"--yes"],{...playlist,uri:id});
    await payload(["playlist","add",list,song,"--position","0"],{...playlist,id});
    await payload(["playlist","reorder",list,"--from","0","--to","1"],{...playlist,id});
    await check(["playlist","replace",list,song],"payload:"+JSON.stringify({...playlist,id}),"no\n");
    await check(["playlist","delete",list],"payload:"+JSON.stringify({...playlist,uri:id}),"no\n");
    for(const action of [["delete",list],["replace",list,song]]){
      await check(["playlist",...action],"payload:"+JSON.stringify({...playlist,name:id}),"yes\n");
    }
    await payload(["playlist","get","cafe"],{items:[{name:"Café",uri:id},{name:"Cafe"}]});
  }
  for(const id of [null,12,false,["device"]]){
    await payload(["player","pause","--device","cafe"],{devices:[{name:"Café",id},{name:"Cafe",id:"next"}]});
    await payload(["playlist","get","cafe"],{items:[{name:"Café",uri:id},{name:"Cafe"}]});
  }
  // The export header and earlier tracks survive a later conversion failure.
  // CSV interpolates URIs, M3U logs them separately and JSON preserves the fields.
  for(const format of ["csv","m3u","json"]){
    for(const invalid of [unprintable,["nested",unprintable]]){
      for(const field of [
        {artists:[{name:invalid}]},{duration_ms:invalid},{uri:invalid},
        {name:invalid},{album:{name:invalid}},{name:null,uri:invalid},
        {artists:[{name:invalid}],name:42},{name:42,duration_ms:invalid},
      ])await payload(["playlist","export","spotify:playlist:pagefixture","--format",format],
        {items:[{track},{track:{...track,...field}},{track}]});
    }
  }
  for(const format of ["csv","m3u"]){
    for(const changes of [
      {artists:[{name:12},{name:null},{name:"A, B"}],duration_ms:"3500"},
      {name:42},{album:{name:42}},{duration_ms:"bad"},{duration_ms:1e28},
      {name:'Test "name"',album:{name:'A "quote"'},artists:[{name:'a "b"'}]},
    ])await payload(["playlist","export",list,"--format",format],{items:[{track},{track:{...track,...changes}}]});
  }
  for(const row of [{},{name:null},{name:42}]){
    await payload(["playlist","get","named playlist"],{items:[row]});
    await payload(["playlist","find","abc"],{items:[row]});
    await payload(["player","pause","--device","missing"],{devices:[row]});
  }
  for(const flags of [[true,false],[1,0],["yes",""],[{},null],{},false,27,"ok"]){
    await payload(["library","contains",song,"spotify:episode:other"],flags);
  }
  await check(["playlist","reorder",list,"--from","1","--to","2","--snapshot",""]);
  await check(["get",song,"--type","","--json"]);
  for(const format of ["csv","m3u"]){
    await payload(["playlist","export",list,"--format",format],{items:[{track:{...track,duration_ms:1555.5}},{track:{...track,duration_ms:-1700}}]});
    await payload(["playlist","export",list,"--format",format],{items:[{track:{artists:[]}}]});
  }
  for (const kind of ["tracks","albums","shows","episodes","audiobooks","artists","playlists"]) {
    for (const items of [{},[null],[{}],[{[kind.slice(0,-1)]:null}]])
      await payload(["library","list","--type",kind,"--json"],kind==="artists"?{artists:{items}}:{items});
  }
  for(const items of [{},[null],[{artists:[null]}],[{artists:{}}],[{duration_ms:12.5}]]){
    await payload(["search","x","--json"],{tracks:{items}});
    await payload(["top","tracks","--json"],{items});
    await payload(["album","tracks",catalog.album.uri,"--json"],{items});
    await payload(["history","--json"],{items});
    await payload(["player","queue","--json"],{queue:items});
    await payload(["playlist","items",list,"--json"],{items});
  }
  for (const devices of [{},[null]]) {
    await payload(["player","devices","--json"],{devices});
    await payload(["player","pause"],{devices});
  }
  await check(["playlist","dedupe",list],"late-invalid");
  await check(["playlist","add",list,"spotify:track:new","--skip-duplicates"],"late-invalid");
  for (const items of [{},[null],[{track:{artists:[null]}}]])
    await payload(["playlist","dedupe",list],{items});
  for (const value of [{artists:[null]},{artists:{}},{duration_ms:27.5}]){
    await payload(["get",song,"--json"],value);
    await payload(["player","status","--json"],{item:value});
    await payload(["history","--json"],{items:[{track:value}]});
  }
  await payload(["library","list","--type","audiobooks","--json"],{items:[catalog.audiobook]});
  await payload(["library","list","--type","audiobooks","--json"],{items:[{audiobook:catalog.audiobook}]});
  await payload(["library","list","--type","albums","--json"],{items:[{album:catalog.album}]});
  await check(["search","Song","--limit","24","--json"],"pages");
  await check(["playlist","items",list],"no-items");
  await check(["playlist","update",list,"--name","New"],"updated");
  const dir=mkdtempSync("/tmp/sp-test-"),cover=dir+"/cover.jpg";
  writeFileSync(cover,Buffer.from([1,2,3]));
  for(const art of [null,{},{items:[]},42,false,"art",[null],[{url:"first",width:20},null],[{}, {width:0,height:false,url:null}]])
    await check(["playlist","cover",list],"art:"+JSON.stringify(art));
  for(const key of ["width","height","url"]){
    for(const bad of [unprintable,[unprintable]]){
      const art=[{url:"first",width:20},{url:"second",[key]:bad},{url:"last"}];
      await check(["playlist","cover",list],"art:"+JSON.stringify(art));
    }
  }
  const invalidUrls=["relative.jpg","/image","  ","https://","https://bad host/","http://127.0.0.1:99999",1,true,[],{},["invalid"],unprintable];
  for(const art of [null,{0:{url:"relative.jpg"}},{1:{url:images.url.origin+"/smaller"}},[null],[{}],[{url:false}],[{url:""},{url:"later"}],
    ...invalidUrls.map(url=>[{url},{url:images.url.origin+"/smaller"}])]){
    await check(["playlist","cover",list,"--output",dir+"/download.jpg"],"art:"+JSON.stringify(art),"",true);
  }
  for(const scenario of ["cover-deep","cover-large"]){
    await check(["playlist","cover",list],scenario);
    await check(["playlist","cover",list,"--output",dir+"/download.jpg"],scenario,"",true);
  }
  for(const mode of ["cover","indexed-cover","redirect","cover-cross","cover-chain","expired","no-cover","cover-refused","cover-reset","cover-cut","cover-loop"])await check(["playlist","cover",list,"--output",dir+"/download.jpg"],mode,"",true);
  await check(["playlist","cover",list,"--output",dir+"/absent/cover.jpg"],"missing-parent");
  // A complete padded member cannot compensate for missing HTTP bytes.
  for(const codec of ["gzip","deflate"])for(const framing of ["length","chunked"])
    await check(["playlist","cover",list,"--output",dir+"/download.jpg"],"cover-cut:"+codec+":"+framing,"",true);
  for(const codec of Object.keys(codecs)){
    for(const variant of ["normal","upper","empty","broken",...["gzip","zstd"].includes(codec)?["joined"]:[],
      ...["gzip","deflate"].includes(codec)?["padded"]:[],...codec==="deflate"?["tail"]:[]]){
      await check(["playlist","cover",list,"--output",dir+"/download.jpg"],"compressed/"+codec+"/"+variant,"",true);
    }
  }
  for(const file of [dir+"/missing.jpg",cover+"/not-a-directory.jpg",dir+"/"+"x".repeat(256)])
    await check(["playlist","cover",list,"--set",file]);
  await check(["playlist","cover",list,"--set",dir]);
  await check(["playlist","cover",list,"--set",""]);
  await check(["playlist","cover",list,"--output",""]);
  for(const flags of [[],["--json"],["--uris-only"]])await check(["player","devices",...flags],"legacy-device");
  for(const op of ["play","pause","next"])await check(["player",op],"active-device");
  await check(["player","status","--json"],'json:\ufeff{"is_playing":true,"progress_ms":100}');
  for(const flags of [[],["--json"],["--uris-only"]]){
    await check(["player","queue",...flags],"json:"+JSON.stringify({currently_playing:false,queue:[null,track,false,episode,0]}));
    await check(["player","status",...flags],"json:"+JSON.stringify({repeat_state:false,item:null}));
  }
  for(const size of [256*1024,256*1024+1]){
    const path=dir+"/boundary.jpg";
    writeFileSync(path,Buffer.alloc(size,0xff));
    await check(["playlist","cover",list,"--set",path,"--output",dir+"/ignored.jpg"],"upload");
  }
  for(const state of [false,{is_playing:1,shuffle_state:1,device:{name:"Office",is_active:1},item:null}])
    await check(["player","status","--json"],"json:"+JSON.stringify(state));
  for(const args of [
    ["create","Mix"],["create","Mix","--public","--collaborative","--description","test"],
    ["update",list],["update",list,"--name","Test","--public","--private"],
    ["update",list,"--no-collaborative"],["update",list,"--collaborative","--public"],
    ["add",list,song,"--skip-duplicates"],["add",list,song,"--position","2"],
    ["remove",list,song,"--snapshot","s1"],["reorder",list,"--from","3","--to","1","--snapshot","s1"],
    ["replace",list,song,"--yes"],["dedupe",list,"--dry-run"],["dedupe",list],["delete",list,"--yes"],
    ["cover",list,"--set",cover]
  ]){
    await check(["playlist",...args]);
    await check(["playlist",...args],"","",true);
  }
  for(const status of [301,302,303,307,308]){
    const scenario="move-"+status;
    for(const args of [["account","--json"],["player","next"],["player","play",song],
      ["playlist","add",list,song],["playlist","remove",list,song],["playlist","cover",list,"--set",cover]])
      await check(args,scenario);
  }
  for(const scenario of ["large-quota","large-throttle"])
    await check(["library","save",song],scenario);
  for(const scenario of ["oversized-premium","oversized-device","oversized-denial","oversized-premium-detail","oversized-device-detail"])
    await check(["player","pause"],scenario);
  for(const scenario of ["move-cross","move-loop","move-retry","move-failed","large-quota","large-error","invalid-utf8"])
    await check(["account","--json"],scenario);
  rmSync(dir,{recursive:true,force:true});
  for(const time of [
    "Sun, 01 Mar 2026 10:30 (local) GMT","2026-03-01 10:30 PM (office) +0100",
    "2026-03-01 (office (EU)) 10:30","2026-03-01 10:30(office)","2026-03-01T10:30:00Z (UTC)",
    "2026-03-01 10:30:15.5PM","2026-03-01 10:30:15.5PST","2026-03-01 10:30:15.512pm+05:30",
    "2026-03-01 10:30:15.5GMT+2","10:30:15.5PM 2026-03-01","2026-03-01 10:30:15PM",
    "2026-03-01T10:30:15.5PM","2026-03-01 10:30:15.5pmZ","2026-03-01 10:30:15.5unknown",
    "2026-03-01T10:00:00.001Z","2026-03-01T10:00:00.009Z","2026-03-01T10:00:00.010Z",
    "2026-03-01T10:00:00.029Z","2026-03-01T10:00:00.123999Z","2026-03-01T10:00:00.9999999Z",
    "2026-03-01T10:00:00.0000000001Z","2026-03-01T24:00:00.0001Z","2026-03-01T00:00:00.Z",
    "2026-03-01T10:00:00+24:00","2026-03-01T10:00:00+23:59","2026-03-01T10:00:00+14:30",
    "2026-03-01T10:00:00-0030","2026-03-01T10:00:00+00:60","2026-03-01T10:00:00+00:99",
    "2026-03-01T10:00:00+000","2026-03-01T10:00:00+5:30","2026-03-01T10:00:00+05",
    "2026-03-01 10:00:00.999 UTC","2026-03-01 10:00:00.999 GMT+0100","2026-03-01 10:00:00.123456 +0000",
    "Sun, 01 Mar 2026 10:00:00.123 GMT","2026-03-01 10:00:00.123456 UTC","2026-03-01 10:00:00.0001+01",
    "2026-03-01 10:00:00 Europe/Brussels","2026-03-01 10:00:00 CET","2026-03-01 10:00:00 BST",
    "2026-03-01 10:00:00 EST","2026-03-01 10:00:00 PDT","2026-03-01 10:00:00 UTC+05:30",
    "2026-03-01 09:05 GMT +0530","2026-03-01 09:05 UTC -07:30","2026-03-01 09:05 UT+02",
    "2026-03-01 09:05 PST+02","2026-03-01 09:05 EDT -0400","2026-03-01 09:05 -0500 PST",
    "2026-03-01 09:05 GMT+02:00 UTC","2026-03-01 09:05 GMT +01:60","2026-03-01 09:05 XYZ +02",
    "2026-03-01 09:05 CET+02","2026-03-01 09:05 GMT +0200 (CEST)",
    "03/14/2020, 9:17:12 AM","January 2, 2020, 10:34 AM","01-Jan-2020","Jan-02-2020","02-January-2020",
    "2020/01/01 04:30:00+0100","1/2/2020 04:30:12Z","2020-01-02 10:34:12+01","2020-01-02 10:34:12-05",
    "2020-01-02 10:34:12+24","2020-01-02 10:34:12+01:60","2020-01-02 10:34:12+530",
    "2020-01-02 10:34:12 GMT-330","2020-01-02 10:34:12+0160","01.02.2020","2020.01.02",
    "03/14/26","January 2, 2020 10:34:12 GMT","2020-01-02 01:34:12 GMT+05:30",
    "Thu Jan 02 2020 10:00:00 GMT+0100 (Central European Standard Time)","20-01-02","2020-01-01 01:59:60",
    "02:15 2026-03-29","02:15 2026-10-25","7:00 PM 2026-03-01","03:24:00 17 Dec 1995",
    "14:31 GMT+1 2026-03-01","11:45:10Z 03/01/2026","7:00 2026-03-01 10:00",
    "2026-03-29T02:00","2026-03-29T03:00","2026-10-25T02:00","2026-10-25T03:00","2026-10-25T03:00:00.999",
    "2025-03-30T02:15","2025-10-26T02:15","2025-03-30T01:15Z","2025-10-26T02:15+01:00",
    "2025-02-01T10:20+01","2025-02-01T10:20:60Z","2025-02-01T24:01Z","2025-02-01T10:20:30.123456Z",
    "2026-03-01T 1:02Z","2026-03-01T13: 1","2026-03-01T13:02: 3+01:30",
    "2026-03-04 10:20:30:5","2026-03-04 10:20:30.5","2026-03-04 10:20:30:999+01:30",
    "2026-03-04 10:20:30:1000","04 Mar 2026 10:20:30:009 PM GMT","2026-03-04T10:20:30:005Z",
    "2026-03-04 10::30","2026-03-04 10:20:","2026-03-04 10: 20: 30: 9",
    "2026-03-01 -0800","2026-03-01 GMT +0200","01 Mar 2026 10:60","1 MarchT02:30",
    "03/01 10:60","1 March 10:00:60","03/01 10:00:00:1000",
    "2026-03-01T24:00:00.0000000001Z","2026-03-01T24:00:00.0000000000Z",
    "2025","2025-02","2025-02-01T10:20","2025-02-01T10:20Z","2025-02-01T10:20:30","2025-02-01 10:20:30","2025-02-01T10:20:30+0100","2025-02-01T10:20:30.987+01:00","2025-02-01T24:00:00Z","2025-02-30","  invalid  ","+1h","Wed, 01 Jan 2025 00:00:00 GMT"]){
    await check(["history","--after",time,"--json"]);
  }
  for(const args of [["account"],["library","list"],["history"],["playlist","items",list]]){
    await check([...args,"--json"],"sparse");
  }
  for(const scenario of ["refused","reset","bom-error","numeric","list-error","fallback","bad-query","allowlist","reason-only","unsupported","empty","throttle"]){
    await check(["search","a * ~ & + café","--market","BE"],scenario);
  }
  await check(["library","save",song],"accepted-text");
  await check(["player","status","--json"],"json:");
  await check(["library","save",song],"json:");
  for(const ref of ["spotify:track:foo-bar","spotify:track:foo_bar","https://open.spotify.com/intl-be/track/foo-bar","spotify:track:abc.xyz"]){
    await check(["get",ref,"--json"]);
    await check(["library","contains",ref]);
  }
  for(const metadata of [{},{uri:null},{uri:42},{uri:["mix","part"]},{uri:false},{uri:"spotify:playlist:mix"}]){
    for(const args of [["update",list,"--name","New"],["delete",list,"--yes"]]){
      await check(["playlist",...args],"playlist-data:"+JSON.stringify(metadata));
    }
  }
  for(const flags of [["--dry-run"],[]])await check(["playlist","dedupe",list,...flags],"numeric-uris");
  const originals=Array.from({length:101},(_,i)=>"spotify:track:original"+i);
  for(const uris of [
    [...originals,...originals],
    [1,"1",1,"1",true,true,0,0,false,false,null,null,"","",["a"],["a"],{},{}],
    [song,song,42,42,42,"42"],Array(105).fill(17)
  ]){
    await check(["playlist","add",list,song,"spotify:track:new","--skip-duplicates"],"playlist-data:"+JSON.stringify({uris}));
    for(const flags of [[],["--dry-run"]]){
      await check(["playlist","dedupe",list,...flags],"playlist-data:"+JSON.stringify({uris}));
    }
  }
  const batch=Array.from({length:105},(_,i)=>"spotify:track:t"+i);
  for(const scenario of ["batch:empty","batch:failed","batch:success","batch:deep","batch:malformed","batch:large"]){
    for(const op of ["add","remove","replace"])
      await check(["playlist",op,list,...batch,...batch,...(op==="replace"?["--yes"]:[])],scenario);
  }
  for(const id of ["Café + A!~*()' & ?","blue�","blue\0d800",42,0,false,null]){
    for(const args of [["pause"],["next"],["previous"],["play"],["seek","123"],["queue","add",song],["transfer","Café"],["play","--device","Café"]])
      await check(["player",...args],"device-id:"+JSON.stringify(id));
  }
  // An object with a shadowed toString can be passed back as JSON in the
  // next batch, but the CLI cannot interpolate it into a success message.
  for(const payload of [{name:unprintable},{uri:[unprintable]},{snapshot_id:unprintable},
      {snapshot_id:["rev",unprintable]},{},{snapshot_id:null},{snapshot_id:37},{snapshot_id:"rev"},{snapshot_id:false},{snapshot_id:["a","b"]},{name:null,uri:42},null]){
    for(const args of [
      ["create","Mix"],["add",list,song],["remove",list,...batch,"--snapshot","s1"],
      ["reorder",list,"--from","1","--to","2"],["replace",list,song,"--yes"],
      ["replace",list,...batch,"--yes"],["dedupe",list]
    ])await check(["playlist",...args],"write:"+JSON.stringify(payload));
  }
  for(const id of ["song:version","a b","a+b","été","demo%20song","a/b","a?b#c","song\nline","song\u2028line","id&x=y"]){
    const ref="spotify:track:"+id;
    for(const args of [["library","contains",ref],["player","play",ref],["player","queue","add",ref],
      ["playlist","add",list,ref],["player","play","--context","spotify:album:"+id,"--offset",ref]])
      await check(args);
    if(!/[/?#]/.test(id))await check(["get",ref,"--json"]);
  }
  for(const id of ["a+b","été","demo%20song","a%2Fb"]){
    const base="https://open.spotify.com/intl-be/";
    await check(["get",base+"track/"+id+"?si=demo","--json"]);
    await check(["playlist","get",base+"playlist/"+id]);
    await check(["library","save",base+"episode/"+id]);
  }
  for(const position of ["2","18446744073709551615"])await check(["playlist","add",list,...batch,"--position",position]);
  for(const op of ["save","remove","contains"])await check(["library",op,...batch]);
  await check(["library","contains",...batch],"fail-later");
  for(const op of ["add","remove","replace"])await check(["playlist",op,list,...batch,...(op==="replace"?["--yes"]:[])]);
  assert.equal(failures,0);
  console.log("Matched "+count+" Spotify validation and command cases against Bun");
}finally{broken.stop();images.stop(true);reset.stop(true);server.stop(true)}
