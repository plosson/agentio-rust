// Compare Drive requests independently of the generated multipart boundary.
export function batchParts(raw:string,type:string,u:URL){
  const boundary=type.split("boundary=")[1];
  return raw.split("--"+boundary).slice(1,-1).map(part=>{
    const [,method,route]=part.match(/(GET|PATCH|POST) (\S+) HTTP\/1.1/)!;
    const sub=new URL(route,u);
    const data=part.split("\r\n\r\n")[2]?.trim();
    return {method,path:sub.pathname,query:Object.fromEntries(sub.searchParams),data:data?JSON.parse(data):null};
  });
}

export function driveBody(bytes:Buffer,type:string){
  if(type.startsWith("multipart/related")){
    const boundary=type.split("boundary=")[1];
    const split=bytes.indexOf("--"+boundary,2);
    const metadata=bytes.subarray(bytes.indexOf("\r\n\r\n")+4,split-2).toString();
    const headers=bytes.indexOf("\r\n\r\n",split);
    const mime=/content-type: ([^\r]+)/i.exec(bytes.subarray(split,headers).toString())?.[1];
    const data=bytes.subarray(headers+4,bytes.lastIndexOf("\r\n--"+boundary)).toString("base64");
    return {meta:JSON.parse(metadata),data,mime};
  }
  return bytes.length?JSON.parse(bytes.toString()):null;
}
