// Feed the reference client raw API fixtures, then capture its public formatters.
import { RevolutClient } from "../../src/plugins/revolut/client";
import * as print from "../../src/plugins/revolut/output";
if (!await Bun.file('/.dockerenv').exists()) throw Error('Docker only');
const client = new RevolutClient({environment:"sandbox",accessToken:"fixture"} as any);
let response: unknown;
globalThis.fetch = (async () => Response.json(response)) as typeof fetch;

function capture(f: () => void) {
  const lines: string[] = [];
  const original = console.log;
  console.log = (...parts) => lines.push(parts.join(" "));
  try { f(); } finally { console.log = original; }
  return lines.join("\n");
}
const cases: object[] = [];
async function check(op:string, raw:any, fetch:()=>Promise<any>, format:(data:any)=>void, csv?:(data:any)=>void) {
  response = raw;
  const data = await fetch();
  cases.push({op, raw, data, text:capture(()=>format(data)), csv:csv && capture(()=>csv(data))});
}
const transaction = {
  id:"tx", state:"completed", type:"card_payment", created_at:"2026-03-04T12:00Z",
  completed_at:"2026-03-05T05:30Z", reference:'A, "B"', reason_code:"reason",
  merchant:{name:"Coffee",country:"BE",city:"Brussels",category_code:"5812"},
  card:{first_name:"Test", last_name:"User"},
  legs:[
    {leg_id:"one",account_id:"a",amount:-1.125,currency:"EUR",description:"Coffee\nShop",bill_currency:"USD",bill_amount:1.75,balance:0,counterparty:{id:"cp",account_id:"ca",type:"business"}},
    {leg_id:"two",account_id:"b",amount:1.125,currency:"EUR",bill_currency:"EUR",bill_amount:1.125}
  ]
};
const expense = {
  id:"exp",state:"submitted",spent_amount:{amount:4.125,currency:"EUR"},
  expense_date:"2026-01-01",completed_at:"2026-01-02",receipt_ids:["pdf","image"],
  description:"3, samples", merchant:{name:"Store"},payer:{first_name:"Example",last_name:"Tester"},
  splits:[{category:{name:"Travel"}}],transaction_id:"tx"
};
const cp = {id:"cp",name:"Vendor",state:"created",phone:"123",profile_type:"business",country:"NL",created_at:"today",
  accounts:[{id:"ca",name:"Euro",bank_country:"NL",currency:"EUR",iban:"EXAMPLE",bic:"TEST",recipient_charges:"shared"},{account_no:"123",sort_code:"code",routing_number:"456"},{}]};
const draft = {title:"Plan",scheduled_for:"2026-03-05",source:"api",payments:[
  {id:"payment",amount:{amount:1.75,currency:"EUR"},state:"pending",account_id:"a",reference:"Invoice",
    receiver:{account_id:"ca",counterparty_id:"cp",card_id:"cc"},transfer_reason_code:"demo",
    current_charge_options:{rate:"1.2",from:{amount:1.75,currency:"EUR"},to:{amount:2.1,currency:"USD"},fee:{amount:0,currency:"USD"}}},
  {id:"missing",account_id:"b",state:"failed",reason:"example",error_message:"example error"}
]};
const link = {id:"link",state:"active",created_at:"now",counterparty_name:"Vendor",amount:3.375,currency:"EUR",
  reference:"Sample",account_id:"a",payout_methods:["card","bank"],save_counterparty:true,url:"https://example.test/",
  expiry_date:"later",transfer_reason_code:"test",counterparty_id:"cp",transaction_id:"tx",cancellation_reason:"test"};
for (const empty of [false,true]) {
  const rows=(...values:any[])=>empty?[]:values;
  await check("accounts",rows({id:"a",name:"Team",state:"active",balance:1.125,currency:"USD"},{id:"b",balance:-1.125,state:"inactive",currency:"EUR"},{id:"c",balance:2,state:"active",currency:"USD"}),()=>client.listAccounts(),print.printRevolutAccountList);
  await check("transactions",rows(transaction,{id:"empty",state:"pending",type:"transfer",created_at:"yesterday"}),()=>client.listTransactions(),print.printRevolutTransactionList,print.printRevolutTransactionsCsv);
  await check("expenses",{expenses:rows(expense,{id:"old",amount:0,currency:"USD",state:"paid",spender:"Test"},{id:"none",state:"missing"})},()=>client.listExpenses(),print.printRevolutExpenseList,print.printRevolutExpensesCsv);
  await check("counterparties list",rows(cp,{id:"other",name:"Other",state:"inactive"}),()=>client.listCounterparties(),print.printRevolutCounterpartyList);
  await check("drafts list",{payment_orders:rows({...draft,id:"draft",payments_count:2},{id:"other",payments_count:0})},()=>client.listPaymentDrafts(),print.printRevolutPaymentDraftList);
  await check("links list",rows(link),()=>client.listPayoutLinks(),print.printRevolutPayoutLinkList);
}
await check("transaction",transaction,()=>client.getTransaction("tx"),print.printRevolutTransaction);
await check("expense",expense,()=>client.getExpense("exp"),print.printRevolutExpense);
await check("counterparties get",cp,()=>client.getCounterparty("cp"),print.printRevolutCounterparty);
await check("drafts get",draft,()=>client.getPaymentDraft("draft"),v=>print.printRevolutPaymentDraft("draft",v));
await check("links get",link,()=>client.getPayoutLink("link"),print.printRevolutPayoutLink);
const transfer={id:"t",state:"pending",createdAt:"now",completedAt:"later"};
console.log(JSON.stringify({cases, transfer, transferText:capture(()=>print.printRevolutTransferResult(transfer,"summary")),draftText:capture(()=>print.printRevolutPaymentDraftCreated("d","summary"))}));
