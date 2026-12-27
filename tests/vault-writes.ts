import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const phrase="temporary vault write comparison",next="second vault write comparison",key="a9".repeat(32);
const read=(path:string)=>readFileSync(path,"utf8").trim();
function header(blob:string){
  assert(blob.startsWith("agentio-vault:2:"));
  const bytes=Buffer.from(blob.split(":")[2],"base64");
  assert.deepEqual([...bytes.subarray(0,3)],[17,8,1]);
  return {salt:bytes.subarray(3,35).toString("hex"),nonce:bytes.subarray(35,47).toString("hex")};
}
async function exercise(first:string[],other:string[]){
  const home=mkdtempSync("/tmp/vault-writes-"),file=home+"/vault.enc",backup=home+"/backup";
  const nonces=new Set<string>();
  const snapshots=[];
  function run(client:string[],args:string[],password=phrase,input=""){
    const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:password,
      AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
    const p=Bun.spawnSync([...client,...args],{env,stdin:input?Buffer.from(input+"\n"):"ignore",timeout:12000});
    assert.equal(p.exitCode,0,client[0]+" "+args.slice(0,2).join(" ")+" "+p.stderr.toString().slice(-180));
  }
  async function check(password:string,salt?:string){
    const blob=read(file),current=header(blob);
    if(salt)assert.equal(current.salt,salt,"vault parameters changed on ordinary edit");
    assert(!nonces.has(current.nonce),"write reused a nonce");
    nonces.add(current.nonce);
    const data=JSON.parse(await decryptVault(blob,password));
    snapshots.push(data);
    return current.salt;
  }
  try{
    run(first,["vault","init","--no-migrate"]);
    const salt=await check(phrase);
    run(first,["secrets","profile","add","--profile","work"]);
    await check(phrase,salt);
    run(other,["secrets","set","EXAMPLE","fixture","--profile","work"]);
    await check(phrase,salt);
    run(first,["vault","export","--all","--key",key,"--file",backup]);
    assert.notEqual(header(read(backup)).salt,salt);
    run(first,["secrets","profile","rename","--profile","work","--to","other"]);
    await check(phrase,salt);
    run(other,["vault","import",backup,"--key",key,"--merge"]);
    const merged=await check(phrase);
    assert.notEqual(merged,salt);
    assert.notEqual(merged,header(read(backup)).salt);
    run(first,["vault","passphrase","--passphrase-stdin"],phrase,next);
    const rotated=await check(next);
    assert.notEqual(rotated,merged);
    run(other,["secrets","profile","update","--profile","work","--description","After rotation"],next);
    await check(next,rotated);
    assert.equal(snapshots.at(-1).credentials.secrets.work.values.EXAMPLE,"fixture");
    return snapshots;
  }finally{rmSync(home,{recursive:true,force:true})}
}
const baseline=await exercise(bun,bun);
assert.deepEqual(await exercise(rust,bun),baseline);
assert.deepEqual(await exercise(bun,rust),baseline);
console.log("Matched Bun vault edits, backup merge and passphrase rotation across both writers");
