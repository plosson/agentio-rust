import {nestedMetadata} from "./nested-json";
import {commands} from "./atlassian-commands";
import {documents} from "./atlassian-documents";
import {strict as assert} from "node:assert";
const {registerConfluenceCommands}=await import("../../src/plugins/confluence/commands");

const space={id:"42",key:"OPS",name:"Operations",status:"current",type:"global",
  description:{plain:{value:"🌳".repeat(49)+"xx tail"}}};
const page={id:"77",spaceId:"42",title:"Meeting",parentId:"1",status:"draft",version:{number:6},
  authorId:"alice",createdAt:"2026-01-01",_links:{webui:"/spaces/OPS/pages/77"}};
const html="<P>first &amp; second&nbsp; &lt; &gt; &quot; &#39;</P>\n <p class='x'>line<BR />break<br><br/><br>again</p>\ufeff<p>a<br\ufeff/>b<br\u0085/>c</p>";
const adf={type:"doc",content:[
  {type:"paragraph",content:[{type:"text",text:"A"},{type:"hardBreak"},{type:"text",text:"B"}]},
  {type:"bulletList",content:[{type:"listItem",content:[{type:"text",text:"C"}]}]}
]};
const {check,finish,transport}=commands("confluence",registerConfluenceCommands,(url,method,mode,index)=>{
  const path=url.pathname.replace("/ex/confluence/team/wiki/api/v2","");
  const err=Number(mode)||(mode==="conflict"&&index===2?409:0);
  if(err)return new Response('{"message":"denied"}',{status:err,headers:{"Retry-After":"0"}});
  if(mode==="empty")return Response.json({results:[]});
  switch(path){
    case "/spaces":
      if(url.searchParams.has("keys"))return Response.json({results:mode==="missing"?[]:[space]});
      return Response.json({results:[space,{...space,key:"DOC",description:{plain:{value:""}}}]});
    case "/spaces/42":return Response.json(space);
    case "/spaces/42/pages":
    case "/pages":
      if(method==="POST")return Response.json({...page,status:"current"});
      return Response.json({results:[page,{...page,id:"78",parentId:null,_links:null}]});
    case "/pages/77":
      if(method==="PUT")return Response.json({...page,version:{number:7}});
      if(mode==="absent")return Response.json(page);
      const body:any={storage:{value:html}};
      if(mode!=="fallback"){
        body.view={value:mode==="blank"?"":"<p>Rendered</p> <p>HTML</p>"};
        body.atlas_doc_format={value:mode==="blank"?"":mode==="invalid"?"not JSON":JSON.stringify(mode==="nested"?{...adf,attrs:nestedMetadata}:adf)};
      }
      return Response.json({...page,body});
    case "/pages/77/footer-comments":
      return Response.json({results:[
        {...page,body:{storage:{value:html}}},
        {...page,id:"12",body:{storage:{value:"🌳".repeat(105)}}},
        {...page,id:"13",authorId:null}
      ]});
    case "/footer-comments":return Response.json({id:"comment-9"});
    case "/ex/confluence/team/wiki/rest/api/search":
      return Response.json({results:[
        {content:{type:"page",id:"77",title:"Title",space:{key:"OPS"}},lastModified:"now",url:"/spaces/OPS/pages/77",excerpt:html},
        {content:{id:"78"},title:"Fallback",excerpt:"<b></b>"},
        {excerpt:"🌳".repeat(80)},{title:"No excerpt"}
      ]});
    default:throw Error(path);
  }
});
for(const cmd of ["spaces","pages","search"]){
  await check([cmd]);
  await check([cmd],"empty");
  for(const n of ["-2","0","2.5","3items","+4","01","bad","all"," 20 "])await check([cmd,"--limit",n]);
}
await check(["spaces","--type","personal"]);
await check(["spaces","--type",""]);
for(const args of [["--space","OPS"],["--space","42"],["--space-id","42"],["--space-id","42","--space","ignored"],
  ["--space-id","","--space","OPS"],["--space","OPS","--parent","1"],["--parent",""],["--space",""]]){
  await check(["pages",...args]);
}
await check(["pages","--space","NONE"],"missing");
await check(["search","--cql","label = meeting","--text",'a "quote" + & 🌳',"--space","OPS","--type","page"]);
await check(["search","--text","","--cql",""]);
await check(["comments","77"]);
await check(["comments","77"],"empty");
await check(["get","77"]);
await check(["get","77","--format","invalid"]);
await check(["get","77","--format","atlas_doc_format"],"nested");
for(const value of [...Object.values(documents),documents.marks+"!",{content:[]},true,123,
  ["not","json"],[documents.rich],{toString:null},JSON.stringify({content:[{type:"text",text:{toString:null}}]})]){
  await check(["get","77","--format","atlas_doc_format"],"raw:"+JSON.stringify({...page,
    body:{atlas_doc_format:{value},storage:{value:"<p>Wrong format</p>"}}}));
}
for(const fmt of ["storage","view","atlas_doc_format"]){
  for(const scenario of ["","fallback","blank","absent","invalid"])await check(["get","77","--format",fmt],scenario);
}
const create=["create","--title","New","--space","OPS"];
const update=["update","77"];
const comment=["comment","77"];
const message="\nA <tag> & 🌳\nline\n\n\n\nend\n\n";
await check(["create","--title","New"]);
await check([...create,"--content","x"],"missing");
await check(["create","--title","New","--space-id","42","--parent","1","--content","ok"]);
await check(["create","--title","New","--space","42","--content","ok"]);
await check([...update,"--title","Rename","--content","new"]);
const updated=await check([...update,"--content","body"]);
assert.deepEqual(updated[1][4],{id:"77",status:"draft",title:"Meeting",version:{number:7},body:{representation:"storage",value:"<p>body</p>"}});
assert.equal((await check([...update,"--content","body"],"conflict")).length,2);
for(const cmd of [create,update,comment]){
  const option=cmd===comment?[]:["--content"];
  await check(cmd);
  await check(cmd,""," \n");
  await check(cmd,"","  pasted\ntext\n");
  await check([...cmd,...option,""],"","  fallback\n");
  await check([...cmd,...option,message]);
  await check([...cmd,...option,"\n\n\n"]);
  await check(cmd,"","",true);
  for(const remote of [false,true]){
    const calls=await check([...cmd,...option,"text"],"","",true,remote);
    assert.equal(calls.length,0);
  }
}
for(const status of [400,401,403,404,429,500,503]){
  for(const args of [["spaces"],["search"],[...update,"--content","new"],[...comment,"reply"]]){
    assert.equal((await check(args,String(status))).length,1);
  }
}
await transport(["spaces"],[...update,"--content","updated"]);
await check([...comment,"reply"],"move-307");
await check(["search","--space",'a"b',"--text",'a"b + ~ *']);
for(const data of [{version:{}},{id:42,title:null,spaceId:7,status:false,createdAt:null,version:{number:"7"}}]){
  await check(["get","77"],"raw:"+JSON.stringify(data));
}
for(const args of [["pages"],["comments","77"]]){
  for(const row of [null,{}, {version:null},{version:{}},{id:42,title:null,spaceId:7,status:false,createdAt:null,version:{number:"7"}}]){
    await check(args,"raw:"+JSON.stringify({results:[page,row]}));
  }
}
// A broken current page must not be overwritten.
for(const data of [null,{}, {version:null}, {...page,body:{storage:{value:{}}}}, {...page,body:{storage:{value:42}}}]){
  for(const args of [["get","77"],[...update,"--content","replacement"]]){
    const calls=await check(args,"raw:"+JSON.stringify(data));
    assert.deepEqual(calls.map(c=>c[0]),["GET"]);
  }
}
// Even a successful HTTP response can lack the mapped page or comment.
for(const data of [null,{}, {version:null},{version:{}}]){
  for(const args of [[...create,"--content","hi"],[...comment,"hello"],[...update,"--content","hi"]]){
    const calls=await check(args,"raw:write:"+JSON.stringify(data));
    assert.equal(calls.filter(c=>c[0]!=="GET").length,1);
  }
}
finish();
