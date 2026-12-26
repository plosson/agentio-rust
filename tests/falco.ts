import { buildDraftPayload } from "../../src/plugins/falco/billing-document";
import { computeDocument, computeDueDate, parseDueDateFormat, structuredReference } from "../../src/plugins/falco/billing-math";
import { parseLinesJson } from "../../src/plugins/falco/invoice-commands";
if (!await Bun.file('/.dockerenv').exists()) throw Error('Run only in Docker');
const date = new Date("2026-01-31T00:00:00Z");
const organization = { id:"org", name:"Demo", defaultLanguageCode:"fr", email:" test@example.test ", invoiceFooter:{contentNL:"Bedankt"} };
const customer = { Id:"11111111-2222-3333-4444-555555555555", Name:"Test", LanguageCode:"nl" };
const lines = [
 {label:"A",quantity:"1",unitPrice:"0.03",vat:21},
 {label:"B",quantity:1,unitPrice:"0.03",vat:21},
 {label:"C",quantity:"2.125",unitPrice:"8.025",vat:6,discount:10,unit:"h",details:"Fixture"},
 {label:"D",quantity:"-1",unitPrice:"1.225",vat:0},
 // Mix rates and signs, including half-cent ties and discounts which
 // round to zero. Leave the existing 21% rounding group unchanged.
 ...Array.from({length:64},(_,i)=>({
   label:"Edge "+i,
   quantity:["-1.00005","0.00005","2.125","1.99995"][i%4],
   unitPrice:["123456789012345678901234567890.00005","0.005","-0.015","12.55555","19.99"][i%5],
   vat:["5.555","12","100","0.004","10.125","19.999"][i%6],
   discount:["0.00001","0","12.345","100","99.999","50","3.33333"][i%7]
 }))
];
const cases=[];
for (const kind of ["invoice","credit-note"] as const) for (const vatIncluded of [false,true]) {
 const computed=computeDocument(parseLinesJson(JSON.stringify(lines)),vatIncluded);
 const terms=vatIncluded?"1M":"15F";
 const dueDate=computeDueDate(date,parseDueDateFormat(terms)!);
 const payload=buildDraftPayload({kind,organization,customer,computed,vatIncluded,date,dueDate} as any);
 cases.push({terms,kind,vatIncluded,payload,reference:structuredReference(kind,123456)});
}
console.log(JSON.stringify({organization,customer,lines,cases}));
