import {SERVICE_PLUGINS} from "../../src/plugins/registry";
import {profileDetails} from "../../src/plugins/profile-details";

const credentials:any={
  email:"demo@example.test",name:"Example",userEmail:"owner@example.test",organizationName:"Demo",
  environment:"test",teamName:"Team",model:"model",displayName:"Display",username:"a b",userName:"Example",
  channelName:"Workspace",type:"token",kind:"account",userId:"user",key:"example-key:PRIVATE",
  baseUrl:"https://site.test",siteUrl:"https://site.test",url:"https://example.test",token:"PRIVATE"
};
// An imported object with an own toString field has no usable string
// conversion. If a description hook throws, Bun falls back to the brand.
const malformed={toString:"PRIVATE"};
export const rows=[];
for(const plugin of SERVICE_PLUGINS){
  const cases:any[]=[null,{}, {token:"PRIVATE",apiKey:"PRIVATE"}];
  switch(plugin.id){
    case "github":cases.push({username:42},{username:0},{username:"dev!'()* /名字"},credentials);break;
    case "higgsfield":cases.push({key:"🌍🌍🌍🌍ab:PRIVATE"},{key:"short:PRIVATE"},credentials);break;
    case "dropbox":cases.push({email:null,name:"fallback"},{email:0,name:"ignored"},credentials);break;
    case "spotify":cases.push({displayName:null,userId:"fallback"},{displayName:false,userId:"ignored"},credentials);break;
    case "falco":cases.push({organizationName:"only team"},{userEmail:"",organizationName:"missing email"},credentials);break;
    case "picsi":cases.push({email:"",name:"fallback"},{email:123,name:"ignored"},credentials);break;
    case "recommand":cases.push({environment:"sandbox",teamName:17},credentials);break;
    case "secrets":cases.push({values:{PRIVATE:"PRIVATE"}},{values:{a:"a",b:"b",c:123}});break;
    case "elastic":cases.push(
      ["PRIVATE",null],"🌿a","x".repeat(42),"x".repeat(43),Array(200).fill("PRIVATE"),
      {'' :{}, '03':{},'2':{},'10':{},cloud:{}},
      {kibana:{url:"https://kibana.test"},custom:{value:"PRIVATE"}},{elasticsearch:{url:"https://example.test"},kibana:{url:"https://site.test"},cloud:{apiKey:"PRIVATE"}});break;
    case "pagerio":cases.push({url:"https://example.test/PRIVATE"});break;
    case "notes":cases.push({baseUrl:"\ufeffhttps://example.test/trim\ufeff"},{baseUrl:"javascript:PRIVATE"},{baseUrl:"https://user:PRIVATE@example.test"},{baseUrl:"https://example.test/"+ "x".repeat(401)},credentials);break;
    case "claude":case "chatgpt":cases.push({kind:"apiKey",apiKey:"PRIVATE"},credentials);break;
    case "slack":cases.push({type:"webhook",channelName:"bugs",url:"https://hooks.test/PRIVATE"},credentials);break;
    case "gchat":cases.push({type:"webhook",url:"https://example.test/PRIVATE"},credentials);break;
    case "gmail":cases.push({email:"🌿".repeat(100)},{email:"🌿".repeat(101)},{email:"\ufeff alice \ufeff"},{email:"\u0085alice\u0085"},{email:"x".repeat(201)},credentials);break;
    default:cases.push(credentials);
  }
  switch(plugin.id){
    case "github":cases.push({username:malformed},{username:[["demo",malformed]]},{username:{name:"ignored"}});break;
    case "chatgpt":case "claude":
      cases.push({kind:"account",email:"Example",model:[malformed]},
        {kind:"apiKey",email:malformed,model:"demo"},{kind:"account",email:{valueOf:42},model:"demo"});break;
    case "slack":cases.push({type:"token",userName:malformed,teamName:"Team"},
      {type:"token",userName:"Example",teamName:["Team",malformed]});break;
    case "recommand":cases.push({environment:"sandbox",teamName:malformed});break;
    case "falco":cases.push({userEmail:malformed,organizationName:"Team"},{userEmail:"Example",organizationName:malformed});break;
  }
  for(const c of cases)rows.push({service:plugin.id,credentials:c,hasDescription:typeof plugin.profile?.describe==="function",expected:profileDetails(plugin,c)});
}
if(import.meta.main)console.log(JSON.stringify(rows));
