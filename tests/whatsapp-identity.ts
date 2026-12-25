import assert from "node:assert/strict";
import {existsSync} from "node:fs";
import {parseRecipient,resolveName,phoneOf,isGroupJid} from "../../src/plugins/whatsapp/records";

assert(existsSync("/.dockerenv") && process.env.HOME?.startsWith("/tmp/"));
const inputs=["+32 (400) 111-222","32400111222:4@c.us","700:3@lid","123-456@g.us","123@s.whatsapp.net","Émilie","bad@server","0012345678"," +1234 ","missing name","\ufeff+12\ufeff345678","\ufeff","\u0085","+12\u0085345678","\ufeff700:3@lid\ufeff"];
const frames=[{offline:true,key:"0".repeat(63)+"1"},...inputs.map(chat=>({op:"read",params:{chat},readOnly:true}))];
const child=Bun.spawnSync([process.cwd()+"/target/release/agentio-session"],{
  cwd:process.env.HOME+"/offline",
  stdin:Buffer.from(frames.map(x=>JSON.stringify(x)).join("\n")+"\n"),
});
assert.equal(child.exitCode,0,child.stderr.toString());
const rows=child.stdout.toString().trim().split("\n").map(x=>JSON.parse(x));
assert.equal(rows.length,inputs.length);
for(const [i,input] of inputs.entries()){
  let expected;
  try {
    const recipient=parseRecipient(input);
    const id=recipient.kind==="phone"?recipient.digits+"@s.whatsapp.net":recipient.kind==="jid"?recipient.jid:resolveName([],recipient.name).jid;
    const phone=phoneOf(id);
    expected={result:{chat:{id,...(phone?{phone}:{}),isGroup:isGroupJid(id),unread:0},messages:[],receiptsSent:0}};
  }catch(e:any){
    expected={code:e.code,error:e.message+"\nSuggestion: "+e.suggestion};
  }
  assert.deepEqual(rows[i],expected,input);
}
console.log("Offline WhatsApp worker matched Bun for "+inputs.length+" recipient cases");
