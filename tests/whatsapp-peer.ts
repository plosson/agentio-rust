import {appendFileSync} from "node:fs";
import {createInterface} from "node:readline";
import assert from "node:assert/strict";

const chat={id:"42@g.us",name:"Team",isGroup:true,unread:2,lastMessage:"Hi",lastMessageAt:1700000000};
export const attachment={id:"img",at:10,media:{type:"image",mimetype:"image/png",size:5}};
export const bytes=Buffer.from([0,255,10,13,65]);
export function handle(log:string,op:string,params:any,readOnly:boolean){
  if(op==="status")return {state:"connected",account:"+12345678"};
  if(op==="read")params={...params,receipts:!readOnly&&params.receipts!==false};
  appendFileSync(log,JSON.stringify({op,params,readOnly})+"\n");
  switch(op){
    case "contacts":return [{jid:"123@lid",name:"Élise",source:"contact"}];
    case "conversations":return [chat];
    case "send":
      assert(!readOnly);
      return {id:"sent",to:params.to,toName:"Team",timestamp:1700000000};
    case "read":return {chat,messages:[{...attachment,sender:"123@lid",senderName:"Élise",text:"Photo"}],receiptsSent:params.receipts?1:0};
    case "media":return params.id==="extra"
      ? {...attachment,id:"extra",media:{...attachment.media,mimetype:"image/png/extra"}}
      : attachment;
    default:throw Error("unexpected operation "+op);
  }
}

// The Rust daemon starts this peer in place of its phone worker.
if(import.meta.main){
  let linking=false;
  for await(const line of createInterface({input:process.stdin})){
    const {op,params,readOnly,binaryMedia,pairing}=JSON.parse(line);
    if(!op){assert(binaryMedia);linking=pairing===true;continue}
    if(linking&&op==="status"){
      if(!await Bun.file(import.meta.dir+"/scan").exists()){
        console.log(JSON.stringify({result:{state:"pairing",qr:"fixture"}}));
        continue;
      }
      await Bun.write("device.db","synthetic");
      linking=false;
    }
    if(op==="read"){
      assert.equal(typeof params.receipts,"boolean");
      if(readOnly)assert.equal(params.receipts,false);
    }
    const result=handle(import.meta.dir+"/requests",op,params,readOnly);
    if(op==="media"){
      const header=JSON.stringify({result,mediaLength:bytes.length})+"\n";
      process.stdout.write(Buffer.concat([Buffer.from(header),bytes]));
    }else console.log(JSON.stringify({result}));
  }
}
