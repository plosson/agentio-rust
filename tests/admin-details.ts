import {SERVICE_PLUGINS} from "../../src/plugins/registry";
import {profileDetails} from "../../src/plugins/profile-details";

const credentials:any={
  email:"demo@example.test",name:"Example",userEmail:"owner@example.test",organizationName:"Demo",
  environment:"test",teamName:"Team",model:"model",displayName:"Display",username:"a b",userName:"Example",
  channelName:"Workspace",type:"token",kind:"account",userId:"user",key:"example-key:PRIVATE",
  baseUrl:"https://site.test",siteUrl:"https://site.test",url:"https://example.test",token:"PRIVATE"
};
const rows=[];
for(const plugin of SERVICE_PLUGINS){
  const cases:any[]=[null];
  switch(plugin.id){
    case "secrets":cases.push({values:{PRIVATE:"PRIVATE"}},{values:{a:"a",b:"b",c:123}});break;
    case "elastic":cases.push({elasticsearch:{url:"https://example.test"},kibana:{url:"https://site.test"},cloud:{apiKey:"PRIVATE"}});break;
    case "pagerio":cases.push({url:"https://example.test/PRIVATE"});break;
    case "notes":cases.push({baseUrl:"javascript:PRIVATE"},{baseUrl:"https://user:PRIVATE@example.test"},{baseUrl:"https://example.test/"+ "x".repeat(401)},credentials);break;
    case "claude":case "chatgpt":cases.push({kind:"apiKey",apiKey:"PRIVATE"},credentials);break;
    case "slack":cases.push({type:"webhook",channelName:"bugs",url:"https://hooks.test/PRIVATE"},credentials);break;
    case "gchat":cases.push({type:"webhook",url:"https://example.test/PRIVATE"},credentials);break;
    case "gmail":cases.push({email:"x".repeat(201)},credentials);break;
    default:cases.push(credentials);
  }
  for(const c of cases)rows.push({service:plugin.id,credentials:c,expected:profileDetails(plugin,c)});
}
console.log(JSON.stringify(rows));
