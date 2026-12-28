import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";
import catalog from "../catalog.json";

const list="spotify:playlist:mix",song="spotify:track:song",episode="spotify:episode:pod";
const reads=[
  ["account","--json"],["search","Test","--type","track,album,artist","--market","BE","--json"],
  ["get",song],["album","tracks","spotify:album:album"],["artist","albums","spotify:artist:artist"],
  ["show","episodes","spotify:show:show"],["audiobook","chapters","spotify:audiobook:book"],
  ["playlist","list","--owned"],["playlist","find","ete"],["playlist","get","ete","--json"],
  ["playlist","items",list,"--uris-only"],["playlist","cover",list],["playlist","export",list,"--format","csv"],
  ["library","list","--type","artists","--all"],["library","search","Test","--in-playlists","--json"],
  ["library","contains",song,episode],["history","--after","2025-01-01","--json"],
  ["top","tracks","--range","short"],["top","artists","--offset","1"],
  ["player","status","--json"],["player","devices"],["player","queue","--uris-only"]
];
const writes=[
  ["playlist","create","New mix","--description","Été"],["playlist","update",list,"--name","New"],
  ["playlist","add",list,song,"spotify:track:new","--skip-duplicates"],
  ["playlist","remove",list,song,"--snapshot","s1"],["playlist","reorder",list,"--from","1","--to","2"],
  ["playlist","replace",list,song,episode,"--yes"],["playlist","dedupe",list],["playlist","delete",list,"--yes"],
  ["library","save",song,episode],["library","remove",song,episode],
  ["player","play","--context",list,"--offset","2","--position","0:42","--device","cafe"],
  ["player","pause"],["player","next"],["player","previous"],["player","seek","1:02"],
  ["player","volume","25"],["player","shuffle","on"],["player","repeat","track"],
  ["player","queue","add",song,episode,"--device","phone1"],["player","transfer","Office","--play"]
];

export async function compareSpotifyProfiles(origin:string,calls:any[],https:boolean,setMode:(scenario:string)=>void){
  assert(existsSync("/.dockerenv")&&(https||process.env.RUST_TEST_BIN));
  const names=catalog.docs.commands.filter(c=>c.group==="service"&&c.command.startsWith("agentio spotify ")).map(c=>c.command).sort((a,b)=>b.length-a.length);
  assert.deepEqual([...reads,...writes].map(args=>names.find(n=>("agentio spotify "+args.join(" ")+" ").startsWith(n+" "))).sort(),names.sort());
  const phrase="temporary Spotify profiles";
  const profiles=[{name:"reader",readOnly:true},{name:"writer",readOnly:false}];
  const credentials=Object.fromEntries(profiles.map(({name,readOnly})=>[name,{
    readOnly,clientId:"test",userId:"owner",accessToken:"fixture-"+name,scopes:["user-read-private"],
    expiryDate:Date.now()+3600000,authorizedAt:new Date().toISOString()
  }]));
  const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{spotify:profiles}},credentials:{spotify:credentials}}),phrase);
  let count=0,restrictedChecks=0;
  for(const daemon of [null,["bun","../src/index.ts"],["./target/release/agentio"]]){
    const home=mkdtempSync("/tmp/spotify-profiles-"),vault=home+"/vault.enc";
    writeFileSync(vault,seed,{mode:0o600});
    writeFileSync(home+"/vault.path",vault);
    const owner={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
      NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",TZ:"UTC"};
    async function exercise(base=""){
      const url=base?new URL(base).origin:"";
      const grant=(name:string,...flags:string[])=>{
        if(!daemon)return "";
        const key=Bun.spawnSync([...daemon,"key","create",name,"--url",url,"--profiles","spotify/reader,spotify/writer",
          "--requests-per-minute","unlimited",...flags],{env:owner,stdin:"ignore",timeout:12000});
        assert.equal(key.exitCode,0,key.stderr.toString());
        const value=key.stdout.toString().trim();
        assert(value);
        return value;
      };
      const token=grant("profiles"),restricted=grant("restricted","--read-only");
      const client=daemon?{...owner,HOME:home+"/client",AGENTIO_HOME:home+"/client",AGENTIO_PASSPHRASE:""}:owner;
      const cover=home+"/cover.jpg";
      writeFileSync(cover,Buffer.from([255,216,1,0,254,255,217]));
      async function check(step:string[],profile:string,action:"read"|"write"|"deny"|"diagnostic",key=token){
        const args=["spotify",...step,"--profile",profile];
        const description=args.join(" ")+" ("+(daemon?.[0]??"local")+", "+action+")";
        async function invoke(native:boolean){
          calls.length=0;
          const cmd=https?[...native?["./target/release/agentio"]:["bun","../src/index.ts"],...args]:
            native?[process.env.RUST_TEST_BIN!,"--exact","spotify::auth::tests::cli","--ignored","--nocapture"]:
            ["bun","--preload","./tests/spotify-auth-preload.ts","../src/index.ts",...args];
          const env=https?{...client,AGENTIO_TOKEN:key}:{...client,AGENTIO_TOKEN:key,SPOTIFY_ARGS:JSON.stringify(args),SPOTIFY_AUTH_FIXTURE:origin+(native?"/v1":""),
            SPOTIFY_HUB_FIXTURE:url,SPOTIFY_CATALOG_FIXTURE:"1"};
          const child=Bun.spawn(cmd,{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
          const [code,stdout,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
          const out=native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
          assert(!child.signalCode&&typeof out==="string"&&!(out+err).includes("fixture-")&&!(key&&(out+err).includes(key)));
          assert.equal(code===0,action==="read"||action==="write",description+" "+out+err);
          const requests=calls.splice(0);
          for(const row of requests)assert.equal(row.auth,"Bearer fixture-"+profile);
          const changes=requests.filter(r=>r.method!=="GET");
          if(action==="diagnostic"){
            assert.equal(requests.length,1);
            assert.match(out+err,/No default value/);
          }
          if(action==="deny")assert.match(out+err,/read.only/i);
          else assert(requests.length>0,description);
          assert.equal(changes.length,action==="write"?(step[1]==="queue"?2:1):0,description);
          return {code,out,err,requests};
        }
        // The reference checks the OAuth credential's readOnly flag only.
        // Rust also honors a read-only hub key on a writable profile.
        if(action==="deny"&&key&&key===restricted){
          await invoke(true);
          restrictedChecks++;
        }else{
          const reference=await invoke(false);
          assert.deepEqual(await invoke(true),reference,description);
          count++;
        }
      }
      for(const [status,error] of [
        [400,{message:["nested",{toString:null}]}],
        [403,{message:"denied",reason:{toString:null}}]
      ] as const){
        setMode("diagnostic:"+JSON.stringify({status,body:{error}}));
        for(const flags of [[],["--json"]])await check(["account",...flags],"reader","diagnostic");
      }
      for(const flags of ['[1e400,1e-400]','["\\ud800",false]', '[{"extra":'+"[".repeat(540)+"0"+"]".repeat(540)+'},null]']){
        setMode("json:"+flags);
        await check(["library","contains",song,episode],"reader","read");
      }
      setMode("");
      for(const row of reads){
        await check(row,"reader","read");
        if(restricted)await check(row,"writer","read",restricted);
      }
      for(const row of [...writes,["playlist","cover",list,"--set",cover]]){
        await check(row,"writer","write");
        await check(row,"reader","deny");
        if(restricted)await check(row,"writer","deny",restricted);
      }
      assert(!existsSync(home+"/client/vault.path"));
    }
    try{
      if(daemon)await withDashboard(daemon,exercise,owner);
      else await exercise();
    }finally{rmSync(home,{recursive:true,force:true})}
  }
  assert.equal(restrictedChecks,42);
  console.log("Verified",restrictedChecks,"Rust read-only key denials across both hubs");
  console.log("Matched",count,"Spotify comparisons covering all 42 commands locally and through both vault hubs");
}
