import * as display from "../../src/plugins/kite/output";
if (!await Bun.file("/.dockerenv").exists()) throw Error("Docker only");
const cases: object[]=[];
function check(op:string, data:any, render:(data:any,json?:boolean)=>void) {
  function capture(json:boolean){
    const lines:string[]=[];
    const log=console.log;
    console.log=(...args)=>lines.push(args.join(" "));
    try {render(data,json);} finally {console.log=log;}
    return lines;
  }
  const lines=capture(false);
  const wrapped=op==="list"?{documents:data}:op==="comments list"?{threads:data}:op==="workspaces list"?{workspaces:data}:data;
  cases.push({op,value:wrapped,lines});
}
const doc={id:"art_a",type:"markdown",version:2,title:"Sample",url:"https://example.test",description:"A note",summary:"An\nexample",summaryVersion:1,updated:"today"};
const workspace={id:"a",name:"Team",description:"Notes",count:1};
const thread={id:"t",status:"open",anchor:{snippet:"one   two\nthree"},anchorDrifted:true,comments:[{author:null,body:"Test\nMessage",createdAt:"today"}]};
const counts={views:2,uniqueViewers:1,agentReads:1,ownerViews:2,otherViews:0};
check("publish",doc,display.printDocument);
check("get",{...doc,content:"contents\n"},display.printFetchedDocument);
check("get",{...doc,file:"/tmp/file"},display.printFetchedDocument);
check("list",[],display.printDocumentList);
check("list",[doc],display.printDocumentList);
check("workspaces list",[workspace,{...workspace,count:0}],display.printWorkspaces);
check("workspaces create",workspace,display.printWorkspace);
check("organize",{workspaces:[workspace],documents:[{...doc,workspace:"a"},{...doc,workspace:"inbox",summary:null,description:null}],instructions:"Organize"},display.printLibrary);
check("share add",{id:"art_a",isPublic:true,expiresAt:null,people:[{email:"a@example.test",pending:true}],domains:["example.org"],notified:true},display.printSharing);
check("comments list",[],display.printThreads);
check("comments list",[thread,{...thread,anchor:{elementId:"i"},anchorLost:true}],display.printThreads);
check("comments resolve",{...thread,anchor:{snippet:"Long".repeat(17)}},display.printThread);
check("comments reply",{id:"abc",createdAt:"now"},display.printReply);
check("versions",{id:"art_a",currentVersion:2,url:doc.url,retentionDays:30,versions:[{...doc,...counts,kind:"published",created:"now",current:true,bytes:1},{...doc,version:1,views:0,kind:"edited",created:"earlier",bytes:100}]},display.printVersions);
check("versions get",{...doc,currentVersion:3,content:"earlier"},display.printVersionDocument);
check("views",{...doc,...counts,otherViewers:0,retentionDays:30,lastViewedAt:"now",lastViewedVersion:1,viewers:[{you:true,who:"demo",views:1,lastViewedAt:"now",lastVersion:1,access:"owner"}]},display.printDocumentViews);
check("views",{totals:{documents:1,opened:1,neverOpened:0,notOpenedSinceLatestVersion:1,views:2},retentionDays:30,documents:[{...doc,...counts}]},display.printViewsSummary);
console.log(JSON.stringify(cases));
