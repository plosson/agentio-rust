import {WhatsAppSession,whatsappSessions} from "../../src/plugins/whatsapp/session";
import {CREDS_KEY,resolveName} from "../../src/plugins/whatsapp/records";
import {FakeBaileys,fakeHost,memoryStore,tick} from "../../tests/helpers/fake-baileys";
import assert from "node:assert/strict";
import {existsSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const me="33600000000@s.whatsapp.net",alice="33611111111@s.whatsapp.net",group="1100@g.us";
const store=memoryStore();
await store.set(CREDS_KEY,{me:{id:me},noiseKey:"n",registered:true});
const api=new FakeBaileys();
let session=await WhatsAppSession.start(api,fakeHost(store));
let socket=api.last;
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
// Feed both libraries the same protobuf. Baileys derives names and
// address mappings before the plugin sees the history event.
const {proto,processHistoryMessage,processSyncAction,chatModificationToAppPatch,WAMessageStubType}=await import("baileys");
const types=proto.HistorySync.HistorySyncType;
async function wire(data:Parameters<typeof proto.HistorySync.encode>[0]){
  const bytes=proto.HistorySync.encode(data).finish();
  steps.push({event:"wire",payload:Buffer.from(bytes).toString("base64")});
  socket.emit("messaging-history.set",processHistoryMessage(proto.HistorySync.decode(bytes)));
  await tick();
}
const wrap=(message:Parameters<typeof proto.WebMessageInfo.encode>[0])=>({message});
await wire({syncType:types.INITIAL_BOOTSTRAP,conversations:[
  {id:alice,unreadCount:143,conversationTimestamp:205,messages:Array.from({length:105},(_,i)=>wrap(msg(105-i)))},
  {id:group,name:"Camp"}
]});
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
// Tied timestamps exercise locale-aware ordering before the SQL limit.
await emit("chats.update",[{id:group,conversationTimestamp:0,lastMessageRecvTimestamp:850}]);
await check("conversations",{limit:1});
await emit("chats.update",["A","a","a_1","a-1","a1"].map(id=>({id:id+"@lid",conversationTimestamp:901})));
await check("conversations",{limit:3});
await emit("groups.update",[{id:group,subject:"Équipe"}]);
await emit("contacts.upsert",[
  {id:alice,name:"Élodie",notify:"elodie"},
  {id:"33611111112@s.whatsapp.net",name:"Elodie"},
  {id:"33611111113@s.whatsapp.net",name:"élodie"},
  {id:"33611111114@s.whatsapp.net",name:"Elodie  Marie"},
  {id:"33611111115@s.whatsapp.net",name:"Elodie-Marie"},
  {id:"33611111116@s.whatsapp.net",name:"Élodie_Marie"},
  {id:"33611111117@s.whatsapp.net",name:"Zulu"},
  {id:"33611111118@s.whatsapp.net",name:"Åke"},
  {id:"33611111119@s.whatsapp.net",name:"世"},
  {id:"33611111120@s.whatsapp.net",name:"丗"},
]);
await check("contacts");
await check("contacts",{query:"  ÉLO  "});
await check("conversations");
async function resolve(input:string){
  const names=(await store.list("name:")).map(r=>r.value);
  let expected;
  try { expected=resolveName(names,input); }
  catch(e){ expected={code:e.code,error:e.message+"\nSuggestion: "+e.suggestion}; }
  steps.push({operation:"resolve",params:{input},expected,receipts:[]});
}
for(const input of ["ELODIE","élo","equipe","élodie marie","missing"])await resolve(input);
// A later number mapping replays the hidden chat over an earlier copy
// of the same message and retains the hidden contact's saved name.
const lid="777@lid",pn="33622222222@s.whatsapp.net";
await emit("contacts.upsert",[{id:pn,name:"Earlier",notify:"Old"},{id:lid,name:"Saved",notify:"New"}]);
await emit("messages.upsert",{type:"notify",messages:[msg(800,"old copy",pn),{...msg(800,"new copy",lid),message:attachments[0]},msg(801,"later",lid)]});
await emit("lid-mapping.update",{lid,pn});
await check("contacts");
await check("read",{chat:pn,receipts:false});
await check("conversations",{unreadOnly:true});
await resolve("saved");
// Replay control events alongside visible but unrendered message types.
// Only actual messages should change unread counts and the preview.
const extra=[
  {protocolMessage:{}},{senderKeyDistributionMessage:{}},{reactionMessage:{}},
  {messageContextInfo:{}},{keepInChatMessage:{}},{pollUpdateMessage:{}},{},
  {groupInviteMessage:{}},{buttonsResponseMessage:{}},{eventMessage:{},messageContextInfo:{}},
  {conversation:""},{extendedTextMessage:{text:"test reply"}},
  {conversation:"plain text",...attachments[0]},
  {extendedTextMessage:{text:"extended text"},...attachments[0]},
  {ephemeralMessage:{message:{editedMessage:{message:attachments[0]}}}},
  {botInvokeMessage:{message:attachments[0]}},
  {reactionMessage:{}}
];
await emit("messages.upsert",{type:"notify",messages:extra.map((message,i)=>({...msg(1000+i,"",group),message}))});
await check("conversations",{unreadOnly:true});
await check("read",{chat:group,last:extra.length,receipts:false});
await check("read",{chat:group,last:extra.length});
await emit("contacts.upsert",[{id:"111@lid",name:"Lin\ufeff  Yan"},{id:"222@lid",name:"\ufeff"},{id:"333@lid",name:"Jean\u0085Luc"}]);
await check("contacts",{query:"Lin Yan"});
await check("contacts",{query:"Jean Luc"});
await resolve("Lin Yan");
// The visible sender is resolved when a group message arrives. Receipts
// still use the normalized participant from the message key, in chat order.
const room="2200@g.us", hidden="909@lid", number="33633333333@s.whatsapp.net";
function member(id:number,participant:string,pushName:string,fromMe=false){
  const m=msg(id,"group "+id,room,fromMe);
  return {...m,key:{...m.key,participant},pushName};
}
await wire({syncType:types.RECENT,conversations:[{id:room,name:"Planning",unreadCount:2,messages:[
  member(1100,"909:7@lid","Robin"),member(1101,"33611111111:5@c.us","Alice"),
  member(1102,hidden,"Robin"),member(1103,me,"My device",true),
].map(wrap)}]});
await check("read",{chat:room,receipts:false});
await check("read",{chat:room});
await emit("lid-mapping.update",{lid:hidden,pn:number});
await check("read",{chat:room},true);
await emit("messages.upsert",{type:"notify",messages:[
  member(1104,"909:9@lid","Robin"),member(1105,hidden,"Robin"),
  member(1106,alice,"Alice"),member(1107,hidden,"Robin")
]});
await check("read",{chat:room});
await check("read",{chat:room,last:3});
await check("contacts",{query:"Robin"});
// A direct chat can contain a redundant participant field. It should
// neither redirect the sender nor produce participant receipts.
await wire({syncType:types.RECENT,conversations:[{id:number,messages:[
  {...msg(1110,"direct",number),key:{remoteJid:number,id:"1110",participant:alice,fromMe:false},pushName:"Robin"},
].map(wrap)}]});
await check("read",{chat:number});
await check("contacts",{query:"Robin"});
const linked=member(1120,"910@lid","Lou");
await emit("messages.upsert",{type:"notify",messages:[{...linked,key:{...linked.key,participantAlt:"33644444444@s.whatsapp.net"}}]});
await check("read",{chat:room,last:1,receipts:false});
await emit("messages.upsert",{type:"notify",requestId:"recover",messages:[member(1121,"910@lid","Lou")]});
await check("read",{chat:room,last:2});
await check("contacts",{query:"Lou"});
const echo=msg(1130,"sent from my phone","911@lid",true);
await emit("messages.upsert",{type:"notify",messages:[{...echo,key:{...echo.key,remoteJidAlt:"33655555555@s.whatsapp.net"}}]});
await check("read",{chat:"33655555555@s.whatsapp.net"});
await emit("messages.upsert",{type:"notify",messages:[member(1140,"912@lid","My phone",true)]});
await check("read",{chat:room,last:1});
// Offline messages update the archive without changing the unread total
// supplied by the phone, even when the backlog contains our own messages.
await emit("chats.update",[{id:room,unreadCount:7}]);
await emit("messages.upsert",{type:"append",messages:[member(1150,alice,"Alice")]});
await check("read",{chat:room,last:1,receipts:false});
await emit("messages.upsert",{type:"append",messages:[member(1151,me,"My phone",true)]});
await check("read",{chat:room,last:2},true);
await emit("messages.upsert",{type:"notify",messages:[member(1152,alice,"Alice")]});
await check("read",{chat:room,last:3,receipts:false});
// A redelivery replaces the message but a live notification still counts.
// The phone can later resend that ID with a request ID and a better body.
const replayChat="33670000020@s.whatsapp.net";
const replay=msg(1160,"first",replayChat);
await emit("messages.upsert",{type:"notify",messages:[replay,msg(1160,"redelivered",replayChat)]});
await check("read",{chat:replayChat,receipts:false});
assert.equal(steps.at(-1).expected.chat.unread,2);
assert.equal(steps.at(-1).expected.messages.length,1);
await emit("messages.upsert",{type:"notify",requestId:"phone",messages:[msg(1160,"recovered",replayChat)]});
await check("read",{chat:replayChat},true);
assert.equal(steps.at(-1).expected.chat.unread,2);
await check("read",{chat:replayChat});
assert.equal(steps.at(-1).expected.receiptsSent,1);
await check("read",{chat:replayChat,receipts:false});
assert.equal(steps.at(-1).expected.chat.unread,0);
// Compare the library's real read-marker projection with SDK events, including
// an initial snapshot received after the phone supplied its unread total.
for(const initial of [true,false]){
  for(const read of [true,false,undefined]){
    await emit("chats.update",[{id:replayChat,unreadCount:7}]);
    const payload={id:replayChat,initial,read};
    steps.push({event:"read-marker",payload});
    processSyncAction({
      index:["markChatAsRead",replayChat],
      syncAction:{value:{markChatAsReadAction:{read}}}
    } as any,{emit:socket.emit.bind(socket)} as any,{id:me},initial?{accountSettings:{}}:undefined);
    await tick();
    await check("read",{chat:replayChat,receipts:false});
    assert.equal(steps.at(-1).expected.chat.unread,initial&&read?7:0);
  }
}
// Sparse sync records should not invent chats. A zero count still
// clears an existing chat, and a supplied name alone creates one.
const sparse="33670000001@s.whatsapp.net",named="33670000002@s.whatsapp.net";
const countOnly="33670000003@s.whatsapp.net",empty="33670000004@s.whatsapp.net";
await wire({syncType:types.RECENT,conversations:[
  {id:sparse},{id:empty,unreadCount:0,conversationTimestamp:0},
  {id:countOnly,unreadCount:4}
]});
await emit("chats.update",[{id:named,name:"Chat title"}]);
await check("conversations",{limit:100});
await emit("chats.update",[{id:countOnly,unreadCount:0},{id:sparse,unreadCount:0}]);
await check("conversations",{limit:100});
await emit("messages.upsert",{type:"notify",messages:[{...msg(1200,"first",named),pushName:"Self name"}]});
await check("read",{chat:named,receipts:false});
await emit("chats.update",[{id:named,name:"",unreadCount:0}]);
await check("read",{chat:named,receipts:false});
await check("contacts",{query:"Self name"});
await emit("chats.update",[{id:named,name:"New title"},{id:sparse,lastMessageRecvTimestamp:1410}]);
await check("conversations",{limit:100});
await check("read",{chat:sparse});
// The enclosing sync conversation can differ from the message address.
await wire({syncType:types.RECENT,conversations:[{id:sparse,messages:[
  {key:{remoteJid:sparse,id:"name-only"},pushName:"Morgan"},
  msg(1210,"routed",named),
  msg(1211,"ignored","status@broadcast")
].map(wrap)}]});
await check("contacts",{query:"Morgan"});
await check("read",{chat:sparse,receipts:false});
await check("read",{chat:named,receipts:false});
const hiddenContact="920@lid",contactPn="33670000005@s.whatsapp.net";
await emit("messages.upsert",{type:"notify",messages:[msg(1220,"link me",hiddenContact)]});
await emit("contacts.upsert",[
  {id:hiddenContact,phoneNumber:contactPn,lid:"",name:"Address Book"},
  {id:"33670000006@s.whatsapp.net",phoneNumber:"",name:"Second Contact"},
]);
await check("contacts",{query:"Contact"});
await check("read",{chat:contactPn,receipts:false});
await resolve("Address Book");
// Chat metadata retains the source ID even when messages and names
// already resolve to a phone number in this same history batch.
const alias="921@lid",mapped="33670000007@s.whatsapp.net";
await wire({syncType:types.RECENT,
  phoneNumberToLidMappings:[{lidJid:alias,pnJid:mapped}],
  conversations:[
    {id:mapped,unreadCount:2,messages:[wrap(msg(1301,"via phone",mapped))]},
    {id:alias,name:"Linked chat",unreadCount:5,conversationTimestamp:1550,messages:[wrap(msg(1300,"via device",alias))]}
  ]
});
await wire({syncType:types.PUSH_NAME,pushnames:[{id:alias,pushname:"From history"}]});
await check("conversations",{limit:100});
await check("contacts",{query:"From history"});
await check("read",{chat:alias,last:2});
await check("read",{chat:mapped,last:2,receipts:false});
await check("conversations",{unreadOnly:true,limit:100});
await emit("chats.update",[{id:alias,unreadCount:0,name:"Renamed"}]);
await check("conversations",{limit:100});
// Some batches carry the mapping on the phone contact itself.
// Resolve that pair before applying the newer name and the chat timestamp.
const prior="922@lid",current="33670000008@s.whatsapp.net";
await emit("contacts.upsert",[{id:prior,notify:"Previous name"}]);
await wire({syncType:types.RECENT,conversations:[
  {id:prior,messages:[wrap(msg(1400,"earlier history",prior))]},
  {id:current,lidJid:prior,pnJid:"",conversationTimestamp:2000,unreadCount:7}
]});
await wire({syncType:types.PUSH_NAME,pushnames:[{id:current,pushname:"Current name"}]});
await check("contacts",{query:"Current name"});
await check("contacts",{query:"Previous name"});
await check("read",{chat:prior,receipts:false});
await check("conversations",{limit:100});
// Replaying IDs in a later batch must preserve ordering across timestamp ties.
const bulk="33670000009@s.whatsapp.net";
const batch=Array.from({length:220},(_,i)=>({...msg(2000+i,"batch "+i,bulk),messageTimestamp:4000+Math.floor(i/5)}));
await wire({syncType:types.FULL,conversations:[{id:bulk,unreadCount:230,name:"Batch",messages:batch.map(wrap)}]});
await check("read",{chat:bulk,last:500,receipts:false});
await wire({syncType:types.RECENT,conversations:[{id:bulk,messages:[
  {...batch[200],message:{conversation:"replacement"}},{...batch[219],message:{conversation:"latest"}}
].map(wrap)}]});
await check("read",{chat:bulk,last:100,receipts:false});
await check("conversations",{limit:1});
// Compare the socket calls as well as the result and local archive. The
// service can return a different address from the supplied phone number.
socket.registered.set("33670000999",current);
async function send(to:string,text:string,readOnly=false){
  const before=socket.sent.length;
  const params={to,text};
  let expected;
  try { expected=await session.handle({operation:"send",params,readOnly}); }
  catch(e:any){
    assert(e.code);
    expected={code:e.code,error:e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")};
  }
  steps.push({operation:"send",params,readOnly,expected,sent:socket.sent.slice(before),receipts:[]});
}
await send("+33 6 70 00 09 99","  confirmed phone  ");
await check("read",{chat:current,last:2});
await send("current NAME","via name");
await send(prior,"via linked address");
await check("read",{chat:current,last:4});
await send(group,"group reply");
await check("read",{chat:group,last:1});
await send("+33670000998","unregistered");
await send(group,"blocked",true);
await send(group,"   ");
await check("conversations",{limit:3});
const oldId="9911@lid",newId="33680000001@s.whatsapp.net",book="33680000002@s.whatsapp.net";
const withReceipt=(id:number,chat:string,recipient:string,fromMe=true)=>({
  message:{...msg(id,"wire "+id,chat,fromMe),userReceipt:[{userJid:recipient}]}
});
await emit("messages.upsert",{type:"notify",messages:[msg(4000,"before mapping",oldId)]});
await wire({syncType:types.RECENT,conversations:[
  {id:oldId,displayName:"Wire Display",name:"Wire Title",username:"Wire Username",messages:[
    withReceipt(4001,oldId,book,false),withReceipt(4002,oldId,newId)]},
  {id:book,accountLid:"9912@lid",name:"Wire Address Book",messages:[{message:msg(4003,"book",book)}]},
  {id:"9913@lid",username:"Wire Handle",messages:[withReceipt(4004,"9913@lid",book,false)]},
  {id:"9914@g.us",name:"Wire Group",messages:[withReceipt(4005,"9914@g.us",book)]},
]});
await check("contacts",{query:"Wire"});
for(const chat of [oldId,newId,"9912@lid","9913@lid","9914@g.us"])await check("read",{chat,receipts:false});
for(const name of ["Wire Display","Wire Address Book","Wire Handle","Wire Group"])await resolve(name);
await wire({syncType:types.FULL,conversations:[
  {id:"9915@lid",pnJid:"33680000005@s.whatsapp.net",displayName:"Wire Explicit",
    messages:[withReceipt(4006,"9915@lid",book)]},
  {id:"33680000006@s.whatsapp.net",lastMsgTimestamp:9000,messages:[
    {message:{key:{remoteJid:"33680000006@s.whatsapp.net",fromMe:false,id:"stub"},messageTimestamp:5300,
      messageStubType:WAMessageStubType.BIZ_PRIVACY_MODE_TO_FB,messageStubParameters:["Wire Business"]}}]},
]});
await wire({syncType:types.PUSH_NAME,pushnames:[{id:oldId,pushname:"Wire Nickname"}]});
await check("contacts",{query:"Wire"});
await check("read",{chat:"9915@lid",receipts:false});
await check("read",{chat:"33680000006@s.whatsapp.net",receipts:false});
await send("Wire Display","reached via history");
await check("read",{chat:oldId,receipts:false});
// A sync container is not a substitute for a missing destination. An
// unrelated status packet must not replace the contact or its messages.
await wire({syncType:types.ON_DEMAND,conversations:[{id:book,messages:[
  wrap({key:{id:"missing",fromMe:false},messageTimestamp:5400,message:{conversation:"no address"}}),
  wrap({key:{id:"business",remoteJid:book,fromMe:false},messageTimestamp:5500,
    messageStubType:WAMessageStubType.BIZ_PRIVACY_MODE_TO_BSP,messageStubParameters:["Wire Supplier"]})
]}]});
await wire({syncType:types.INITIAL_STATUS_V3,conversations:[
  {id:book,name:"Wire Wrong",messages:[wrap(msg(4600,"status",book))]}
]});
await check("contacts",{query:"Wire"});
await check("read",{chat:book,receipts:false});
await check("conversations",{limit:100});
// A clockless message must survive the 100-message cap and become the
// preview. Compare each runtime's arrival time against its own clock.
for(const [i,event] of ["messaging-history.set","messages.upsert","messaging-history.set"].entries()){
  const incoming={...msg(3000+i,"just arrived "+i,bulk),messageTimestamp:i===2?undefined:0};
  const before=Math.floor(Date.now()/1000);
  if(event==="messages.upsert")await emit(event,{type:"notify",messages:[incoming]});
  else await wire({syncType:types.ON_DEMAND,conversations:[{id:bulk,messages:[wrap(incoming)]}]});
  await check("read",{chat:bulk,last:1,receipts:false});
  const step=steps.at(-1),latest=step.expected.messages[0];
  assert.equal(latest.id,incoming.key.id);
  assert(latest.at>=before && latest.at<=Math.floor(Date.now()/1000));
  assert.equal(step.expected.chat.lastMessageAt,latest.at);
  step.arrivalTime=true;
}
// Feed actual contact sync actions through Baileys. The index address
// identifies the phone even when an older number is still in the payload.
const linkedChat="9971@lid",primary="33690000001@s.whatsapp.net",previous="33690000002@s.whatsapp.net";
async function syncContact(id:string,fields:Parameters<typeof proto.SyncActionValue.ContactAction.encode>[0]){
  const codec=proto.SyncActionValue.ContactAction;
  const bytes=codec.encode(fields).finish();
  steps.push({event:"contact-action",payload:{id,bytes:Buffer.from(bytes).toString("base64")}});
  processSyncAction({index:["contact",id],syncAction:{value:{contactAction:codec.decode(bytes)}}} as any,
    {emit:socket.emit.bind(socket)} as any,{id:me});
  await tick();
}
await emit("messages.upsert",{type:"notify",messages:[msg(8000,"before edit",linkedChat)]});
await syncContact(primary,{username:"Sync Handle",lidJid:linkedChat,pnJid:previous});
await check("contacts",{query:"Sync"});
await resolve("Sync Handle");
await check("read",{chat:primary,receipts:false});
await check("read",{chat:previous,receipts:false});
await emit("messages.upsert",{type:"append",messages:[
  {...msg(8000,"",linkedChat),message:{editedMessage:{message:{conversation:"after edit"}}}},
  {...msg(8000,"",linkedChat),message:{protocolMessage:{type:0}}},
]});
await check("read",{chat:linkedChat,receipts:false});
assert.equal(steps.at(-1).expected.messages[0].text,"after edit");
await syncContact(primary,{fullName:"",firstName:"Sync First",username:"Unused"});
await check("contacts",{query:"Sync"});
await syncContact(primary,{fullName:"  ",firstName:"Wrong Name"});
await check("read",{chat:primary,receipts:false});
await syncContact("9972@lid",{pnJid:previous,firstName:"",username:"Sync Second"});
await check("contacts",{query:"Sync"});
// A phone can supply a mapping without updating the address book. The
// native SDK persists this action without emitting a ContactUpdate.
for(const [i,operation] of ["read","read","contacts","conversations"].entries()){
  const lid="870"+i+"@lid",pn="3368111111"+i+"@s.whatsapp.net";
  const name="Mapped contact "+i;
  await emit("messages.upsert",{type:"notify",messages:[
    {...msg(1900000000+i,"hidden "+i,lid),pushName:name},msg(1900000010+i,"number "+i,pn)
  ]});
  processSyncAction({index:["pnForLidChat",lid],syncAction:{value:{pnForLidChatAction:{pnJid:pn}}}} as any,
    {emit:socket.emit.bind(socket)} as any,{id:me});
  await tick();
  const params=operation==="read"?{chat:i?lid:pn,receipts:false}:
    operation==="contacts"?{query:name}:{limit:4};
  const expected=await session.handle({operation,params,readOnly:true});
  steps.push({event:"phone-mapping",payload:{lid,pn,operation,params,expected}});
  await check("read",{chat:lid,receipts:false});
  assert.equal(steps.at(-1).expected.chat.id,pn);
  assert.equal(steps.at(-1).expected.chat.unread,2);
  assert.equal(steps.at(-1).expected.messages.length,2);
}
// Hosted accounts occur in history and as group participants. Their
// addresses are distinct from phone and hidden IDs with the same user.
const businesses=["33681111110@hosted","8700@hosted.lid"];
const businessGroup="12100@g.us";
await wire({syncType:types.RECENT,conversations:businesses.map((id,i)=>({
  id,displayName:"Hosted shop "+i,unreadCount:2,
  messages:[wrap(msg(8100+i,"from sync",id))]
}))});
await check("contacts",{query:"Hosted shop"});
assert.deepEqual(steps.at(-1).expected.map(row=>row.jid),businesses);
for(const [i,id] of businesses.entries()){
  await check("read",{chat:"Hosted shop "+i,receipts:false});
  assert.equal(steps.at(-1).expected.chat.id,id);
  assert.equal(steps.at(-1).expected.chat.phone,undefined);
  // The CLI still rejects these raw addresses as typed recipients.
  await send(id,"invalid destination");
  assert.equal(steps.at(-1).expected.code,"INVALID_PARAMS");
  await emit("messages.upsert",{type:"notify",messages:[
    msg(2000000010+i,"new arrival",id),
    {...msg(2000000020+i,"group arrival",businessGroup),key:{remoteJid:businessGroup,id:"group-"+i,participant:id}}
  ]});
}
await check("read",{chat:businessGroup,receipts:false});
await check("conversations",{limit:3});
assert.deepEqual(steps.at(-1).expected.map(chat=>chat.id),[businessGroup,...businesses.slice().reverse()]);
// The first outgoing receipt identifies a hosted account. Baileys stops
// looking there, even though the plugin cannot use it as a phone alias.
const receiptLid="8831@lid",oldPhone="33681111231@s.whatsapp.net";
const reversedLid="8832@lid",otherPhone="33681111232@s.whatsapp.net";
await emit("messages.upsert",{type:"notify",messages:[
  msg(8200,"original hidden chat",receiptLid),msg(8201,"different account",oldPhone),
  msg(8202,"unmapped",reversedLid),msg(8203,"other number",otherPhone),
]});
await wire({syncType:types.RECENT,
  phoneNumberToLidMappings:[{lidJid:otherPhone,pnJid:reversedLid}],
  conversations:[{id:receiptLid,messages:[
    withReceipt(8205,receiptLid,businesses[0]),withReceipt(8204,receiptLid,oldPhone)
  ]}]
});
async function checkSeparateChats(){
  for(const [chat,ids] of [[receiptLid,["8200","8204","8205"]],[oldPhone,["8201"]],
    [reversedLid,["8202"]],[otherPhone,["8203"]]] as const){
    await check("read",{chat,receipts:false});
    const result=steps.at(-1).expected;
    assert.equal(result.chat.id,chat);
    assert.equal(result.chat.unread,1);
    assert.deepEqual(result.messages.map(m=>m.id),ids);
  }
}
await checkSeparateChats();
// The phone's removal patch carries no replacement name. Compare what
// remains in the archive when two people share the same saved name.
const editedPhone="33681111341@s.whatsapp.net",editedLid="8841@lid",namesake="33681111342@s.whatsapp.net";
await emit("messages.upsert",{type:"notify",messages:[
  {...msg(8300,"saved conversation",editedLid),pushName:"Morgan Personal"}
]});
await syncContact(editedPhone,{fullName:"Morgan Reed",lidJid:editedLid});
await syncContact(namesake,{fullName:"Morgan Reed"});
const removal=chatModificationToAppPatch({contact:null},editedPhone);
assert.equal(removal.operation,proto.SyncdMutation.SyncdOperation.REMOVE);
steps.push({event:"contact-removed",payload:{id:editedPhone}});
processSyncAction({index:removal.index,syncAction:{value:removal.syncAction},operation:removal.operation} as any,
  {emit:socket.emit.bind(socket)} as any,{id:me});
await tick();
async function checkArchivedNames(){
  await send("Morgan Reed","ambiguous");
  assert.equal(steps.at(-1).expected.code,"INVALID_PARAMS");
  assert.deepEqual(steps.at(-1).sent,[]);
  await check("contacts",{query:"Morgan Reed"});
  assert.equal(steps.at(-1).expected.length,2);
  await check("read",{chat:editedLid,receipts:false});
  assert.equal(steps.at(-1).expected.chat.name,"Morgan Reed");
}
await checkArchivedNames();
await session.stop();
steps.push({event:"reopen"});
const waitMs=20;
session=await WhatsAppSession.start(api,fakeHost(store),{resendWaitMs:waitMs});
socket=api.last;
socket.open();
await tick();
await checkSeparateChats();
await checkArchivedNames();
await syncContact(editedPhone,{fullName:"Morgan West",lidJid:editedLid});
await check("contacts",{query:"Morgan"});
await resolve("Morgan Reed");
assert.equal(steps.at(-1).expected.jid,namesake);
await check("read",{chat:"Morgan West",receipts:false});
assert.equal(steps.at(-1).expected.messages[0].id,"8300");
// Unlike the named fields above, the primary group participant may
// be the phone or the hidden ID. The primary also receives the receipt.
const alternateGroup="12101@g.us";
await emit("messages.upsert",{type:"notify",messages:[
  {...msg(8210,"hosted",alternateGroup),key:{remoteJid:alternateGroup,id:"hosted",participant:businesses[0],participantAlt:receiptLid}},
  {...msg(8211,"phone",alternateGroup),key:{remoteJid:alternateGroup,id:"phone",participant:otherPhone,participantAlt:reversedLid}}
]});
await check("read",{chat:alternateGroup});
assert.deepEqual(steps.at(-1).receipts.map(r=>r.participant),[businesses[0],otherPhone]);
await check("read",{chat:receiptLid,receipts:false});
assert.equal(steps.at(-1).expected.chat.id,receiptLid);
await check("read",{chat:reversedLid,receipts:false});
assert.equal(steps.at(-1).expected.chat.id,otherPhone);
assert.equal(steps.at(-1).expected.chat.unread,2);
await check("contacts",{query:"Hosted shop"});
for(const [i,id] of businesses.entries()){
  await check("read",{chat:"Hosted shop "+i,receipts:false});
  const {chat,messages}=steps.at(-1).expected;
  assert.equal(chat.unread,3);
  assert.deepEqual(messages.map(m=>m.sender),[id,id]);
  // Both a saved name and a registration result can select a hosted
  // account. Only the device suffix should disappear from the result.
  const number="3367000099"+i;
  socket.registered.set(number,id.replace("@",":4@"));
  for(const to of ["Hosted shop "+i,"+"+number]){
    await send(to,"reply via "+to);
    const step=steps.at(-1);
    assert.deepEqual(step.sent,[{jid:id,text:"reply via "+to}]);
    assert.equal(step.expected.toName,"Hosted shop "+i);
  }
  await check("read",{chat:"Hosted shop "+i,receipts:false});
  assert.deepEqual(steps.at(-1).expected.messages.filter(m=>m.fromMe).map(m=>m.text),
    ["reply via Hosted shop "+i,"reply via +"+number]);
}
await check("read",{chat:businessGroup});
assert.deepEqual(steps.at(-1).receipts.map(r=>r.participant),businesses);
await check("contacts",{query:"Sync"});
await check("read",{chat:"8700@lid",receipts:false});
await resolve("Sync Second");
await send("sync SECOND","after restart");
assert.deepEqual(steps.at(-1).sent,[{jid:previous,text:"after restart"}]);
await check("read",{chat:previous,receipts:false});
await check("read",{chat:linkedChat});
await check("read",{chat:primary,receipts:false});
// Bot histories are visible alongside regular conversations, whereas
// newsletter and broadcast messages stay out of the conversation list.
const bot="13135551234@bot";
await wire({syncType:types.RECENT, conversations:[
  {id:bot,displayName:"Booking assistant",unreadCount:1,messages:[wrap(msg(2100000010,"schedule",bot))]},
  ...["123@newsletter","123@broadcast"].map(id=>({id,messages:[wrap(msg(2100000011,"announcement",id))]}))
]});
await check("conversations",{limit:1});
assert.equal(steps.at(-1).expected[0].id,bot);
await check("contacts",{query:"Booking assistant"});
assert.equal(steps.at(-1).expected[0].jid,bot);
await check("read",{chat:"Booking assistant",receipts:false});
assert.equal(steps.at(-1).expected.messages[0].sender,bot);
await send(bot,"invalid destination");
assert.equal(steps.at(-1).expected.code,"INVALID_PARAMS");
await emit("messages.upsert",{type:"notify",messages:[msg(2100000012,"updated schedule",bot)]});
await check("read",{chat:"Booking assistant"});
assert.equal(steps.at(-1).receipts.length,2);
await send("Booking assistant","confirm schedule");
assert.deepEqual(steps.at(-1).sent,[{jid:bot,text:"confirm schedule"}]);
for(const suffix of ["msgr","interop","call"]){
  const id="13135551234@"+suffix;
  const name="External "+suffix;
  await wire({syncType:types.RECENT,conversations:[
    {id,displayName:name,messages:[wrap(msg(2100000013,suffix,id))]}
  ]});
  await check("read",{chat:name,receipts:false});
  assert.equal(steps.at(-1).expected.chat.id,id);
  assert.equal(steps.at(-1).expected.messages.length,1);
  await send(id,"invalid destination");
  assert.equal(steps.at(-1).expected.code,"INVALID_PARAMS");
}
// The phone delivers the image before acknowledging the request.
const resend=socket.requestPlaceholderResend.bind(socket);
const history=socket.fetchMessageHistory.bind(socket);
socket.requestPlaceholderResend=async key=>{
  const result=await resend(key);
  await Bun.sleep(waitMs*2);
  return result;
};
socket.fetchMessageHistory=async (...args)=>{
  const result=await history(...args);
  await Bun.sleep(waitMs*2);
  return result;
};
api.files.set("/example",new Uint8Array([1,2,3]));
for(const older of [false,true]){
  const chat=older?"33699999998@s.whatsapp.net":"33699999999@s.whatsapp.net";
  const n=older?8502:8500,id=String(n);
  const placeholder=msg(n,"[image] photo",chat);
  await emit("messages.upsert",{type:"notify",messages:older?[placeholder,msg(n+1,"next",chat)]:[placeholder]});
  const message=attachments[0];
  socket.phoneHas.set(id,{...placeholder,message});
  const before=socket.receipts.length;
  await session.handle({operation:"media",params:{chat,id},readOnly:true});
  assert.equal(socket.receipts.length,before);
  assert.equal(api.downloads.at(-1)?.directPath,"/example");
  steps.push({event:"delayed-media",payload:{chat,id,older,waitMs,message,at:placeholder.messageTimestamp}});
  await check("read",{chat,receipts:false});
}
assert.equal(socket.resendRequests.length,1);
assert.equal(socket.historyRequests.length,1);
await session.stop();
const connections=[];
for(const code of [0,401,403,440]){
  const store=memoryStore(), api=new FakeBaileys();
  if(code) await store.set(CREDS_KEY,{me:{id:me},noiseKey:"n",registered:true});
  const session=await WhatsAppSession.start(api,fakeHost(store));
  if(code){
    api.last.open();
    await tick();
    api.last.close(code);
    await tick();
  }
  const status=session.status();
  try{
    await session.handle({operation:"send",params:{to:"unlisted",text:"hello"},readOnly:false});
    assert.fail("send was accepted while disconnected");
  }catch(e:any){
    assert(e.suggestion);
    connections.push({code,status,error:e.message+"\nSuggestion: "+e.suggestion,errorCode:e.code});
  }
  await session.stop();
}
// Capture the retry timer synchronously so the real session's complete
// backoff sequence can run without waiting several minutes.
const retries=[];
{
  const store=memoryStore(), api=new FakeBaileys();
  await store.set(CREDS_KEY,{me:{id:me},noiseKey:"n",registered:true});
  const session=await WhatsAppSession.start(api,fakeHost(store));
  api.last.open();
  for(const [index,code] of [500,428,undefined,503,408,429,502,500,undefined].entries()){
    const reset=index===8;
    if(reset)api.last.open();
    const timer=globalThis.setTimeout;
    let resume:()=>void,delay:number;
    try{
      globalThis.setTimeout=((fn:()=>void,ms:number)=>{
        resume=fn;delay=ms;
        return {unref(){}};
      }) as typeof setTimeout;
      api.last.close(code);
    }finally{
      globalThis.setTimeout=timer;
    }
    const status=session.status();
    const params={to:"unlisted",text:"hello"};
    try{
      await session.handle({operation:"send",params,readOnly:false});
      assert.fail("send was accepted before reconnect");
    }catch(e:any){
      assert(e.suggestion);
      retries.push({code,reset,delay:delay!,status,params,error:e.message+"\nSuggestion: "+e.suggestion,errorCode:e.code});
    }
    const previous=api.last;
    resume!();
    assert.notEqual(api.last,previous);
  }
  await session.stop();
}
// Exercise the real plugin adapter with a fake socket. Decode the same
// registration properties Baileys would send without opening a connection.
const {mock}=await import("bun:test");
const baileys=await import("baileys");
const {generateRegistrationNode}=baileys;
const fake=new FakeBaileys();
let config:any;
mock.module("baileys",()=>({
  ...baileys,
  makeWASocket:(options:any)=>{config=options;return fake.makeSocket(options)},
  fetchLatestWaWebVersion:async()=>({version:[2,3000,1]}),
  initAuthCreds:()=>fake.initAuthCreds(),
  makeCacheableSignalKeyStore:(keys:any)=>keys
}));
const plugin=whatsappSessions();
const pairing=[];
for(const flow of ["qr","phone","bad-request","rate-overlimit","forbidden","feature-not-available","internal-server-error"]){
  const pair=await plugin.pair("demo",flow==="qr"?{}:{phone:"33600000000"},fakeHost());
  if(flow!=="phone"&&flow!=="qr")fake.last.requestPairingCode=async()=>{throw new Error(flow)};
  const states=[];
  for(const qr of ["first","second"]){
    fake.last.emit("connection.update",{qr});
    await tick();
    states.push(pair.status());
  }
  pairing.push({flow,states});
  await pair.cancel();
}
const pairingCloses=[];
for(const flow of ["qr","phone"]){
  for(const code of [undefined,400,401,402,403,405,408,428,429,440,500,502,503]){
    const pair=await plugin.pair("demo",flow==="qr"?{}:{phone:"33600000000"},fakeHost());
    fake.last.emit("connection.update",{qr:"pending"});
    await tick();
    assert.equal(pair.status().state,"waiting");
    fake.last.close(code);
    await tick();
    pairingCloses.push({flow,code,status:pair.status()});
    await pair.cancel();
  }
}
const blank=new Uint8Array(32);
const node=generateRegistrationNode({registrationId:1,signedPreKey:{keyId:1,keyPair:{public:blank},signature:blank},signedIdentityKey:{public:blank}} as any,config);
const companion={online:config.markOnlineOnConnect,deviceProps:Buffer.from(node.devicePairingData!.deviceProps!).toString("base64")};
console.log(JSON.stringify({me,steps,connections,retries,pairing,pairingCloses,companion}));
