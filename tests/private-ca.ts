import assert from "node:assert/strict";
import {networkInterfaces} from "node:os";
import {existsSync} from "node:fs";
assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=process.env.HOME!;
const requests:string[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,tls:{
  key:Bun.file(home+"/server.key"),cert:Bun.file(home+"/server.pem")
},fetch(req){
  const path=new URL(req.url).pathname;
  requests.push(path);
  if(path==="/v1/profiles")return Response.json({profiles:[
    {service:"secrets",name:"shared",readOnly:true,hasCredentials:true}
  ],canManageProfiles:false});
  return new Response("<rss version=\"2.0\"><channel><title>Office feed</title><link>https://example.test</link></channel></rss>",
    {headers:{"content-type":"application/rss+xml"}});
}});
try{
  for(const cli of [["bun","../src/index.ts"],["./target/release/agentio"]]){
    for(const mode of ["untrusted","wrong-name","trusted"])for(const hub of [false,true]){
      requests.length=0;
      const url=mode==="wrong-name"?server.url.origin.replace("127.0.0.1","wrong.test"):server.url.origin;
      const env={...process.env};
      if(mode==="untrusted")delete env.NODE_EXTRA_CA_CERTS;
      if(hub){
        env.AGENTIO_HOME=home+"/client";
        env.AGENTIO_PASSPHRASE="";
        env.AGENTIO_TOKEN="agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo";
      }
      const args=hub?["profile","list"]:["rss","info",url+"/feed"];
      const child=Bun.spawn([...cli,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:15000});
      const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
      if(mode==="trusted"){
        assert.equal(code,0,err);
        assert.match(out,hub?/shared/:/Office feed/);
        assert.deepEqual(requests,hub?["/v1/profiles"]:["/feed","/feed"]);
      }else{
        assert(code!==null&&code>0&&code<128,err);
        assert.deepEqual(requests,[]);
      }
    }
  }
  console.log("Bun and Rust accepted the private RSS and hub issuer and rejected untrusted and wrong-name certificates");
}finally{server.stop(true)}
