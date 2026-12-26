import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/nested-options-");
const profiles=["spotify","gmail"].flatMap(service=>["work","other","add","delete"].map(name=>({
  service,name,readOnly:true,hasCredentials:true
})));
let calls:string[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const path=new URL(req.url).pathname;
  if(path==="/v1/profiles")return Response.json({profiles,canManageProfiles:false});
  calls.push([req.method,path,req.headers.get("x-agentio-command")].join(" "));
  return Response.json({code:"PERMISSION_DENIED",error:"Fixture denied"},{status:403});
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:server.url.origin,kid:"test"})).toString("base64url")+".demo";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_PLUGIN_PATHS:"",AGENTIO_TOKEN:token,NODE_ENV:"test"};
async function run(binary:string[],args:string[]){
  calls=[];
  const child=Bun.spawn([...binary,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert.notEqual(code,null);
  return {code,out,err,calls};
}
let count=0,failed=0;
try{
  for(const [parent,child,item,option] of [
    ["spotify player queue","add","spotify:track:demo","--json"],
    ["gmail draft","delete","demo","--subject example"]
  ]){
    for(const tail of [
      "--profile work @ #","--profile=work @ #","@ # --profile work","--profile other @ --profile work #",
      "--profile @ @ #","--profile work @ # #","--profile work @","--profile work @ --help",
      "--profile work --help @","--profile work @ # --unknown","--profile work @ # --profle work",
      "--profile work @ # --profile","--profile work @ -- --profile other","--profile work -- @ #",
      "--profile work # @","--profile @ #","--profile work @ --profile=other #",
      "% --profile work @ #","--profile work @ # %","@ % --profile work #","--profile work @ % --help",
      "--profile work @ --device speaker #","--profile work --device speaker @ #",
      "--profile work @ # --device --profile other","--profile work @ --device=add #",
      "--profile work @ --device --json #","@ # --profile work --subjec test",
      "--profile work @ --html #","--profile work @ # --body","--profile work @ # --body --help",
      "--profile work @ # --profile other --profile work","--profile work @ --profile add #",
      "--profile work @ -- --help","--profile work @ # --device=--profile",
      "--profile work @ # --profile --help","--profile work @ --device --help #",
      "--profile work @ # --uris-only","--profile work @ # --json","--profile work @ # --json --help"
    ]){
      const args=(parent+" "+tail.replaceAll("@",child).replaceAll("#",item).replace("%",option)).split(" ");
      const expected=await run(["bun","../src/index.ts"],args),actual=await run(["./target/release/agentio"],args);
      if(tail==="--profile work @ #" || tail==="--profile other @ --profile work #"){
        const service=parent.split(" ")[0];
        assert.deepEqual(expected.calls,[`POST /v1/profiles/${service}/work/credentials ${parent} ${child}`]);
      }
      count++;
      try{assert.deepEqual(actual,expected)}
      catch{
        failed++;
        const brief=(r:typeof actual)=>[r.code,r.out.slice(0,55),r.err.slice(0,90),r.calls];
        console.error(args.join(" "),JSON.stringify(brief(expected)),JSON.stringify(brief(actual)));
      }
    }
  }
  assert.equal(failed,0);
  console.log(count+" nested Gmail draft and Spotify queue option comparisons passed");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
