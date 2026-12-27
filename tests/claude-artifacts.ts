import {nestedJson} from "./nested-json";
import {strict as assert} from "node:assert";
import {ClaudeArtifactsClient} from "../../src/plugins/claude/artifacts-client";
assert(await Bun.file("/.dockerenv").exists());
const token="sk-ant-oat-fixture";
const extra=nestedJson.replace("1e400","42");
const cases:any[]=[];
const secret="failure "+token+" sk-ant-api-other and sk=private";
for(const tool of ["get_artifact","publish_version","edit_version","delete_artifact"]){
  const payloads=[
    {text:'{"id":1,"extra":'+nestedJson+',"result":{"content":[]}}'},
    {text:'data: {"id":1,"extra":'+nestedJson+',"result":{"content":[]}}\n\n'},
    {text:'{"id":1,"extra":'+nestedJson+',"error":{"code":-32603,"message":"failed"}}'},
    {text:'{"id":1,"error":{"extra":'+nestedJson+',"message":"failed"}}'},
    {text:'{"id":1,"extra":'+nestedJson+',"result":{"content":[]}}!'},
    {text:'{"id":1,"extra":'+extra+',"result":{"content":[]}}'},
    {text:'data: {"id":1,"meta":'+extra+',"result":{"content":[]}}\n\n'},
    {text:'{"id":1,"extra":'+extra+',"error":{"code":-32603,"message":"failed"}}'},
    ...[400,401,403,404,429,500,502].map(status=>({status,text:secret})),
    {text:'\ufeff{"id":1,"result":{"content":[]}}'},
    {text:'data: \ufeff{"id":1,"result":{"content":[]}}\n\n'},
    {text:'data: \u0085{"id":1,"result":{"content":[]}}\n\n'},
    {text:'{"id":1.0,"result":{"content":[]}}'},
    {text:'{"id":1,"error":{"message":42,"code":-32603.0}}'},
    {text:'{"id":1,"error":{"message":["invalid",{}]}}'},
    {text:'{"id":1,"result":{"isError":1,"content":[{"text":123},{"text":{"detail":true}}]}}'},
    {text:"broken"},{text:'{"id":2,"result":{}}'},{text:'{"id":1}'},
    ...[-32603,-32601].map(code=>({text:JSON.stringify({id:1,error:{message:secret,code}})})),
    ...[{}, {content:[null]}, {content:[]},
      ...[400,401,403,404,429,500,0].map(status=>({isError:true,content:[{text:status?"HTTP "+status:"failed"},{text:secret}]}))
    ].map(result=>({text:JSON.stringify({id:1,result})})),
    {text:'data: {"id":2}\r\n\r\ndata: {"id":1,\r\ndata: "result":{"content":[]}}\r\n\r\n'}
  ];
  for(const payload of payloads){
    const fixture:any={tool,...payload};
    globalThis.fetch=(async (url,opts)=>{
      fixture.request=JSON.parse(opts!.body as string);
      fixture.headers=opts!.headers;
      return new Response(payload.text,{status:(payload as any).status??200});
    }) as typeof fetch;
    try{
      const client=new ClaudeArtifactsClient({kind:"oauth",token});
      fixture.ok=await (client as any).call(tool,{slug:"sample"});
    }catch(e:any){
      assert(e.code);
      fixture.error=[e.code,e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")];
      assert(!fixture.error[1].includes(token));
    }
    cases.push(fixture);
  }
}
console.log(JSON.stringify(cases));
