import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const rust="./target/release/agentio";
async function exercise(binary:string){
  const home=mkdtempSync("/tmp/secret-tty-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:"temporary terminal fixture",
    NODE_ENV:"test",AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",TERM:"xterm"};
  function run(...args:string[]){
    const child=Bun.spawnSync([rust,...args],{env,stdin:"ignore"});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString();
  }
  async function enter(keys:string|Uint8Array,code:number,prefix:string|Uint8Array="",delay=0){
    const previous=readFileSync(home+"/vault.enc");
    const command=[
      'before=$(stty -g)',binary+" secrets set SAMPLE",'code=$?',
      '[ "$(stty -g)" = "$before" ] || exit 99','exit "$code"'
    ].join("; ");
    const child=Bun.spawn(["script","-qec",command,"/dev/null"],{
      env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:10000});
    let sent=false, output="";
    try{
      for await(const bytes of child.stdout){
        output+=Buffer.from(bytes).toString();
        if(!sent&&output.includes("Value for SAMPLE: ")){
          sent=true;
          await Bun.sleep(100);
          if(prefix){
            child.stdin.write(prefix);
            await child.stdin.flush();
            await Bun.sleep(delay);
          }
          child.stdin.write(keys);
          await child.stdin.flush();
        }
      }
      assert(sent);
      assert(!output.includes("fixture")&&!output.includes("*"),"hidden input must not echo or display a mask");
      assert.equal(await child.exited,code,output);
      if(code!==0)assert(previous.equals(readFileSync(home+"/vault.enc")));
      if(code===1)assert.match(output,/No value given for SAMPLE/);
    }finally{child.kill()}
  }
  try{
    run("vault","init","--no-migrate");
    run("secrets","profile","add");
    const results=[];
    for(const keys of [
      "  fixture-ac  \x1b[D\x1b[D\x1b[Db\r",
      "fixture-new\x15\x1f\r",
      "fixture-X\x1f\x1e\r",
      "fixture-a🌿\x7f\x1f\r",
      "fixture-temp\x17value\r",
      "fixture-end\x1b[1;5Dstart-\r",
      "hidden\x15fixture-\x19\r",
      "fixture-\x1b[200~a\x1cb\x1dc\x1b[201~\r",
      "fixture-é\x7fß\r",
      "fixture-old\x01\x0bfixture-new\r",
      "fixture-xy\x1b[D\x1b[3~z\r",
    ]){
      await enter(keys,0);
      results.push(run("secrets","get","SAMPLE"));
    }
    // A standalone Escape expires, but a split cursor movement stays pending.
    for(const [prefix,delay,keys,value] of [
      ["fixture-\x1b",100,"xy\r","fixture-y"],
      ["fixture-\x1b",100,"é中\r","fixture-中"],
      ["fixture-x\x1b",100,"🌿\x7fok\r","fixture-ok"],
      ["fixture-\x1b",750,"xy\r","fixture-xy"],
      ["fixture-y\x1b[",750,"Dx\r","fixture-xy"],
      ["fixture-y\x1b[3;",750,"2$x\r","fixture-yx"],
      ["fixture-🌿y\x1b[D\x1b[D\x1b[3;",100,"2$x\r","fixture-xy"],
      ["fixture-old value\x1b[7;2$",100,"start-\x1b[8;2$!\r","start-fixture-old value!"],
      ["fixture-old value\x1b[1;5D\x1b[3;",100,"2^new-\x19\r","fixture-old new-value"],
      ["fixture-\x1b[[",750,"Axy\r","fixture-xy"],
    ] as const){
      await enter(keys,0,prefix,delay);
      assert.equal(run("secrets","get","SAMPLE"),value,binary);
    }
    await enter("\r",1);
    await enter("\x04",1);
    await enter("fixture-cancel\x03",130);
    // A terminal read can end halfway through a character. A subsequent
    // interrupt still belongs to readline and must leave the vault untouched.
    const partial=Buffer.concat([Buffer.from("fixture-"),Buffer.from([0xf0,0x9f])]);
    await enter("\x03",130,partial,100);
    const meta=Buffer.concat([Buffer.from("fixture-\x1b"),Buffer.from([0xf0,0x9f])]);
    await enter("\x03",130,meta,100);
    await enter(Buffer.from([0x8c,0xbf,120,13]),0,meta,100);
    assert.equal(run("secrets","get","SAMPLE"),"fixture-x");
    await enter(Buffer.from([0x8c,0xbf,13]),0,partial,100);
    assert.equal(run("secrets","get","SAMPLE"),"fixture-🌿");
    await enter("\x7fok\r",0,partial,100);
    assert.equal(run("secrets","get","SAMPLE"),"fixture-ok");
    return results;
  }finally{rmSync(home,{recursive:true,force:true})}
}
const expected=await exercise("bun ../src/index.ts");
assert.deepEqual(expected,["  fixture-abc  ","fixture-new","fixture-X","fixture-a🌿","fixture-value","fixture-start-end","fixture-hidden","fixture-a\x1cb\x1dc","fixture-ß","fixture-new","fixture-xz"]);
assert.deepEqual(await exercise(rust),expected);
console.log("Hidden value editing, whitespace, Unicode, empty input, EOF and interrupt matched Bun");
