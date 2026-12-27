// Exceed serde_json's default depth with valid provider metadata. Include
// structural characters inside a string and a number that overflows only
// after reaching the innermost object.
export const nestedJson='{"child":'.repeat(160)
  + JSON.stringify({literal:'[}"}',value:"1e400"}).replace('"1e400"', '1e400')
  + '}'.repeat(160);

// Providers may return nested fields alongside IDs, cursors and other values
// that must retain their types when a client consumes the response.
export const nestedMetadata=JSON.parse(nestedJson.replace("1e400","7"));

// Insert unrepresentable numbers into otherwise valid provider responses.
export function metadataResponse(data:unknown,status=200){
  return new Response(JSON.stringify(data).replaceAll('"@extra@"',nestedJson),{
    status,headers:{"content-type":"application/json"}
  });
}
