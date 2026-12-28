import {mock} from "bun:test";
import {SessionFile} from "../../src/plugins/types";
import {mediaFileName} from "../../src/plugins/whatsapp/records";
import {handle,bytes} from "./whatsapp-peer";

// Keep Bun's real session supervisor, profile stores and HTTP routes.
mock.module("../../src/plugins/whatsapp/session",()=>({
  whatsappSessions:()=>({
    writeOperations:["send"],
    async pair(){
      const {promise,resolve}=Promise.withResolvers<object|null>();
      const timer=setInterval(async()=>{
        if(await Bun.file(process.env.AGENTIO_HOME+"/scan").exists()){
          clearInterval(timer);
          resolve({session:await this.start(),account:"+12345678"});
        }
      },25);
      return {
        status:()=>({state:"waiting",qr:"fixture"}),
        done:promise,
        cancel:async()=>{clearInterval(timer);resolve(null)}
      };
    },
    start:async()=>({
      status:()=>({state:"open",account:"+12345678"}),
      stop:async()=>{},
      handle:async({operation,params,readOnly})=>{
        const result=handle(process.env.AGENTIO_HOME+"/requests",operation,params,readOnly);
        if(operation!=="media")return result;
        const {mimetype}=result.media;
        return new SessionFile(bytes,mimetype,mediaFileName(result,{kind:"image",mimetype}));
      }
    })
  })
}));
