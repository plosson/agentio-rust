import {listener} from "./provider-https";
import {interruptedProvider} from "./interrupted-provider";

// The regular handler records the request and applies any write before we
// interrupt the response. A subsequent verification read sees that change.
export async function falcoProvider(mode:()=>string,reply:(req:Request)=>Promise<Response>,ready=()=>true){
  const server=Bun.serve({...listener,fetch:reply});
  const broken=await interruptedProvider(async req=>{
    const [,code,target,framing]=mode().split(":");
    const path=new URL(req.url).pathname;
    const cut=ready()&&(target.endsWith("/")?path.startsWith(target):path===target);
    const response=await reply(req);
    const status=cut?Number(code):response.status;
    const data=status>=400?{error:"incomplete"}:response.status===204&&cut?{}:response;
    return {status,data,complete:!cut,chunked:cut&&framing==="chunked"};
  });
  return {
    get origin(){return mode().startsWith("cut:")?broken.origin:server.url.origin},
    stop(){broken.stop();server.stop(true)}
  };
}
