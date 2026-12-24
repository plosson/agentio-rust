import {WhatsAppSession} from "../../src/plugins/whatsapp/session";
import {CREDS_KEY} from "../../src/plugins/whatsapp/records";
import {FakeBaileys,fakeHost,memoryStore,tick} from "../../tests/helpers/fake-baileys";
import assert from "node:assert/strict";
import {existsSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const me="33600000000@s.whatsapp.net",alice="33611111111@s.whatsapp.net",group="1100@g.us";
const store=memoryStore();
await store.set(CREDS_KEY,{me:{id:me},noiseKey:"n",registered:true});
const api=new FakeBaileys();
const session=await WhatsAppSession.start(api,fakeHost(store));
const socket=api.last;
socket.open();
await tick();
const steps:any[]=[];
async function emit(event:string,payload:unknown){
  steps.push({event,payload});
  socket.emit(event,payload);
  await tick();
}
async function check(operation:string,params={},readOnly=false){
  const before=socket.receipts.length;
  const expected=await session.handle({operation,params,readOnly});
  await tick();
  steps.push({operation,params,readOnly,expected,receipts:socket.receipts.slice(before).flat()});
}
function msg(id:number,text="body "+id,chat=alice,fromMe=false){
  return {key:{remoteJid:chat,id:String(id),fromMe,...(chat===group?{participant:alice}:{})},
    messageTimestamp:100+id,message:{conversation:text}};
}
await emit("messaging-history.set",{chats:[{id:alice,unreadCount:143,conversationTimestamp:205},{id:group,name:"Camp"}],
  messages:Array.from({length:105},(_,i)=>msg(105-i))});
await check("conversations");
await check("read",{chat:alice,last:500,receipts:false});
await emit("messages.upsert",{type:"append",messages:[msg(105,"updated"),msg(1)]});
await check("read",{chat:alice,last:2},true);
await emit("messages.upsert",{type:"notify",messages:[msg(106,"x".repeat(150)),msg(107,"hello",group)]});
await check("conversations",{limit:1});
await check("read",{chat:alice,last:1});
await check("conversations",{unreadOnly:true});
await check("read",{chat:alice,last:2});
await check("read",{chat:group});
await emit("messages.upsert",{type:"notify",messages:[msg(108),msg(109,"mine",alice,true)]});
await check("read",{chat:alice,last:2});
await emit("chats.update",[{id:group,unreadCount:9,conversationTimestamp:500}]);
await check("conversations");
await emit("chats.update",[{id:group,unreadCount:0,conversationTimestamp:100}]);
await check("conversations",{unreadOnly:true});
const attachments=[
  {imageMessage:{caption:"photo",directPath:"/example",mediaKey:"AA==",mimetype:"image/jpeg",fileLength:345}},
  {videoMessage:{gifPlayback:true,caption:"loop"}},
  {audioMessage:{ptt:true}},
  {documentMessage:{fileName:"report.pdf",caption:"Report",directPath:"/file",mediaKey:"AA==",fileLength:44}},
  {stickerMessage:{}},
  {locationMessage:{}},
  {contactMessage:{}},
  {conversation:"[image] from an earlier sync"}
];
await emit("messages.upsert",{type:"append",messages:attachments.map((message,i)=>({...msg(500+i),message}))});
await check("read",{chat:alice,last:attachments.length,receipts:false});
await session.stop();
console.log(JSON.stringify({me,steps}));
