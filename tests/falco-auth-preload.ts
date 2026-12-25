import "./falco-preload";
import {mock} from "bun:test";
import {checkAnswer} from "../../src/plugins/setup-inputs";
import * as host from "../../src/plugins/host-context";
const context=host.createSetupContext;
const input=JSON.parse(process.env.FALCO_INPUT!);
// Supply scripted answers to the reference terminal UI. Keep validation and
// the non-interactive choice behavior in the reference implementation.
mock.module("../../src/plugins/host-context",()=>({...host,createSetupContext(options){
 const ctx=context(options),ask=ctx.ask;
 ctx.ask=async spec=>{
   if(spec.kind==="choice")return ask(spec);
   console.error("? "+spec.label+":");
   return checkAnswer(spec,input.shift()??"");
 };
 return ctx;
}}));
