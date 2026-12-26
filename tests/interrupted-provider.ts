import {createServer} from "node:net";
import {once} from "node:events";
import {existsSync} from "node:fs";
import {strict as assert} from "node:assert";

// Finish sending a valid JSON value, then break the HTTP transfer before
// the declared length or the final chunk. Neither reply is safe to use.
export async function interruptedProvider(reply:(req:Request)=>Promise<{status:number,data:unknown,complete?:boolean,chunked?:boolean}>){
  assert(existsSync("/.dockerenv"));
  const server=createServer(socket=>{
    let input=Buffer.alloc(0),sent=false;
    socket.on("error",()=>{});
    socket.on("data",async chunk=>{
      if(sent)return;
      input=Buffer.concat([input,chunk]);
      const end=input.indexOf("\r\n\r\n");
      if(end<0)return;
      const [line,...fields]=input.subarray(0,end).toString("latin1").split("\r\n");
      const [method,path]=line.split(" ");
      const headers=new Headers();
      for(const field of fields){
        const i=field.indexOf(":");
        headers.append(field.slice(0,i),field.slice(i+1).trim());
      }
      const size=Number(headers.get("content-length")||0);
      if(input.length<end+4+size)return;
      sent=true;
      const req=new Request("http://"+headers.get("host")+path,{method,headers,body:size?input.subarray(end+4):undefined});
      const {status,data,complete,chunked}=await reply(req);
      const body=JSON.stringify(data);
      const length=Buffer.byteLength(body);
      const head="HTTP/1.1 "+status+" Reply\r\nConnection: close\r\nContent-Type: application/json\r\nRetry-After: 0\r\n";
      if(chunked)socket.write(head+"Transfer-Encoding: chunked\r\n\r\n"+length.toString(16)+"\r\n"+body+"\r\n");
      else socket.write(head+"Content-Length: "+(length+(complete?0:64))+"\r\n\r\n"+body);
      if(complete)socket.end();
      else setTimeout(()=>socket.end(),75);
    });
  });
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  const addr=server.address();
  assert(addr&&typeof addr!=="string");
  return {origin:"http://127.0.0.1:"+addr.port,stop:()=>server.close()};
}
