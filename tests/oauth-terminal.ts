import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/oauth-terminal-");
const plugin=home+"/fixture.ts",phrase="disposable terminal passphrase";
const rust="./target/release/agentio",reference="bun ../src/index.ts";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PLUGIN_PATHS:plugin,
  AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",TERM:"xterm"};
writeFileSync(plugin,`
export default {apiVersion:1,id:"example",displayName:"Example",description:"Terminal fixture",
 profile:{
  browserSignIn:true,
  async setup(options,ctx){
   const answer=await ctx.oauth({serviceName:"Example",expectedState:"expected",
    host:"127.0.0.1",authorizationUrl(redirect){
     const u=new URL("https://example.test/authorize");
     u.searchParams.set("redirect_uri",redirect);return u.href}
   });
   const label=await ctx.ask({kind:"text",label:"Account label"});
   return {credentials:{code:answer.code,label}};
  },validate(){return {valid:true}}
 },commands:[{path:"info",description:"Show input",examples:["agentio example info"],run(){return {}}}]
};
`);
const cases=[
  // Only an answer sent after the account prompt may name the account.
  ["pipe","code\r\nunintended\n","code"],
  ["multiline","code\runintended\r","code"],
  ["undo","codeX\x1f\r","code"],
  ["redo","code\x1f\x1e\r","code"],
  ["mid","ac\x1b[Db\r","abc"],
  ["redraw","ac\x1b[D\x0cb\r","abc"],
  ["delete","demoXcode\x01\x06\x06\x06\x06\x1b[3~\r","democode"],
  ["unicode","dé🌍\x1b[D-\r","dé-🌍"],
  ["words","old value\x17code\r","old code"],
  ["paste","demo\x01\x0bcode\x19\r","codedemo"],
  ["redirect","URL\x1b[Db\r","abc"],
  ["split","a🌿c\x1b[Db\r","a🌿bc"],
  ["split-meta","a\x1b🌿c\x1b[Db\r","abc"],
  ["immediate","unused text","returned"],
  ["browser","unused text","returned"],
  ["interrupt","\x03","returned"],
  ["eof","\x04","returned"],
] as const;
function terminal(cli:string,extra:Record<string,string>={}){
  const command=["before=$(stty -g)",cli,
    "code=$?",'[ "$(stty -g)" = "$before" ] || exit 99','exit "$code"'].join("; ");
  return Bun.spawn(["script","-qec",command,"/dev/null"],{
    env:{...env,...extra},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:9000});
}
async function run(binary:string,[name,keys,expected]:readonly [string,string,string]){
  const profile=(binary===rust?"native-":"reference-")+name;
  const command=binary+" example profile add --no-browser --profile "+profile;
  const piped=name==="pipe";
  const child=piped?Bun.spawn(command.split(" "),{
    env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:9000
  }):terminal(command);
  let transcript="",stage=0;
  try{
    for await(const chunk of (piped?child.stderr:child.stdout).pipeThrough(new TextDecoderStream())){
      transcript+=chunk;
      if(!stage&&transcript.includes("Redirect URL (or code):")){
        stage=1;
        const auth=new URL(transcript.match(/https:\/\/example\.test\/authorize\?[^\s\x1b]+/)![0]);
        const redirect=auth.searchParams.get("redirect_uri")!+"?state=expected&code=";
        await Bun.sleep(70);
        if(name==="split"||name==="split-meta"){
          const data=Buffer.from(keys);
          // Break both the UTF-8 character and the cursor sequence across reads.
          for(const part of [data.subarray(0,3),data.subarray(3,8),data.subarray(8)]){
            child.stdin.write(part);
            await child.stdin.flush();
            await Bun.sleep(170);
          }
        }else{
          child.stdin.write(name==="partial"?Buffer.from([0xf0,0x9f]):keys.replace("URL",redirect+"ac"));
          await child.stdin.flush();
        }
        if(expected==="returned"){
          await Bun.sleep(name==="immediate"?5:150);
          const response=await fetch(redirect+expected);
          assert.equal(response.status,200);
        }
      }
      if(stage===1&&transcript.includes("Account label")){
        stage=2;
        await Bun.sleep(70);
        child.stdin.write(piped?"account\n":"account\r");
        await child.stdin.flush();
      }
    }
    assert.equal(await child.exited,0,binary+" "+name+" "+transcript.slice(-250));
    assert.equal(stage,2);
    if(name==="redraw")assert.match(transcript,/\x1b\[1;1H\x1b\[0J[^\n]*Redirect URL \(or code\)/);
    const vault=JSON.parse(await decryptVault(readFileSync(home+"/vault.enc","utf8"),phrase));
    assert.deepEqual(vault.credentials.example[profile],{code:expected,label:"account"},binary+" "+name);
  }finally{child.kill()}
}
async function drive(binary:string,full:boolean){
  const before=readFileSync(home+"/vault.enc");
  const child=terminal("stty cols 48 rows 20; "+binary+" gdrive profile add --profile demo",{
    AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"fixture"});
  let transcript="",stage=0;
  try{
    for await(const chunk of child.stdout.pipeThrough(new TextDecoderStream())){
      transcript+=chunk;
      if(!stage&&transcript.includes("Access")){
        stage=1;
        await Bun.sleep(70);
        if(full){
          child.stdin.write("\x1b");
          await child.stdin.flush();
          await Bun.sleep(750);
        }
        child.stdin.write(full?"2\r":"\r");
        await child.stdin.flush();
      }
      if(stage===1&&transcript.includes("Redirect URL (or code):")){
        stage=2;
        const auth=new URL(transcript.match(/https:\/\/accounts\.google\.com\/[^\s\x1b]+/)![0]);
        const scope=full?"drive":"drive.readonly";
        assert.equal(auth.searchParams.get("scope"),"https://www.googleapis.com/auth/"+scope+" https://www.googleapis.com/auth/userinfo.email");
        await Bun.sleep(70);
        if(full){
          child.stdin.write("http://localhost/?error=access_deni\x1b");
          await child.stdin.flush();
          await Bun.sleep(750);
          child.stdin.write("ed\x01\r");
        }else{
          // Backspace immediately after a partial character corrects the
          // paste without swallowing the key or ending the redirect prompt.
          child.stdin.write(Buffer.from([0xf0,0x9f]));
          await child.stdin.flush();
          await Bun.sleep(100);
          child.stdin.write("\x7fhttp://localhost/?error=access_denid\x1b[De\r");
        }
        await child.stdin.flush();
      }
    }
    const status=await child.exited;
    assert.equal(stage,2,transcript.slice(-250));
    assert(status!==0&&status!==99&&transcript.includes("denied the authorization: access_denied"),transcript.slice(-250));
    if(full){
      const answer="http://localhost/?error=access_denied";
      const start=transcript.lastIndexOf(answer);
      assert(start>=0);
      assert.match(transcript.slice(start+answer.length).split("\n")[0],/^(?:\x1b\[\d+G)?\r+$/);
    }
    assert(before.equals(readFileSync(home+"/vault.enc")));
    return status;
  }finally{child.kill()}
}
try{
  assert.equal(Bun.spawnSync([rust,"vault","init","--no-migrate"],{env}).exitCode,0);
  for(const binary of [reference,rust])for(const entry of cases)await run(binary,entry);
  // Bun leaks an incomplete character into the next prompt as U+FFFD.
  // Keep the Rust decoder scoped to the redirect being edited.
  await run(rust,["partial","","returned"]);
  for(const full of [false,true])assert.deepEqual(await drive(rust,full),await drive(reference,full));
  console.log(cases.length+" OAuth input comparisons, 2 Drive scope comparisons and incomplete UTF-8 isolation passed");
}finally{rmSync(home,{recursive:true,force:true})}
