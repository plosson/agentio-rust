// Exceed serde_json's default depth with valid provider metadata. Include
// structural characters inside a string and a number that overflows only
// after reaching the innermost object.
export const nestedJson='{"child":'.repeat(160)
  + JSON.stringify({literal:'[}"}',value:"1e400"}).replace('"1e400"', '1e400')
  + '}'.repeat(160);
