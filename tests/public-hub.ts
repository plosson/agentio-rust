import { withRustScreens } from "./dashboard-sources";
import {version} from "../../package.json";
import {nestedMetadata} from "./nested-json";
import assert from "node:assert/strict";
import {handleMcp} from "../../src/daemon/mcp";
import {handleUiRequest} from "../../src/daemon/routes-ui";

export async function checkPublicHub(url:string) {
  const root=await fetch(url,{redirect:"manual"});
  assert.equal(root.status,302);
  assert.equal(root.headers.get("location"),"/ui");
  const referencePage=await handleUiRequest(new Request(url+"/ui/"),"127.0.0.1",{version});
  assert(referencePage?.ok);
  const referenceHtml=withRustScreens(await referencePage.text());
  const catalog=/^const PLUGIN_METADATA = (.*);$/m;
  const metadata=JSON.parse(referenceHtml.match(catalog)![1]);
  const referenceNonce=referencePage.headers.get("content-security-policy")!.match(/script-src 'nonce-([^']+)'/)![1];
  let install="";
  const nonce=async()=>{
    const page=await fetch(url+"/ui/");
    assert.equal(page.headers.get("cache-control"),"no-store");
    assert.equal(page.headers.get("x-frame-options"),"DENY");
    const policy=page.headers.get("content-security-policy")!;
    assert(!policy.includes("unsafe-inline"));
    const value=policy.match(/script-src 'nonce-([^']+)'/)![1];
    const html=await page.text();
    assert(html.includes('<script nonce="'+value+'">'));
    assert(html.includes('<style nonce="'+value+'">'));
    assert(!html.includes("__PLUGIN_METADATA__"));
    assert(!html.includes("docker fixture password"));
    assert.deepEqual(JSON.parse(html.match(catalog)![1]),metadata);
    for(const [key,header] of referencePage.headers){
      if(key!=="content-length")assert.equal(page.headers.get(key),header.replaceAll(referenceNonce,value),key);
    }
    // Compare the screens, model and styles independently of the Rust
    // installation command and the spelling of the IP helper.
    const normalize=(page:string)=>page.replace(/const INSTALL_COMMAND = [^\n]+\nconst isIpHost = [\s\S]*?\nconst MCP_CMD_PATTERN = /,"const MCP_CMD_PATTERN = ");
    install=JSON.parse(html.match(/^const INSTALL_COMMAND = (.*);$/m)![1]);
    assert(install.startsWith("curl -fsSL https://raw.githubusercontent.com/plosson/agentio-rust/main/scripts/install.sh | sh"));
    const expected=referenceHtml.replaceAll(referenceNonce,value).replace(catalog,"");
    const lines=normalize(html.replace(catalog,"")).split("\n"),reference=normalize(expected).split("\n");
    for(let i=0;i<reference.length;i++)assert.equal(lines[i],reference[i],"admin page line "+(i+1));
    assert.equal(lines.length,reference.length);
    return value;
  };
  assert.notEqual(await nonce(),await nonce());
  for(const [path,type] of [["/ui/icon.svg?v=3","image/svg+xml"],["/ui/icon.png","image/png"],["/favicon.ico","image/png"]]){
    const response=await fetch(url+path);
    assert.equal(response.headers.get("content-type"),type);
    assert((await response.arrayBuffer()).byteLength>1000);
  }
  const guide=await (await fetch(url+"/install.md")).text();
  assert(guide.includes("agentio login "+url));
  assert(guide.includes("\n    "+install+"\n"));
  assert(!guide.includes("docker fixture password"));
  const forwarded=await (await fetch(url+"/install.md",{headers:{"X-Forwarded-Proto":"https"}})).text();
  assert(forwarded.includes("agentio login https://"));
  const endpoint=url+"/mcp";
  const rpc=(method:string,params:any={},id:any=1)=>JSON.stringify({jsonrpc:"2.0",id,method,params});
  const deep="[".repeat(1500)+"1e400"+"]".repeat(1500);
  const envelope=(fields:string)=>'{"jsonrpc":"2.0","method":"ping",'+fields+'}';
  const bodies=["{","[]","null","{}",'{"jsonrpc":"2.0","result":{}}',
    rpc("ping",{},"call\ud800"),rpc("ping",{},"\0d800\udFFF\\ud800🌱"),
    rpc("ping",{"\ud800":1}),rpc("initialize",{protocolVersion:"\udfff"}),
    rpc("tools/call",{name:"a\ud800b"},"\udfff"),rpc("bad\ud800",{},"\0!"),
    rpc("ping",[],"err\ud800"),rpc("tools/list",{},"\udc00"),
    envelope('"id":"\\ud800","ignored":'+deep),envelope('"id":1,"\\udfff":false'),
    envelope('"id":"\\ud800","bad":1e}'),envelope('"id":"\\ud800","id":"last"'),
    '{"jsonrpc":"2.0","result":"\\ud800"}','{"jsonrpc":"2.0","method":"\\udfff"}',
    envelope('"id":1,"params":{"extra":1e400}'),envelope('"id":1e400'),
    envelope('"id":2,"params":{"extra":'+deep+'}'),envelope('"id":'+deep),
    envelope('"id":3,"params":'+deep),envelope('"id":4,"ignored":'+deep.slice(1)),
    envelope('"id":5,"id":"last","method":"tools/call","params":{"name":"install_agentio","arguments":'+deep+'}'),
    envelope('"id":1,"params":{"extra":1e}'),envelope('"id":1,"params":{"extra":true,}'),
    envelope('"id":1,"params":{"extra":'+deep+'},"method":null'),
    envelope('"id":1,"params":{"name":"ignored","name":"install_agentio"},"method":"tools/call"'),
    rpc("ping").padEnd(65536),rpc("ping").padEnd(65537),
    envelope('"id":9007199254740993'),envelope('"id":-0'),envelope('"id":1e-7'),
    '{"jsonrpc":"2.0","method":"notifications/initialized"}',rpc("ping"),rpc("ping",{extra:nestedMetadata}),rpc("ping",[]),rpc("ping",{},null),
    "\uFEFF"+rpc("ping"),rpc("initialize",{protocolVersion:"2025-06-18"}),rpc("initialize",{protocolVersion:"future"}),
    rpc("tools/list",{},"call"),rpc("unknown"),rpc("tools/call",{name:"no"}),rpc("tools/call",{name:{}}),
    rpc("tools/call",{name:"install_agentio"}),rpc("initialize",{protocolVersion:"2025-03-26"}),rpc("initialize"),"a".repeat(65537)];
  for(const body of bodies){
    const init={method:"POST",body,headers:{"Content-Type":"application/json"}};
    const ref=await handleMcp(new Request(endpoint,init),version);
    const response=await fetch(endpoint,init);
    assert.equal(response.status,ref.status,body.slice(0,120));
    if(ref.status===202){assert.equal(await response.text(),"");continue}
    const refText=await ref.text(), reply=await response.text();
    const expected=JSON.parse(refText),actual=JSON.parse(reply);
    // JSON.parse alone hides differences in numeric IDs beyond 2^53.
    if(expected.result && !Object.keys(expected.result).length)assert.equal(reply,refText);
    if(expected.result?.instructions){
      assert(actual.result.instructions.includes("install_agentio"));
      assert(actual.result.instructions.includes("gmail (Gmail)"));
      assert(!actual.result.instructions.includes("private-fixture-profile"));
      assert(actual.result.instructions.length<=4096);
    }
    if(expected.result?.content){
      assert.equal(actual.result.content[0].text,guide);
      expected.result.content[0].text=guide;
    }
    assert.deepEqual(actual,expected);
  }
  const get=await fetch(endpoint);
  assert.equal(get.status,405);
  assert.equal(get.headers.get("allow"),"POST");
  assert.equal((await fetch(endpoint,{method:"POST",headers:{origin:"https://other.invalid"},body:rpc("tools/list")})).status,403);
  console.log("Public UI, per-request nonce, icons, install guide and "+bodies.length+" MCP body comparisons passed");
  return {metadata,install};
}
