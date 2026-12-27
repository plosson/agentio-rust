// Feed the pinned Bun client a workspace and record its actual Web API calls.
// The Rust comparison replays these calls against an isolated loopback server.
import {SlackClient} from '../../src/plugins/slack/client';
import {collectMessages,checkRange} from '../../src/plugins/slack/messages';
import {printSlackMessages} from '../../src/plugins/slack/output';
import {exportSlackAttachments} from '../../src/plugins/slack/attachments';

const root=process.argv[2];
const team=process.argv[3];
const client=new SlackClient({type:'token',token:'fixture'});
const parent='1704067201.100000',old='1704060000.000100';
const reply={user:'U02',ts:'1704067202.000001',thread_ts:parent,text:'Hi <@U01|old> <!subteam^> <!subteam^ops> <!subteam^S|@team>\n<#C01> <!here>'};
const original={user:'U01',ts:parent,text:'<https://a.com|link> &amp; <!subteam^S123|@ops> &lt;ok&gt;',reply_count:2,
  files:[{id:'F000001',mode:'hosted',name:'../File, one.txt',size:10,mimetype:'text/plain'},
    {id:'F000002',name:'../file, one.TXT',mode:'tombstone'},{id:'F000003',mode:'external',title:'elsewhere'},
    {id:'F000005',name:'../file, one (3).txt'},{id:'F000006',name:'../FILE, ONE.txt'},
    {id:'F000007',name:'a "quoted"\nfile.pdf',size:1e-7}]};
const calls:any[]=[];
globalThis.fetch=async (url,options)=>{
  const method=String(url).split('/').pop();
  const params=Object.fromEntries(new URLSearchParams(String(options.body)));
  let data:any={ok:true};
  switch(method){
    case 'users.conversations': data.channels=[{id:'D01',user:'U02',is_im:true},{id:'D02',user:'USLACKBOT',is_im:true},{id:'C01',name:'engineering'}];break;
    case 'conversations.list': data.channels=[{id:'C01',name:'engineering'},{id:'C02',name:'outside'}];break;
    case 'conversations.history':
      if(params.channel==='C02'){data={ok:false,error:'missing_scope',needed:'channels:history'};break}
      if(params.channel==='D01'){data.messages=[{ts:'1704067205.000001',bot_profile:{name:'Bot'},text:'<mailto:hello@x.dev|hello@x.dev>'}];break}
      if(params.cursor){data.messages=[original];break}
      // The broadcast is seen first, but the earlier search reply heads the group.
      data.messages=[reply,{ts:'1704067230.000010',thread_ts:old,text:'Last reply',user:'U03'}];data.response_metadata={next_cursor:'abc'};break;
    case 'conversations.replies':
      data.messages=params.ts===old?[{ts:old,user:'U01',text:'&lt;@U02&gt;\ufeffsent\u0085one &amp;amp; two three four five',
        files:[{id:'F000099',name:'outside-range.txt'}]}]
        :[original,reply,{ts:'1704067203.000011',user:'U03',thread_ts:parent,text:'<#C01|eng>',files:[{id:'F000004',mode:'hidden_by_limit'}]}];break;
    case 'search.messages':
      data.messages={matches:[{...reply,channel:{id:'C01'}},...['1704067200.000111','1704067210.010000'].map(ts=>({
        ts,thread_ts:'ignored',text:'<!date^123^{date}|yesterday> <@U99> <https://x.dev|x.dev>',user:'U02',channel:{id:'C01'},permalink:'https://test.slack.com/archive/p1?thread_ts='+old})),
        {ts:'1704067200.011111',channel:{id:'C02'}},{ts:'1704000000.000010',channel:{id:'C01'}}]};break;
    case 'auth.test': Object.assign(data,{url:'https://test.slack.com/workspace//',team_id:team,user_id:'U01'});break;
    case 'users.list':data.members=[{id:'U01',name:'first',profile:{display_name:'One',real_name:'First Name',email:'private@example.invalid'}},
      {id:'U02',name:'second',real_name:'Two',deleted:true},{id:'U03',name:'third',is_bot:true}];break;
    default:throw Error(method)
  }
  calls.push({method,params,data});
  return Response.json(data);
};
const cases=[];
for(const raw of [false,true]){
  const result=await collectMessages(client,{range:checkRange('2024-01-01','2024-01-01'),includePublic:true,raw});
  const lines:string[]=[];
  const log=console.log;
  console.log=(s)=>lines.push(s);
  printSlackMessages(result);
  console.log=log;
  cases.push({raw,calls:calls.splice(0),result,output:lines.join('\n')});
}
const manifest=await exportSlackAttachments(client,cases[0].result,{dryRun:true,outDir:root});
console.log(JSON.stringify({cases,json:await Bun.file(manifest.manifestJson).text(),csv:await Bun.file(manifest.manifestCsv).text()}));
