import {mock} from "bun:test";
import "./picsi-preload";

// Use the same explicit synthetic input as the native --no-browser path.
// The real Bun renewal hook normally delegates this step to a browser.
mock.module("../../src/plugins/picsi/auth",()=>({
  signInWithBrowser:(context:any)=>context.ask({kind:"secret",label:"Picsi session token"})
}));
