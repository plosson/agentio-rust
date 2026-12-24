import {printCustomers,printCustomer,printPeppolDocuments} from "../../src/plugins/falco/output";
if(!await Bun.file('/.dockerenv').exists())throw Error('Docker only');
const customer={Id:"c",Name:"Long name ".repeat(5),Locality:"Bruxelles",CountryCode:"BE",VatNumber:"BE123",IsVatLiable:false,IsPeppolRecipient:true,AdditionalEmails:["a@a.test","b@b.test"]};
const documents=[{id:"doc",documentDate:"2026-03-01T00:00:00",documentNumber:"123",amount:"4.50",currency:"EUR",supplierName:"Société",supplierVatNumber:"BE123",importState:"Imported"},{id:"unknown"}];
const cases: object[]=[];
function capture(kind:string,value:any,print:(v:any)=>void){
  const log=console.log;
  const lines:string[]=[];
  console.log=(s)=>lines.push(s);
  try{print(value)}finally{console.log=log}
  cases.push({kind,value,lines});
}
capture("customer",customer,printCustomer);
for(const empty of [true,false]){
  capture("customers",empty?[]:[customer],printCustomers);
  capture("documents",empty?[]:documents,printPeppolDocuments);
}
console.log(JSON.stringify(cases));
