import {nestedJson} from "./nested-json";

// Use identical documents for Jira descriptions and comments, and for
// Confluence's JSON-encoded atlas_doc_format representation.
const leaf={type:"text",text:"é🌿"};
const rich={type:"doc",content:[
  {type:"paragraph",content:[{type:"text",text:"",content:[leaf]},
    {type:"text",text:42},{type:"hardBreak"},{type:"text",text:["a",null,"b"]}]},
  {type:"text",text:false,content:[{type:"text",text:"fallback"}]},
  null,{content:[{type:"text",text:{name:"label"}}]}
]};
const marks=JSON.parse("[".repeat(550)+"0"+"]".repeat(550));
let nested:any=leaf;
for(let i=0;i<320;i++)nested={type:"panel",content:[nested]};
export const documents:Record<string,string>={
  rich:JSON.stringify(rich),
  marks:JSON.stringify({content:[{content:[{...leaf,marks},{type:"hardBreak"},leaf]},leaf]}),
  containers:JSON.stringify({content:[nested,leaf]}),
  numericAttrs:JSON.stringify({content:[{...leaf,attrs:"@extra@"},leaf]}).replace('"@extra@"',nestedJson),
};
