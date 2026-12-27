import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { decryptVault } from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));

const rust="./target/release/agentio",phrase="terminal editor test passphrase";
const cases:[string,string,string|boolean][]=[
  ["raw-secret","  masked-fixtureX\x7f  \r","  masked-fixture  "],
  ["raw-secret","masked-fixture\tvalue\r","masked-fixture\tvalue"],
  ["secret","aa\tbb\r","aa\tbb"],
  ["prompt","ab\tcd\r","ab\tcd"],
  ["text","aa\x1b[200~bb\tcc\x1b[201~dd\r","aabb\tccdd"],
  // rxvt SS3 Ctrl+Arrows move by words, CSI Shift+Arrows by characters.
  ["text","one two three\x01\x1bf\x1bOd!\x1bOc?\r","!one ?two three"],
  ["text","one two three\x01\x1bf\x1b[d!\x1b[c?\r","one! ?two three"],
  ["text","abc\x1b[7$x\x1b[8$y\r","xabcy"],
  ["text","abc\x1b[1;2~x\x1b[4;2~y\r","xabcy"],
  ["text","abc\x1b[7;2~x\x1b[8;2~y\r","xabcy"],
  ["text","abc\x1b[15$x\r","abcx"],
  ["text","🌿 x\x01\x1b[3$!\r","! x"],
  ["text","abc\x1b[1$!\x1b[4$?\r","abc!?"],
  ["text","one two three\x01\x1bf\x1b[3^!\r","one !three"],
  ["raw-secret","masked-fixture\x01\x1b[3$z\r","zasked-fixture"],
  ["secret","one two three\x01\x1bf\x1b[3$!\r","one !wo three"],
  ["text","one two\x1bB-new\r","one -newtwo"],
  ["text","one two\x01\x06\x1bD!\r","o!two"],
  ["text","one two\x1b[1;2H!\x1b[1;2F?\r","!one two?"],
  ["text","one two\x1b[1;7D!\r","one !two"],
  ["text","one two\x01\x06\x1b[3;6~!\x19\r","o!ne two"],
  ["text","one two\x01\x06\x1b[3;4~!\r","o!two"],
  ["text","team-west  \x17east\r","team-east"],
  ["text","folder/old.txt\x1bbnew-\r","folder/old.new-txt"],
  ["text","abc....  xyz\x01\x1bf\x1bfnew-\r","abc....  new-xyz"],
  ["text","folder/sub\x1b\x7fnew\r","folder/new"],
  // Readline keeps separate undo and redo stacks for each question.
  ["text","abc\x1f\x1f\x1e!\r","ab!"],
  ["text","abc\x1fd\x1e\x1f\r","abd"],
  ["text","abc\x02\x7f\x1f!\r","ab!c"],
  ["text","abc\x01\x1f\x1e!\r","!abc"],
  ["text","a🌿b\x1f\x1f\x1e\r","a🌿"],
  ["text","one two\x17\x1f!\r","one two!"],
  ["text","abc\x01\x0b\x1f!\r","!abc"],
  ["text","abc\x15x\x1e\x1f\x1f\r","abc"],
  ["text","one\x15two\x15\x19\x1by\x1f\x1f\r","two"],
  ["text","abc\x01\x1b[3~\x1f!\r","!abc"],
  ["text","a🌿\x1b[D\x1f!\r","a!"],
  ["confirm","yesX\x1f\r",true],
  ["secret","masked-fixtureX\x1f\r","masked-fixture"],
  ["raw-secret","masked-fixture\x15\x1f\r","masked-fixture"],
  ["text","\x1f\x1enew\r","new"],
  ["text","old field\x01\x1bdnew \r","new field"],
  ["text","éé 🌿 end\x01\x1bdnew \r","new end"],
  ["text","doc.🌿part\x1b[1;5D-\r","doc.🌿-part"],
  ["text","abc  xyz\x01\x1b[1;5Cnew \r","abc  new xyz"],
  ["text","àé.txt\x01\x1b[3;5~new.\r","new.txt"],
  ["text","right\x15left-\x19\r","left-right"],
  ["text","copy\x01\x0b\x19-\x19\r","copy-copy"],
  ["text","🌿old\x15x\x15\x19\x1by\r","🌿old"],
  ["text","end\x1b[7~begin-\x1b[8~!\r","begin-end!"],
  ["text","ac\x1b[Db\r","abc"],
  ["text","àX文\x1b[D\x7fé\r","àé文"],
  ["text","xx-right\x01\x1b[3~\x1b[3~left\x05!\r","left-right!"],
  ["text","old\x15team  \r","team"],
  ["text","first last\x17new\r","first new"],
  ["text","\x04","default"],
  ["prompt","before-after\x01\x06\x0b!\r","b!"],
  // The second line of a paste belongs to the first prompt. Only
  // the separately typed "no" should reach the confirmation.
  ["pair","alice\ryes\r",false],
  ["secret-pair","masked-fixture\ryes\r",false],
  ["confirm","ys\x1b[De\r",true],
  ["confirm","yes\x01\x0bno\r",false],
  ["confirm","\x04",false]
];

async function exercise(binary:string){
  const home=mkdtempSync("/tmp/visible-tty-"),file=home+"/example.ts";
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_PLUGIN_PATHS:file,
    AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",TERM:"xterm"};
  writeFileSync(file,[
    'export default {apiVersion:1,id:"example",displayName:"Example",description:"Visible terminal fixture",',
    'profile:{validate(){return {valid:true}},async setup(_,ctx){',
    'if(process.env.MODE.endsWith("pair")){',
    'await ctx.prompt("Edit:",{secret:process.env.MODE==="secret-pair"});',
    'return {credentials:{answer:await ctx.confirm("Proceed?")}};}',
    'const answer=process.env.MODE==="secret"?await ctx.ask({label:"Edit",kind:"secret",default:"default"}):',
    'process.env.MODE==="raw-secret"?await ctx.prompt("Edit",{secret:true}):',
    'process.env.MODE==="prompt"?await ctx.prompt("Edit:"):',
    'process.env.MODE==="confirm"?await ctx.confirm("Edit?"):',
    'await ctx.ask({label:"Edit",kind:"text",default:"default"});',
    'return {credentials:{answer},suggestedProfileName:"demo"}',
    '}},commands:[{path:"info",description:"Info",examples:["agentio example info"],run(){return {}}}]};'
  ].join("\n"));
  try{
    assert.equal(Bun.spawnSync([rust,"vault","init","--no-migrate"],{env}).exitCode,0);
    const path=home+"/vault.enc";
    async function enter(mode:string,keys:string,name:string,code=0){
      const command=["before=$(stty -g)",binary+" example profile add --profile "+name,
        "code=$?",'[ "$(stty -g)" = "$before" ] || exit 99','exit "$code"'].join("; ");
      const child=Bun.spawn(["script","-qec",command,"/dev/null"],{
        env:{...env,MODE:mode},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
      let sent=false,confirmed=false,output="";
      try{
        for await(const part of child.stdout){
          output+=Buffer.from(part).toString();
          if(!sent && output.includes("Edit")){
            sent=true;
            await Bun.sleep(125);
            child.stdin.write(keys);
            await child.stdin.flush();
          }else if(mode.endsWith("pair") && !confirmed && output.includes("Proceed?")){
            confirmed=true;
            await Bun.sleep(125);
            child.stdin.write("no\r");
            await child.stdin.flush();
          }
        }
        if(mode.endsWith("pair"))assert(confirmed);
        if(mode==="raw-secret" || mode==="secret-pair")assert(!output.includes("masked-fixture"),"secret echoed to terminal");
        assert(sent,output);
        assert.equal(await child.exited,code,binary+" "+name+" "+output);
      }finally{child.kill()}
    }
    for(const [index,[mode,keys]] of cases.entries())await enter(mode,keys,"row"+index);
    const before=readFileSync(path,"utf8");
    await enter("raw-secret","\x04","rawclosed");
    assert.equal(readFileSync(path,"utf8"),before);
    await enter("secret","\x04","closed");
    assert.equal(readFileSync(path,"utf8"),before);
    await enter("text","cancel\x03","cancel",130);
    assert.equal(readFileSync(path,"utf8"),before);
    const data=JSON.parse(await decryptVault(before,phrase));
    return cases.map((_,index)=>data.credentials.example["row"+index].answer);
  }finally{rmSync(home,{recursive:true,force:true})}
}

const reference=await exercise("bun ../src/index.ts");
assert.deepEqual(reference,cases.map(([, ,answer])=>answer));
assert.deepEqual(await exercise(rust),reference);
console.log("Text, secret prompt and confirmation editing, EOF, interrupt and terminal restoration matched Bun");
