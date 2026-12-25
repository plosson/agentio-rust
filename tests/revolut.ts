import {transaction,expense,cp,draft,link} from "./revolut-data";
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
