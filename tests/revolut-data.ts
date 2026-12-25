export const transaction = {
  id:"tx", state:"completed", type:"card_payment", created_at:"2026-03-04T12:00Z",
  completed_at:"2026-03-05T05:30Z", reference:'A, "B"', reason_code:"reason",
  merchant:{name:"Coffee",country:"BE",city:"Brussels",category_code:"5812"},
  card:{first_name:"Test", last_name:"User"},
  legs:[
    {leg_id:"one",account_id:"a",amount:-1.125,currency:"EUR",description:"Coffee\nShop",bill_currency:"USD",bill_amount:1.75,balance:0,counterparty:{id:"cp",account_id:"ca",type:"business"}},
    {leg_id:"two",account_id:"b",amount:1.125,currency:"EUR",bill_currency:"EUR",bill_amount:1.125}
  ]
};
export const expense = {
  id:"exp",state:"submitted",spent_amount:{amount:4.125,currency:"EUR"},
  expense_date:"2026-01-01",completed_at:"2026-01-02",receipt_ids:["pdf","image"],
  description:"3, samples", merchant:{name:"Store"},payer:{first_name:"Example",last_name:"Tester"},
  splits:[{category:{name:"Travel"}}],transaction_id:"tx"
};
export const cp = {id:"cp",name:"Vendor",state:"created",phone:"123",profile_type:"business",country:"NL",created_at:"today",
  accounts:[{id:"ca",name:"Euro",bank_country:"NL",currency:"EUR",iban:"EXAMPLE",bic:"TEST",recipient_charges:"shared"},{account_no:"123",sort_code:"code",routing_number:"456"},{}]};
export const draft = {title:"Plan",scheduled_for:"2026-03-05",source:"api",payments:[
  {id:"payment",amount:{amount:1.75,currency:"EUR"},state:"pending",account_id:"a",reference:"Invoice",
    receiver:{account_id:"ca",counterparty_id:"cp",card_id:"cc"},transfer_reason_code:"demo",
    current_charge_options:{rate:"1.2",from:{amount:1.75,currency:"EUR"},to:{amount:2.1,currency:"USD"},fee:{amount:0,currency:"USD"}}},
  {id:"missing",account_id:"b",state:"failed",reason:"example",error_message:"example error"}
]};
export const link = {id:"link",state:"active",created_at:"now",counterparty_name:"Vendor",amount:3.375,currency:"EUR",
  reference:"Sample",account_id:"a",payout_methods:["card","bank"],save_counterparty:true,url:"https://example.test/",
  expiry_date:"later",transfer_reason_code:"test",counterparty_id:"cp",transaction_id:"tx",cancellation_reason:"test"};
