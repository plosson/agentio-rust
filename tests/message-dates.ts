// Both message clients accept JavaScript Date inputs. Keep the date range
// fixed so HTTP filters, search boundaries and output can be compared.
export const messageDates=[
  "01/01/2024","2023/12/31","Jan 1 2024","31 December 2023 14:31 UTC",
  "December 31, 2023 11:35 PM","Jan 1, 2024 12:05 AM EST","01/01/2024 12:00 pm",
  "01/01/24 10:30:45 -0700","2024-01-01 10:34:12 GMT+05:30","2024-01-01 00:01:02.03 PST",
  "Sun Dec 31 2023 14:31:15 GMT+0100 (Central European Standard Time)",
  "03/26/2023 02:30","10/29/2023 02:30"
];
export const invalidMessageDates=["1/1/2024 13:15 PM","2024-01-01 01:30 CET","2023-12-31 01:59:60 GMT"];
