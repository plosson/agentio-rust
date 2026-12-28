// Feed a previous Rust updater the actual distribution files over loopback.
// Run only in the upgrade-test Docker stage with the network disabled.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const previous=process.env.RUST_TEST_BIN!;
const home=mkdtempSync("/tmp/agentio-upgrade-");
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_NO_AUTO_UPDATE:"1",
  AGENTIO_TOKEN:"",GITHUB_TOKEN:"",GH_TOKEN:"",AGENTIO_PASSPHRASE:"disposable upgrade fixture"};
const platform="linux-"+process.arch;
const version=Bun.TOML.parse(readFileSync("Cargo.toml","utf8")).package.version;
const old=Bun.TOML.parse(readFileSync("/tmp/previous/Cargo.toml","utf8")).package.version;
const tag="v"+version;
const repo="plosson/agentio-rust/releases";
const prefix="/github.com/"+repo;
const download=prefix+"/download/"+tag+"/";
const names=["agentio","agentio-session"];
const assets=names.map(bin=>{
  const name=bin+"-"+platform;
  const digest=createHash("sha256").update(readFileSync("/dist/"+name)).digest("hex");
  writeFileSync(home+"/"+bin,"original "+bin,{mode:0o755});
  return {name,digest:"sha256:"+digest,browser_download_url:"https:/"+download+name};
});
const requests:string[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const path=new URL(req.url).pathname;
  requests.push(path);
  if(path===prefix+"/latest")return Response.redirect("https:/"+prefix+"/tag/"+tag,302);
  if(path==="/api.github.com/repos/"+repo+"/tags/"+tag)return Response.json({tag_name:tag,assets});
  const file=assets.find(a=>path===download+a.name);
  return file?new Response(Bun.file("/dist/"+file.name)):new Response(null,{status:404});
}});
async function update(...flags:string[]){
  const child=Bun.spawn([previous,"--exact","update::comparison::fixture","--ignored","--nocapture"],{
    env:{...env,UPDATE_FIXTURE:server.url.origin,UPDATE_TEST_EXE:home+"/agentio",
      UPDATE_ARGS:JSON.stringify(["update",...flags])},
    stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:60000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert.equal(code,0,err);
  return out.split("BEGIN OUTPUT\n")[1];
}
try{
  assert.deepEqual(JSON.parse(await update("--check","--json")),
    {v:1,event:"version",current:old,latest:version,updateAvailable:true});
  assert.deepEqual(requests,[prefix+"/latest"]);
  for(const name of names)assert.equal(readFileSync(home+"/"+name,"utf8"),"original "+name);
  assert((await update("--yes")).includes("Successfully updated to version "+version));
  assert.deepEqual(requests.slice(1),[prefix+"/latest","/api.github.com/repos/"+repo+"/tags/"+tag,...assets.map(a=>download+a.name)]);
  for(const name of names){
    const path=home+"/"+name;
    assert(readFileSync(path).equals(readFileSync("/dist/"+name+"-"+platform)));
    const probe=Bun.spawnSync([path,"--version"],{env,stdin:"ignore",timeout:10000});
    assert.equal(probe.exitCode,0);
    assert.equal(probe.stdout.toString().trim(),version);
  }
  console.log("Verified "+old+" updater discovery and paired upgrade to "+version+" on "+platform);
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
