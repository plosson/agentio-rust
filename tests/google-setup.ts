import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/google-setup-");
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:"Google test passphrase",
  AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"fixture",
  AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
function denied(cmd:string[],args:string[]){
  const child=Bun.spawnSync([...cmd,...args],{env,timeout:6000,
    stdin:Buffer.from("http://localhost/?error=access_denied\n")});
  const err=child.stderr.toString();
  const link=err.match(/https:\/\/accounts.google.com\/[^\s]+/)?.[0];
  assert(link,args.join(" ")+" did not enter OAuth");
  const url=new URL(link);
  const redirect=new URL(url.searchParams.get("redirect_uri")!);
  assert.equal(redirect.href,"http://localhost:3000/callback");
  assert(url.searchParams.has("client_id"));
  for(const key of ["client_id","state","redirect_uri"])url.searchParams.delete(key);
  assert(err.includes("access_denied"));
  return {status:child.exitCode,out:child.stdout.toString(),err:err.replace(link,"AUTH-URL"),
    path:url.origin+url.pathname,query:[...url.searchParams].sort()};
}
// Readline enables editing based on stderr even when stdin is a pipe.
function pipedTerminal(cmd:string[],edit:string){
  const before=readFileSync(home+"/vault.enc");
  writeFileSync(home+"/input","http://localhost/?error="+edit+"&code=private-fixture\n");
  const command='cat "$HOME/input" | timeout 6 '+cmd.join(" ")+" gmail profile add --profile demo";
  const child=Bun.spawnSync(["script","-qec",command,"/dev/null"],{
    env:{...env,TERM:"xterm"},stdin:"ignore",timeout:9000});
  const transcript=child.stdout.toString();
  assert.match(transcript,/Redirect URL \(or code\)/);
  assert.match(transcript,/denied the authorization: access_denied\b/,transcript.slice(-240));
  assert(child.exitCode!==0&&child.exitCode!==124);
  if(cmd===rust)assert(!transcript.includes("private-fixture"));
  assert(before.equals(readFileSync(home+"/vault.enc")));
  return child.exitCode;
}
try{
  assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env}).exitCode,0);
  let count=0;
  for(const service of ["gmail","gcal","gtasks","gchat","gdrive","gdocs","gsheets","gslides","gscript"]){
    for(const flags of service==="gdrive"?[[],["--full"],["--readonly"],["--read-only"]]:[[]]){
      const args=[service,"profile","add","--profile","demo",...flags];
      const expected=denied(reference,args);
      assert.deepEqual(denied(rust,args),expected);
      count++;
    }
  }
  for(const edit of ["access_denid\x1b[De\x05","access_deniedX\x7f","access_deniedX\x1f"]){
    const status=pipedTerminal(reference,edit);
    assert.equal(pipedTerminal(rust,edit),status);
    count++;
  }
  console.log(count+" Google setup prompts, scopes and denied redirect comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
