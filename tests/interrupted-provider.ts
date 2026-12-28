import {createServer} from "node:net";
import {once} from "node:events";
import {existsSync} from "node:fs";
import {strict as assert} from "node:assert";

// Keep this port below the Linux ephemeral range in the Docker test image.
// Releasing a random port lets another fixture claim it before the request.
export const refusedOrigin="http://127.0.0.1:18081";

// Finish sending a valid payload, then break the HTTP transfer before
// the declared length or the final chunk. Neither reply is safe to use.
export async function interruptedProvider(reply:(req:Request)=>Promise<{status:number,data:unknown,complete?:boolean,chunked?:boolean,retryAfter?:number[]}|null>){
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
      const response=await reply(req);
      // The server received the full request but closed before sending a status.
      if(response===null){socket.end();return}
      const {status,data,complete,chunked,retryAfter=[0]}=response;
      const body=data instanceof Response?Buffer.from(await data.arrayBuffer()):Buffer.from(JSON.stringify(data));
      const type=data instanceof Response?data.headers.get("content-type")||"application/octet-stream":"application/json";
      const encoding=data instanceof Response&&data.headers.get("content-encoding");
      const head="HTTP/1.1 "+status+" Reply\r\nConnection: close\r\nContent-Type: "+type+"\r\n"+
        (encoding?"Content-Encoding: "+encoding+"\r\n":"")+
        retryAfter.map(seconds=>"Retry-After: "+seconds+"\r\n").join("");
      if(status===204){
        assert(complete&&!body.length);
        socket.end(head+"\r\n");
        return;
      }
      if(chunked){
        assert(!complete&&body.length);
        const headers=head+"Transfer-Encoding: chunked\r\n\r\n"+body.length.toString(16)+"\r\n";
        socket.write(Buffer.concat([Buffer.from(headers),body,Buffer.from("\r\n")]));
      }else{
        const headers=head+"Content-Length: "+(body.length+(complete?0:64))+"\r\n\r\n";
        socket.write(Buffer.concat([Buffer.from(headers),body]));
      }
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
